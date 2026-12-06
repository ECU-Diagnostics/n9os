// org.n9.Comp1 на сессионной шине: оболочка открывает «Задачи» композитора.
//
// Задачи рисует композитор из живых окон, а оболочка (кнопка, D-Bus от других служб,
// жест на домашнем экране) только просит их показать. Поток zbus кладёт команды
// в calloop-канал, а дальше всё идёт в главном цикле, как от касания.

use crate::state::N9State;
use smithay::reexports::calloop::channel::{channel, Event, Sender};
use smithay::reexports::calloop::LoopHandle;
use std::time::Duration;

pub const DEST: &str = "org.n9.Comp1";
pub const PATH: &str = "/org/n9/Comp";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Cmd {
    Show(bool),
    Toggle,
    Quiet(Vec<i32>),
    ToggleKeyboard,
    /// Масштаб выхода в 120-х долях (как wp_fractional_scale): 330 = 2.75.
    SetScale(u32),
}

struct Comp1 {
    tx: Sender<Cmd>,
}

#[zbus::interface(name = "org.n9.Comp1")]
impl Comp1 {
    /// true — открыть задачи, false — закрыть. На блокировке ничего не делает.
    fn show_overview(&self, show: bool) {
        let _ = self.tx.send(Cmd::Show(show));
    }
    fn toggle_overview(&self) {
        let _ = self.tx.send(Cmd::Toggle);
    }
    /// Кнопка панели оболочки: спрятать экранную клавиатуру, повторно — вернуть.
    /// Масштаб интерфейса на лету (плитка «Масштаб» в шторке). 1.0..=4.0, иначе ничего.
    fn set_scale(&self, scale: f64) {
        if let Some(q) = crate::output::scale_120ths(scale) {
            let _ = self.tx.send(Cmd::SetScale(q));
        }
    }

    /// Текущий масштаб выхода.
    #[zbus(property)]
    fn scale(&self) -> f64 {
        crate::output::current_scale_hint()
    }

    fn toggle_keyboard(&self) {
        let _ = self.tx.send(Cmd::ToggleKeyboard);
    }
    /// n9-appd: полный список PID клиентов, которых заморожены или будут заморожены. Им не шлются
    /// frame callbacks, presentation feedback и configure (переполнение сокета = отключение клиента).
    /// Список — аренда на 15 с: демон повторяет его каждый такт; пустой список снимает всё.
    fn set_quiet(&self, pids: Vec<i32>) {
        let _ = self.tx.send(Cmd::Quiet(pids));
    }
}

/// Заводит канал и поток шины. Шины может ещё не быть (сессия поднимается после
/// композитора): поток пробует подключиться с паузами и потом спит, CPU не ест.
pub fn install(handle: &LoopHandle<'static, N9State>) {
    let (tx, rx) = channel::<Cmd>();
    let res = handle.insert_source(rx, |event, _, state: &mut N9State| {
        if let Event::Msg(cmd) = event {
            if !matches!(cmd, Cmd::Quiet(_)) {
                tracing::info!(?cmd, "Comp1");
            }
            match cmd {
                Cmd::Quiet(pids) => {
                    let (added, released) = crate::quiet::replace(&pids);
                    if !added.is_empty() || !released.is_empty() {
                        tracing::info!(?added, ?released, "Comp1: тихие клиенты");
                    }
                    crate::shell::release_quiet(state, &released);
                }
                Cmd::Show(show) => crate::shell::overview_show(state, show),
                Cmd::Toggle => crate::shell::overview_toggle(state),
                Cmd::ToggleKeyboard => crate::input::toggle_input_method(state),
                Cmd::SetScale(q) => crate::output::apply_scale(state, q as f64 / 120.0),
            }
        }
    });
    if let Err(err) = res {
        tracing::warn!(?err, "Comp1: канал не заведён");
        return;
    }
    let spawned = std::thread::Builder::new().name("n9-comp1-bus".into()).spawn(move || {
        let mut delay = Duration::from_millis(500);
        for _ in 0..40 {
            match serve(tx.clone()) {
                Ok(conn) => {
                    tracing::info!("Comp1 на шине");
                    // Соединение обслуживает свой поток zbus; держим его живым.
                    let _keep = conn;
                    loop {
                        std::thread::park();
                    }
                }
                Err(err) => tracing::debug!(?err, "Comp1: шины пока нет"),
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(10));
        }
        tracing::warn!("Comp1: сессионной шины так и нет, задачи только жестом");
    });
    if let Err(err) = spawned {
        tracing::warn!(?err, "Comp1: поток не запущен");
    }
}

fn serve(tx: Sender<Cmd>) -> zbus::Result<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session()?
        .name(DEST)?
        .serve_at(PATH, Comp1 { tx })?
        .build()
}

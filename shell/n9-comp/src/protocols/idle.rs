//! ext-idle-notify plus zwp_idle_inhibit_manager_v1 (caffeine).
//!
//! The inhibit global is not created until [`init`] runs. The lead inserts
//! `idle::init(dh)` in `ProtocolExtra::new`.
//!
//! Ингибитор действует, только пока его поверхность видна: она (или её корень для
//! подповерхности) есть в сцене `shell::draw_items` — не свёрнута, не под замком, — и панель
//! включена. Фоновый плеер с ингибитором больше не держит экран (аудит 07.12, п. 4).
//! `IdleNotifierState::set_is_inhibited(true)` сам снимает таймеры простоя smithay, поэтому
//! секундный таймер с `notify_activity` убран: композитор не просыпается раз в секунду.
//! Окно, целиком закрытое сплошным окном выше по стеку (другое приложение на весь экран), тоже
//! не держит: в сцене оно есть, но его не видно. Окно поменьше сверху (диалог) не закрывает.
//! Видимость пересчитывается при создании и смерти ингибитора, при смене DPMS и на каждом
//! обороте цикла (`sync`), пока есть хоть один ингибитор: смена стека всегда будит цикл.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use smithay::reexports::wayland_protocols::wp::idle_inhibit::zv1::server::{
    zwp_idle_inhibit_manager_v1::{self, ZwpIdleInhibitManagerV1},
    zwp_idle_inhibitor_v1::{self, ZwpIdleInhibitorV1},
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    backend::ClientId, Client, DataInit, DisplayHandle, New, Resource,
};
use smithay::wayland::compositor;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::state::N9State;

const MANAGER_VERSION: u32 = 1;

#[derive(Debug, Default)]
struct InhibitGlobal;

#[derive(Debug, Default)]
struct InhibitorData;

struct Inhibitor {
    obj: ZwpIdleInhibitorV1,
    surface: WlSurface,
}

struct InhibitStore {
    inhibitors: Vec<Inhibitor>,
    /// Последнее решение, отданное в `set_is_inhibited`.
    active: bool,
}

static INHIBIT: Mutex<InhibitStore> = Mutex::new(InhibitStore {
    inhibitors: Vec::new(),
    active: false,
});

static GLOBAL_UP: AtomicBool = AtomicBool::new(false);

fn lock() -> std::sync::MutexGuard<'static, InhibitStore> {
    INHIBIT.lock().unwrap_or_else(|err| err.into_inner())
}

impl IdleNotifierHandler for N9State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

pub fn notify_activity(state: &mut N9State) {
    state.idle_notifier_state.notify_activity(&state.seat);
}

/// Advertise `zwp_idle_inhibit_manager_v1` v1. Idempotent.
pub fn init(dh: &DisplayHandle) {
    init_inhibit(dh);
}

/// Same as [`init`]. Idempotent.
pub fn init_inhibit(dh: &DisplayHandle) {
    if GLOBAL_UP.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = dh.create_global::<N9State, ZwpIdleInhibitManagerV1, InhibitGlobal>(
        MANAGER_VERSION,
        InhibitGlobal,
    );
}

impl GlobalDispatch2<ZwpIdleInhibitManagerV1, N9State> for InhibitGlobal {
    fn bind(
        &self,
        _state: &mut N9State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpIdleInhibitManagerV1>,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        data_init.init(resource, InhibitGlobal);
    }
}

impl Dispatch2<ZwpIdleInhibitManagerV1, N9State> for InhibitGlobal {
    fn request(
        &self,
        state: &mut N9State,
        _client: &Client,
        _manager: &ZwpIdleInhibitManagerV1,
        request: zwp_idle_inhibit_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwp_idle_inhibit_manager_v1::Request::CreateInhibitor { id, surface } => {
                let obj = data_init.init(id, InhibitorData);
                lock().inhibitors.push(Inhibitor {
                    obj,
                    surface: surface.clone(),
                });
                compositor::add_destruction_hook::<N9State, _>(&surface, |state, dead| {
                    remove_surface(state, dead);
                });
                refresh(state);
                crate::protocols::notify_activity(state);
            }
            zwp_idle_inhibit_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch2<ZwpIdleInhibitorV1, N9State> for InhibitorData {
    fn request(
        &self,
        _state: &mut N9State,
        _client: &Client,
        _resource: &ZwpIdleInhibitorV1,
        request: zwp_idle_inhibitor_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, N9State>,
    ) {
        match request {
            zwp_idle_inhibitor_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut N9State, _client: ClientId, resource: &ZwpIdleInhibitorV1) {
        lock().inhibitors.retain(|inh| inh.obj != *resource);
        refresh(state);
    }
}

fn remove_surface(state: &mut N9State, surface: &WlSurface) {
    lock().inhibitors.retain(|inh| inh.surface != *surface);
    refresh(state);
}

/// Пересчёт на обороте цикла: без ингибиторов (обычный случай) — только взгляд под мьютекс.
pub fn sync(state: &mut N9State) {
    {
        let guard = lock();
        if guard.inhibitors.is_empty() && !guard.active {
            return;
        }
    }
    refresh(state);
}

/// Корень дерева подповерхностей: в сцене лежат только корни.
fn root_of(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = compositor::get_parent(&root) {
        root = parent;
    }
    root
}

/// Держит ли простой хоть один ингибитор: панель включена и поверхность в сцене.
fn inhibits<S: PartialEq>(dpms_on: bool, roots: &[S], drawn: &[S]) -> bool {
    dpms_on && roots.iter().any(|root| drawn.contains(root))
}

/// Окна (снизу вверх: id, прямоугольник, сплошное), целиком закрытые сплошным окном выше.
fn covered<S: Clone>(wins: &[(S, Rectangle<i32, Logical>, bool)]) -> Vec<S> {
    wins.iter()
        .enumerate()
        .filter(|(i, (_, rect, _))| wins[i + 1..].iter().any(|(_, above, solid)| *solid && above.contains_rect(*rect)))
        .map(|(_, (id, _, _))| id.clone())
        .collect()
}

/// Возвращает, держится ли простой сейчас.
fn refresh(state: &mut N9State) -> bool {
    let roots: Vec<WlSurface> = {
        let mut guard = lock();
        guard
            .inhibitors
            .retain(|inh| inh.obj.is_alive() && inh.surface.is_alive());
        guard.inhibitors.iter().map(|inh| root_of(&inh.surface)).collect()
    };
    let active = !roots.is_empty() && state.dpms_on && {
        let now = Instant::now();
        let hidden = covered(&crate::shell::window_rects(state, now));
        let drawn: Vec<WlSurface> = crate::shell::draw_items(state, now)
            .into_iter()
            .map(|item| item.surface)
            .filter(|surface| !hidden.contains(surface))
            .collect();
        inhibits(state.dpms_on, &roots, &drawn)
    };
    lock().active = active;
    state.idle_notifier_state.set_is_inhibited(active);
    active
}

#[cfg(test)]
mod tests {
    use super::{covered, inhibits};
    use smithay::utils::{Logical, Rectangle};

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn covered_window_does_not_count() {
        let full = r(0, 0, 1080, 2340);
        // плеер внизу, другое приложение на весь экран сверху: плеер закрыт
        assert_eq!(covered(&[(1, full, true), (2, full, true)]), vec![1]);
        // плеер сверху: держит он, нижнее закрыто
        assert_eq!(covered(&[(2, full, true), (1, full, true)]), vec![2]);
        // сверху диалог поменьше: плеер виден
        assert!(covered(&[(1, full, true), (2, r(100, 800, 880, 600), true)]).is_empty());
        // верхнее ещё открывается (анимация): нижнее не закрыто
        assert!(covered(&[(1, full, true), (2, full, false)]).is_empty());
        // закрывает не обязательно соседнее сверху
        assert_eq!(covered(&[(1, full, true), (2, full, true), (3, r(0, 0, 10, 10), true)]), vec![1]);
        assert!(covered::<i32>(&[]).is_empty());
    }

    #[test]
    fn only_visible_inhibitor_holds_idle() {
        // 1 — окно плеера с ингибитором, 2 и 3 — другие поверхности сцены
        assert!(inhibits(true, &[1], &[2, 1, 3]));
        // свернули или ушли под замок: в сцене его нет
        assert!(!inhibits(true, &[1], &[2, 3]));
        // панель погашена: не держим, даже если окно на месте
        assert!(!inhibits(false, &[1], &[1]));
        assert!(!inhibits::<i32>(true, &[], &[1]));
        assert!(inhibits(true, &[4, 3], &[3]));
    }
}

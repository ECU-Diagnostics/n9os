// КОНТРАКТ: rows, draw_buttons, on_act, refresh, badge_count, demo, State.
// Кнопки действий (пары key/label из org.n9.Notifications1.List, не больше 3) и бейдж — число уведомлений.
// refresh при N9_DUMP и при ошибке шины возвращает false и кнопки не трогает. Бейдж здесь не рисуется.
use super::{Act, Action, Hit, Shell};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Btn {
    key: String,
    label: String,
}

#[derive(Default)]
pub(super) struct State {
    by_id: Vec<(u32, Vec<Btn>)>,
}

pub(super) fn rows(st: &State, id: u32) -> usize {
    st.by_id.iter().find(|(i, _)| *i == id).map(|(_, b)| b.len().min(3)).unwrap_or(0)
}

pub(super) fn badge_count(n: usize) -> u32 {
    n as u32
}

/// Пары (key, label). Хвост без пары и пустая пара default/"" пропускаются. Не больше 3.
fn pairs(actions: Vec<String>) -> Vec<Btn> {
    let mut btns = Vec::new();
    let mut it = actions.into_iter();
    while btns.len() < 3 {
        let Some(key) = it.next() else { break };
        let Some(label) = it.next() else { break };
        if key == "default" && label.is_empty() {
            continue;
        }
        btns.push(Btn { key, label });
    }
    btns
}

pub(super) fn draw_buttons(shell: &mut Shell, cv: &mut crate::draw::Cv, id: u32, x: f32, y: f32, w: f32, dy: f32) {
    let c = super::shade::pal(shell);
    let Some((_, btns)) = shell.nact.by_id.iter().find(|(i, _)| *i == id) else { return };
    let n = btns.len().min(3);
    if n == 0 || w < 48.0 {
        return;
    }
    let gap = 6.0;
    let bw = (w - gap * (n as f32 - 1.0)) / n as f32;
    if !(bw > 0.0) {
        return;
    }
    // Пилюля ~36 dp. Хит 48 dp: высотой карточки владеет notif, ряд там ~40 и должен быть ≥ 48,
    // иначе хит чуть вылезает вниз. y не поднимаем — в минус не уходим.
    const PILL_H: f32 = 36.0;
    const HIT_H: f32 = 48.0;
    for (i, b) in btns.iter().take(n).enumerate() {
        let bx = x + i as f32 * (bw + gap);
        let bw_i = bw.min((x + w - bx).max(0.0));
        if bw_i < 1.0 {
            continue;
        }
        cv.pill(bx, y, bw_i, PILL_H, c.bg, 1.0);
        let maxw = (bw_i - 8.0).max(0.0);
        cv.txt_fit_c(&mut shell.r.fonts.med, bx + bw_i / 2.0, y + PILL_H / 2.0, 12.0, &b.label, maxw, c.accent_d, 1.0);
        shell.hits_shade.push(Hit { x: bx, y: y + dy, w: bw_i, h: HIT_H, act: Act::NotifAct(id, i as u8) });
    }
}

pub(super) fn on_act(shell: &mut Shell, act: &Act) -> bool {
    let Act::NotifAct(id, idx) = act else { return false };
    let Some(key) = shell
        .nact
        .by_id
        .iter()
        .find(|(i, _)| i == id)
        .and_then(|(_, b)| b.get(*idx as usize))
        .map(|b| b.key.clone())
    else {
        return false;
    };
    shell.actions.push(Action::NotifInvoke(*id, key));
    true
}

/// Потолок ответа n9-notifyd: вызов идёт из главного потока оболочки.
const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

thread_local! {
    /// Одно соединение на всё время (раньше — новое на каждый опрос шторки раз в 3 с).
    static CONN: std::cell::RefCell<Option<zbus::blocking::Connection>> = const { std::cell::RefCell::new(None) };
}

/// `List()` у n9-notifyd по постоянному соединению. Сбой — соединение сбросить, в следующий раз заново.
fn list_call() -> Option<zbus::Message> {
    CONN.with(|cell| {
        let mut conn = cell.borrow_mut();
        if conn.is_none() {
            *conn = zbus::blocking::connection::Builder::session().ok()?.method_timeout(LIST_TIMEOUT).build().ok();
        }
        let r = conn.as_ref()?.call_method(Some("org.n9.Notifications1"), "/org/n9/Notifications", Some("org.n9.Notifications1"), "List", &());
        if r.is_err() {
            *conn = None;
        }
        r.ok()
    })
}

/// Ответ List: a(ussssasx) — id, app_name, app_icon, summary, body, actions, ts_ms.
type ListRow = (u32, String, String, String, String, Vec<String>, i64);

/// Подтянуть actions из List. N9_DUMP, нет шины или битый ответ — false, кнопки не трогаем.
/// Затираем список только после успешного List (в том числе пустого).
pub(super) fn refresh(st: &mut State) -> bool {
    if std::env::var_os("N9_DUMP").is_some() {
        return false;
    }
    let Some(m) = list_call() else { return false };
    let Ok(rows) = m.body().deserialize::<Vec<ListRow>>() else { return false };
    let next: Vec<(u32, Vec<Btn>)> = rows
        .into_iter()
        .filter_map(|(id, _, _, _, _, actions, _)| {
            let btns = pairs(actions);
            if btns.is_empty() { None } else { Some((id, btns)) }
        })
        .collect();
    let ch = next != st.by_id;
    st.by_id = next;
    ch
}

pub(super) fn demo(shell: &mut Shell) {
    shell.nact.by_id = vec![(
        1,
        vec![Btn { key: "reply".into(), label: "Ответить".into() }, Btn { key: "default".into(), label: "Открыть".into() }],
    )];
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{badge_count, demo, on_act, pairs, refresh, rows, Btn, State};

    /// Ставит N9_DUMP и возвращает прежнее значение, даже если тест упал.
    struct DumpGuard {
        prev: Option<std::ffi::OsString>,
        _hold: crate::sys::EnvTestGuard,
    }

    impl DumpGuard {
        fn on() -> Self {
            let _hold = crate::sys::EnvTestGuard::acquire();
            let prev = std::env::var_os("N9_DUMP");
            std::env::set_var("N9_DUMP", "1");
            Self { prev, _hold }
        }
    }

    impl Drop for DumpGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var("N9_DUMP", v),
                None => std::env::remove_var("N9_DUMP"),
            }
        }
    }

    #[test]
    fn invoke_uses_action_key() {
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        demo(&mut s);
        assert_eq!(rows(&s.nact, 1), 2);
        assert!(on_act(&mut s, &Act::NotifAct(1, 0)));
        assert!(matches!(s.take_actions().last(), Some(Action::NotifInvoke(1, k)) if k == "reply"));
        assert!(!on_act(&mut s, &Act::NotifAct(1, 9)));
        assert!(s.take_actions().is_empty());
        assert!(!on_act(&mut s, &Act::NotifAct(99, 0)));
    }

    #[test]
    fn badge_is_count() {
        assert_eq!(badge_count(0), 0);
        assert_eq!(badge_count(4), 4);
    }

    #[test]
    fn pairs_skip_odd_tail() {
        let mut st = State::default();
        st.by_id.push((3, vec![Btn { key: "a".into(), label: "А".into() }]));
        assert_eq!(rows(&st, 3), 1);
        assert_eq!(rows(&st, 9), 0);
        let b = pairs(vec!["default".into(), "".into(), "reply".into(), "Ответить".into(), "хвост".into()]);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].key, "reply");
        assert_eq!(b[0].label, "Ответить");
        let cap = pairs(vec![
            "a".into(),
            "А".into(),
            "b".into(),
            "Б".into(),
            "c".into(),
            "В".into(),
            "d".into(),
            "Г".into(),
        ]);
        assert_eq!(cap.len(), 3);
        assert_eq!(cap[2].key, "c");
    }

    #[test]
    fn dump_refresh_keeps_demo() {
        let mut s = Shell::new(vec![], &crate::apps::Config::default());
        demo(&mut s);
        assert_eq!(rows(&s.nact, 1), 2);
        {
            let _guard = DumpGuard::on();
            assert!(!refresh(&mut s.nact));
            assert_eq!(rows(&s.nact, 1), 2);
            assert!(on_act(&mut s, &Act::NotifAct(1, 0)));
            assert!(matches!(s.take_actions().as_slice(), [Action::NotifInvoke(1, k)] if k == "reply"));
            assert!(on_act(&mut s, &Act::NotifAct(1, 1)));
            assert!(matches!(s.take_actions().as_slice(), [Action::NotifInvoke(1, k)] if k == "default"));
        }
    }
}

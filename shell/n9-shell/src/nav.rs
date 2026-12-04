// Жесты Back, Recents и Home. Без zbus и без Shell.
use super::desk_types::{Layer, NavSnap};

/// Открыт строго выше половины. Ровно 0.5 — ещё закрыт.
fn opened(v: f32) -> bool {
    v > 0.5
}

/// Back(). None — вернуть false: композитор сам закроет клавиатуру или пошлёт Escape.
/// Some — закрыть этот слой и вернуть true.
/// На блокировке (snap.locked) всегда None.
/// Порог «открыт» — значение > 0.5. Порядок сверху вниз: Shade, Recents.
pub fn back(snap: &NavSnap) -> Option<Layer> {
    if snap.locked {
        return None;
    }
    if opened(snap.shade) {
        Some(Layer::Shade)
    } else if opened(snap.recents) {
        Some(Layer::Recents)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecentsCmd {
    Open,
    Close,
    Ignore,
}

/// Recents(). Уже открытые задачи (>0.5) закрыть. Иначе открыть.
/// На блокировке Ignore.
pub fn recents(snap: &NavSnap) -> RecentsCmd {
    if snap.locked {
        RecentsCmd::Ignore
    } else if opened(snap.recents) {
        RecentsCmd::Close
    } else {
        RecentsCmd::Open
    }
}

/// Home не закрывает задачи само: только говорит, надо ли ещё свернуть окна.
/// На блокировке false.
pub fn home_minimizes(snap: &NavSnap) -> bool {
    !snap.locked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(locked: bool, shade: f32, recents: f32) -> NavSnap {
        NavSnap {
            locked,
            shade,
            recents,
        }
    }

    #[test]
    fn locked_blocks_gestures() {
        let s = snap(true, 1.0, 1.0);
        assert_eq!(back(&s), None);
        assert_eq!(recents(&s), RecentsCmd::Ignore);
        assert!(!home_minimizes(&s));
    }

    #[test]
    fn back_picks_top_open_layer() {
        assert_eq!(back(&snap(false, 1.0, 1.0)), Some(Layer::Shade));
        assert_eq!(back(&snap(false, 0.0, 0.6)), Some(Layer::Recents));
        assert_eq!(back(&snap(false, 0.4, 0.4)), None);
        assert_eq!(back(&snap(false, 0.5, 0.5)), None);
        assert_eq!(back(&snap(false, 0.5, 1.0)), Some(Layer::Recents));
    }

    #[test]
    fn recents_threshold_is_strict() {
        assert_eq!(recents(&snap(false, 0.0, 1.0)), RecentsCmd::Close);
        assert_eq!(recents(&snap(false, 0.0, 0.0)), RecentsCmd::Open);
        assert_eq!(recents(&snap(false, 0.0, 0.5)), RecentsCmd::Open);
    }

    #[test]
    fn home_minimizes_unless_locked() {
        assert!(home_minimizes(&snap(false, 0.0, 0.0)));
        assert!(home_minimizes(&snap(false, 1.0, 1.0)));
        assert!(!home_minimizes(&snap(true, 0.0, 0.0)));
    }
}

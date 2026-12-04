//! Кадры 1080×2340 и геометрия кнопок. Wayland не открываем.

use n9_dialer::canvas::Ptr;
use n9_dialer::dump;
use n9_dialer::store::Store;
use n9_dialer::ui_call::{CallGesture, InCallAction, InCallUi, IncomingUi, draw_named};
use n9_dialer::ui_lists::{ListsUi, Tab};
use n9_dialer::ui_pad::{PadAction, PadUi};
use std::path::{Path, PathBuf};

#[test]
fn screens() {
    if !Path::new("/usr/share/fonts/noto/NotoSans-Regular.ttf").is_file() {
        panic!("нет Noto Sans");
    }
    let dir = std::env::temp_dir().join(format!("n9-dialer-screens-{}", std::process::id()));
    let _guard = Tmp(dir.clone());
    std::fs::create_dir_all(&dir).unwrap();

    dump::render_png(&dir.join("keypad.png"), |g| {
        let mut pad = PadUi::new();
        pad.digits = "0555010203".into();
        pad.draw(g);
    })
    .unwrap();
    dump::render_png(&dir.join("recents.png"), |g| {
        let store = Store::demo();
        let mut ui = ListsUi::new();
        ui.tab = Tab::Recents;
        ui.draw(g, &store);
    })
    .unwrap();
    dump::render_png(&dir.join("contacts.png"), |g| {
        let store = Store::demo();
        let mut ui = ListsUi::new();
        ui.tab = Tab::Contacts;
        ui.draw(g, &store);
    })
    .unwrap();
    dump::render_png(&dir.join("favorites.png"), |g| {
        let store = Store::demo();
        let mut ui = ListsUi::new();
        ui.tab = Tab::Favorites;
        ui.draw(g, &store);
    })
    .unwrap();
    dump::render_png(&dir.join("incoming.png"), |g| IncomingUi::demo().draw(g)).unwrap();
    dump::render_png(&dir.join("incall.png"), |g| InCallUi::demo().draw(g)).unwrap();

    for name in ["keypad", "recents", "contacts", "favorites", "incoming", "incall"] {
        assert_png(&dir.join(format!("{name}.png")));
    }

    let mut pad = PadUi::new();
    let (x, y) = pad.key_at(392.0, '5');
    assert_eq!(pad.pointer(Ptr::Down, x, y), PadAction::None);
    assert_eq!(pad.pointer(Ptr::Up, x, y), PadAction::Digit('5'));
    assert_eq!(pad.digits, "5");
    assert_eq!(pad.pointer(Ptr::Up, 392.0 - 40.0, pad.bs_cy()), PadAction::Backspace);
    assert_eq!(pad.digits, "");

    let mut incoming = IncomingUi::demo();
    let (x, y) = IncomingUi::answer_at(392.0, 816.0);
    assert_eq!(incoming.pointer(Ptr::Down, x, y), CallGesture::None);
    assert_eq!(incoming.pointer(Ptr::Up, x, y), CallGesture::Answer);
    let (x, y) = IncomingUi::reject_at(392.0, 816.0);
    assert_eq!(incoming.pointer(Ptr::Down, x, y), CallGesture::None);
    assert_eq!(incoming.pointer(Ptr::Up, x, y), CallGesture::Reject);

    let mut call = InCallUi::demo();
    call.dtmf_open = false;
    let (x, y) = InCallUi::hangup_at(392.0, 816.0);
    assert_eq!(call.pointer(Ptr::Down, x, y), InCallAction::None);
    assert_eq!(call.pointer(Ptr::Up, x, y), InCallAction::Hangup);
    let (x, y) = InCallUi::mute_at(392.0, 816.0);
    assert_eq!(call.pointer(Ptr::Down, x, y), InCallAction::None);
    assert_eq!(call.pointer(Ptr::Up, x, y), InCallAction::Mute);

    let frames = [
        "incoming",
        "incoming-lock",
        "dialing",
        "ringing",
        "incall",
        "held",
        "muted",
        "waiting",
        "ended",
        "busy",
        "failed",
        "dtmf",
    ];
    for name in frames {
        let path = dir.join(format!("state-{name}.png"));
        dump::render_png(&path, |g| assert!(draw_named(name, g), "{name}")).unwrap();
        assert_png(&path);
    }
    dump::render_png(&dir.join("state-unknown.png"), |g| {
        assert!(!draw_named("nope", g));
        assert!(!draw_named("incoming-lock ", g));
    })
    .unwrap();

    assert_eq!(incoming.on_key("Return"), CallGesture::Answer);
    assert_eq!(incoming.on_key("KP_Enter"), CallGesture::Answer);
    assert_eq!(incoming.on_key("Escape"), CallGesture::Reject);
    assert_eq!(incoming.on_key("BackSpace"), CallGesture::None);
    assert_eq!(call.on_key("Escape"), InCallAction::Hangup);
    assert_eq!(call.on_key("BackSpace"), InCallAction::Hangup);
    assert_eq!(call.on_key("m"), InCallAction::Mute);
    assert_eq!(call.on_key("S"), InCallAction::Speaker);
    assert_eq!(call.on_key("h"), InCallAction::Hold);
    assert_eq!(call.on_key("K"), InCallAction::Keypad);
    assert_eq!(call.on_key("5"), InCallAction::None);
    call.dtmf_open = true;
    assert_eq!(call.on_key("5"), InCallAction::Digit('5'));
    assert_eq!(call.on_key("*"), InCallAction::Digit('*'));
    assert_eq!(call.on_key("#"), InCallAction::Digit('#'));
    assert_eq!(call.on_key("q"), InCallAction::None);
}

fn assert_png(path: &Path) {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(b.len() >= 24, "{}", path.display());
    assert_eq!(&b[..4], &[0x89, 0x50, 0x4E, 0x47], "{}", path.display());
    let w = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
    let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
    assert_eq!(w, 1080, "{}", path.display());
    assert_eq!(h, 2244, "{}", path.display());
}

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

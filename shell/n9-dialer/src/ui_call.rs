//! Совместимость: экраны разнесены по `ui_incoming` и `ui_incall`.
pub use crate::ui_incoming::{CallGesture, IncomingUi};
pub use crate::ui_incall::{InCallAction, InCallUi};

/// Кадр по имени для `N9_DUMP`. Неизвестное имя — `false`, буфер не меняется.
/// `incoming-lock` — тот же полный портрет, что `incoming`: без выреза под статус-бар
/// (окно `n9-callui` поверх замка собирает main, не этот модуль).
pub fn draw_named(name: &str, g: &mut crate::canvas::Gfx<'_, '_>) -> bool {
    match name {
        "incoming" | "incoming-lock" => IncomingUi::demo().draw(g),
        "dialing" => InCallUi::dialing().draw(g),
        "ringing" => InCallUi::ringing_out().draw(g),
        "incall" => InCallUi::demo().draw(g),
        "held" => InCallUi::held_demo().draw(g),
        "muted" => InCallUi::muted_demo().draw(g),
        "waiting" => IncomingUi::waiting_demo().draw(g),
        "ended" => InCallUi::ended_demo().draw(g),
        "busy" => InCallUi::busy_demo().draw(g),
        "failed" => InCallUi::failed_demo().draw(g),
        "dtmf" => {
            let mut ui = InCallUi::demo();
            ui.dtmf_open = true;
            ui.tones = "123".into();
            ui.draw(g);
        }
        _ => return false,
    }
    true
}

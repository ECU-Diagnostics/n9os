// Виджет «живого рабочего стола»: файлы и папки каталога как объекты (как в Dolphin).
//
// Подключение (L3, режим рабочего стола `live`):
//   let mut fv = files::FilesView::new(waker);          // waker: Arc<dyn Fn()+Send+Sync> — будит главный цикл
//   fv.set_rect(x, y, w, h);                            // область на поверхности, dp
//   ввод: touch_down/move/up/cancel, mouse_down/move/up/leave, wheel, key — координаты поверхности, now_ms;
//   по пробуждению и перед кадром: fv.tick(now_ms); for o in fv.drain_out() { ... }
//   if fv.needs_redraw() { fv.draw(&mut cv, &mut fonts, now_ms) }   // в простое false: ни кадров, ни CPU
//   next_timer() -> Option<u64> — абсолютное время (мс), когда нужно вызвать tick снова (долгое нажатие, доводка масштаба).
//   Out::Context(ContextRequest) — долгое нажатие / ПКМ: выбранные элементы, точка, каталог — для контекстного меню.
//   Out::Shortcut(..) — Ctrl+C/X/V/Z, Delete, F2, Alt+Enter, Ctrl+Shift+N: выполняет владелец меню.
#![allow(dead_code)]
pub mod jpeg;
pub mod layout;
pub mod mime;
pub mod model;
mod paint;
#[cfg(test)]
mod shots;
pub mod thumb;
pub mod view;
pub mod watch;

#[allow(unused_imports)]
pub use layout::Mode;
#[allow(unused_imports)]
pub use view::{ContextRequest, ContextSource, ContextTarget, FilesView, Key, Mods, Out, Shortcut, Style};

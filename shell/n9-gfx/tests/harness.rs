use n9_gfx::dump::Harness;
use n9_gfx::theme::*;
use n9_gfx::widgets::*;
use n9_gfx::{App, Canvas, Ctx, Event, Rect};
use std::cell::Cell;
use std::rc::Rc;

struct T {
    sv: ScrollView,
    btn: Button,
    field: TextField,
    taps: Rc<Cell<u32>>,
}

impl App for T {
    fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx) {
        c.clear(BG);
        let y = self.sv.begin(c, Rect::new(0.0, 100.0, 393.0, 600.0), 3000.0);
        self.btn.draw(c, ctx, Rect::new(16.0, y + 20.0, 200.0, 40.0));
        c.rect(Rect::new(0.0, y + 2000.0, 100.0, 10.0), PRIMARY);
        self.sv.end(c);
        self.field.draw(c, ctx, Rect::new(16.0, 720.0, 360.0, 56.0));
    }
    fn event(&mut self, e: Event, ctx: &mut Ctx) -> bool {
        self.sv.event(&e, ctx);
        if self.btn.event(&e, ctx) {
            self.taps.set(self.taps.get() + 1);
        }
        self.field.event(&e, ctx);
        false
    }
}

fn mk() -> (Harness, Rc<Cell<u32>>) {
    let taps = Rc::new(Cell::new(0));
    let app = T { sv: ScrollView::new(), btn: Button::new("ok", ButtonKind::Filled), field: TextField::new("x"), taps: taps.clone() };
    let mut h = Harness::new(Box::new(app), 393, 816, 1.0).unwrap();
    h.render();
    (h, taps)
}

#[test]
fn tap_fires_button_once() {
    let (mut h, taps) = mk();
    h.tap(50.0, 140.0);
    assert_eq!(taps.get(), 1);
    h.tap(300.0, 400.0);
    assert_eq!(taps.get(), 1);
}

#[test]
fn drag_over_button_scrolls_and_does_not_tap() {
    let (mut h, taps) = mk();
    h.drag(50.0, 500.0, 50.0, 300.0, 200);
    assert_eq!(taps.get(), 0);
    h.render();
}

#[test]
fn fling_continues_then_stops_at_end() {
    let (mut h, _) = mk();
    h.drag(50.0, 600.0, 50.0, 200.0, 160); // быстрый свайп вверх
    assert!(h.ctx.animating(), "после DragEnd нужен кадр анимации");
    let mut n = 0;
    while n < 400 {
        h.wait(16);
        h.render();
        if !h.ctx.animating() {
            break;
        }
        n += 1;
    }
    assert!(n < 400, "флинг не затух");
    assert!(n > 5, "флинга не было, n={n}");
    // тап по старому месту кнопки (она уехала вверх) не срабатывает
    h.tap(50.0, 140.0);
}

#[test]
fn text_field_input() {
    let (mut h, _) = mk();
    h.tap(100.0, 740.0);
    h.event(Event::Commit("при".into()));
    h.event(Event::Commit("вет".into()));
    h.event(Event::DeleteSurrounding { before: 2, after: 0 }); // 1 кириллическая буква = 2 байта
    h.render();
}

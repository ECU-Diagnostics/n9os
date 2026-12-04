//! Демо n9-gfx: все виджеты. Запуск: `cargo run --example demo` (Wayland) или
//! `N9_DUMP=shots/demo.png cargo run --example demo` (PNG без Wayland).
use n9_gfx::icons::names as ic;
use n9_gfx::theme::*;
use n9_gfx::widgets::*;
use n9_gfx::{run, App, Canvas, Config, Ctx, Event, Rect, TextStyle};

struct Demo {
    top: TopBar,
    tabs: Tabs,
    sv: ScrollView,
    btn_filled: Button,
    btn_tonal: Button,
    btn_outlined: Button,
    btn_text: Button,
    btn_dialog: Button,
    ib: [IconButton; 3],
    items: Vec<ListItem>,
    switches: Vec<Switch>,
    bright: Slider,
    volume: Slider,
    field: TextField,
    dialog: Dialog,
    taps: u32,
    status: String,
}

impl Demo {
    fn new() -> Demo {
        let items = vec![
            ListItem::new("Wi-Fi").icon(ic::WIFI).subtitle("Home-5G"),
            ListItem::new("Bluetooth").icon(ic::BLUETOOTH).subtitle("Выключен"),
            ListItem::new("Не беспокоить").icon(ic::DO_NOT_DISTURB_ON),
            ListItem::new("Настройки").app_icon("org.kde.plasma.settings").subtitle("Значок темы или буква"),
        ];
        Demo {
            top: TopBar::new("Виджеты n9-gfx", true).action(ic::SEARCH).action(ic::MORE_VERT),
            tabs: Tabs::new(&[(ic::CALL, "Звонки"), (ic::MESSAGE, "Сообщения"), (ic::ALARM, "Будильник"), (ic::SETTINGS, "Настройки")], 3),
            sv: ScrollView::new(),
            btn_filled: Button::new("Позвонить", ButtonKind::Filled).with_icon(ic::CALL),
            btn_tonal: Button::new("Сообщение", ButtonKind::Tonal),
            btn_outlined: Button::new("Отмена", ButtonKind::Outlined),
            btn_text: Button::new("Текст", ButtonKind::Text),
            btn_dialog: Button::new("Показать диалог", ButtonKind::Tonal).with_icon(ic::CHAT),
            ib: [IconButton::new(ic::MIC, IconKind::Standard), IconButton::new(ic::VOLUME_UP, IconKind::Tonal), IconButton::new(ic::SEND, IconKind::Filled)],
            switches: vec![Switch::new(true), Switch::new(false), Switch::new(true), Switch::new(false)],
            items,
            bright: Slider::new(0.62).with_icon(ic::BRIGHTNESS_MEDIUM),
            volume: Slider::new(0.35).with_icon(ic::VOLUME_DOWN),
            field: TextField::new("Введите номер или имя"),
            dialog: Dialog::new("Удалить чат?", "Переписка с абонентом будет удалена без возможности восстановления.", &["Отмена", "Удалить"]),
            taps: 0,
            status: String::new(),
        }
    }
}

impl App for Demo {
    fn draw(&mut self, c: &mut Canvas, ctx: &mut Ctx) {
        let b = c.bounds();
        c.clear(BG);
        // системный статус-бар занимает верх (30 dp) — рисует оболочка; тут отступ
        let (top, rest) = Rect::new(0.0, 30.0, b.w, b.h - 30.0).split_top(TOPBAR_H);
        let (tabs, body) = rest.split_bottom(TABS_H);
        self.top.draw(c, ctx, top);

        let ch = 920.0;
        let mut y = self.sv.begin(c, body, ch);
        let x0 = 16.0;
        let w = b.w - 32.0;
        section_header(c, Rect::new(0.0, y, b.w, 32.0), "Кнопки");
        y += 32.0;
        let mut x = x0;
        for btn in [&mut self.btn_filled, &mut self.btn_tonal] {
            let bw = btn.width(c);
            btn.draw(c, ctx, Rect::new(x, y, bw, 40.0));
            x += bw + 8.0;
        }
        y += 48.0;
        x = x0;
        for btn in [&mut self.btn_outlined, &mut self.btn_text] {
            let bw = btn.width(c);
            btn.draw(c, ctx, Rect::new(x, y, bw, 40.0));
            x += bw + 8.0;
        }
        y += 48.0;
        for (i, ib) in self.ib.iter_mut().enumerate() {
            ib.draw(c, ctx, Rect::new(x0 + i as f32 * 56.0, y, 48.0, 48.0));
        }
        let st = TextStyle::regular(FS_BODY, TEXT2);
        c.text(x0 + 3.0 * 56.0 + 8.0, y + 14.0, &format!("тапов: {}  {}", self.taps, self.status), &st);
        y += 56.0;

        section_header(c, Rect::new(0.0, y, b.w, 32.0), "Список");
        y += 32.0;
        let card_h: f32 = self.items.iter().map(|i| i.height()).sum();
        c.rrect(Rect::new(x0, y, w, card_h), R_XL, SURFACE_CONTAINER);
        for (i, it) in self.items.iter_mut().enumerate() {
            let r = Rect::new(x0, y, w, it.height());
            let slot = it.draw(c, ctx, r);
            if let Some(sw) = self.switches.get_mut(i) {
                sw.draw(c, ctx, slot);
            }
            y += r.h;
        }
        y += 16.0;

        section_header(c, Rect::new(0.0, y, b.w, 32.0), "Ползунки");
        y += 36.0;
        self.bright.draw(c, ctx, Rect::new(x0, y, w, 40.0));
        y += 52.0;
        self.volume.draw(c, ctx, Rect::new(x0, y, w, 40.0));
        y += 56.0;

        section_header(c, Rect::new(0.0, y, b.w, 32.0), "Ввод и диалог");
        y += 36.0;
        self.field.draw(c, ctx, Rect::new(x0, y, w, FIELD_H));
        y += FIELD_H + 12.0;
        let bw = self.btn_dialog.width(c);
        self.btn_dialog.draw(c, ctx, Rect::new(x0, y, bw, 40.0));
        self.sv.end(c);

        // «карточка поверх» с тенью — пример
        c.rect(Rect::new(0.0, tabs.y - 0.5, b.w, 0.5), OUTLINE_VARIANT);
        self.tabs.draw(c, ctx, tabs);
        self.dialog.draw(c, ctx);
    }

    fn event(&mut self, e: Event, ctx: &mut Ctx) -> bool {
        if self.dialog.is_open() {
            match self.dialog.event(&e, ctx) {
                Some(DialogEv::Button(i)) => {
                    self.status = format!("диалог: {i}");
                    self.dialog.close(ctx);
                }
                Some(DialogEv::Dismiss) => self.dialog.close(ctx),
                None => {}
            }
            return false;
        }
        if let Some(TopBarEv::Back) = self.top.event(&e, ctx) {
            ctx.quit();
        }
        self.tabs.event(&e, ctx);
        let slider_busy = self.bright.dragging || self.volume.dragging;
        if !slider_busy {
            self.sv.event(&e, ctx);
        }
        for b in [&mut self.btn_filled, &mut self.btn_tonal, &mut self.btn_outlined, &mut self.btn_text] {
            if b.event(&e, ctx) {
                self.taps += 1;
                ctx.redraw();
            }
        }
        if self.btn_dialog.event(&e, ctx) {
            self.dialog.open(ctx);
        }
        for ib in &mut self.ib {
            if ib.event(&e, ctx) {
                ib.selected = !ib.selected;
            }
        }
        for it in &mut self.items {
            it.event(&e, ctx);
        }
        for s in &mut self.switches {
            s.event(&e, ctx);
        }
        self.bright.event(&e, ctx);
        self.volume.event(&e, ctx);
        self.field.event(&e, ctx);
        false
    }
}

fn main() {
    if let Err(e) = run(Demo::new(), Config::new("n9-gfx-demo", "n9-gfx demo")) {
        eprintln!("demo: {e}");
        std::process::exit(1);
    }
}

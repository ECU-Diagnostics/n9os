//! Редактор и отображение zwp_text_input_v3. Dispatch живёт в app.rs.
use std::sync::atomic::{AtomicU32, Ordering};

use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3;

/// Сколько `commit` ушло в композитор с этого процесса. `done.serial` сверяется с ним.
static COMMIT_COUNT: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Draft,
    Number,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mapped {
    Enter,
    Leave,
    Preedit { text: String, begin: i32, end: i32 },
    Commit(String),
    Delete { before: u32, after: u32 },
    Done(u32),
    Ignore,
}

#[derive(Clone, Debug, Default)]
struct Pending {
    preedit: Option<(String, i32, i32)>,
    commit: Option<String>,
    delete: Option<(u32, u32)>,
}

#[derive(Clone, Debug)]
pub struct Editor {
    text: String,
    cursor: usize,
    anchor: usize,
    preedit: String,
    pre_begin: i32,
    pre_end: i32,
    pending: Pending,
    entered: bool,
}

impl Editor {
    pub fn new() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            anchor: 0,
            preedit: String::new(),
            pre_begin: 0,
            pre_end: 0,
            pending: Pending::default(),
            entered: false,
        }
    }

    pub fn entered(&self) -> bool {
        self.entered
    }

    /// Применить событие. true, если изменился показываемый текст или нужен resync surrounding.
    pub fn on_mapped(&mut self, ev: Mapped) -> bool {
        match ev {
            Mapped::Enter => {
                let changed = !self.preedit.is_empty();
                self.entered = true;
                self.clear_composing();
                changed
            }
            Mapped::Leave => {
                let changed = !self.preedit.is_empty();
                self.entered = false;
                self.clear_composing();
                changed
            }
            Mapped::Preedit { text, begin, end } => {
                self.pending.preedit = Some((text, begin, end));
                false
            }
            Mapped::Commit(s) => {
                self.pending.commit = Some(s);
                false
            }
            Mapped::Delete { before, after } => {
                self.pending.delete = Some((before, after));
                false
            }
            Mapped::Done(serial) => self.apply_done(serial),
            Mapped::Ignore => false,
        }
    }

    pub fn insert(&mut self, s: &str) {
        self.clear_composing();
        self.normalize();
        if !s.is_empty() {
            self.text.insert_str(self.cursor, s);
            self.cursor += s.len();
        }
        self.anchor = self.cursor;
    }

    pub fn backspace(&mut self) {
        self.clear_composing();
        self.normalize();
        if self.cursor == 0 {
            self.anchor = 0;
            return;
        }
        let end = self.cursor;
        let mut start = end - 1;
        while start > 0 && !self.text.is_char_boundary(start) {
            start -= 1;
        }
        self.text.replace_range(start..end, "");
        self.cursor = start;
        self.anchor = start;
    }

    /// Зафиксированный текст, без preedit.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Текст с preedit, вставленным в позицию курсора.
    pub fn display(&self) -> String {
        let c = floor_boundary(&self.text, self.cursor.min(self.text.len()));
        let mut s = String::with_capacity(self.text.len() + self.preedit.len());
        s.push_str(&self.text[..c]);
        s.push_str(&self.preedit);
        s.push_str(&self.text[c..]);
        s
    }

    /// Байтовый индекс курсора в зафиксированном тексте.
    pub fn cursor(&self) -> usize {
        floor_boundary(&self.text, self.cursor.min(self.text.len()))
    }

    /// Индекс каретки в `display()` (внутри preedit, если он есть).
    pub fn caret(&self) -> usize {
        let base = self.cursor();
        if self.preedit.is_empty() || self.pre_begin < 0 {
            return base;
        }
        let off = floor_boundary(&self.preedit, (self.pre_begin as usize).min(self.preedit.len()));
        base + off
    }

    pub fn caret_visible(&self) -> bool {
        self.preedit.is_empty() || self.pre_begin >= 0 || self.pre_end >= 0
    }

    pub fn surrounding(&self) -> (String, i32, i32) {
        let c = self.cursor() as i32;
        let a = floor_boundary(&self.text, self.anchor.min(self.text.len())) as i32;
        (self.text.clone(), c, a)
    }

    fn clear_composing(&mut self) {
        self.preedit.clear();
        self.pre_begin = 0;
        self.pre_end = 0;
        self.pending = Pending::default();
    }

    fn normalize(&mut self) {
        self.cursor = floor_boundary(&self.text, self.cursor.min(self.text.len()));
        self.anchor = floor_boundary(&self.text, self.anchor.min(self.text.len()));
    }

    /// Порядок из спецификации: снять preedit → delete → commit → новый preedit.
    fn apply_done(&mut self, serial: u32) -> bool {
        let old_display = self.display();
        let old_cursor = self.cursor();
        let old_anchor = floor_boundary(&self.text, self.anchor.min(self.text.len()));

        self.preedit.clear();
        self.pre_begin = 0;
        self.pre_end = 0;
        self.normalize();

        let (before, after) = self.pending.delete.take().unwrap_or((0, 0));
        if before > 0 || after > 0 {
            self.delete_around(before, after);
        }

        let commit = self.pending.commit.take().unwrap_or_default();
        if !commit.is_empty() {
            self.normalize();
            self.text.insert_str(self.cursor, &commit);
            self.cursor += commit.len();
        }

        if let Some((text, begin, end)) = self.pending.preedit.take() {
            self.preedit = text;
            self.pre_begin = begin;
            self.pre_end = end;
        }
        self.pending = Pending::default();
        self.anchor = self.cursor;
        self.normalize();

        let resync = serial != COMMIT_COUNT.load(Ordering::Relaxed);
        let changed = self.display() != old_display || self.cursor() != old_cursor || self.anchor != old_anchor;
        changed || resync
    }

    fn delete_around(&mut self, before: u32, after: u32) {
        self.normalize();
        let len = self.text.len();
        let mut start = self.cursor.saturating_sub(before as usize);
        let mut end = self.cursor.saturating_add(after as usize).min(len);
        start = floor_boundary(&self.text, start);
        end = ceil_boundary(&self.text, end);
        if start < end {
            self.text.replace_range(start..end, "");
        }
        self.cursor = start;
        self.anchor = start;
    }
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    if i > s.len() {
        i = s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_boundary(s: &str, mut i: usize) -> usize {
    if i > s.len() {
        i = s.len();
    }
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

pub struct TiOpts {
    pub enable: bool,
    pub phone: bool,
    pub rect: (i32, i32, i32, i32),
    pub surrounding: (String, i32, i32),
    pub cause_other: bool,
}

pub fn map_event(event: &zwp_text_input_v3::Event) -> Mapped {
    match event {
        zwp_text_input_v3::Event::Enter { .. } => Mapped::Enter,
        zwp_text_input_v3::Event::Leave { .. } => Mapped::Leave,
        zwp_text_input_v3::Event::PreeditString { text, cursor_begin, cursor_end } => Mapped::Preedit {
            text: text.clone().unwrap_or_default(),
            begin: *cursor_begin,
            end: *cursor_end,
        },
        zwp_text_input_v3::Event::CommitString { text } => Mapped::Commit(text.clone().unwrap_or_default()),
        zwp_text_input_v3::Event::DeleteSurroundingText { before_length, after_length } => {
            Mapped::Delete { before: *before_length, after: *after_length }
        }
        zwp_text_input_v3::Event::Done { serial } => Mapped::Done(*serial),
        _ => Mapped::Ignore,
    }
}

/// enable/disable + content type + cursor rect + surrounding + cause + commit.
/// phone=true → purpose PHONE, hint 0. иначе purpose NORMAL, hint SPELLCHECK|MULTILINE.
/// cause_other → change_cause OTHER, иначе INPUT_METHOD.
/// enable=false → disable(); commit();
pub fn ti_configure(input: &zwp_text_input_v3::ZwpTextInputV3, opts: &TiOpts) {
    use zwp_text_input_v3::{ChangeCause, ContentHint, ContentPurpose};
    if opts.enable {
        input.enable();
        let (hint, purpose) = if opts.phone {
            (ContentHint::None, ContentPurpose::Phone)
        } else {
            (ContentHint::Spellcheck | ContentHint::Multiline, ContentPurpose::Normal)
        };
        input.set_content_type(hint, purpose);
        let (x, y, w, h) = opts.rect;
        input.set_cursor_rectangle(x, y, w, h);
        let (text, cursor, anchor) = clip_surrounding(&opts.surrounding.0, opts.surrounding.1, opts.surrounding.2);
        input.set_surrounding_text(text, cursor, anchor);
        let cause = if opts.cause_other { ChangeCause::Other } else { ChangeCause::InputMethod };
        input.set_text_change_cause(cause);
    } else {
        input.disable();
    }
    input.commit();
    COMMIT_COUNT.fetch_add(1, Ordering::Relaxed);
}

fn clip_surrounding(text: &str, cursor: i32, anchor: i32) -> (String, i32, i32) {
    let mut end = text.len().min(4000);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = text[..end].to_string();
    let cursor = clamp_idx(&text, cursor);
    let anchor = clamp_idx(&text, anchor);
    (text, cursor, anchor)
}

fn clamp_idx(s: &str, i: i32) -> i32 {
    if i <= 0 {
        return 0;
    }
    floor_boundary(s, (i as usize).min(s.len())) as i32
}

/// Команда клавиатуры без Wayland. `sym` — имя клавиши xkb, `utf8` — уже декодированный текст.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditCmd {
    None,
    Insert(String),
    Backspace,
    Submit,
    Back,
    SelectAll,
    Copy,
    Paste,
    Cut,
}

pub fn edit_cmd(sym: &str, ctrl: bool, utf8: &str) -> EditCmd {
    match sym {
        "Return" | "KP_Enter" => return EditCmd::Submit,
        "Escape" => return EditCmd::Back,
        "BackSpace" => return EditCmd::Backspace,
        _ => {}
    }
    if ctrl {
        return match sym {
            "a" | "A" => EditCmd::SelectAll,
            "c" | "C" => EditCmd::Copy,
            "v" | "V" => EditCmd::Paste,
            "x" | "X" => EditCmd::Cut,
            _ => EditCmd::None,
        };
    }
    if utf8.is_empty() {
        EditCmd::None
    } else {
        EditCmd::Insert(utf8.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_backspace_utf8() {
        let mut e = Editor::new();
        e.insert("Привет");
        assert_eq!(e.text(), "Привет");
        assert_eq!(e.cursor(), "Привет".len());
        e.backspace();
        assert_eq!(e.text(), "Приве");
        assert_eq!(e.cursor(), e.text().len());
        assert!(e.text().is_char_boundary(e.cursor()));
        assert_eq!(e.display(), "Приве");
        let (s, c, a) = e.surrounding();
        assert_eq!(s, "Приве");
        assert_eq!(c, a);
        assert_eq!(c as usize, e.cursor());
    }

    #[test]
    fn preedit_waits_for_done_then_commit_replaces() {
        let mut e = Editor::new();
        e.on_mapped(Mapped::Preedit { text: "пр".into(), begin: 4, end: 4 });
        assert_eq!(e.text(), "");
        assert_eq!(e.display(), "");
        assert!(e.on_mapped(Mapped::Done(0)));
        assert_eq!(e.text(), "");
        assert_eq!(e.display(), "пр");
        e.on_mapped(Mapped::Commit("ок".into()));
        assert_eq!(e.text(), "");
        assert!(e.on_mapped(Mapped::Done(0)));
        assert_eq!(e.text(), "ок");
        assert_eq!(e.display(), "ок");
        assert!(e.preedit.is_empty());
    }

    #[test]
    fn delete_bytes_not_chars() {
        let mut e = Editor::new();
        e.insert("аб");
        assert_eq!(e.cursor(), 4);
        e.on_mapped(Mapped::Delete { before: 2, after: 0 });
        assert_eq!(e.text(), "аб");
        assert!(e.on_mapped(Mapped::Done(0)));
        assert_eq!(e.text(), "а");
        assert!(e.text().is_char_boundary(e.cursor()));
        assert_eq!(e.cursor(), 2);

        let mut e = Editor::new();
        e.insert("аб");
        e.on_mapped(Mapped::Delete { before: 1, after: 0 });
        e.on_mapped(Mapped::Done(0));
        assert_eq!(e.text(), "а");
        assert!(e.text().is_char_boundary(0) && e.text().is_char_boundary(e.text().len()));
    }

    #[test]
    fn spec_sequence_preedit_then_commit() {
        let mut e = Editor::new();
        e.on_mapped(Mapped::Preedit { text: "пр".into(), begin: 0, end: 4 });
        e.on_mapped(Mapped::Done(0));
        assert!(e.display().contains("пр"));
        assert_eq!(e.text(), "");
        e.on_mapped(Mapped::Commit("пр".into()));
        e.on_mapped(Mapped::Preedit { text: String::new(), begin: 0, end: 0 });
        e.on_mapped(Mapped::Done(0));
        assert_eq!(e.text(), "пр");
        assert_eq!(e.display(), "пр");
    }

    #[test]
    fn done_serial_zero_does_not_panic() {
        let mut e = Editor::new();
        let _ = e.on_mapped(Mapped::Done(0));
        assert_eq!(e.text(), "");
        assert_eq!(e.cursor(), 0);
        assert!(e.on_mapped(Mapped::Done(9)));
        assert_eq!(e.text(), "");
    }

    #[test]
    fn edit_cmd_table() {
        let cases = [
            ("Return", false, "", EditCmd::Submit),
            ("Return", true, "\n", EditCmd::Submit),
            ("KP_Enter", false, "", EditCmd::Submit),
            ("KP_Enter", true, "", EditCmd::Submit),
            ("Escape", false, "", EditCmd::Back),
            ("Escape", true, "", EditCmd::Back),
            ("BackSpace", false, "\u{8}", EditCmd::Backspace),
            ("BackSpace", true, "", EditCmd::Backspace),
            ("a", true, "\u{1}", EditCmd::SelectAll),
            ("A", true, "", EditCmd::SelectAll),
            ("c", true, "", EditCmd::Copy),
            ("C", true, "", EditCmd::Copy),
            ("v", true, "", EditCmd::Paste),
            ("V", true, "", EditCmd::Paste),
            ("x", true, "", EditCmd::Cut),
            ("X", true, "", EditCmd::Cut),
            ("b", true, "b", EditCmd::None),
            ("Control_L", true, "", EditCmd::None),
            ("a", false, "a", EditCmd::Insert("a".into())),
            ("", false, "Привет", EditCmd::Insert("Привет".into())),
            ("Shift_L", false, "", EditCmd::None),
            ("Return", false, "Привет", EditCmd::Submit),
        ];
        for (sym, ctrl, utf8, expect) in cases {
            assert_eq!(edit_cmd(sym, ctrl, utf8), expect, "sym={sym} ctrl={ctrl} utf8={utf8:?}");
        }
    }

    #[test]
    fn leave_drops_preedit() {
        let mut e = Editor::new();
        e.on_mapped(Mapped::Preedit { text: "а".into(), begin: 0, end: 0 });
        e.on_mapped(Mapped::Done(0));
        assert!(e.on_mapped(Mapped::Leave));
        assert_eq!(e.display(), "");
        assert!(!e.entered());
        e.on_mapped(Mapped::Enter);
        assert!(e.entered());
    }
}

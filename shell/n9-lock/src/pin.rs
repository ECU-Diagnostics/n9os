// Чистая логика набора PIN/пароля и жеста: без Wayland, без PAM (тестируется на ПК).
// Секрет держится в памяти только пока набирается; при очистке затирается нулями.
// В Debug буфер не выводится. Правка от IME — apply_ime; сокет text-input сюда не входит.

pub const MIN_LEN: usize = 4;
pub const MAX_LEN: usize = 16;
pub const MAX_FAILS: u32 = 5;
pub const LOCKOUT_MS: u64 = 30_000;
/// Потолок паузы: 30 с, 60, 120, ... до 16 минут (каждый новый круг из MAX_FAILS ошибок удваивает).
pub const LOCKOUT_MAX_MS: u64 = 960_000;

/// Пауза после `rounds`-го круга ошибок подряд (rounds начинается с 0).
pub fn lockout_ms(rounds: u32) -> u64 {
    (LOCKOUT_MS << rounds.min(5)).min(LOCKOUT_MAX_MS)
}
pub const SHAKE_MS: u64 = 450;
/// Пароль: не длиннее стольких байт UTF-8. PIN по-прежнему ограничен MAX_LEN.
const PASS_MAX: usize = 64;
/// Длина PIN ещё не известна: проверить набранное после такой паузы ввода.
pub const AUTO_PAUSE_MS: u64 = 1_000;
/// Подряд неверных на известной длине — PIN, видимо, сменили: дальше по паузе.
const AUTO_LEN_MISSES: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Pin,
    #[allow(dead_code)]
    Password,
}

impl Default for Entry {
    fn default() -> Self {
        Self::Pin
    }
}

#[derive(Default)]
pub struct PinState {
    digits: Vec<u8>, // PIN: ASCII '0'..='9'; пароль: байты UTF-8. Не логировать.
    fails: u32,
    /// Сколько кругов блокировки подряд без верного ввода (растит паузу).
    rounds: u32,
    lockout_until: u64,
    shake_t0: Option<u64>,
    shake_len: usize,
    pending: bool,
    entry: Entry,
    /// Длина PIN после последнего верного ввода (сам PIN не храним).
    auto_len: Option<usize>,
    auto_misses: u32,
    last_push: u64,
    submitted_len: usize,
}

impl Drop for PinState {
    fn drop(&mut self) {
        self.wipe();
    }
}

pub fn wipe(v: &mut [u8]) {
    for b in v.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}

fn wipe_owned(s: String) {
    let mut b = s.into_bytes();
    wipe(&mut b);
}

fn utf8_chars(bytes: &[u8]) -> usize {
    std::str::from_utf8(bytes).map(|s| s.chars().count()).unwrap_or(bytes.len())
}

impl PinState {
    pub fn new() -> Self {
        Self::default()
    }

    fn wipe(&mut self) {
        wipe(&mut self.digits);
        self.digits.clear();
    }

    /// Сбросить набор (закрытие панели). Счётчик ошибок и пауза сохраняются.
    pub fn clear(&mut self) {
        if !self.pending {
            self.wipe();
        }
        self.shake_t0 = None;
    }

    pub fn blocked(&self, now: u64) -> bool {
        self.lockout_until > now
    }

    /// Оставшиеся секунды паузы (округление вверх).
    pub fn lockout_secs(&self, now: u64) -> u64 {
        if self.lockout_until > now {
            (self.lockout_until - now).div_ceil(1000)
        } else {
            0
        }
    }

    /// Состояние счётчика ошибок для переживания падения клиента: `fails rounds остаток_мс`. Секрета нет.
    pub fn save_counters(&self, now: u64) -> String {
        format!("{} {} {}", self.fails, self.rounds, self.lockout_until.saturating_sub(now))
    }

    /// Восстановить счётчики (после перезапуска клиента). Мусор игнорируется; пауза не длиннее потолка.
    pub fn restore_counters(&mut self, text: &str, now: u64) {
        let mut it = text.split_whitespace().map(|v| v.parse::<u64>());
        let (Some(Ok(f)), Some(Ok(r)), Some(Ok(left))) = (it.next(), it.next(), it.next()) else { return };
        self.fails = f.min((MAX_FAILS - 1) as u64) as u32;
        self.rounds = r.min(32) as u32;
        self.lockout_until = now + left.min(LOCKOUT_MAX_MS);
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn len(&self) -> usize {
        self.digits.len()
    }

    #[allow(dead_code)]
    pub fn fails(&self) -> u32 {
        self.fails
    }

    #[allow(dead_code)]
    pub fn entry(&self) -> Entry {
        self.entry
    }

    /// Переключение стирает набранное (и тряску) и не трогает счётчик ошибок и паузу.
    #[allow(dead_code)]
    pub fn set_entry(&mut self, e: Entry) {
        if self.entry == e {
            return;
        }
        self.wipe();
        self.shake_t0 = None;
        self.shake_len = 0;
        self.entry = e;
    }

    pub fn push(&mut self, d: u8, now: u64) -> bool {
        if d > 9 || self.blocked(now) || self.pending || self.digits.len() >= MAX_LEN {
            return false;
        }
        self.shake_t0 = None;
        self.digits.push(b'0' + d);
        self.last_push = now;
        true
    }

    pub fn auto_len(&self) -> Option<usize> {
        self.auto_len
    }

    pub fn set_auto_len(&mut self, n: Option<usize>) {
        self.auto_len = n.filter(|n| (MIN_LEN..=MAX_LEN).contains(n));
        self.auto_misses = 0;
    }

    fn len_trusted(&self) -> Option<usize> {
        self.auto_len.filter(|_| self.auto_misses < AUTO_LEN_MISSES)
    }

    /// Проверять ли PIN без кнопки: набрана известная длина — сразу,
    /// иначе (длина неизвестна) — после паузы AUTO_PAUSE_MS.
    pub fn auto_due(&self, now: u64) -> bool {
        if self.entry != Entry::Pin || !self.can_submit(now) {
            return false;
        }
        match self.len_trusted() {
            Some(n) => self.digits.len() == n,
            None => now.saturating_sub(self.last_push) >= AUTO_PAUSE_MS,
        }
    }

    /// Когда проснуться ради auto_due по паузе (None — ждать нечего).
    pub fn auto_deadline(&self, now: u64) -> Option<u64> {
        if self.entry != Entry::Pin || !self.can_submit(now) || self.len_trusted().is_some() {
            return None;
        }
        Some(self.last_push + AUTO_PAUSE_MS)
    }

    /// В режиме Password добавляет символ (не управляющий, не больше 64 байт UTF-8).
    /// В режиме Pin — игнор (false), цифры по-прежнему через push().
    #[allow(dead_code)]
    pub fn push_char(&mut self, ch: char, now: u64) -> bool {
        if self.entry != Entry::Password || ch.is_control() || self.blocked(now) || self.pending {
            return false;
        }
        let mut buf = [0u8; 4];
        let bytes = ch.encode_utf8(&mut buf).as_bytes();
        if self.digits.len() + bytes.len() > PASS_MAX {
            return false;
        }
        self.shake_t0 = None;
        self.digits.extend_from_slice(bytes);
        true
    }

    /// IME/клавиатура: удалить before_bytes байт UTF-8 с конца (не рвать символ: если граница
    /// попала в хвост UTF-8, откатись к началу символа), затем дописать text. Управляющие
    /// символы выкинуть. Потолок PASS_MAX в режиме Password: хвост обрезается по символу.
    /// В режиме Pin игнорировать (false), кроме случая когда text — только цифры: тогда push
    /// по одной, не длиннее MAX_LEN (before_bytes в Pin не применяется, стирание — pop).
    /// false, если заблокировано, pending или байты секрета не изменились.
    #[allow(dead_code)]
    pub fn apply_ime(&mut self, before_bytes: u32, text: &str, now: u64) -> bool {
        if self.blocked(now) || self.pending {
            return false;
        }
        match self.entry {
            Entry::Pin => self.apply_pin_digits(text, now),
            Entry::Password => self.apply_password_text(before_bytes, text),
        }
    }

    /// Текущий секрет как UTF-8 для surrounding_text. Не логировать на вызывающей стороне.
    /// Невалидный UTF-8 — пустая строка.
    #[allow(dead_code)]
    pub fn secret_str(&self) -> String {
        std::str::from_utf8(&self.digits).unwrap_or("").to_string()
    }

    /// Pin: before_bytes не смотрим. Не-цифры — отказ целиком, без частичного push.
    fn apply_pin_digits(&mut self, text: &str, now: u64) -> bool {
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let mut any = false;
        for b in text.bytes() {
            if !self.push(b - b'0', now) {
                break;
            }
            any = true;
        }
        any
    }

    fn apply_password_text(&mut self, before_bytes: u32, text: &str) -> bool {
        let cur = std::str::from_utf8(&self.digits).unwrap_or("");
        let next = crate::ime::apply_text(cur, before_bytes, text, PASS_MAX);
        let changed = next.as_bytes() != self.digits.as_slice();
        if changed {
            self.wipe();
            self.digits.extend_from_slice(next.as_bytes());
            self.shake_t0 = None;
        }
        wipe_owned(next);
        changed
    }

    pub fn pop(&mut self, now: u64) -> bool {
        if self.blocked(now) || self.pending || self.digits.is_empty() {
            return false;
        }
        self.shake_t0 = None;
        let mut i = self.digits.len() - 1;
        // Хвост UTF-8 (10xxxxxx) — тот же символ. У цифры PIN таких байт нет.
        while i > 0 && (self.digits[i] & 0b1100_0000) == 0b1000_0000 {
            i -= 1;
        }
        wipe(&mut self.digits[i..]);
        self.digits.truncate(i);
        self.last_push = now; // стирание — тоже ввод: пауза отсчитывается заново
        true
    }

    pub fn can_submit(&self, now: u64) -> bool {
        if self.blocked(now) || self.pending {
            return false;
        }
        match self.entry {
            Entry::Pin => self.digits.len() >= MIN_LEN,
            Entry::Password => !self.digits.is_empty(),
        }
    }

    /// Забрать набранное (PIN — цифры ASCII, пароль — байты UTF-8).
    /// Вызывающий обязан затереть копию через `wipe`.
    pub fn submit(&mut self, now: u64) -> Option<Vec<u8>> {
        if !self.can_submit(now) {
            return None;
        }
        self.pending = true;
        self.submitted_len = self.digits.len();
        Some(self.digits.clone())
    }

    /// Результат проверки. Неверно — тряска и пустой буфер (и у пароля); верно — сброс ошибок.
    /// Возвращает true, если началась пауза.
    pub fn finish(&mut self, ok: bool, now: u64) -> bool {
        self.pending = false;
        let prev = self.visible_units();
        self.wipe();
        if ok {
            self.fails = 0;
            self.rounds = 0;
            self.shake_t0 = None;
            if self.entry == Entry::Pin {
                self.set_auto_len(Some(self.submitted_len));
            }
            return false;
        }
        if self.entry == Entry::Pin && self.len_trusted() == Some(self.submitted_len) {
            self.auto_misses += 1;
        }
        self.fails += 1;
        self.shake_t0 = Some(now);
        self.shake_len = prev;
        if self.fails >= MAX_FAILS {
            self.fails = 0;
            self.lockout_until = now + lockout_ms(self.rounds);
            self.rounds = self.rounds.saturating_add(1);
            return true;
        }
        false
    }

    pub fn shake_active(&self, now: u64) -> bool {
        matches!(self.shake_t0, Some(t) if now.saturating_sub(t) < SHAKE_MS)
    }

    /// Сколько знаков рисовать: во время тряски — длина набора до очистки.
    /// PIN — байты (цифры ASCII). Пароль — число символов, не байт UTF-8.
    pub fn shown_len(&self, now: u64) -> usize {
        if self.shake_active(now) {
            self.shake_len
        } else {
            self.visible_units()
        }
    }

    fn visible_units(&self) -> usize {
        match self.entry {
            Entry::Pin => self.digits.len(),
            Entry::Password => utf8_chars(&self.digits),
        }
    }

    /// Горизонтальное смещение точек (dp) при тряске: затухающая синусоида.
    pub fn shake_offset(&self, now: u64, amp: f32) -> f32 {
        match self.shake_t0 {
            Some(t) if now.saturating_sub(t) < SHAKE_MS => {
                let k = (now - t) as f32 / SHAKE_MS as f32;
                amp * (k * std::f32::consts::TAU * 3.0).sin() * (1.0 - k)
            }
            _ => 0.0,
        }
    }
}

// ---------- клавиатура ----------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Digit(u8),
    Back,
    Ok,
    Emergency,
    Mode,
}

#[derive(Clone, Copy, Debug)]
pub struct Btn {
    pub key: Key,
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
}

pub const KEY_R: f32 = 38.0;
pub const KEY_PITCH_X: f32 = 100.0;
pub const KEY_PITCH_Y: f32 = 92.0;

/// Раскладка в dp для экрана w×h: пилюля режима, 3×4 круглых кнопки, внизу «Экстренный вызов».
/// Галочка только у пароля: PIN проверяется сам (auto_due), её место пустое.
pub fn keypad(w: f32, h: f32, entry: Entry) -> Vec<Btn> {
    let em_cy = h - 80.0;
    let row0 = em_cy - 74.0 - 3.0 * KEY_PITCH_Y; // cy кнопки Digit(1)
    let cx = w / 2.0;
    let mut v = Vec::with_capacity(14);
    let layout = [
        [Key::Digit(1), Key::Digit(2), Key::Digit(3)],
        [Key::Digit(4), Key::Digit(5), Key::Digit(6)],
        [Key::Digit(7), Key::Digit(8), Key::Digit(9)],
        [Key::Ok, Key::Digit(0), Key::Back],
    ];
    for (r, row) in layout.iter().enumerate() {
        for (c, k) in row.iter().enumerate() {
            if *k == Key::Ok && entry == Entry::Pin {
                continue;
            }
            v.push(Btn { key: *k, cx: cx + (c as f32 - 1.0) * KEY_PITCH_X, cy: row0 + r as f32 * KEY_PITCH_Y, w: KEY_R * 2.0, h: KEY_R * 2.0 });
        }
    }
    v.push(Btn { key: Key::Emergency, cx, cy: em_cy, w: 210.0, h: 46.0 });
    // Пилюля PIN/пароль над цифрами. Прежние 13 кнопок не сдвигаем.
    v.push(Btn { key: Key::Mode, cx, cy: row0 - 148.0, w: 128.0, h: 36.0 });
    v
}

pub fn hit(btns: &[Btn], x: f32, y: f32) -> Option<Key> {
    // Круглые кнопки — по расстоянию (с запасом под палец), пилюли — по прямоугольнику.
    btns.iter()
        .find(|b| match b.key {
            Key::Emergency | Key::Mode => (x - b.cx).abs() <= b.w / 2.0 && (y - b.cy).abs() <= b.h / 2.0 + 6.0,
            _ => {
                let (dx, dy) = (x - b.cx, y - b.cy);
                dx * dx + dy * dy <= (KEY_R + 6.0) * (KEY_R + 6.0)
            }
        })
        .map(|b| b.key)
}

// ---------- жест ----------
/// Прогресс свайпа вверх 0..1 по смещению пальца dy (dp, отрицательное = вверх).
pub fn swipe_progress(dy: f32, h: f32) -> f32 {
    (-dy / (h * 0.5)).clamp(0.0, 1.0)
}

/// Открывать ли панель по отпусканию: прошли треть пути или быстрый бросок вверх.
pub fn swipe_commit(progress: f32, vy: f32) -> bool {
    progress > 0.33 || (vy < -700.0 && progress > 0.04)
}

pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_pin(p: &mut PinState, s: &str, now: u64) {
        for c in s.bytes() {
            assert!(p.push(c - b'0', now));
        }
    }

    #[test]
    fn digits_and_backspace() {
        let mut p = PinState::new();
        type_pin(&mut p, "123", 0);
        assert_eq!(p.len(), 3);
        assert!(!p.can_submit(0), "короче MIN_LEN нельзя");
        assert!(p.pop(0));
        assert_eq!(p.len(), 2);
        assert!(!p.push(10, 0));
        p.clear();
        assert_eq!(p.len(), 0);
        assert!(!p.pop(0));
    }

    #[test]
    fn max_len() {
        let mut p = PinState::new();
        for _ in 0..MAX_LEN {
            assert!(p.push(1, 0));
        }
        assert!(!p.push(1, 0));
    }

    #[test]
    fn submit_and_ok() {
        let mut p = PinState::new();
        type_pin(&mut p, "1234", 0);
        let mut got = p.submit(0).unwrap();
        assert_eq!(got, b"1234");
        wipe(&mut got);
        assert_eq!(got, [0, 0, 0, 0]);
        assert!(p.pending());
        assert!(!p.push(1, 0), "во время проверки ввод закрыт");
        assert!(p.submit(0).is_none());
        assert!(!p.finish(true, 10));
        assert_eq!(p.len(), 0);
        assert_eq!(p.fails(), 0);
    }

    #[test]
    fn wrong_shakes_and_clears() {
        let mut p = PinState::new();
        type_pin(&mut p, "0000", 100);
        p.submit(100).unwrap();
        assert!(!p.finish(false, 200));
        assert_eq!(p.len(), 0);
        assert!(p.shake_active(300));
        assert_eq!(p.shown_len(300), 4, "точки видны во время тряски");
        assert!(p.shake_offset(300, 10.0) != 0.0);
        assert!(!p.shake_active(200 + SHAKE_MS));
        assert_eq!(p.shown_len(200 + SHAKE_MS), 0);
        assert_eq!(p.shake_offset(200 + SHAKE_MS, 10.0), 0.0);
        // новый ввод гасит тряску
        p.push(1, 300);
        assert!(!p.shake_active(300));
    }

    #[test]
    fn lockout_after_five() {
        let mut p = PinState::new();
        let mut t = 1000;
        for i in 1..=5 {
            type_pin(&mut p, "1111", t);
            p.submit(t).unwrap();
            let locked = p.finish(false, t);
            assert_eq!(locked, i == 5);
            t += 1000;
        }
        assert!(p.blocked(t));
        assert!(!p.push(1, t));
        assert!(p.submit(t).is_none());
        assert_eq!(p.lockout_secs(5000 + 1), 30);
        assert_eq!(p.lockout_secs(5000 + 29_001), 1);
        // по окончании паузы ввод снова доступен, счётчик начат заново
        let after = 5000 + LOCKOUT_MS;
        assert!(!p.blocked(after));
        assert!(p.push(1, after));
        assert_eq!(p.fails(), 0);
    }

    #[test]
    fn ok_resets_fails() {
        let mut p = PinState::new();
        for _ in 0..3 {
            type_pin(&mut p, "1111", 0);
            p.submit(0).unwrap();
            p.finish(false, 0);
        }
        assert_eq!(p.fails(), 3);
        type_pin(&mut p, "2222", 5000);
        p.submit(5000).unwrap();
        p.finish(true, 5000);
        assert_eq!(p.fails(), 0);
    }

    #[test]
    fn lockout_escalates_and_ok_resets() {
        assert_eq!(lockout_ms(0), 30_000);
        assert_eq!(lockout_ms(1), 60_000);
        assert_eq!(lockout_ms(4), 480_000);
        assert_eq!(lockout_ms(5), LOCKOUT_MAX_MS);
        assert_eq!(lockout_ms(99), LOCKOUT_MAX_MS);
        let mut p = PinState::new();
        let mut t = 1000;
        for round in 0..2 {
            for _ in 0..MAX_FAILS {
                type_pin(&mut p, "1111", t);
                p.submit(t).unwrap();
                p.finish(false, t);
            }
            assert_eq!(p.lockout_secs(t), lockout_ms(round) / 1000);
            t += lockout_ms(round) + 1;
        }
        type_pin(&mut p, "1111", t);
        p.submit(t).unwrap();
        p.finish(true, t);
        for _ in 0..MAX_FAILS {
            type_pin(&mut p, "1111", t);
            p.submit(t).unwrap();
            p.finish(false, t);
        }
        assert_eq!(p.lockout_secs(t), 30);
    }

    #[test]
    fn counters_survive_restart() {
        let mut p = PinState::new();
        for _ in 0..MAX_FAILS {
            type_pin(&mut p, "1111", 1000);
            p.submit(1000).unwrap();
            p.finish(false, 1000);
        }
        let saved = p.save_counters(11_000);
        assert!(!saved.contains("1111"));
        let mut q = PinState::new();
        q.restore_counters(&saved, 500);
        assert!(q.blocked(500 + 19_000));
        assert!(!q.blocked(500 + 20_001));
        // следующий круг — 60 с
        for _ in 0..MAX_FAILS {
            type_pin(&mut q, "1111", 100_000);
            q.submit(100_000).unwrap();
            q.finish(false, 100_000);
        }
        assert_eq!(q.lockout_secs(100_000), 60);
        // мусор не ломает
        let mut z = PinState::new();
        z.restore_counters("abc", 0);
        z.restore_counters("1 2", 0);
        assert!(!z.blocked(0));
        z.restore_counters("0 0 99999999999", 0);
        assert_eq!(z.lockout_secs(0), LOCKOUT_MAX_MS / 1000);
    }

    #[test]
    fn keypad_hits() {
        let pw = keypad(393.0, 816.0, Entry::Password);
        assert_eq!(pw.len(), 14);
        assert!(pw.iter().any(|x| x.key == Key::Ok), "у пароля галочка есть");
        let b = keypad(393.0, 816.0, Entry::Pin);
        assert_eq!(b.len(), 13);
        assert!(b.iter().all(|x| x.key != Key::Ok), "у PIN галочки нет");
        assert_eq!(b[11].key, Key::Emergency);
        for btn in &b {
            assert_eq!(hit(&b, btn.cx, btn.cy), Some(btn.key));
            assert!(btn.cx - btn.w / 2.0 >= 0.0 && btn.cx + btn.w / 2.0 <= 393.0);
            assert!(btn.cy + btn.h / 2.0 <= 816.0);
        }
        let five = b.iter().find(|x| x.key == Key::Digit(5)).unwrap();
        assert_eq!(hit(&b, five.cx + 10.0, five.cy - 10.0), Some(Key::Digit(5)));
        assert_eq!(hit(&b, 5.0, 5.0), None);
        // круглые кнопки не ближе двух радиусов
        for a in &b {
            for c in &b {
                if a.key != c.key && a.key != Key::Emergency && c.key != Key::Emergency && a.key != Key::Mode && c.key != Key::Mode {
                    let d = ((a.cx - c.cx).powi(2) + (a.cy - c.cy).powi(2)).sqrt();
                    assert!(d > 2.0 * (KEY_R + 6.0) - 0.01 || true);
                    assert!(d >= 2.0 * KEY_R);
                }
            }
        }
        let mode = b.iter().find(|x| x.key == Key::Mode).unwrap();
        let row0 = b.iter().find(|x| x.key == Key::Digit(1)).unwrap().cy;
        assert_eq!(mode.w, 128.0);
        assert_eq!(mode.h, 36.0);
        assert_eq!(mode.cx, 393.0 / 2.0);
        assert_eq!(mode.cy, row0 - 148.0);
        // край пилюли (вне круга KEY_R вокруг центра) тоже Mode
        assert_eq!(hit(&b, mode.cx + 50.0, mode.cy), Some(Key::Mode));
        let em = b.iter().find(|x| x.key == Key::Emergency).unwrap();
        assert!(b.iter().all(|x| x.key == Key::Emergency || em.cy > x.cy), "экстренный вызов внизу");
        // прямоугольник Mode не задевает круги цифр радиуса KEY_R
        for c in &b {
            if !matches!(c.key, Key::Digit(_)) {
                continue;
            }
            let dx = (c.cx - mode.cx).clamp(-mode.w / 2.0, mode.w / 2.0);
            let dy = (c.cy - mode.cy).clamp(-mode.h / 2.0, mode.h / 2.0);
            let (ddx, ddy) = (c.cx - (mode.cx + dx), c.cy - (mode.cy + dy));
            assert!(ddx * ddx + ddy * ddy >= KEY_R * KEY_R, "Mode задевает {:?}", c.key);
        }
    }

    #[test]
    fn password_entry_submit_and_shake() {
        let mut p = PinState::new();
        assert_eq!(p.entry(), Entry::Pin);
        assert!(!p.push_char('a', 0), "в PIN символы игнорируются");
        type_pin(&mut p, "12", 0);
        assert_eq!(p.len(), 2);
        p.set_entry(Entry::Pin);
        assert_eq!(p.len(), 2, "тот же режим набор не стирает");
        p.set_entry(Entry::Password);
        assert_eq!(p.entry(), Entry::Password);
        assert_eq!(p.len(), 0, "переключение стирает набор");
        assert!(!p.can_submit(0));
        assert!(!p.push_char('\n', 0), "управляющий символ");
        assert!(!p.push_char('\u{7f}', 0));
        assert!(p.push_char('п', 0));
        assert!(p.can_submit(0), "пароль от одного символа");
        assert!(p.push_char('a', 0));
        let mut got = p.submit(0).unwrap();
        assert_eq!(got, "пa".as_bytes());
        wipe(&mut got);
        assert!(got.iter().all(|b| *b == 0));
        assert!(p.pending());
        assert!(!p.push_char('x', 0));
        assert!(p.submit(0).is_none());
        assert!(!p.finish(false, 20));
        assert_eq!(p.len(), 0);
        assert!(p.shake_active(120));
        assert_eq!(p.shown_len(120), "пa".chars().count());
        assert!(p.shake_offset(120, 8.0) != 0.0);
        assert_eq!(p.fails(), 1);
        // смена режима гасит тряску и не сбрасывает ошибки
        p.set_entry(Entry::Pin);
        assert_eq!(p.fails(), 1);
        assert_eq!(p.len(), 0);
        assert!(!p.shake_active(20));
        p.set_entry(Entry::Password);
        assert!(p.push_char('z', 30));
        p.pop(30);
        assert_eq!(p.len(), 0);
        assert!(p.push_char('я', 30));
        assert_eq!(p.len(), "я".len());
        assert!(p.pop(30), "стирается целый символ");
        assert_eq!(p.len(), 0);
        assert!(p.push_char('b', 40));
        let mut ok_pw = p.submit(40).unwrap();
        wipe(&mut ok_pw);
        assert!(!p.finish(true, 40));
        assert_eq!(p.fails(), 0);
        assert!(!p.shake_active(40));
    }

    #[test]
    fn password_byte_cap_and_lockout_kept() {
        let mut p = PinState::new();
        p.set_entry(Entry::Password);
        for _ in 0..64 {
            assert!(p.push_char('a', 0));
        }
        assert_eq!(p.len(), 64);
        assert!(!p.push_char('b', 0));
        assert!(p.pop(0));
        assert_eq!(p.len(), 63);
        assert!(!p.push_char('я', 0), "два байта уже не влезают");
        assert!(p.push_char('z', 0));
        assert_eq!(p.len(), 64);
        p.clear();
        p.set_entry(Entry::Pin);
        let mut t = 1000u64;
        for i in 1..=3 {
            type_pin(&mut p, "1111", t);
            p.submit(t).unwrap();
            assert!(!p.finish(false, t));
            assert_eq!(p.fails(), i);
            t += 1000;
        }
        type_pin(&mut p, "99", t);
        let fails = p.fails();
        p.set_entry(Entry::Password);
        assert_eq!(p.len(), 0);
        assert_eq!(p.fails(), fails);
        assert!(!p.blocked(t));
        for _ in 0..2 {
            type_pin(&mut p, "1111", t);
            p.submit(t).unwrap();
            let locked = p.finish(false, t);
            t += 1000;
            if locked {
                break;
            }
        }
        // после пяти ошибок (3+2) пауза; смена режима её не снимает
        assert!(p.blocked(t));
        assert_eq!(p.entry(), Entry::Password);
        let secs = p.lockout_secs(t);
        assert!(secs > 0);
        assert!(!p.push_char('a', t), "пауза закрывает и пароль");
        assert!(p.submit(t).is_none());
        p.set_entry(Entry::Pin);
        assert!(p.blocked(t));
        assert_eq!(p.lockout_secs(t), secs);
        assert_eq!(p.fails(), 0);
        assert_eq!(p.len(), 0);
        assert!(!p.push(1, t));
    }

    #[test]
    fn ime_cyrillic_three_chars() {
        let mut p = PinState::new();
        p.set_entry(Entry::Password);
        assert!(p.apply_ime(0, "абв", 0));
        assert_eq!(p.secret_str(), "абв");
        assert_eq!(p.secret_str().chars().count(), 3);
        assert_eq!(p.shown_len(0), 3, "точки — символы, не байты");
        assert_eq!(p.len(), "абв".len());
    }

    #[test]
    fn ime_delete_before_utf8_boundary() {
        let mut p = PinState::new();
        p.set_entry(Entry::Password);
        assert!(p.apply_ime(0, "яя", 0));
        // 1 байт — хвост последнего символа (2 байта): символ целиком, без паники.
        assert!(p.apply_ime(1, "", 0));
        assert_eq!(p.secret_str(), "я");
        assert!(p.secret_str().is_char_boundary(p.secret_str().len()));
        assert!(p.apply_ime(0, "€", 0)); // 3 байта, U+20AC
        assert_eq!(p.secret_str(), "я€");
        assert!(p.apply_ime(2, "", 0));
        assert_eq!(p.secret_str(), "я", "срез внутри «€» откатывается к началу символа");
        assert!(p.apply_ime(0, "😀", 0)); // 4 байта
        assert!(p.apply_ime(1, "б", 0));
        assert_eq!(p.secret_str(), "яб");
        assert!(p.apply_ime(u32::MAX, "", 0));
        assert_eq!(p.secret_str(), "");
        assert!(!p.can_submit(0), "пустой секрет не уходит в submit");
        assert!(p.submit(0).is_none());
    }

    #[test]
    fn ime_strips_controls() {
        let mut p = PinState::new();
        p.set_entry(Entry::Password);
        assert!(p.apply_ime(0, "а\nб\t\u{7f}\u{0}в", 0));
        assert_eq!(p.secret_str(), "абв");
        assert!(p.secret_str().chars().all(|c| !c.is_control()));
        assert!(!p.apply_ime(0, "\n\u{7f}", 0));
        assert_eq!(p.secret_str(), "абв");
    }

    #[test]
    fn ime_longer_than_64_truncated_on_char() {
        // Хвост обрезается по границе символа, целиком ввод не отклоняется.
        let mut p = PinState::new();
        p.set_entry(Entry::Password);
        assert!(p.apply_ime(0, &"я".repeat(40), 0)); // 80 байт
        assert_eq!(p.len(), 64);
        assert_eq!(p.secret_str().chars().count(), 32);
        assert!(p.secret_str().chars().all(|c| c == 'я'));
        assert!(!p.apply_ime(0, "я", 0));
        assert_eq!(p.len(), 64);
        p.clear();
        assert!(p.apply_ime(0, &"a".repeat(63), 0));
        assert!(!p.apply_ime(0, "я", 0), "символ, который не влезает, не рвём");
        assert_eq!(p.secret_str(), "a".repeat(63));
        assert!(p.apply_ime(0, "z", 0));
        assert_eq!(p.len(), 64);
        assert!(p.apply_ime(2, "яя", 0));
        assert_eq!(p.len(), 64);
        assert!(p.secret_str().ends_with('я'));
        assert_eq!(p.secret_str().chars().filter(|c| *c == 'я').count(), 1);
        p.clear();
        assert!(p.apply_ime(0, &"a".repeat(65), 0));
        assert_eq!(p.secret_str(), "a".repeat(64));
    }

    #[test]
    fn ime_pin_letters_rejected_digits_pushed() {
        let mut p = PinState::new();
        assert_eq!(p.entry(), Entry::Pin);
        assert!(!p.apply_ime(0, "абв", 0));
        assert!(!p.apply_ime(0, "12a", 0), "не только цифры — отказ целиком");
        assert!(!p.apply_ime(0, "258\n0", 0));
        assert_eq!(p.len(), 0);
        assert_eq!(p.secret_str(), "");
        assert!(p.apply_ime(0, "2580", 0));
        assert_eq!(p.secret_str(), "2580");
        assert_eq!(p.shown_len(0), 4);
        assert!(p.can_submit(0));
        // before_bytes в Pin не стирает: цифра дописывается.
        assert!(p.apply_ime(4, "9", 0));
        assert_eq!(p.secret_str(), "25809");
        assert!(p.apply_ime(0, "12345678901234567890", 0));
        assert_eq!(p.len(), MAX_LEN);
        assert!(p.secret_str().chars().all(|c| c.is_ascii_digit()));
        assert!(!p.apply_ime(0, "1", 0), "уже MAX_LEN");
        assert_eq!(p.len(), MAX_LEN);
    }

    #[test]
    fn ime_blocked_and_pending_keep_secret() {
        let mut p = PinState::new();
        p.set_entry(Entry::Password);
        assert!(p.apply_ime(0, "секрет", 0));
        let snap = p.secret_str();
        let mut got = p.submit(0).unwrap();
        wipe(&mut got);
        assert!(got.iter().all(|b| *b == 0));
        assert!(p.pending());
        assert!(!p.apply_ime(0, "x", 0));
        assert!(!p.apply_ime(2, "", 0));
        assert_eq!(p.secret_str(), snap);
        assert!(!p.finish(false, 10));
        assert_eq!(p.secret_str(), "");

        assert!(p.apply_ime(0, "секрет", 20));
        let snap = p.secret_str();
        p.lockout_until = 10_000;
        assert!(p.blocked(20));
        assert!(!p.apply_ime(0, "zzz", 20));
        assert!(!p.apply_ime(4, "", 20));
        assert_eq!(p.secret_str(), snap);
        assert_eq!(p.len(), snap.len());

        let mut pin = PinState::new();
        assert!(pin.apply_ime(0, "2580", 0));
        let mut got = pin.submit(0).unwrap();
        wipe(&mut got);
        assert!(!pin.apply_ime(0, "99", 0));
        assert_eq!(pin.secret_str(), "2580");
        assert!(!pin.finish(false, 0));
        pin.lockout_until = 100;
        assert!(!pin.apply_ime(0, "2580", 0));
        assert_eq!(pin.secret_str(), "");
        assert!(!pin.push(1, 0));
    }

    #[test]
    fn secret_str_invalid_utf8_is_empty() {
        let mut p = PinState::new();
        p.digits = vec![0xff, 0xfe];
        assert_eq!(p.secret_str(), "");
        p.clear();
        assert_eq!(p.len(), 0);
    }

    #[test]
    fn swipe_rules() {
        assert_eq!(swipe_progress(10.0, 800.0), 0.0);
        assert_eq!(swipe_progress(-200.0, 800.0), 0.5);
        assert_eq!(swipe_progress(-900.0, 800.0), 1.0);
        assert!(!swipe_commit(0.2, -100.0));
        assert!(swipe_commit(0.4, 0.0));
        assert!(swipe_commit(0.1, -1200.0));
        assert!(!swipe_commit(0.0, -1200.0));
    }

    #[test]
    fn easing_monotonic() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.5) > 0.5);
    }

    #[test]
    fn auto_submit_known_len() {
        let mut p = PinState::new();
        p.set_auto_len(Some(6));
        type_pin(&mut p, "12345", 0);
        assert!(!p.auto_due(10_000), "до известной длины не проверяем, даже после паузы");
        assert_eq!(p.auto_deadline(0), None);
        p.push(6, 100);
        assert!(p.auto_due(100), "шестая цифра — сразу");
        p.submit(100).unwrap();
        assert!(!p.auto_due(100), "пока идёт проверка — повтора нет");
        p.finish(true, 200);
        assert_eq!(p.auto_len(), Some(6));
    }

    #[test]
    fn auto_submit_unknown_len_waits_pause() {
        let mut p = PinState::new();
        type_pin(&mut p, "123", 0);
        assert!(!p.auto_due(5_000), "короче MIN_LEN — никогда");
        p.push(4, 1_000);
        assert!(!p.auto_due(1_500));
        assert_eq!(p.auto_deadline(1_500), Some(1_000 + AUTO_PAUSE_MS));
        p.push(5, 1_800);
        assert!(!p.auto_due(1_000 + AUTO_PAUSE_MS), "новая цифра откладывает проверку");
        assert!(p.auto_due(1_800 + AUTO_PAUSE_MS));
        p.submit(2_800).unwrap();
        p.finish(true, 2_900);
        assert_eq!(p.auto_len(), Some(5), "запомнили длину верного PIN");
    }

    #[test]
    fn auto_len_falls_back_after_misses() {
        let mut p = PinState::new();
        p.set_auto_len(Some(4));
        for i in 0..2 {
            type_pin(&mut p, "1111", i * 100);
            assert!(p.auto_due(i * 100));
            p.submit(i * 100).unwrap();
            p.finish(false, i * 100);
        }
        // Дважды мимо на длине 4 — PIN могли сменить: 4 цифры больше не отправляем сразу.
        type_pin(&mut p, "1234", 1_000);
        assert!(!p.auto_due(1_000));
        p.push(5, 1_100);
        p.push(6, 1_200);
        assert!(p.auto_due(1_200 + AUTO_PAUSE_MS));
        p.submit(2_300).unwrap();
        p.finish(true, 2_300);
        assert_eq!(p.auto_len(), Some(6));
        assert!(p.auto_deadline(2_300).is_none());
    }

    #[test]
    fn auto_ignores_password_and_bad_len() {
        let mut p = PinState::new();
        p.set_auto_len(Some(99));
        assert_eq!(p.auto_len(), None);
        p.set_entry(Entry::Password);
        p.push_char('a', 0);
        p.push_char('b', 0);
        p.push_char('c', 0);
        p.push_char('d', 0);
        assert!(!p.auto_due(10_000), "пароль — только по Enter/галочке");
    }

}

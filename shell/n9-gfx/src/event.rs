//! Единые события приложения. Координаты — логические (dp).

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    // --- указатель/касание (сырые) ---
    Down { x: f32, y: f32 },
    Move { x: f32, y: f32 },
    Up { x: f32, y: f32 },
    /// Касание отменено (композитор забрал жест и т.п.).
    Cancel,
    // --- распознанные жесты ---
    /// Короткое касание без сдвига (приходит после Up).
    Tap { x: f32, y: f32 },
    /// Удержание без сдвига дольше LONG_PRESS_MS.
    LongPress { x: f32, y: f32 },
    /// Палец ушёл за порог — началась прокрутка/перетаскивание. Нажатые кнопки должны сняться.
    DragStart { x: f32, y: f32 },
    /// Смещение с прошлого события (dp); при первом событии — от точки Down.
    Drag { x: f32, y: f32, dx: f32, dy: f32 },
    /// Палец отпущен после Drag; скорость в dp/с (для флинга).
    DragEnd { vx: f32, vy: f32 },
    /// Колесо/тачпад: прокрутка в dp (положительное — вниз).
    Wheel { x: f32, y: f32, dx: f32, dy: f32 },
    // --- время и внешний мир ---
    /// Кадр анимации (приходит, пока приложение просит ctx.animate()); dt в мс.
    Tick { dt: u64 },
    Timer(u32),
    /// Готов внешний fd, зарегистрированный через ctx.watch_fd.
    Fd(u32),
    /// Кто-то вызвал Waker::wake() (поток D-Bus положил данные в канал).
    Wake,
    Resize { w: f32, h: f32, scale: f32 },
    // --- текст ---
    Commit(String),
    Preedit(String),
    DeleteSurrounding { before: u32, after: u32 },
    Key { sym: u32, pressed: bool, text: Option<String> },
    /// Фокус окна (true — получено).
    Focus(bool),
}

/// Часто нужные keysym.
pub mod keys {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const DELETE: u32 = 0xffff;
}

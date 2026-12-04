//! `N9_SOAK=<циклов>`: стенд утечек памяти и простоя (C4). Сам открывает и закрывает шторку, листает страницы стола,
//! недавние, OSD и всплывашку через те же методы `Shell`, что и касания. Один цикл = `STEPS` шагов по `STEP_MS`.
//! После последнего цикла ничего не делает: процесс остаётся в простое, его меряют снаружи (/proc).
//! В обычной работе переменной нет и модуль не участвует.
use crate::ui::{Notif, Shell, D_SHADE, D_BAR};
use std::time::{Duration, Instant};

const STEP_MS: u64 = 420;
const STEPS: u32 = 10;

pub struct Soak {
    left: u32,
    cycle: u32,
    step: u32,
    next: Instant,
}

impl Soak {
    pub fn from_env() -> Option<Soak> {
        let n: u32 = std::env::var("N9_SOAK").ok()?.parse().ok()?;
        (n > 0).then(|| Soak { left: n, cycle: 0, step: 0, next: Instant::now() + Duration::from_millis(1500) })
    }

    /// Когда разбудить цикл. `None` — сценарий закончен.
    pub fn deadline(&self) -> Option<Instant> {
        (self.left > 0).then_some(self.next)
    }

    pub fn tick(&mut self, sh: &mut Shell, now: Instant) {
        if self.left == 0 || now < self.next {
            return;
        }
        self.next = now + Duration::from_millis(STEP_MS);
        match self.step {
            0 => {
                // свежие тексты уведомлений каждый цикл: глифы новых строк, рост списков
                sh.notifs = (0..6)
                    .map(|i| Notif {
                        id: self.cycle * 10 + i,
                        app: format!("Приложение {}", (self.cycle + i) % 7),
                        icon: String::new(),
                        summary: format!("Сообщение №{} от {}", self.cycle, i),
                        body: format!("Текст {} — {}", self.cycle * 31 + i, "проверка утечек памяти"),
                        ts_ms: self.cycle as i64 * 1000,
                    })
                    .collect();
                sh.dirty |= D_SHADE | D_BAR;
                sh.open_shade();
            }
            1 => sh.close_shade(),
            2 => sh.go_page(1),
            3 => sh.go_page(0),
            4 => sh.open_recents(),
            5 => sh.close_recents(),
            6 => sh.show_osd("volume", (self.cycle % 10) as f32 / 10.0),
            7 => {
                let n = sh.notifs.first().cloned();
                if let Some(n) = n {
                    sh.show_popup(n, now);
                }
            }
            8 => sh.hide_popup(),
            _ => {}
        }
        self.step += 1;
        if self.step >= STEPS {
            self.step = 0;
            self.cycle += 1;
            self.left -= 1;
            if self.cycle % 50 == 0 || self.left == 0 {
                eprintln!("soak: цикл {} (осталось {})", self.cycle, self.left);
            }
        }
    }
}

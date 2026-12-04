// Выбор пути вывода кадра: GPU (EGL через n9_gfx::present::GpuWin) с гарантированным откатом на wl_shm.
//
// ГЛАВНЫЙ ИНВАРИАНТ: экран блокировки обязан быть нарисован. Если GPU-путь не поднялся, упал на любом кадре или
// «молчит» (композитор не прислал `locked`, хотя кадр якобы показан), этот же вызов `present` рисует кадр через shm
// и дальше GPU больше не пробуется. Пустого залоченного экрана быть не должно.

/// Через что показан кадр.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Via {
    Gpu,
    Shm,
}

/// Сколько ждём события `locked` после первого GPU-кадра, прежде чем считать GPU-путь неработающим.
pub const GPU_LOCK_WATCHDOG_MS: u64 = 2500;

pub struct Presenter<G> {
    pub gpu: Option<G>,
    /// Время первого успешного GPU-кадра (для сторожа).
    gpu_since: Option<u64>,
}

impl<G> Presenter<G> {
    pub fn new(gpu: Option<G>) -> Self {
        Presenter { gpu, gpu_since: None }
    }

    #[allow(dead_code)]
    pub fn is_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// Отказаться от GPU (дальше только shm). Освобождает EGL-поверхность и контекст.
    pub fn drop_gpu(&mut self, why: &str) {
        if self.gpu.take().is_some() {
            eprintln!("n9-lock: GPU отключён ({why}); рисуем через wl_shm");
        }
        self.gpu_since = None;
    }

    /// Сторож: GPU-кадр показан, но `locked` нет дольше срока -- откат на shm. Возвращает true, если откатились
    /// (вызывающий должен перерисовать кадр).
    pub fn watchdog(&mut self, now: u64, locked: bool) -> bool {
        match self.gpu_since {
            Some(t0) if self.gpu.is_some() && !locked && now.saturating_sub(t0) > GPU_LOCK_WATCHDOG_MS => {
                self.drop_gpu("нет события locked после GPU-кадра");
                true
            }
            _ => false,
        }
    }

    /// Миллисекунд до срабатывания сторожа (для таймаута poll), если он активен.
    pub fn watchdog_left(&self, now: u64, locked: bool) -> Option<u64> {
        match self.gpu_since {
            Some(t0) if self.gpu.is_some() && !locked => Some((GPU_LOCK_WATCHDOG_MS + 1).saturating_sub(now.saturating_sub(t0)).max(1)),
            _ => None,
        }
    }

    /// Показать один кадр. `gpu` рисует через GPU; при `Err` (или если GPU уже нет) сразу вызывается `shm`.
    /// `cx` -- общий изменяемый контекст рисования, доступный обеим веткам (замыкания не могут держать его оба).
    pub fn present<C>(&mut self, now: u64, cx: &mut C, gpu: impl FnOnce(&mut G, &mut C) -> Result<(), String>, shm: impl FnOnce(&mut C)) -> Via {
        if let Some(g) = self.gpu.as_mut() {
            match gpu(g, cx) {
                Ok(()) => {
                    self.gpu_since.get_or_insert(now);
                    return Via::Gpu;
                }
                Err(e) => self.drop_gpu(&format!("кадр не удался: {e}")),
            }
        }
        shm(cx);
        Via::Shm
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        fail_on: Option<u32>,
        n: u32,
    }
    fn gpu_call(f: &mut Fake, _: &mut ()) -> Result<(), String> {
        f.n += 1;
        if f.fail_on == Some(f.n) {
            Err("EGL_BAD_ALLOC".into())
        } else {
            Ok(())
        }
    }

    #[test]
    fn gpu_ok_does_not_touch_shm() {
        let mut p = Presenter::new(Some(Fake { fail_on: None, n: 0 }));
        let mut shm = 0;
        assert_eq!(p.present(0, &mut (), gpu_call, |_| shm += 1), Via::Gpu);
        assert_eq!(shm, 0);
        assert!(p.is_gpu());
    }

    #[test]
    fn no_gpu_at_init_paints_via_shm() {
        // GpuWin::new вернул Err -> Presenter::new(None): первый же кадр обязан уйти в shm.
        let mut p: Presenter<Fake> = Presenter::new(None);
        let mut shm = 0;
        assert_eq!(p.present(0, &mut (), |_, _| unreachable!(), |_| shm += 1), Via::Shm);
        assert_eq!(shm, 1);
    }

    #[test]
    fn first_gpu_frame_fails_same_call_paints_shm_and_gpu_is_gone() {
        let mut p = Presenter::new(Some(Fake { fail_on: Some(1), n: 0 }));
        let mut shm = 0;
        // Критично: shm вызывается В ТОМ ЖЕ present, без ожидания следующего события.
        assert_eq!(p.present(0, &mut (), gpu_call, |_| shm += 1), Via::Shm);
        assert_eq!(shm, 1);
        assert!(!p.is_gpu());
        // дальше GPU не пробуем
        assert_eq!(p.present(16, &mut (), |_, _| panic!("GPU после отката не должен вызываться"), |_| shm += 1), Via::Shm);
        assert_eq!(shm, 2);
    }

    #[test]
    fn gpu_fails_later_falls_back() {
        let mut p = Presenter::new(Some(Fake { fail_on: Some(3), n: 0 }));
        let mut shm = 0;
        assert_eq!(p.present(0, &mut (), gpu_call, |_| shm += 1), Via::Gpu);
        assert_eq!(p.present(1, &mut (), gpu_call, |_| shm += 1), Via::Gpu);
        assert_eq!(p.present(2, &mut (), gpu_call, |_| shm += 1), Via::Shm);
        assert_eq!((shm, p.is_gpu()), (1, false));
    }

    #[test]
    fn watchdog_rolls_back_when_locked_never_arrives() {
        let mut p = Presenter::new(Some(Fake { fail_on: None, n: 0 }));
        assert_eq!(p.watchdog(0, false), false); // кадра ещё не было
        p.present(1000, &mut (), gpu_call, |_| ());
        assert!(!p.watchdog(1000 + GPU_LOCK_WATCHDOG_MS, false));
        assert!(p.watchdog(1000 + GPU_LOCK_WATCHDOG_MS + 1, false));
        assert!(!p.is_gpu());
        let mut shm = 0;
        assert_eq!(p.present(5000, &mut (), |_, _| panic!(), |_| shm += 1), Via::Shm);
        assert_eq!(shm, 1);
    }

    #[test]
    fn watchdog_quiet_after_locked() {
        let mut p = Presenter::new(Some(Fake { fail_on: None, n: 0 }));
        p.present(0, &mut (), gpu_call, |_| ());
        assert!(!p.watchdog(60_000, true));
        assert!(p.is_gpu());
        assert_eq!(p.watchdog_left(100, true), None);
    }

    #[test]
    fn watchdog_left_counts_down() {
        let mut p = Presenter::new(Some(Fake { fail_on: None, n: 0 }));
        assert_eq!(p.watchdog_left(0, false), None);
        p.present(100, &mut (), gpu_call, |_| ());
        assert_eq!(p.watchdog_left(100, false), Some(GPU_LOCK_WATCHDOG_MS + 1));
        assert_eq!(p.watchdog_left(100 + GPU_LOCK_WATCHDOG_MS, false), Some(1));
    }
}

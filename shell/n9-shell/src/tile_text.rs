// Подписи плиток быстрых настроек: заголовок и подсказка укладываются в плитку без обрыва на полуслове.
// Заголовок: кегль 13 -> 12 -> 11 dp в одну строку; не влез -- две строки по пробелам (12/11 dp), иначе «…».
// Подсказка: одна строка 12 -> 11 dp, иначе «…». Раскладка общая с подписями значков (n9_gfx::text::fit_box).
use crate::draw::{Cv, Fonts, Rgb};

/// Поля внутри плитки слева и справа, dp.
const PAD: f32 = 10.0;
const TITLE_1: [f32; 3] = [13.0, 12.0, 11.0];
const TITLE_2: [f32; 2] = [11.5, 11.0];
const SUB: [f32; 2] = [12.0, 11.0];

/// Раскладка текста плитки (dp от верха плитки): центры строк заголовка, кегль, подсказка.
#[derive(Debug, PartialEq)]
pub struct TileText {
    pub title_size: f32,
    pub title: Vec<String>,
    pub title_cy: Vec<f32>,
    pub sub_size: f32,
    pub sub: String,
    pub sub_cy: f32,
}

/// Масштаб шрифта системы (1.0..1.3). Задаёт оболочка при старте (N9_FONT_SCALE), плитки читают его при рисовании.
static FONT_SCALE_MILLI: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1000);

pub fn set_font_scale(k: f32) {
    let m = (k.clamp(1.0, 1.3) * 1000.0).round() as u32;
    FONT_SCALE_MILLI.store(m, std::sync::atomic::Ordering::Relaxed);
}

pub fn font_scale() -> f32 {
    FONT_SCALE_MILLI.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0
}

/// Читает N9_FONT_SCALE (если задан) и применяет.
pub fn init_font_scale_from_env() {
    if let Some(k) = std::env::var("N9_FONT_SCALE").ok().and_then(|v| v.parse::<f32>().ok()) {
        set_font_scale(k);
    }
}

/// Высота плитки, dp (= shade::QS_H) и нижняя/верхняя границы текста внутри неё: сверху значок (до 31 dp), снизу 2 dp запаса.
const TILE_H: f32 = 74.0;
const TEXT_TOP: f32 = 31.5;
const TEXT_BOTTOM: f32 = TILE_H - 2.0;

fn scaled(base: &[f32], k: f32) -> Vec<f32> {
    base.iter().map(|v| v * k).collect()
}

fn layout_k(cv: &mut Cv, fonts: &Fonts, tw: f32, title: &str, sub: &str, k: f32) -> TileText {
    let w = (tw - 2.0 * PAD).max(16.0);
    let (mut size, mut lines, clipped) = cv.fit_lines(&fonts.med, &scaled(&TITLE_1, k), title, w, 1);
    let two = clipped || lines.len() > 1;
    if two {
        let (s2, l2, _) = cv.fit_lines(&fonts.med, &scaled(&TITLE_2, k), title, w, 2);
        size = s2;
        lines = l2;
    }
    let two = lines.len() > 1;
    let sub_sizes = scaled(if two { &SUB[1..] } else { &SUB[..] }, k);
    let (sub_size, sub_l, _) = cv.fit_lines(&fonts.reg, &sub_sizes, sub, w, 1);
    let has_sub = !sub_l.is_empty();
    // Снизу вверх: подсказка, строки заголовка (межстрочный 1.15 кегля).
    let sub_cy = if has_sub { TEXT_BOTTOM - sub_size * 0.6 } else { TEXT_BOTTOM };
    let lh = size * 1.15;
    let last = if has_sub { sub_cy - sub_size * 0.6 - size * 0.55 - 1.0 } else { (TEXT_BOTTOM + TEXT_TOP) / 2.0 + lines.len() as f32 * lh / 2.0 - lh / 2.0 };
    let title_cy: Vec<f32> = (0..lines.len()).map(|i| last - (lines.len() - 1 - i) as f32 * lh).collect();
    TileText { title_size: size, title: lines, title_cy, sub_size, sub: sub_l.into_iter().next().unwrap_or_default(), sub_cy }
}

/// Верх первой строки заголовка, dp.
fn top_of(t: &TileText) -> f32 {
    t.title_cy.first().map_or(TEXT_TOP, |c| c - t.title_size * 0.55)
}

pub fn layout(cv: &mut Cv, fonts: &Fonts, tw: f32, title: &str, sub: &str) -> TileText {
    layout_at(cv, fonts, tw, title, sub, font_scale())
}

/// Раскладка при заданном масштабе шрифта: масштаб снижается до 1.0, пока текст не помещается по высоте плитки.
pub fn layout_at(cv: &mut Cv, fonts: &Fonts, tw: f32, title: &str, sub: &str, scale: f32) -> TileText {
    let mut k = scale.clamp(1.0, 1.3);
    loop {
        let t = layout_k(cv, fonts, tw, title, sub, k);
        if k <= 1.001 || top_of(&t) >= TEXT_TOP {
            return t;
        }
        k = (k - 0.05).max(1.0);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(cv: &mut Cv, fonts: &Fonts, x: f32, y: f32, tw: f32, title: &str, sub: &str, c1: Rgb, c2: Rgb, a: f32) {
    let t = layout(cv, fonts, tw, title, sub);
    let (mut med, mut reg) = (fonts.med, fonts.reg);
    for (l, cy) in t.title.iter().zip(&t.title_cy) {
        cv.txt(&mut med, x + PAD, y + cy, t.title_size, l, c1, a);
    }
    if !t.sub.is_empty() {
        cv.txt(&mut reg, x + PAD, y + t.sub_cy, t.sub_size, &t.sub, c2, a);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use n9_gfx::{Canvas, Gfx};

    const TW: f32 = (393.0 - 24.0 - 12.0) / 3.0;

    fn with_cv<R>(f: impl FnOnce(&mut Cv) -> R) -> R {
        let mut gfx = Gfx::new().unwrap();
        let mut buf = vec![0u8; 4 * 1080 * 400];
        let mut c = Canvas::new(&mut buf, 1080, 400, 2.75, &mut gfx);
        let mut cv = Cv::new(&mut c);
        f(&mut cv)
    }

    #[test]
    fn real_titles_get_whole_words_and_fit() {
        with_cv(|cv| {
            let fonts = Fonts::new();
            for t in ["Мобильные данные", "Ночная цветовая схема", "Виртуальная клавиатура", "Не беспокоить", "Wi-Fi", "Режим полёта", "Снимок экрана"] {
                let l = layout(cv, &fonts, TW, t, "Выключено");
                for line in &l.title {
                    let w = cv.txt_w(&mut fonts.med.clone(), l.title_size, line);
                    assert!(w <= TW - 2.0 * PAD + 0.2, "{t}: «{line}» {w}");
                    // строка -- целые слова исходного текста (или с «…» на конце)
                    for word in line.trim_end_matches('\u{2026}').split(' ') {
                        assert!(t.contains(word), "{t}: обрывок «{word}»");
                    }
                }
                assert!(l.title.len() <= 2, "{t}");
                assert!(l.title_cy.len() == l.title.len());
            }
        });
    }

    #[test]
    fn long_title_goes_two_lines_and_sub_stays_below() {
        with_cv(|cv| {
            let fonts = Fonts::new();
            let l = layout(cv, &fonts, TW, "Виртуальная клавиатура", "Выкл");
            assert_eq!(l.title.len(), 2, "{l:?}");
            assert_eq!(l.title.join(" "), "Виртуальная клавиатура");
            assert!(l.sub_cy > l.title_cy[1] + 10.0 && l.sub_cy + 7.0 <= 74.0);
            let s = layout(cv, &fonts, TW, "Wi-Fi", "Home_5G");
            assert_eq!(s.title, vec!["Wi-Fi".to_string()]);
            assert_eq!(s.title_size, 13.0);
        });
    }

    #[test]
    fn sub_ellipsis_and_empty() {
        with_cv(|cv| {
            let fonts = Fonts::new();
            let l = layout(cv, &fonts, TW, "Wi-Fi", "ОченьДлинноеИмяГостевойСетиКотороеНеВлезает");
            assert!(l.sub.ends_with('\u{2026}'), "{l:?}");
            let e = layout(cv, &fonts, TW, "", "");
            assert!(e.title.is_empty() && e.sub.is_empty());
        });
    }

    /// Ширина и высота: ни одна строка не шире плитки, текст не заезжает на значок и не выходит за низ плитки.
    fn assert_fits(cv: &mut Cv, fonts: &Fonts, title: &str, sub: &str, k: f32) {
        let l = layout_at(cv, fonts, TW, title, sub, k);
        let maxw = TW - 2.0 * PAD + 0.2;
        for line in &l.title {
            let w = cv.txt_w(&mut fonts.med.clone(), l.title_size, line);
            assert!(w <= maxw, "k={k} «{title}»: строка «{line}» {w} > {maxw}");
        }
        if !l.sub.is_empty() {
            let w = cv.txt_w(&mut fonts.reg.clone(), l.sub_size, &l.sub);
            assert!(w <= maxw, "k={k} «{sub}»: подсказка «{}» {w} > {maxw}", l.sub);
            assert!(l.sub_cy + l.sub_size * 0.6 <= TILE_H - 1.0, "k={k} «{title}»: подсказка ниже плитки {l:?}");
        }
        assert!(l.title.len() <= 2, "k={k} «{title}»: {} строк", l.title.len());
        if !l.title.is_empty() {
            assert!(top_of(&l) >= TEXT_TOP - 0.01 || k <= 1.001, "k={k} «{title}»: заголовок на значке {l:?}");
            assert!(top_of(&l) >= TEXT_TOP - 3.0, "k={k} «{title}»: заголовок на значке {l:?}");
        }
    }

    #[test]
    fn long_labels_fit_width_at_all_font_scales() {
        with_cv(|cv| {
            let fonts = Fonts::new();
            let titles = [
                "Wi-Fi", "Моб. данные", "Режим полёта", "Мобильные данные", "Ночная цветовая схема", "Виртуальная клавиатура",
                "Неперекрываемонеделимоеслововплитке", "Не беспокоить", "Автоповорот экрана", "Экономия заряда",
            ];
            let subs = [
                "", "Выкл", "Home_5G", "Гостевая_сеть_Ресторан_Панорама_5GHz", "Кыргызтелеком-Мегаком Бишкек",
                "Очень длинный оператор связи с пробелами", "ОченьДлинноеИмяГостевойСетиКотороеНеВлезает", "100% · зарядка",
            ];
            for k in [1.0f32, 1.1, 1.2, 1.3] {
                for t in titles {
                    for s in subs {
                        assert_fits(cv, &fonts, t, s, k);
                    }
                }
            }
        });
    }

    #[test]
    fn font_scale_grows_short_labels_and_is_clamped() {
        with_cv(|cv| {
            let fonts = Fonts::new();
            let a = layout_at(cv, &fonts, TW, "Wi-Fi", "Вкл", 1.0);
            let b = layout_at(cv, &fonts, TW, "Wi-Fi", "Вкл", 1.3);
            assert!(b.title_size > a.title_size * 1.2, "{a:?} {b:?}");
            let c = layout_at(cv, &fonts, TW, "Wi-Fi", "Вкл", 3.0);
            assert_eq!(c.title_size, b.title_size, "масштаб ограничен 1.3");
        });
        set_font_scale(9.0);
        assert!((font_scale() - 1.3).abs() < 1e-3);
        set_font_scale(1.0);
    }

    /// Настоящие плитки оболочки с длинной сетью и оператором: каждая подпись укладывается при всех масштабах.
    #[test]
    fn real_shade_tiles_fit_with_long_ssid_and_operator() {
        let mut shell = super::super::Shell::new(vec![], &crate::apps::Config::default());
        shell.st.wifi = true;
        shell.st.wwan = true;
        shell.st.wifi_ssid = "Гостевая_сеть_Ресторан_Панорама_5GHz".into();
        shell.st.operator = "Кыргызтелеком-Мегаком Бишкек".into();
        let tiles = super::super::shade::all_tiles(&shell);
        assert!(tiles.len() >= 15);
        with_cv(|cv| {
            let fonts = Fonts::new();
            for k in [1.0f32, 1.15, 1.3] {
                for spec in &tiles {
                    assert_fits(cv, &fonts, &spec.title, &spec.sub, k);
                }
            }
        });
    }
}

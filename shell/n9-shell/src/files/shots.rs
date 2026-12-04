// Тесты ввода и «кадры»: рисуем виджет на синтетическом каталоге; PNG пишутся, если задана N9_FILES_SHOTS=/путь.
use super::layout::{self, Mode};
use super::model::{Kind, ListErr};
use super::view::*;
use crate::draw::{Cv, Fonts};
use n9_gfx::Gfx;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SCALE: f32 = 2.75;
const PW: u32 = 1080;
const PH: u32 = 2244;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("n9-fv-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn png(p: &Path, w: u32, h: u32, a: [u8; 3], b: [u8; 3]) {
    let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
    for y in 0..h {
        for x in 0..w {
            let t = (x + y) as f32 / (w + h) as f32;
            let c = |i: usize| (a[i] as f32 * (1.0 - t) + b[i] as f32 * t) as u8;
            pm.pixels_mut()[(y * w + x) as usize] = tiny_skia::PremultipliedColorU8::from_rgba(c(0), c(1), c(2), 255).unwrap();
        }
    }
    pm.save_png(p).unwrap();
}

fn mkfile(p: &Path, n: usize) {
    std::fs::write(p, vec![b'x'; n]).unwrap();
}

/// Каталог «Рабочий стол» с разнообразным содержимым.
fn fixture(tag: &str) -> PathBuf {
    let d = tmp(tag);
    for (name, files) in [("Документы", 3), ("Загрузки", 2), ("Музыка", 0), ("Изображения", 2), ("Проекты", 1), ("Пустая папка", 0)] {
        let dir = d.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..files {
            mkfile(&dir.join(format!("файл-{i}.txt")), 100 * (i + 1));
        }
    }
    std::fs::create_dir_all(d.join("Проекты/Вложенная")).unwrap();
    mkfile(&d.join("Проекты/Вложенная/main.rs"), 2048);
    mkfile(&d.join("Документы/отчёт.odt"), 28_000);
    mkfile(&d.join("отчёт за квартал.docx"), 48_000);
    mkfile(&d.join("таблица.xlsx"), 2_100);
    mkfile(&d.join("README.md"), 1_300);
    mkfile(&d.join("архив.tar.gz"), 5_400_000);
    mkfile(&d.join("видео.mp4"), 12_000_000);
    mkfile(&d.join("песня.mp3"), 3_000_000);
    mkfile(&d.join("script.sh"), 120);
    mkfile(&d.join("КАК-ЗАЙТИ-В-ИНТЕРНЕТ-С-ТЕЛЕФОНА-ЧЕРНОВИК-ДЛЯ-НОУТБУКА.md"), 4_000);
    mkfile(&d.join("очень_длинное_имя_файла_без_пробелов_которое_не_помещается.txt"), 10);
    png(&d.join("закат.png"), 640, 360, [250, 120, 40], [60, 20, 120]);
    png(&d.join("лес.png"), 300, 400, [20, 120, 60], [200, 230, 120]);
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/src/files/testdata/quad_big.jpg"), d.join("фото.jpg")).unwrap();
    std::fs::write(d.join("Telegram.desktop"), "[Desktop Entry]\nType=Application\nName=Telegram\nName[ru]=Телеграм\nIcon=telegram\nExec=telegram\n").unwrap();
    std::fs::write(d.join("Firefox.desktop"), "[Desktop Entry]\nType=Application\nName=Firefox\nIcon=firefox\nExec=firefox\n").unwrap();
    std::fs::write(d.join("Скрытый.desktop"), "[Desktop Entry]\nType=Application\nName=Скрытый\nHidden=true\n").unwrap();
    std::fs::write(d.join(".hidden"), "x").unwrap();
    d
}

fn view(root: &Path) -> FilesView {
    let mut v = FilesView::with_root(root.to_path_buf(), Arc::new(|| {}));
    v.set_rect(0.0, 0.0, 393.0, 816.0);
    v.set_auto_open(false);
    wait_ready(&mut v);
    v
}

fn wait_ready(v: &mut FilesView) {
    for i in 0..600 {
        v.tick(1000 + i * 10);
        if v.root_state() != RootState::Loading && v.entry_count() > 0 || matches!(v.root_state(), RootState::Empty | RootState::Error(_)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("папка не прочиталась");
}

fn shot(name: &str, v: &mut FilesView, bg: [u8; 3], now: u64) {
    let Ok(dir) = std::env::var("N9_FILES_SHOTS") else { return };
    // дать фону дочитать миниатюры
    let mut fonts = Fonts::new();
    let mut gfx = Gfx::new().unwrap();
    let mut buf = vec![0u8; (PW * PH * 4) as usize];
    for k in 0..40 {
        {
            let mut c = n9_gfx::Canvas::new(&mut buf, PW, PH, SCALE, &mut gfx);
            let mut cv = Cv::new(&mut c);
            cv.fill(bg);
            v.draw(&mut cv, &mut fonts, now);
        }
        v.tick(now + k * 20);
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let size = tiny_skia::IntSize::from_wh(PW, PH).unwrap();
    let pm = tiny_skia::Pixmap::from_vec(buf, size).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    pm.save_png(format!("{dir}/{name}.png")).unwrap();
}

const LIGHT: [u8; 3] = [0xef, 0xf0, 0xf1];
const DARK: [u8; 3] = [0x1b, 0x1e, 0x20];

#[test]
fn frames_all_modes_and_states() {
    let d = fixture("frames");
    let mut v = view(&d);
    assert!(v.entry_count() >= 20, "{}", v.entry_count());
    shot("01-icons-default", &mut v, LIGHT, 5000);
    v.set_zoom(36.0);
    shot("02-icons-small", &mut v, LIGHT, 5000);
    v.set_zoom(96.0);
    shot("03-icons-large-thumbs", &mut v, LIGHT, 5000);
    v.set_zoom(layout::ZOOM_DEFAULT);
    v.set_mode(Mode::Compact);
    shot("04-compact", &mut v, LIGHT, 5000);
    v.set_mode(Mode::Tree);
    v.expand_all_top();
    for i in 0..100 {
        v.tick(7000 + i * 10);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    shot("05-tree-expanded", &mut v, LIGHT, 5000);
    v.set_mode(Mode::Icons);
    v.select_only(&d.join("README.md"));
    v.mouse_down(1, 395.0 - 392.0, 805.0, Mods { ctrl: true, ..Mods::default() }, 100);
    v.mouse_move(250.0, 380.0, 120);
    shot("06-selection-band", &mut v, LIGHT, 5000);
    v.mouse_up(1, 250.0, 380.0, 130);
    v.set_style(Style { on_wallpaper: false, dark: true });
    shot("07-dark", &mut v, DARK, 5000);
    v.set_style(Style { on_wallpaper: true, dark: true });
    shot("08-on-wallpaper", &mut v, [0x28, 0x4a, 0x6b], 5000);
    // индикатор масштаба
    v.set_style(Style { on_wallpaper: false, dark: false });
    v.wheel(0.0, -2.0, 100.0, 100.0, Mods { ctrl: true, ..Mods::default() }, 9000);
    shot("09-zoom-indicator", &mut v, LIGHT, 9100);
    let e = view(&tmp("empty"));
    let mut e = e;
    assert_eq!(e.root_state(), RootState::Empty);
    shot("10-empty", &mut e, LIGHT, 5000);
    let mut m = view(&d.join("нет-такой-папки"));
    assert_eq!(m.root_state(), RootState::Error(ListErr::NotFound));
    shot("11-error-notfound", &mut m, LIGHT, 5000);
    let mut w = FilesView::with_root(d.clone(), Arc::new(|| {}));
    w.set_rect(0.0, 0.0, 393.0, 816.0);
    assert_eq!(w.root_state(), RootState::Loading);
    shot("12-loading", &mut w, LIGHT, 5000);
    // широкий вид дерева (рабочий стол ПК): колонка «Дата»
    let mut t = view(&d);
    t.set_rect(0.0, 0.0, 700.0, 500.0);
    t.set_mode(Mode::Tree);
    shot("13-tree-wide-columns", &mut t, LIGHT, 5000);
}

fn tap(v: &mut FilesView, x: f32, y: f32, t: u64) {
    v.touch_down(1, x, y, t);
    v.touch_up(1, t + 60);
}

fn first_at(v: &FilesView, name: &str) -> (f32, f32) {
    let i = (0..v.entry_count()).find(|&i| v.item_name(i) == name).unwrap_or_else(|| panic!("нет {name}"));
    v.item_center(i)
}

#[test]
fn touch_tap_double_tap_long_press() {
    let d = fixture("touch");
    let mut v = view(&d);
    v.set_rect(0.0, 0.0, 393.0, 420.0);
    let (x, y) = first_at(&v, "README.md");
    tap(&mut v, x, y, 10_000);
    assert_eq!(v.selected_paths(), vec![d.join("README.md")]);
    let o = v.drain_out();
    assert!(o.iter().any(|o| matches!(o, Out::Selection(s) if s.len() == 1)));
    // второй тап рядом по времени — открытие
    tap(&mut v, x, y, 10_200);
    let o = v.drain_out();
    assert!(o.iter().any(|o| matches!(o, Out::Open(p) if p == &d.join("README.md"))), "{o:?}");
    // тап по пустому — снимает выбор
    tap(&mut v, 3.0, 300.0, 20_000);
    assert!(v.selected_paths().is_empty());
    // долгое нажатие
    v.touch_down(1, x, y, 30_000);
    assert_eq!(v.next_timer(), Some(30_000 + LONG_PRESS_MS));
    v.tick(30_000 + 399);
    assert!(v.drain_out().iter().all(|o| !matches!(o, Out::Context(_))));
    v.tick(30_000 + 401);
    let o = v.drain_out();
    let c = o.iter().find_map(|o| if let Out::Context(c) = o { Some(c.clone()) } else { None }).expect("контекст");
    assert_eq!(c.target, ContextTarget::Items);
    assert_eq!(c.items, vec![d.join("README.md")]);
    assert_eq!(c.source, ContextSource::Touch);
    assert_eq!(c.dir, d);
    assert!((c.x - x).abs() < 0.1);
    v.touch_up(1, 30_500);
    assert!(v.drain_out().iter().all(|o| !matches!(o, Out::Open(_))), "после долгого нажатия отпускание не открывает");
    // долгое нажатие на пустом
    v.touch_down(1, 3.0, 300.0, 40_000);
    v.tick(40_450);
    let o = v.drain_out();
    assert!(o.iter().any(|o| matches!(o, Out::Context(c) if c.target == ContextTarget::Empty && c.items.is_empty())));
    v.touch_up(1, 40_500);
    // сдвиг пальца отменяет долгое нажатие и прокручивает
    v.touch_down(1, x, y, 50_000);
    v.touch_move(1, x, y - 40.0, 50_050);
    v.tick(50_450);
    assert!(v.drain_out().iter().all(|o| !matches!(o, Out::Context(_))));
    assert!(v.next_timer().is_none() || v.next_timer().unwrap() > 50_450);
    assert!(v.scroll_pos() > 0.0 || v.entry_count() < 12);
    v.touch_up(1, 50_100);
}

#[test]
fn fling_decays_to_rest_and_idle_has_no_work() {
    let d = fixture("fling");
    let mut v = view(&d);
    v.set_rect(0.0, 0.0, 393.0, 400.0);
    v.set_zoom(96.0);
    v.touch_down(1, 100.0, 380.0, 60_000);
    for k in 1..=6 {
        v.touch_move(1, 100.0, 380.0 - 20.0 * k as f32, 60_000 + 16 * k);
    }
    v.touch_up(1, 60_100);
    assert!(v.wants_frame(), "инерция");
    let s0 = v.scroll_pos();
    let mut t = 60_120;
    for _ in 0..600 {
        v.tick(t);
        t += 16;
        if !v.wants_frame() {
            break;
        }
    }
    assert!(!v.wants_frame());
    assert!(v.scroll_pos() > s0);
    v.tick(t + 2000);
    let mut fonts = Fonts::new();
    let mut gfx = Gfx::new().unwrap();
    let mut buf = vec![0u8; (PW * PH * 4) as usize];
    {
        let mut c = n9_gfx::Canvas::new(&mut buf, PW, PH, SCALE, &mut gfx);
        let mut cv = Cv::new(&mut c);
        v.draw(&mut cv, &mut fonts, t + 2000);
    }
    for _ in 0..30 {
        v.tick(t + 3000);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    v.tick(t + 4000);
    let mut guard = 0;
    while v.needs_redraw() && guard < 50 {
        let mut c = n9_gfx::Canvas::new(&mut buf, PW, PH, SCALE, &mut gfx);
        let mut cv = Cv::new(&mut c);
        v.draw(&mut cv, &mut fonts, t + 4000);
        v.tick(t + 4000);
        guard += 1;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!v.needs_redraw(), "в покое кадров нет");
    assert_eq!(v.next_timer(), None, "в покое таймеров нет");
}

#[test]
fn pinch_zooms_continuously_and_snaps_to_thresholds() {
    let d = fixture("pinch");
    let mut v = view(&d);
    let z0 = v.zoom();
    v.touch_down(1, 150.0, 400.0, 1_000);
    v.touch_down(2, 250.0, 400.0, 1_010);
    v.touch_move(2, 330.0, 400.0, 1_050); // расстояние 100 -> 180
    let z = v.zoom();
    assert!((z / z0 - 1.8).abs() < 0.05, "{z}");
    assert!(!layout::ICON_STEPS.contains(&z), "между порогами масштаб плавный");
    v.touch_up(2, 1_100);
    assert!(v.wants_frame());
    let mut t = 1_120;
    for _ in 0..200 {
        v.tick(t);
        t += 16;
        if !v.wants_frame() {
            break;
        }
    }
    assert!(layout::ICON_STEPS.contains(&v.zoom()), "доехало до порога: {}", v.zoom());
    // оставшийся палец не открывает и не выбирает
    v.touch_up(1, t);
    assert!(v.selected_paths().is_empty());
    // пределы
    v.touch_down(1, 100.0, 400.0, t + 10);
    v.touch_down(2, 110.0, 400.0, t + 20);
    v.touch_move(2, 380.0, 400.0, t + 30);
    assert!(v.zoom() <= layout::ZOOM_MAX);
    v.touch_cancel(1);
    v.touch_cancel(2);
}

#[test]
fn mouse_click_ctrl_shift_double_rubber_band_right_click_wheel() {
    let d = fixture("mouse");
    let mut v = view(&d);
    let ctrl = Mods { ctrl: true, ..Mods::default() };
    let shift = Mods { shift: true, ..Mods::default() };
    let (x0, y0) = v.item_center(0);
    let (x1, y1) = v.item_center(1);
    let (x3, y3) = v.item_center(3);
    v.mouse_down(1, x0, y0, Mods::default(), 100);
    v.mouse_up(1, x0, y0, 110);
    assert_eq!(v.selected_paths().len(), 1);
    v.mouse_down(1, x1, y1, ctrl, 1_000);
    v.mouse_up(1, x1, y1, 1_010);
    assert_eq!(v.selected_paths().len(), 2);
    v.mouse_down(1, x1, y1, ctrl, 2_000);
    v.mouse_up(1, x1, y1, 2_010);
    assert_eq!(v.selected_paths().len(), 1, "Ctrl+клик по выбранному снимает");
    v.mouse_down(1, x3, y3, shift, 3_000);
    v.mouse_up(1, x3, y3, 3_010);
    assert_eq!(v.selected_paths().len(), 3, "Shift: диапазон от якоря (элемент 1) до 3");
    // рамка по пустому месту
    v.clear_selection();
    v.mouse_down(1, 3.0, 790.0, Mods::default(), 4_000);
    v.mouse_move(390.0, 8.0, 4_020);
    assert!(v.selected_paths().len() >= 8, "{}", v.selected_paths().len());
    v.mouse_up(1, 390.0, 8.0, 4_030);
    assert!(v.selected_paths().len() >= 8);
    // двойной щелчок
    v.drain_out();
    v.mouse_down(1, x0, y0, Mods::default(), 6_000);
    v.mouse_up(1, x0, y0, 6_050);
    v.mouse_down(1, x0, y0, Mods::default(), 6_150);
    v.mouse_up(1, x0, y0, 6_200);
    assert!(v.drain_out().iter().any(|o| matches!(o, Out::Open(_))));
    // ПКМ по невыбранному: выделяет и просит меню сразу
    v.clear_selection();
    v.drain_out();
    v.mouse_down(3, x1, y1, Mods::default(), 7_000);
    let c = v.drain_out().into_iter().find_map(|o| if let Out::Context(c) = o { Some(c) } else { None }).unwrap();
    assert_eq!((c.target, c.source, c.items.len()), (ContextTarget::Items, ContextSource::Mouse, 1));
    // ПКМ по пустому
    v.mouse_down(3, 3.0, 805.0, Mods::default(), 8_000);
    assert!(v.drain_out().iter().any(|o| matches!(o, Out::Context(c) if c.target == ContextTarget::Empty)));
    // колесо прокручивает, Ctrl+колесо — масштаб
    v.set_zoom(96.0);
    let s = v.scroll_pos();
    v.wheel(0.0, 3.0, 100.0, 100.0, Mods::default(), 9_000);
    assert!(v.scroll_pos() > s);
    let z = v.zoom();
    v.wheel(0.0, -1.0, 100.0, 100.0, ctrl, 9_100);
    assert!(v.zoom() > z);
    assert!(v.next_timer().is_some());
    v.tick(9_100 + 300);
    assert!(v.wants_frame());
    let mut t = 9_420;
    while v.wants_frame() {
        v.tick(t);
        t += 16;
    }
    assert!(layout::ICON_STEPS.contains(&v.zoom()));
}

#[test]
fn keyboard_navigation_and_shortcuts() {
    let d = fixture("keys");
    let mut v = view(&d);
    v.set_rect(0.0, 0.0, 393.0, 420.0);
    let none = Mods::default();
    assert!(v.key(Key::Right, none));
    assert_eq!(v.selected_paths().len(), 1);
    let first = v.selected_paths()[0].clone();
    v.key(Key::Right, none);
    assert_ne!(v.selected_paths()[0], first);
    v.key(Key::Down, Mods { shift: true, ..none });
    assert!(v.selected_paths().len() >= 3);
    v.key(Key::A, Mods { ctrl: true, ..none });
    assert_eq!(v.selected_paths().len(), v.entry_count());
    v.drain_out();
    v.key(Key::C, Mods { ctrl: true, ..none });
    v.key(Key::Delete, none);
    v.key(Key::F2, none);
    let o = v.drain_out();
    assert!(o.iter().any(|o| matches!(o, Out::Shortcut(Shortcut::Copy, s) if s.len() == v.entry_count())));
    assert!(o.iter().any(|o| matches!(o, Out::Shortcut(Shortcut::Delete, _))));
    assert!(o.iter().any(|o| matches!(o, Out::Shortcut(Shortcut::Rename, _))));
    assert!(v.key(Key::Esc, none));
    assert!(v.selected_paths().is_empty());
    assert!(!v.key(Key::Esc, none), "Esc без выбора не потребляется");
    v.key(Key::End, none);
    assert_eq!(v.selected_paths().len(), 1);
    assert!(v.scroll_pos() > 0.0, "фокус прокручен в видимую область");
    v.key(Key::Plus, Mods { ctrl: true, ..none });
    assert!(v.wants_frame());
}

#[test]
fn tree_expands_by_chevron_and_keys() {
    let d = fixture("tree");
    let mut v = view(&d);
    v.set_mode(Mode::Tree);
    let n0 = v.entry_count();
    let i = (0..n0).find(|&i| v.item_name(i) == "Документы").unwrap();
    let (_, y) = v.item_center(i);
    let x = 8.0 + 12.0;
    assert!(v.item_has_chevron(i));
    tap(&mut v, x, y, 100_000);
    for k in 0..200 {
        v.tick(100_100 + k * 10);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if v.entry_count() > n0 {
            break;
        }
    }
    assert_eq!(v.entry_count(), n0 + 4, "в «Документы» 3 файла + отчёт.odt");
    assert!(v.selected_paths().is_empty(), "тап по стрелке не выбирает строку");
    // свернуть клавишей Left
    v.select_only(&d.join("Документы"));
    v.key(Key::Left, Mods::default());
    assert_eq!(v.entry_count(), n0);
    v.key(Key::Right, Mods::default());
    for k in 0..200 {
        v.tick(200_000 + k * 10);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if v.entry_count() > n0 {
            break;
        }
    }
    assert!(v.entry_count() > n0);
    // пустая папка стрелки не имеет
    let e = (0..v.entry_count()).find(|&i| v.item_name(i) == "Пустая папка").unwrap();
    assert!(!v.item_has_chevron(e));
}

#[test]
fn watches_disk_changes_without_polling() {
    let d = fixture("watch");
    let mut v = view(&d);
    let n = v.entry_count();
    mkfile(&d.join("новый файл.txt"), 5);
    let mut ok = false;
    for k in 0..300 {
        v.tick(300_000 + k * 10);
        if v.entry_count() == n + 1 {
            ok = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(ok, "новый файл должен появиться сам");
    std::fs::remove_file(d.join("новый файл.txt")).unwrap();
    v.select_only(&d.join("README.md"));
    std::fs::remove_file(d.join("README.md")).unwrap();
    for k in 0..300 {
        v.tick(400_000 + k * 10);
        if v.entry_count() == n - 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(v.entry_count(), n - 1);
    assert!(v.selected_paths().is_empty(), "удалённый файл выпал из выбора");
    assert!(v.drain_out().iter().any(|o| matches!(o, Out::Selection(s) if s.is_empty())));
}

#[test]
fn kinds_and_summary() {
    let d = fixture("kinds");
    let v = view(&d);
    let apps = (0..v.entry_count()).filter(|&i| v.item_kind(i) == Kind::App).count();
    assert_eq!(apps, 2, "Hidden=true не показываем");
    assert!(v.summary().contains("папок"), "{}", v.summary());
    assert!(v.summary().contains("файл"));
}

#[test]
fn fit_middle_keeps_extension() {
    let s = super::paint::fit_middle("КАК-ЗАЙТИ-В-ИНТЕРНЕТ-С-ТЕЛЕФОНА-ЧЕРНОВИК-ДЛЯ-НОУТБУКА.md", 30);
    assert!(s.chars().count() <= 30 && s.ends_with(".md") && s.contains('\u{2026}'), "{s}");
    assert_eq!(super::paint::fit_middle("short.txt", 30), "short.txt");
}

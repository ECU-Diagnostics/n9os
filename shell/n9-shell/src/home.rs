// Домашний экран: обои, часы и дата на первой странице, страницы иконок, точки страниц.
use crate::draw::*;
use std::sync::OnceLock;
use std::time::Instant;

fn dump_hook() -> Option<String> {
    static V: OnceLock<Option<String>> = OnceLock::new();
    V.get_or_init(|| {
        if std::env::var_os("N9_DUMP").is_none() {
            return None;
        }
        std::env::var("N9_HOME").ok()
    })
    .clone()
}



pub fn draw(sh: &mut super::Shell, cv: &mut Cv) {
    if let Some(v) = dump_hook() {
        match v.as_str() {
            "menu" if sh.menu.is_none() && !sh.apps.is_empty() => {
                let i = sh.pages.get(sh.page).and_then(|p| p.first()).copied().unwrap_or(0);
                sh.menu = Some(super::home_menu::menu_for(i, sh.screen.0 * 0.5, sh.screen.1 * 0.55, sh.screen));
            }
            "about" if sh.about.is_none() && !sh.apps.is_empty() => {
                sh.about = Some(sh.pages.get(sh.page).and_then(|p| p.first()).copied().unwrap_or(0));
            }
            _ => {}
        }
    }
    let (w, h) = (cv.w(), cv.h());
    sh.hits_home.clear();
    paint_wall(sh, cv, w, h);
    if sh.desk.engaged() {
        let screen = sh.screen;
        let time = sh.time.clone();
        let date = sh.date.clone();
        {
            let super::Shell { desk, r, .. } = sh;
            desk.paint(cv, r, screen, &time, &date);
        }
        return;
    }
    let g = super::home_layout::geom(w, h);
    let now = Instant::now();
    // Часы живут на первой странице и уезжают вместе с ней.
    let shift = sh.page_dx - sh.page as f32 * w;
    if shift > -w && shift < w {
        cv.txt_wall(&mut sh.r.fonts.med, w / 2.0 + shift, g.clock_cy, 48.0, &sh.time, 1.0, 1.0);
        cv.txt_wall(&mut sh.r.fonts.reg, w / 2.0 + shift, g.date_cy, 16.0, &sh.date, 0.9, 1.0);
    }
    // Во время перетаскивания страницы строятся из порядка с уже вставленным значком.
    let preview;
    let pages: &[Vec<usize>] = match &sh.drag {
        Some(d) => {
            preview = super::home_layout::paginate(&super::arrange::preview(&sh.order, d), &g);
            &preview
        }
        None => &sh.pages,
    };
    let slots = super::home_layout::icons(pages, sh.page, sh.page_dx, &g);
    let drag_app = sh.drag.as_ref().map(|d| d.app);
    let pressed = match sh.pressed {
        Some(super::Act::App(i)) => Some(i),
        _ => None,
    };
    let modal = sh.menu.is_some() || sh.about.is_some();
    for s in &slots {
        let ai = s.app;
        if drag_app == Some(ai) {
            cv.circle(s.cx, s.cy, 26.0, BZ_ACCENT, 0.25);
            continue;
        }
        let pr = pressed == Some(ai);
        let (sc, al) = if let Some(anim) = sh.launch.as_ref().filter(|a| a.app == ai) {
            (anim.scale(now), anim.alpha(now))
        } else if pr {
            (0.9, 1.0)
        } else {
            (1.0, 1.0)
        };
        if let Some(app) = sh.apps.get(ai).cloned() {
            super::draw_app_s(cv, &mut sh.r, &app, s.cx, s.cy, 56.0, pr, al, sc);
            cv.caption(&mut sh.r.fonts.reg, s.cx, s.label_top, g.cell_w - 12.0, &app.name, BZ_TEXT, al, true);
        }
        if s.cx > -20.0 && s.cx < w + 20.0 {
            sh.hits_home.push(super::Hit { x: s.hit[0], y: s.hit[1], w: s.hit[2], h: s.hit[3], act: super::Act::App(ai) });
        }
    }
    if let Some(d) = sh.drag.clone() {
        if let Some(app) = sh.apps.get(d.app).cloned() {
            super::draw_app_s(cv, &mut sh.r, &app, d.x, d.y, 64.0, true, 1.0, 1.08);
            cv.caption(&mut sh.r.fonts.reg, d.x, d.y + 40.0, g.cell_w - 8.0, &app.name, BZ_TEXT, 1.0, true);
        }
    }
    let count = pages.len();
    if count > 1 {
        for i in 0..count {
            let (cx, hit) = super::home_layout::dot(&g, count, i);
            let on = i == sh.page;
            cv.circle(cx, g.dots_y, if on { 3.6 } else { 2.6 }, if on { BZ_ACCENT } else { BZ_TEXT2 }, 1.0);
            sh.hits_home.push(super::Hit { x: hit[0], y: hit[1], w: hit[2], h: hit[3], act: super::Act::Page(i) });
        }
    }
    draw_splash(sh, cv, w, h);
    if modal {
        let super::Shell { r, apps, menu, about, screen, hits_home, .. } = sh;
        super::home_menu::draw(cv, r, apps, menu.as_ref(), *about, *screen, hits_home);
    }
}

fn paint_wall(sh: &mut super::Shell, cv: &mut Cv, w: f32, h: f32) {
    let sz = cv.size_px();
    let mut free_cpu = false;
    let fitted = sh.wall.as_ref().map(|wp| (wp.width(), wp.height()) == sz).unwrap_or(false);
    if fitted {
        if let Some(wp) = sh.wall.as_ref() {
            cv.wall(WALL_KEY, wp);
            free_cpu = cv.c.pinned_ready(WALL_KEY);
        }
    } else if sh.wall.is_none() && sh.wall_gpu == Some(sz) && cv.c.pinned_ready(WALL_KEY) {
        cv.c.blit_pinned_ready(WALL_KEY, 0.0, 0.0);
    } else {
        cv.rect(0.0, 0.0, w, h, BZ_BG, 1.0);
        cv.rect(0.0, h * 0.55, w, h * 0.45, [0xe7, 0xf4, 0xfb], 1.0);
        if sh.wall.is_none() && sh.wall_gpu.is_some() {
            sh.wall_lost = true;
        }
    }
    if free_cpu {
        sh.wall = None;
        sh.wall_gpu = Some(sz);
    }
}

/// Заставка запуска: притемнение, крупная иконка и вращающаяся дуга, пока окно приложения не появилось.
fn draw_splash(sh: &mut super::Shell, cv: &mut Cv, w: f32, h: f32) {
    let Some((ai, start, _, _)) = sh.splash else { return };
    let Some(app) = sh.apps.get(ai).cloned() else { return };
    let t = start.elapsed().as_secs_f32();
    let k = (t / 0.18).min(1.0);
    let ease = 1.0 - (1.0 - k) * (1.0 - k);
    cv.rect(0.0, 0.0, w, h, [0, 0, 0], 0.55 * ease);
    let (cx, cy) = (w / 2.0, h * 0.42);
    super::draw_app_s(cv, &mut sh.r, &app, cx, cy, 88.0, false, ease, 0.8 + 0.2 * ease);
    cv.caption(&mut sh.r.fonts.reg, cx, cy + 58.0, w - 48.0, &app.name, [0xff, 0xff, 0xff], ease, false);
    let a0 = t * 5.0;
    cv.arc(cx, cy + 118.0, 14.0, 3.0, a0, 1.6, [0xff, 0xff, 0xff], 0.85 * ease);
}

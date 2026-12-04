//! Кадр панели 1080×2244 (N9_SIZE=WxH переопределяет). Содержимое экрана пароля не логируется.

pub const PAGES: &[&str] = &[
    "home",
    "search",
    "search-empty",
    "network",
    "wifi",
    "wifi-long",
    "wifi-empty",
    "wifi-saved",
    "password",
    "hotspot",
    "hotspot-empty",
    "props",
    "wifi-props",
    "mobile",
    "mobile-long",
    "mobile-empty",
    "mobile-confirm",
    "mobile-confirm-roam",
    "apn",
    "apn-empty",
    "apn-edit",
    "bluetooth",
    "bt",
    "bt-long",
    "bt-empty",
    "pair",
    "bt-pair",
    "sound",
    "sound-long",
    "sound-empty",
    "ringtone",
    "output",
    "output-empty",
    "display",
    "display-dark",
    "display-font",
    "display-mode",
    "night",
    "battery",
    "battery-empty",
    "time",
    "datetime",
    "timezone",
    "timezone-long",
    "timezone-empty",
    "language",
    "keyboard",
    "keyboard-empty",
    "apps",
    "apps-long",
    "apps-empty",
    "defaults",
    "defaults-empty",
    "wallpaper",
    "wallpaper-empty",
    "storage",
    "storage-long",
    "storage-empty",
    "about",
    "about-long",
    "about-empty",
    "notifications",
    "notifications-empty",
    "notifications-long",
];


/// Рендер/выгрузка кадров: Gfx, при N9_GPU=1 -- offscreen EGL, иначе CPU-Canvas.
pub struct Renderer {
    gfx: n9_gfx::Gfx,
    goff: Option<n9_gfx::present::GpuOff>,
}

impl Renderer {
    pub fn new() -> Result<Renderer, String> {
        let mut gfx = n9_gfx::Gfx::new()?;
        let goff = if n9_gfx::present::gpu_explicit() {
            match { let (w, h) = n9_gfx::panel::dump_size(); n9_gfx::present::GpuOff::new(w, h, &mut gfx) } {
                Ok(g) => {
                    eprintln!("n9-settings dump: GPU {}", g.renderer());
                    Some(g)
                }
                Err(e) => {
                    eprintln!("n9-settings dump: GPU недоступен ({e}), CPU");
                    None
                }
            }
        } else {
            None
        };
        Ok(Renderer { gfx, goff })
    }

    /// RGBA размера dump_size() (straight; альфа 255).
    pub fn render(&mut self, app: &mut crate::app::SettingsApp) -> Result<Vec<u8>, String> {
        let scale = n9_gfx::panel::dump_scale();
        let (pw, ph) = n9_gfx::panel::dump_size();
        // целые dp, как их присылает композитор в configure (393×816)
        let (lw, lh) = n9_gfx::panel::logical_int(pw, ph, scale);
        let (lw, lh) = (lw as f32, lh as f32);
        let mut buf = vec![0u8; (pw * ph * 4) as usize];
        if let Some(g) = self.goff.as_mut() {
            g.frame(pw, ph, scale, &mut self.gfx, |c| app.draw_to(c, lw, lh), &mut buf)?;
        } else {
            let mut c = n9_gfx::Canvas::new(&mut buf, pw, ph, scale, &mut self.gfx);
            app.draw_to(&mut c, lw, lh);
        }
        Ok(buf)
    }
}

pub fn write_png(path: &std::path::Path, rgba: &[u8]) -> Result<(), String> {
    let (pw, ph) = n9_gfx::panel::dump_size();
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), pw, ph);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn dump_main(path: &str, page: &str) -> Result<(), String> {
    let mut app = crate::app::SettingsApp::new_demo();
    let mut r = Renderer::new()?;
    if path.ends_with('/') || std::path::Path::new(path).is_dir() {
        std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
        for name in PAGES {
            app.open_dump_page(name)?;
            let pm = r.render(&mut app)?;
            let file = std::path::Path::new(path).join(format!("{name}.png"));
            write_png(&file, &pm)?;
        }
        return Ok(());
    }
    let page = if page.is_empty() { "home" } else { page };
    app.open_dump_page(page)?;
    let out = std::path::Path::new(path);
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let pm = r.render(&mut app)?;
    write_png(out, &pm)
}

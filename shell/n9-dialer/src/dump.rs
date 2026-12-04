//! Один кадр в PNG (размер панели 1080×2244; N9_SIZE=WxH переопределяет), без Wayland. CPU по умолчанию; `N9_GPU=1` — offscreen GPU (на ПК только программный Mesa).

use crate::canvas::Gfx;
use crate::theme;
use n9_gfx::present::{self, GpuOff};
use n9_gfx::Canvas;
use std::fs::File;
use std::path::Path;

pub fn render_png(path: &Path, draw: impl FnOnce(&mut Gfx)) -> Result<(), String> {
    let (w, h) = n9_gfx::panel::dump_size();
    let scale = n9_gfx::panel::dump_scale();
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let mut gfx = n9_gfx::Gfx::new()?;
    let mut draw = Some(draw);
    let mut done = false;
    if present::gpu_explicit() {
        match GpuOff::new(w, h, &mut gfx) {
            Ok(mut g) => {
                eprintln!("n9-dialer dump: gpu ({})", g.renderer());
                let d = draw.take().unwrap();
                match g.frame(w, h, scale, &mut gfx, |c| d(&mut Gfx::new(c)), &mut buf) {
                    Ok(()) => done = true,
                    Err(e) => return Err(format!("GPU-кадр не удался: {e}")),
                }
            }
            Err(e) => eprintln!("n9-dialer dump: GPU недоступен ({e}), CPU"),
        }
    }
    if !done {
        eprintln!("n9-dialer dump: cpu");
        let mut c = Canvas::new(&mut buf, w, h, scale, &mut gfx);
        (draw.take().unwrap())(&mut Gfx::new(&mut c));
    }
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|e| format!("каталог кадра: {e}"))?;
        }
    }
    let file = File::create(path).map_err(|e| format!("кадр: {e}"))?;
    let mut encoder = png::Encoder::new(file, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut wr = encoder.write_header().map_err(|e| format!("png: {e}"))?;
    wr.write_image_data(&buf).map_err(|e| format!("png: {e}"))?;
    Ok(())
}

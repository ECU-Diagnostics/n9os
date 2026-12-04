// MIME, значок темы, миниатюра PNG и argv запуска. Процесс не создаётся, UI не рисуется.
// Модуль подключается #[path] из ui.rs. Цвет папки — super::desk_types::FolderColor.

pub fn mime_of(name: &str, is_dir: bool) -> String {
    if is_dir {
        return "inode/directory".to_string();
    }
    kind(&extension(name)).0.to_string()
}

pub fn icon_for(name: &str, is_dir: bool, color: Option<super::desk_types::FolderColor>) -> String {
    if !is_dir {
        return kind(&extension(name)).1.to_string();
    }
    let base = folder_icon(name);
    match color {
        Some(c) => format!("{base}-{}", c.as_str()),
        None => base.to_string(),
    }
}

/// Уменьшение: k = ceil(max(w, h) / max_px), в результат попадает каждый k-й пиксель.
pub fn png_thumb(bytes: &[u8], max_px: u32) -> Option<tiny_skia::Pixmap> {
    let src = tiny_skia::Pixmap::decode_png(bytes).ok()?;
    let w = src.width();
    let h = src.height();
    if w == 0 || h == 0 {
        return None;
    }
    if max_px < 1 || (w <= max_px && h <= max_px) {
        return Some(src);
    }
    let cap = u64::from(max_px);
    let k = u32::try_from((u64::from(w.max(h)) + cap - 1) / cap).ok()?;
    if k <= 1 {
        return Some(src);
    }
    take_every(&src, k)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handler {
    pub desktop_id: String,
    pub name: String,
    pub exec: String,
    pub icon: String,
    pub mimes: Vec<String>,
}

/// (приложение по умолчанию, остальные по MIME). mimeapps — текст mimeapps.list.
pub fn handlers_for(mime: &str, mimeapps: &str, apps: &[Handler]) -> (Option<Handler>, Vec<Handler>) {
    let defaults = section_ids(mimeapps, "[Default Applications]", mime);
    let added = section_ids(mimeapps, "[Added Associations]", mime);
    // Первый известный id из Default. Пустой mimes не отменяет запись: доверяем mimeapps.
    let default = defaults.iter().find_map(|id| find_app(apps, id).cloned());

    let mut rest = Vec::new();
    for app in apps {
        if app.mimes.iter().any(|m| m == mime) {
            push_unique(&mut rest, &default, app);
        }
    }
    for id in &added {
        if let Some(app) = find_app(apps, id) {
            push_unique(&mut rest, &default, app);
        }
    }
    (default, rest)
}

/// Каталог: dolphin, если exec None, иначе argv из exec. Файл: xdg-open, либо exec с заменой %f/%F/%u/%U.
pub fn argv_open(path: &str, is_dir: bool, exec: Option<&str>) -> Vec<String> {
    match exec {
        None if is_dir => vec!["dolphin".to_string(), path.to_string()],
        None => vec!["xdg-open".to_string(), path.to_string()],
        Some(exec) => argv_from_exec(exec, path),
    }
}

fn base_name(name: &str) -> &str {
    let name = name.trim_end_matches('/');
    match name.rsplit_once('/') {
        Some((_, tail)) => tail,
        None => name,
    }
}

fn extension(name: &str) -> String {
    let base = base_name(name);
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_lowercase(),
        _ => String::new(),
    }
}

fn kind(ext: &str) -> (&'static str, &'static str) {
    match ext {
        "png" | "webp" | "gif" => ("image/png", "image-x-generic"),
        "jpg" | "jpeg" => ("image/jpeg", "image-x-generic"),
        "txt" | "md" => ("text/plain", "text-x-generic"),
        "pdf" => ("application/pdf", "application-pdf"),
        "desktop" => ("application/x-desktop", "application-x-desktop"),
        "mp4" | "mkv" | "webm" => ("video/mp4", "video-x-generic"),
        "mp3" | "ogg" | "flac" => ("audio/mpeg", "audio-x-generic"),
        "zip" | "tar" | "gz" | "7z" => ("application/zip", "package-x-generic"),
        _ => ("application/octet-stream", "unknown"),
    }
}

fn folder_icon(name: &str) -> &'static str {
    match base_name(name).to_lowercase().as_str() {
        "видео" | "videos" | "video" => "folder-videos",
        "документы" | "documents" => "folder-documents",
        "загрузки" | "downloads" => "folder-downloads",
        "музыка" | "music" => "folder-music",
        "изображения" | "images" | "pictures" | "картинки" => "folder-images",
        "рабочий стол" | "desktop" => "folder-desktop",
        _ => "inode-directory",
    }
}

fn take_every(src: &tiny_skia::Pixmap, k: u32) -> Option<tiny_skia::Pixmap> {
    let w = src.width();
    let h = src.height();
    let nw = div_ceil(w, k)?;
    let nh = div_ceil(h, k)?;
    let mut dst = tiny_skia::Pixmap::new(nw, nh)?;
    let sp = src.pixels();
    let dp = dst.pixels_mut();
    for y in 0..nh {
        let sy = y.checked_mul(k)?;
        for x in 0..nw {
            let sx = x.checked_mul(k)?;
            let si = (sy as usize).checked_mul(w as usize)?.checked_add(sx as usize)?;
            let di = (y as usize).checked_mul(nw as usize)?.checked_add(x as usize)?;
            dp[di] = sp.get(si).copied()?;
        }
    }
    Some(dst)
}

fn div_ceil(n: u32, k: u32) -> Option<u32> {
    let k = u64::from(k);
    if k == 0 {
        return None;
    }
    u32::try_from((u64::from(n) + k - 1) / k).ok()
}

fn section_ids(text: &str, section: &str, mime: &str) -> Vec<String> {
    let mut in_sec = false;
    let mut ids: Option<Vec<String>> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            in_sec = t == section;
            continue;
        }
        if !in_sec {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else { continue };
        if k.trim() != mime {
            continue;
        }
        ids = Some(split_ids(v));
    }
    ids.unwrap_or_default()
}

fn split_ids(value: &str) -> Vec<String> {
    value.split(';').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

fn id_stem(id: &str) -> &str {
    let id = id.trim().trim_end_matches(';');
    id.strip_suffix(".desktop").unwrap_or(id)
}

fn same_id(a: &str, b: &str) -> bool {
    let a = id_stem(a);
    let b = id_stem(b);
    !a.is_empty() && a == b
}

fn find_app<'a>(apps: &'a [Handler], id: &str) -> Option<&'a Handler> {
    apps.iter().find(|a| same_id(&a.desktop_id, id))
}

fn push_unique(rest: &mut Vec<Handler>, default: &Option<Handler>, app: &Handler) {
    if default.as_ref().is_some_and(|d| same_id(&d.desktop_id, &app.desktop_id)) {
        return;
    }
    if rest.iter().any(|e| same_id(&e.desktop_id, &app.desktop_id)) {
        return;
    }
    rest.push(app.clone());
}

fn argv_from_exec(exec: &str, path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut saw = false;
    for tok in exec.split_whitespace() {
        if matches!(tok, "%f" | "%F" | "%u" | "%U") {
            out.push(path.to_string());
            saw = true;
        } else {
            out.push(tok.to_string());
        }
    }
    if !saw {
        out.push(path.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::desk_types::FolderColor;

    fn handler(id: &str, name: &str, mimes: &[&str]) -> Handler {
        Handler {
            desktop_id: id.into(),
            name: name.into(),
            exec: format!("{name} %f"),
            icon: id.into(),
            mimes: mimes.iter().copied().map(str::to_string).collect(),
        }
    }

    #[test]
    fn mime_and_file_icons() {
        let cases = [
            ("a.png", "image/png", "image-x-generic"),
            ("a.JPG", "image/jpeg", "image-x-generic"),
            ("a.jpeg", "image/jpeg", "image-x-generic"),
            ("a.webp", "image/png", "image-x-generic"),
            ("a.gif", "image/png", "image-x-generic"),
            ("a.txt", "text/plain", "text-x-generic"),
            ("a.md", "text/plain", "text-x-generic"),
            ("a.pdf", "application/pdf", "application-pdf"),
            ("a.desktop", "application/x-desktop", "application-x-desktop"),
            ("a.mp4", "video/mp4", "video-x-generic"),
            ("a.mkv", "video/mp4", "video-x-generic"),
            ("a.webm", "video/mp4", "video-x-generic"),
            ("a.mp3", "audio/mpeg", "audio-x-generic"),
            ("a.ogg", "audio/mpeg", "audio-x-generic"),
            ("a.flac", "audio/mpeg", "audio-x-generic"),
            ("a.zip", "application/zip", "package-x-generic"),
            ("a.tar", "application/zip", "package-x-generic"),
            ("archive.tar.gz", "application/zip", "package-x-generic"),
            ("a.7z", "application/zip", "package-x-generic"),
            ("README", "application/octet-stream", "unknown"),
            ("image.png.bak", "application/octet-stream", "unknown"),
            ("dir.mp4/a.txt", "text/plain", "text-x-generic"),
            ("dir/sub/photo.PNG", "image/png", "image-x-generic"),
            (".hidden", "application/octet-stream", "unknown"),
        ];
        for (name, mime, icon) in cases {
            assert_eq!(mime_of(name, false), mime, "{name}");
            assert_eq!(icon_for(name, false, Some(FolderColor::Red)), icon, "{name}");
        }
        assert_eq!(mime_of("Videos", true), "inode/directory");
        assert_eq!(mime_of("/home/u/a.txt", true), "inode/directory");
        assert_eq!(icon_for("Desktop", false, None), "unknown");
    }

    #[test]
    fn folder_icons_and_colors() {
        assert_eq!(icon_for("misc", true, None), "inode-directory");
        assert_eq!(icon_for("misc", true, Some(FolderColor::Red)), "inode-directory-red");
        assert_eq!(icon_for("/home/u/Videos", true, None), "folder-videos");
        assert_eq!(icon_for("ВИДЕО", true, Some(FolderColor::Yellow)), "folder-videos-yellow");
        assert_eq!(icon_for("Video", true, Some(FolderColor::Orange)), "folder-videos-orange");
        assert_eq!(icon_for("Документы", true, Some(FolderColor::Green)), "folder-documents-green");
        assert_eq!(icon_for("documents", true, None), "folder-documents");
        assert_eq!(icon_for("Загрузки", true, Some(FolderColor::Blue)), "folder-downloads-blue");
        assert_eq!(icon_for("Downloads", true, None), "folder-downloads");
        assert_eq!(icon_for("Музыка", true, None), "folder-music");
        assert_eq!(icon_for("Music", true, Some(FolderColor::Red)), "folder-music-red");
        assert_eq!(icon_for("Изображения", true, None), "folder-images");
        assert_eq!(icon_for("Images", true, None), "folder-images");
        assert_eq!(icon_for("Pictures", true, Some(FolderColor::Yellow)), "folder-images-yellow");
        assert_eq!(icon_for("Картинки", true, None), "folder-images");
        assert_eq!(icon_for("Рабочий стол", true, Some(FolderColor::Green)), "folder-desktop-green");
        assert_eq!(icon_for("/home/u/Desktop/", true, None), "folder-desktop");
        assert_eq!(icon_for("Desktop", true, Some(FolderColor::Orange)), "folder-desktop-orange");
    }

    #[test]
    fn mimeapps_default_and_second() {
        let apps = vec![
            handler("gwenview.desktop", "Gwenview", &["image/png"]),
            handler("custom.desktop", "Custom", &[]),
            handler("okular.desktop", "Okular", &["application/pdf"]),
            handler("kate", "Kate", &["text/plain", "application/pdf"]),
        ];
        let list = "\
# user
[Default Applications]
text/plain=kate.desktop;
application/pdf=missing.desktop;custom.desktop;okular.desktop;

[Added Associations]
application/pdf=gwenview.desktop;kate.desktop;ghost.desktop;

[Removed Associations]
application/pdf=okular.desktop;
";
        let (def, rest) = handlers_for("application/pdf", list, &apps);
        assert_eq!(def.unwrap().desktop_id, "custom.desktop");
        let ids: Vec<&str> = rest.iter().map(|h| h.desktop_id.as_str()).collect();
        assert_eq!(ids, vec!["okular.desktop", "kate", "gwenview.desktop"]);

        let (text_def, text_rest) = handlers_for("text/plain", list, &apps);
        assert_eq!(text_def.unwrap().name, "Kate");
        assert!(text_rest.is_empty());

        let (none, only) = handlers_for("image/png", "", &apps);
        assert!(none.is_none());
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].desktop_id, "gwenview.desktop");
    }

    #[test]
    fn argv_percent_and_xdg_and_dolphin() {
        assert_eq!(argv_open("/tmp/a.pdf", false, None), vec!["xdg-open".to_string(), "/tmp/a.pdf".to_string()]);
        assert_eq!(argv_open("/home/u/Мои файлы/a.pdf", false, Some("okular %f")), vec![
            "okular".to_string(),
            "/home/u/Мои файлы/a.pdf".to_string(),
        ]);
        assert_eq!(argv_open("/p", false, Some("app %F %u %U")), vec![
            "app".to_string(),
            "/p".to_string(),
            "/p".to_string(),
            "/p".to_string(),
        ]);
        assert_eq!(argv_open("/p", false, Some("okular")), vec!["okular".to_string(), "/p".to_string()]);
        assert_eq!(argv_open("/home/u/Документы", true, None), vec![
            "dolphin".to_string(),
            "/home/u/Документы".to_string(),
        ]);
        assert_eq!(argv_open("/d", true, Some("dolphin %u")), vec!["dolphin".to_string(), "/d".to_string()]);
        assert_eq!(argv_open("/d", true, Some("nemo")), vec!["nemo".to_string(), "/d".to_string()]);
    }

    #[test]
    fn png_thumb_shrinks_2x2_to_1x1() {
        let mut pm = tiny_skia::Pixmap::new(2, 2).expect("pixmap");
        pm.fill(tiny_skia::Color::from_rgba8(12, 34, 56, 255));
        let px = pm.pixels_mut();
        px[0] = tiny_skia::PremultipliedColorU8::from_rgba(10, 20, 30, 255).expect("px");
        px[3] = tiny_skia::PremultipliedColorU8::from_rgba(9, 8, 7, 255).expect("px");
        let bytes = pm.encode_png().expect("png");
        assert!(png_thumb(&[], 1).is_none());
        assert!(png_thumb(b"not-a-png", 8).is_none());
        let full = png_thumb(&bytes, 2).expect("full");
        assert_eq!((full.width(), full.height()), (2, 2));
        let thumb = png_thumb(&bytes, 1).expect("thumb");
        assert_eq!((thumb.width(), thumb.height()), (1, 1));
        assert_eq!(thumb.pixel(0, 0), full.pixel(0, 0));
        assert_ne!(thumb.pixel(0, 0), full.pixel(1, 1));
        assert!(png_thumb(&bytes, 0).is_some());
    }
}

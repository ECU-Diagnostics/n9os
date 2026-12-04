// Тип файла по имени и имя значка темы Breeze. Без внешних крейтов: таблица shared-mime-info (globs2),
// если она есть в системе, плюс встроенный минимум на случай её отсутствия.
use std::collections::HashMap;
use std::sync::OnceLock;

struct Globs {
    ext: HashMap<String, (u32, String)>,
    exact: HashMap<String, String>,
}

const BUILTIN: &[(&str, &str)] = &[
    ("txt", "text/plain"), ("log", "text/plain"), ("md", "text/markdown"), ("markdown", "text/markdown"),
    ("html", "text/html"), ("htm", "text/html"), ("css", "text/css"), ("csv", "text/csv"),
    ("json", "application/json"), ("xml", "application/xml"), ("rs", "text/rust"), ("py", "text/x-python"),
    ("c", "text/x-csrc"), ("h", "text/x-chdr"), ("cpp", "text/x-c++src"), ("sh", "application/x-shellscript"),
    ("js", "text/javascript"), ("toml", "application/toml"), ("yaml", "application/yaml"), ("yml", "application/yaml"),
    ("png", "image/png"), ("jpg", "image/jpeg"), ("jpeg", "image/jpeg"), ("gif", "image/gif"),
    ("webp", "image/webp"), ("bmp", "image/bmp"), ("svg", "image/svg+xml"), ("ico", "image/vnd.microsoft.icon"),
    ("mp3", "audio/mpeg"), ("ogg", "audio/ogg"), ("opus", "audio/ogg"), ("flac", "audio/flac"),
    ("wav", "audio/x-wav"), ("m4a", "audio/mp4"), ("aac", "audio/aac"),
    ("mp4", "video/mp4"), ("mkv", "video/x-matroska"), ("webm", "video/webm"), ("avi", "video/x-msvideo"),
    ("mov", "video/quicktime"), ("3gp", "video/3gpp"),
    ("pdf", "application/pdf"), ("zip", "application/zip"), ("gz", "application/gzip"),
    ("tar", "application/x-tar"), ("xz", "application/x-xz"), ("7z", "application/x-7z-compressed"),
    ("rar", "application/vnd.rar"), ("deb", "application/vnd.debian.binary-package"),
    ("apk", "application/vnd.android.package-archive"), ("iso", "application/x-cd-image"),
    ("doc", "application/msword"), ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("xls", "application/vnd.ms-excel"), ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("ppt", "application/vnd.ms-powerpoint"), ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("odt", "application/vnd.oasis.opendocument.text"), ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("epub", "application/epub+zip"), ("desktop", "application/x-desktop"), ("so", "application/x-sharedlib"),
];

fn globs() -> &'static Globs {
    static G: OnceLock<Globs> = OnceLock::new();
    G.get_or_init(|| {
        let mut g = Globs { ext: HashMap::new(), exact: HashMap::new() };
        for (e, m) in BUILTIN {
            g.ext.insert((*e).to_string(), (0, (*m).to_string()));
        }
        let path = format!("{}/usr/share/mime/globs2", crate::root());
        if let Ok(t) = std::fs::read_to_string(path) {
            for line in t.lines() {
                if line.starts_with('#') {
                    continue;
                }
                let mut p = line.splitn(4, ':');
                let (Some(w), Some(m), Some(pat)) = (p.next(), p.next(), p.next()) else { continue };
                let w: u32 = w.parse().unwrap_or(50);
                if let Some(ext) = pat.strip_prefix("*.") {
                    if ext.chars().any(|c| matches!(c, '*' | '?' | '[')) {
                        continue;
                    }
                    let k = ext.to_lowercase();
                    if g.ext.get(&k).map(|(ow, _)| *ow <= w).unwrap_or(true) {
                        g.ext.insert(k, (w, m.to_string()));
                    }
                } else if !pat.chars().any(|c| matches!(c, '*' | '?' | '[')) {
                    g.exact.insert(pat.to_string(), m.to_string());
                }
            }
        }
        g
    })
}

/// MIME по имени файла (самое длинное совпавшее расширение: `a.tar.gz` → gzip-архив tar).
pub fn mime_of(name: &str) -> String {
    let g = globs();
    if let Some(m) = g.exact.get(name) {
        return m.clone();
    }
    let lower = name.to_lowercase();
    let mut start = 0;
    while let Some(p) = lower[start..].find('.') {
        let ext = &lower[start + p + 1..];
        if !ext.is_empty() {
            if let Some((_, m)) = g.ext.get(ext) {
                return m.clone();
            }
        }
        start += p + 1;
    }
    "application/octet-stream".to_string()
}

pub fn is_image_thumbable(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".png") || l.ends_with(".jpg") || l.ends_with(".jpeg") || l.ends_with(".jpe")
}

/// Цепочка имён значков от точного к общему: `text/markdown` → text-markdown, text-x-generic, unknown.
pub fn icon_chain(mime: &str, executable: bool) -> Vec<String> {
    let mut v = vec![mime.replace('/', "-")];
    let top = mime.split('/').next().unwrap_or("");
    match top {
        "text" => v.push("text-x-generic".into()),
        "image" => v.push("image-x-generic".into()),
        "audio" => v.push("audio-x-generic".into()),
        "video" => v.push("video-x-generic".into()),
        _ => {}
    }
    if mime.ends_with("+xml") {
        v.push("text-xml".into());
    }
    if mime == "application/zip" || mime.contains("compressed") || mime.contains("x-tar") {
        v.push("application-x-archive".into());
    }
    if executable {
        v.push("application-x-executable".into());
    }
    v.push("application-octet-stream".into());
    v.push("unknown".into());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_by_extension_and_compound() {
        assert_eq!(mime_of("a.PNG"), "image/png");
        assert_eq!(mime_of("отчёт.pdf"), "application/pdf");
        assert!(mime_of("архив.tar.gz").contains("tar") || mime_of("архив.tar.gz").contains("gzip"));
        assert_eq!(mime_of("noext"), "application/octet-stream");
        assert_eq!(mime_of(".hidden.txt"), "text/plain");
    }

    #[test]
    fn chain_goes_specific_to_generic() {
        let c = icon_chain("text/markdown", false);
        assert_eq!(c[0], "text-markdown");
        assert_eq!(c[1], "text-x-generic");
        assert!(icon_chain("application/x-sharedlib", true).contains(&"application-x-executable".to_string()));
    }

    #[test]
    fn thumbable_only_png_jpeg() {
        assert!(is_image_thumbable("A.JPG") && is_image_thumbable("b.png"));
        assert!(!is_image_thumbable("c.gif") && !is_image_thumbable("d.txt"));
    }
}

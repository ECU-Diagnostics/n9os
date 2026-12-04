//! Тема, палитра, хоткеи, URI-list и подписи файлов. Без UI и без открытия файлов.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pal {
    pub bg: [u8; 3],
    pub tile: [u8; 3],
    pub text: [u8; 3],
    pub text2: [u8; 3],
    pub accent: [u8; 3],
    pub on: [u8; 3],
    pub border: [u8; 3],
    pub danger: [u8; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAct {
    Copy,
    Cut,
    Paste,
    Undo,
    SelectAll,
    Rename,
    Delete,
    AltTab,
    SuperHome,
    Duplicate,
    InvertSel,
}

/// Последнее присваивание `dark` побеждает. Нет ключа → false.
/// Комментарий после `#` отрезается простым `split`, без учёта кавычек.
pub fn theme_is_dark(body: &str) -> bool {
    let mut dark = false;
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "dark" {
            continue;
        }
        let value = value.split('#').next().unwrap_or("").trim();
        dark = value == "true";
    }
    dark
}

pub fn palette(dark: bool) -> Pal {
    if dark {
        Pal {
            bg: [0x1b, 0x1b, 0x1f],
            tile: [0x2b, 0x2d, 0x31],
            text: [0xe3, 0xe2, 0xe6],
            text2: [0xc4, 0xc6, 0xd0],
            accent: [0x3d, 0xae, 0xe9],
            on: [0x1d, 0x4f, 0x70],
            border: [0x3a, 0x3d, 0x41],
            danger: [0xff, 0xb4, 0xab],
        }
    } else {
        Pal {
            bg: [0xef, 0xf0, 0xf1],
            tile: [0xfc, 0xfc, 0xfc],
            text: [0x23, 0x26, 0x29],
            text2: [0x7f, 0x8c, 0x8d],
            accent: [0x3d, 0xae, 0xe9],
            on: [0xb3, 0xdc, 0xf4],
            border: [0xd4, 0xd6, 0xd8],
            danger: [0xda, 0x44, 0x53],
        }
    }
}

/// key — имя клавиши: "c","v","x","z","a","d","F2","Delete","Tab","Super_L","Super_R".
/// Регистр буквы не важен. super_key — зажат Super/Meta.
pub fn key_act(ctrl: bool, alt: bool, shift: bool, super_key: bool, key: &str) -> Option<KeyAct> {
    if ctrl && !alt && !super_key {
        let lower = key.to_ascii_lowercase();
        match (shift, lower.as_str()) {
            (false, "c") => return Some(KeyAct::Copy),
            (false, "x") => return Some(KeyAct::Cut),
            (false, "v") => return Some(KeyAct::Paste),
            (false, "z") => return Some(KeyAct::Undo),
            (false, "a") => return Some(KeyAct::SelectAll),
            (true, "a") => return Some(KeyAct::InvertSel),
            (false, "d") => return Some(KeyAct::Duplicate),
            _ => {}
        }
    }
    if !ctrl && !alt && !shift && !super_key {
        if key == "F2" {
            return Some(KeyAct::Rename);
        }
        if key == "Delete" || key == "Del" {
            return Some(KeyAct::Delete);
        }
    }
    if alt && !ctrl && !super_key && key == "Tab" {
        return Some(KeyAct::AltTab);
    }
    if super_key && !ctrl && !alt && (key.is_empty() || key == "Super_L" || key == "Super_R") {
        return Some(KeyAct::SuperHome);
    }
    None
}

pub fn encode_uri_list(paths: &[String]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for path in paths {
        out.push_str("file://");
        percent_encode_into(path, &mut out);
        out.push_str("\r\n");
    }
    out
}

pub fn decode_uri_list(s: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in s.split(|c| c == '\n' || c == '\r') {
        if line.is_empty() {
            continue;
        }
        let path = line.strip_prefix("file://").unwrap_or(line);
        paths.push(percent_decode(path));
    }
    paths
}

/// Подпись файла: расширение остаётся видимым. Если имя длиннее max_chars (в символах, не байтах),
/// режь середину основы многоточием …, расширение целиком в конце.
/// max_chars < 4 → вернуть имя как есть. Каталог без точки не считается расширением.
/// "archive.tar.gz" — расширение ".gz" (последняя точка).
pub fn fit_name(name: &str, max_chars: usize) -> String {
    if max_chars < 4 || name.chars().count() <= max_chars {
        return name.to_string();
    }
    let (stem, ext) = stem_ext(name);
    let ext_len = ext.chars().count();
    // Расширение не короче лимита: места на основу и «…» нет.
    if ext_len >= max_chars {
        return tail_chars(name, max_chars);
    }
    let budget = max_chars - ext_len;
    let left = budget / 2;
    let right = budget - left - 1;
    let stem_len = stem.chars().count();
    let mut out = String::new();
    out.extend(stem.chars().take(left));
    out.push('…');
    if right > 0 {
        out.extend(stem.chars().skip(stem_len - right));
    }
    out.push_str(ext);
    out
}

fn stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

fn tail_chars(s: &str, n: usize) -> String {
    let skip = s.chars().count().saturating_sub(n);
    s.chars().skip(skip).collect()
}

fn is_unreserved(b: u8) -> bool {
    matches!(
        b,
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/'
    )
}

fn percent_encode_into(path: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in path.as_bytes() {
        if is_unreserved(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Битый `%`: если дальше нет двух hex-символов, эти два символа пропускаются.
/// Неполной последовательности в конце не хватает пары — она остаётся как есть.
fn percent_decode(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut bytes: Vec<u8> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' && i + 2 < chars.len() {
            let h1 = ascii_hex(chars[i + 1]);
            let h2 = ascii_hex(chars[i + 2]);
            if let (Some(h1), Some(h2)) = (h1, h2) {
                bytes.push((h1 << 4) | h2);
            }
            i += 3;
            continue;
        }
        let mut buf = [0u8; 4];
        bytes.extend_from_slice(chars[i].encode_utf8(&mut buf).as_bytes());
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn ascii_hex(c: char) -> Option<u8> {
    if c.is_ascii() {
        hex_val(c as u8)
    } else {
        None
    }
}

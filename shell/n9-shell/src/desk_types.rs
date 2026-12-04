// Общие типы стола, меню и навигации. Модуль без Shell и без рисования.
// Ключ `desktop_mode` в shell.toml читает L5 как одноэлементный список.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Android,
    Grid,
    Live,
}

impl Mode {
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "grid" => Mode::Grid,
            "live" => Mode::Live,
            _ => Mode::Android,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderColor {
    Red,
    Yellow,
    Orange,
    Green,
    Blue,
}

impl FolderColor {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "red" => Some(Self::Red),
            "yellow" => Some(Self::Yellow),
            "orange" => Some(Self::Orange),
            "green" => Some(Self::Green),
            "blue" => Some(Self::Blue),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Yellow => "yellow",
            Self::Orange => "orange",
            Self::Green => "green",
            Self::Blue => "blue",
        }
    }
}

/// Запись каталога или ярлыка. `key` стабилен: `app:<desktop-id>` или `file:<abs-path>`.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub key: String,
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_app: bool,
    pub mime: String,
    pub icon: String,
    pub size: u64,
    pub mtime: i64,
    pub color: Option<FolderColor>,
    pub children: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveView {
    Icons,
    Compact,
    Tree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Type,
    Date,
    Size,
}

/// Какой слой закрывает Back. Шторка выше задач.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Shade,
    Recents,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavSnap {
    pub locked: bool,
    pub shade: f32,
    pub recents: f32,
}

pub const ROW_H: f32 = 48.0;
pub const ICON_MIN: f32 = 16.0;
pub const ICON_MAX: f32 = 256.0;
pub const GRID_PER: usize = 16;

pub fn clamp_icon(px: f32) -> f32 {
    if !px.is_finite() {
        return 48.0;
    }
    px.clamp(ICON_MIN, ICON_MAX)
}

/// Первое значение `desktop_mode = ["…"]`. Чужие ключи (`hidden`) не читаются.
/// Нет ключа, пустой список или неизвестное слово — Android.
pub fn mode_from_toml(txt: &str) -> Mode {
    let mut key: Option<String> = None;
    let mut buf = String::new();
    for raw in txt.lines() {
        let mut line = String::new();
        let mut inq = false;
        for c in raw.chars() {
            if c == '"' {
                inq = !inq;
            }
            if c == '#' && !inq {
                break;
            }
            line.push(c);
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if key.is_none() {
            if let Some((k, v)) = line.split_once('=') {
                key = Some(k.trim().to_string());
                buf = v.trim().to_string();
            } else {
                continue;
            }
        } else {
            buf.push(' ');
            buf.push_str(line);
        }
        if buf.contains(']') {
            if key.as_deref() == Some("desktop_mode") {
                return Mode::parse(first_quoted(&buf).unwrap_or(""));
            }
            key = None;
            buf.clear();
        }
    }
    Mode::Android
}

fn first_quoted(buf: &str) -> Option<&str> {
    let mut chars = buf.char_indices();
    let start = loop {
        match chars.next() {
            Some((i, '"')) => break i + 1,
            Some(_) => {}
            None => return None,
        }
    };
    let rest = &buf[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_ignores_other_keys() {
        let t = r#"
hidden = ["cat:Development", "id:org.gnome.Console"]
dock = ["firefox", "n9-settings"]
desktop_mode = ["grid"]
"#;
        assert_eq!(mode_from_toml(t), Mode::Grid);
        assert_eq!(mode_from_toml("desktop_mode = [\"live\"]\n"), Mode::Live);
        assert_eq!(mode_from_toml("desktop_mode = [\"android\"]\n"), Mode::Android);
        assert_eq!(mode_from_toml("desktop_mode = [\"nope\"]\n"), Mode::Android);
        assert_eq!(mode_from_toml(""), Mode::Android);
        assert_eq!(mode_from_toml("hidden = [\"grid\"]\n"), Mode::Android);
        assert_eq!(mode_from_toml("# desktop_mode = [\"live\"]\ndesktop_mode = [\"grid\"]\n"), Mode::Grid);
    }

    #[test]
    fn icon_clamp() {
        assert_eq!(clamp_icon(8.0), 16.0);
        assert_eq!(clamp_icon(400.0), 256.0);
        assert_eq!(clamp_icon(48.0), 48.0);
        assert_eq!(clamp_icon(f32::NAN), 48.0);
    }
}

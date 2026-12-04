//! Имена из vCard: локальные `n9/contacts` и KPeople. Только чтение, каталоги не создаём.
//! Номера в лог не пишутся. Вызывается из окна и демона, не из юнит-тестов базы.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use crate::phone;

/// Номер (как `phone::normalize`) → имя. Нет каталога — пустая карта.
pub fn load() -> HashMap<String, String> {
    let mut out = HashMap::new();
    for dir in dirs() {
        read_tree(&dir, &mut out, 0);
    }
    out
}

fn dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(d) = std::env::var_os("N9_DATA_DIR") {
        if !d.is_empty() {
            v.push(PathBuf::from(d).join("contacts"));
        }
    } else if let Some(h) = std::env::var_os("HOME") {
        if !h.is_empty() {
            v.push(PathBuf::from(h).join(".local/share/n9/contacts"));
        }
    }
    if let Some(d) = std::env::var_os("N9_KPEOPLE_DIR") {
        if !d.is_empty() {
            v.push(PathBuf::from(d));
            return v;
        }
    }
    let base = data_home().join("kpeoplevcard");
    v.push(base.clone());
    v.push(base.join("own"));
    v
}

fn data_home() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_DATA_HOME") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    if let Some(h) = std::env::var_os("HOME") {
        if !h.is_empty() {
            return PathBuf::from(h).join(".local/share");
        }
    }
    PathBuf::from(".local/share")
}

fn read_tree(dir: &Path, out: &mut HashMap<String, String>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let path = ent.path();
        if path.is_dir() {
            read_tree(&path, out, depth + 1);
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("vcf") || ext.eq_ignore_ascii_case("vcard") {
            if let Some((name, number)) = read_card(&path) {
                let key = phone::normalize(&number);
                if !key.is_empty() && !name.is_empty() {
                    out.entry(key).or_insert(name);
                }
            }
        }
    }
}

fn read_card(path: &Path) -> Option<(String, String)> {
    let file = File::open(path).ok()?;
    let mut name = String::new();
    let mut first = String::new();
    let mut cell = String::new();
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (prop, value) = split_prop(line);
        let prop_up = prop.to_ascii_uppercase();
        if prop_up.starts_with("FN") && name.is_empty() {
            name = value;
        } else if prop_up.starts_with("TEL") {
            if first.is_empty() {
                first = value.clone();
            }
            if prop_up.contains("CELL") || prop_up.contains("VOICE") {
                if cell.is_empty() {
                    cell = value;
                }
            }
        }
    }
    let number = if !cell.is_empty() { cell } else { first };
    if number.is_empty() {
        return None;
    }
    let name = if name.is_empty() { String::new() } else { name };
    Some((name, number))
}

fn split_prop(line: &str) -> (&str, String) {
    let Some((prop, val)) = line.split_once(':') else {
        return ("", String::new());
    };
    (prop, val.trim().to_string())
}

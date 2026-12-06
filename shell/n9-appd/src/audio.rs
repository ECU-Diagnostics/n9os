//! Кто сейчас играет звук: MPRIS (PlaybackStatus=Playing) и активные потоки PipeWire.
//! Результат — множество scope-юнитов. Дорого (D-Bus + `pw-dump`), поэтому вызывается
//! только для кандидатов в заморозку и кэшируется вызывающим.
use crate::cgroup::scope_of_pid;
use std::collections::BTreeSet;
use std::process::{Command, Stdio};

/// PID с активными потоками воспроизведения/записи (`Stream/*`, state running) из JSON `pw-dump`.
pub fn pw_stream_pids(json: &str) -> Vec<u32> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let Some(arr) = v.as_array() else { return Vec::new() };
    let mut out = Vec::new();
    for o in arr {
        if o.get("type").and_then(|t| t.as_str()) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let info = &o["info"];
        if info.get("state").and_then(|s| s.as_str()) != Some("running") {
            continue;
        }
        let props = &info["props"];
        if !props.get("media.class").and_then(|c| c.as_str()).is_some_and(|c| c.starts_with("Stream/")) {
            continue;
        }
        let pid = props.get("application.process.id").and_then(|p| p.as_u64().or_else(|| p.as_str().and_then(|s| s.parse().ok())));
        if let Some(p) = pid {
            out.push(p as u32);
        }
    }
    out
}

fn pw_dump() -> Option<String> {
    // `timeout`: зависший PipeWire не должен подвесить демон.
    let o = Command::new("timeout").args(["2", "pw-dump", "--no-colors"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Потолок ответа плеера на `Get(PlaybackStatus)`. Замороженный процесс (cgroup.freeze) не
/// отвечает вовсе, а dbus-broker ответ не ограничивает: без потолка главный цикл демона
/// вставал навсегда (аудит 07.12, п. 3) — и разморозить приложение было уже некому.
pub const MPRIS_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(400);

/// Отдельное соединение для опроса плееров: у основного соединения демона свой
/// потолок не ставим, на нём висит интерфейс `org.n9.AppManager1` и SetQuiet.
pub fn mpris_conn() -> Option<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session().ok()?.method_timeout(MPRIS_TIMEOUT).build().ok()
}

/// Спрашивать ли плеер: процесс в замороженном scope не ответит (и звук не играет),
/// его пропускаем, не тратя потолок ожидания.
fn mpris_should_ask(scope: Option<&str>, frozen: &BTreeSet<String>) -> bool {
    !scope.is_some_and(|s| frozen.contains(s))
}

fn mpris_playing_pids(conn: &zbus::blocking::Connection, frozen: &BTreeSet<String>) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(conn) else { return out };
    let Ok(names) = dbus.list_names() else { return out };
    for n in names.iter().filter(|n| n.as_str().starts_with("org.mpris.MediaPlayer2.")) {
        // PID отвечает сама шина, не плеер: безопасно и для замороженного.
        let Ok(pid) = dbus.get_connection_unix_process_id(zbus::names::BusName::from(n.clone())) else { continue };
        if !mpris_should_ask(scope_of_pid(pid).as_deref(), frozen) {
            continue;
        }
        let Ok(p) = zbus::blocking::Proxy::new(conn, n.as_str(), "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2.Player") else { continue };
        if p.get_property::<String>("PlaybackStatus").is_ok_and(|s| s == "Playing") {
            out.push(pid);
        }
    }
    out
}

/// scope-юниты, играющие звук сейчас. `frozen` — замороженные scope, их плееры не спрашиваем.
pub fn playing_scopes(conn: Option<&zbus::blocking::Connection>, frozen: &BTreeSet<String>) -> BTreeSet<String> {
    let mut pids = conn.map(|c| mpris_playing_pids(c, frozen)).unwrap_or_default();
    if let Some(j) = pw_dump() {
        pids.extend(pw_stream_pids(&j));
    }
    pids.into_iter().filter_map(scope_of_pid).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_player_is_not_asked() {
        let frozen: BTreeSet<String> = ["app-mpv-1.scope".to_string()].into();
        assert!(!mpris_should_ask(Some("app-mpv-1.scope"), &frozen));
        assert!(mpris_should_ask(Some("app-firefox-2.scope"), &frozen));
        // не в scope приложения (служба, чужой процесс): спрашиваем с потолком ожидания
        assert!(mpris_should_ask(None, &frozen));
    }

    #[test]
    fn pw_dump_parse() {
        let j = r#"[
          {"id":1,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Stream/Output/Audio","application.process.id":4242}}},
          {"id":2,"type":"PipeWire:Interface:Node","info":{"state":"idle","props":{"media.class":"Stream/Output/Audio","application.process.id":7}}},
          {"id":3,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Audio/Sink"}}},
          {"id":4,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Stream/Input/Audio","application.process.id":"99"}}},
          {"id":5,"type":"PipeWire:Interface:Client","info":{"props":{"application.process.id":5}}}
        ]"#;
        assert_eq!(pw_stream_pids(j), vec![4242, 99]);
        assert!(pw_stream_pids("garbage").is_empty());
    }
}

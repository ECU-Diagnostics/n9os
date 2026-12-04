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

fn mpris_playing_pids(conn: &zbus::blocking::Connection) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(conn) else { return out };
    let Ok(names) = dbus.list_names() else { return out };
    for n in names.iter().filter(|n| n.as_str().starts_with("org.mpris.MediaPlayer2.")) {
        let Ok(p) = zbus::blocking::Proxy::new(conn, n.as_str(), "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2.Player") else { continue };
        let playing = p.get_property::<String>("PlaybackStatus").map(|s| s == "Playing").unwrap_or(false);
        if !playing {
            continue;
        }
        if let Ok(pid) = dbus.get_connection_unix_process_id(zbus::names::BusName::from(n.clone())) {
            out.push(pid);
        }
    }
    out
}

/// scope-юниты, играющие звук сейчас.
pub fn playing_scopes(conn: Option<&zbus::blocking::Connection>) -> BTreeSet<String> {
    let mut pids = conn.map(mpris_playing_pids).unwrap_or_default();
    if let Some(j) = pw_dump() {
        pids.extend(pw_stream_pids(&j));
    }
    pids.into_iter().filter_map(scope_of_pid).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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

//! Отладочный клиент: n9-notifyctl list|history | groups | dismiss ID|all | invoke ID ACTION | info ID | dnd [on|off]
use zbus::blocking::Connection;

type Row = (u32, String, String, String, String, Vec<String>, i64);

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let dest = std::env::var("N9_NOTIFY_DEST").unwrap_or_else(|_| "org.n9.Notifications1".into());
    let conn = Connection::session().unwrap_or_else(|e| die(&format!("нет шины: {e}")));
    let (p, i) = ("/org/n9/Notifications", "org.n9.Notifications1");
    match a.first().map(String::as_str) {
        Some("list") | Some("history") => {
            let r = conn.call_method(Some(dest.as_str()), p, Some(i), "List", &()).unwrap_or_else(|e| die(&e.to_string()));
            let rows: Vec<Row> = r.body().deserialize().unwrap_or_else(|e| die(&e.to_string()));
            if rows.is_empty() {
                println!("(пусто)");
            }
            for (id, app, icon, sum, body, acts, ts) in rows {
                println!("#{id} [{app}] {sum} | {body} | icon={icon} actions={acts:?} ts={ts}");
            }
        }
        Some("groups") => {
            let r = conn.call_method(Some(dest.as_str()), p, Some(i), "Groups", &()).unwrap_or_else(|e| die(&e.to_string()));
            let rows: Vec<(String, String, u32, Vec<u32>)> = r.body().deserialize().unwrap_or_else(|e| die(&e.to_string()));
            for (key, app, count, ids) in rows {
                let ids = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(",");
                println!("{count}\t{key}\t{app}\t{ids}");
            }
        }
        Some("dismiss") => match a.get(1).map(String::as_str) {
            Some("all") => {
                conn.call_method(Some(dest.as_str()), p, Some(i), "DismissAll", &()).unwrap_or_else(|e| die(&e.to_string()));
            }
            Some(id) => {
                let id: u32 = id.parse().unwrap_or_else(|_| die("id должен быть числом"));
                conn.call_method(Some(dest.as_str()), p, Some(i), "Dismiss", &(id,)).unwrap_or_else(|e| die(&e.to_string()));
            }
            None => die("dismiss ID|all"),
        },
        Some("invoke") => {
            let (Some(id), Some(act)) = (a.get(1), a.get(2)) else { die("invoke ID ACTION") };
            let id: u32 = id.parse().unwrap_or_else(|_| die("id должен быть числом"));
            conn.call_method(Some(dest.as_str()), p, Some(i), "Invoke", &(id, act.as_str())).unwrap_or_else(|e| die(&e.to_string()));
        }
        Some("info") => {
            let id: u32 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or_else(|| die("info ID"));
            let r = conn.call_method(Some(dest.as_str()), p, Some(i), "GetInfo", &(id,)).unwrap_or_else(|e| die(&e.to_string()));
            let v: (u8, String, String, String, String, bool) = r.body().deserialize().unwrap();
            println!("urgency={} category={} desktop-entry={} image={} app_icon={} resident={}", v.0, v.1, v.2, v.3, v.4, v.5);
        }
        Some("dnd") => {
            let props = "org.freedesktop.DBus.Properties";
            if let Some(v) = a.get(1) {
                let on = matches!(v.as_str(), "on" | "1" | "true");
                conn.call_method(Some(dest.as_str()), p, Some(props), "Set", &(i, "DoNotDisturb", zbus::zvariant::Value::from(on)))
                    .unwrap_or_else(|e| die(&e.to_string()));
            }
            let r = conn.call_method(Some(dest.as_str()), p, Some(props), "Get", &(i, "DoNotDisturb")).unwrap_or_else(|e| die(&e.to_string()));
            let v: zbus::zvariant::OwnedValue = r.body().deserialize().unwrap();
            println!("DoNotDisturb = {}", bool::try_from(v).unwrap_or(false));
        }
        _ => die("использование: n9-notifyctl list|history | groups | dismiss ID|all | invoke ID ACTION | info ID | dnd [on|off]"),
    }
}

fn die(m: &str) -> ! {
    eprintln!("n9-notifyctl: {m}");
    std::process::exit(1)
}

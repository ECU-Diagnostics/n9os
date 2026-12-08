//! n9-appd — менеджер приложений N9OS (аналог ActivityManager + lmkd).
//!
//! Учёт приложений по scope'ам `app-*.scope` в app.slice, предзапуск частых приложений
//! (скрытые окна — в n9-comp по метке `N9_PRELAUNCH`), заморозка фона через cgroup.freeze,
//! выгрузка при нехватке памяти (PSI + MemAvailable), cpu.weight/uclamp переднего плана.
//! Оболочка и композитор работают и без демона.
mod audio;
mod cgroup;
mod config;
mod dbus;
mod desktop;
mod policy;
mod sysinfo;
mod tap;
mod usage;

use dbus::{Msg, Row};
use policy::{id_matches, listed, App};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_secs(2);
/// Такт при погашенном экране: в кармане демон не будит процессор, шину и композитор раз в 2 с.
const TICK_DARK: Duration = Duration::from_secs(10);
/// Неизменный список «тихих» композитору подтверждаем не чаще (аренда у него `LEASE` = 60 с).
const QUIET_RENEW_MS: u64 = 10_000;
/// Метка ждёт появления scope столько, потом забывается.
const PENDING_MS: u64 = 30_000;
/// Не найден .desktop / не запустилось — не пробовать столько.
const FAIL_PAUSE_MS: u64 = 600_000;
const AUDIO_CACHE_MS: u64 = 5_000;
/// Сколько не морозить приложение, которому отправлен close (диалог «Сохранить?», выход Qt).
const CLOSING_MS: u64 = 20_000;

struct Tracked {
    scopes: Vec<cgroup::Scope>,
    app: App,
    killing: Option<u64>,
    /// Когда композитору сообщили «не шли этому клиенту события» (первая фаза заморозки).
    quiet_since: Option<u64>,
    weight: Option<u32>,
    last_state: String,
    /// До какого момента не морозить: окну отправлен close.
    closing_until: u64,
}

struct Daemon {
    cfg: config::Config,
    slice: PathBuf,
    t0: Instant,
    apps: BTreeMap<String, Tracked>,
    first_scan: bool,
    /// (токен, id, когда запущено) — предзапуски, чей scope ещё не появился.
    pending: Vec<(String, String, u64)>,
    prelaunched: Vec<String>,
    failed: Vec<(String, u64)>,
    fg: Option<String>,
    /// Оболочка хоть раз сообщила передний план. Пока нет (демон перезапустился при живой оболочке,
    /// оболочка упала) — фоновые не замораживаем: видимое окно можно принять за фон.
    fg_known: bool,
    taps: tap::TapTimer,
    last_prelaunch: u64,
    last_kill: Option<u64>,
    audio: Option<(u64, BTreeSet<String>)>,
    usage: usage::Usage,
    conn: zbus::blocking::Connection,
    /// Соединение для опроса MPRIS с коротким потолком ответа (`audio::MPRIS_TIMEOUT`).
    /// Создаётся при первой нужде.
    mpris: Option<zbus::blocking::Connection>,
    shared: Arc<dbus::Shared>,
    /// Композитору последний раз ушёл непустой список.
    quiet_sent: bool,
    /// Что и когда последний раз подтвердил композитор: неизменный список не шлём каждый такт.
    quiet_last: Option<(Vec<i32>, u64)>,
    /// Соединение для SetQuiet с потолком ответа `COMP_TIMEOUT` (зависший композитор не вешает демон).
    comp: Option<zbus::blocking::Connection>,
    /// Экран включён (по `ScreenOn` от n9-powerd; не знаем — считаем включённым).
    screen_on: bool,
}

const COMP_DEST: &str = "org.n9.Comp1";
const COMP_PATH: &str = "/org/n9/Comp";
const COMP_TIMEOUT: Duration = Duration::from_millis(1500);

fn now_ms(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

/// Имя scope как у оболочки (`n9-shell/src/sys.rs::scope_unit`), экземпляр — токен.
fn scope_unit(id: &str, token: &str) -> String {
    let mut clean: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':') { c } else { '_' }).collect();
    if clean.is_empty() {
        clean.push_str("app");
    }
    clean.truncate(120);
    format!("app-{clean}-{token}.scope")
}

/// `setsid -f systemd-run --user --scope … -- sh -c "exec <Exec>"`, как запускает оболочка.
fn spawn_scope(unit: &str, exec: &str, token: Option<&str>) -> bool {
    let mut c = std::process::Command::new("setsid");
    c.args(["-f", "systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=app.slice"])
        .arg(format!("--unit={unit}"))
        .args(["--", "sh", "-c"])
        .arg(format!("exec {exec}"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match token {
        Some(t) => c.env("N9_PRELAUNCH", t),
        None => c.env_remove("N9_PRELAUNCH"),
    };
    match c.spawn() {
        Ok(mut ch) => {
            std::thread::spawn(move || ch.wait());
            true
        }
        Err(e) => {
            eprintln!("n9-appd: запуск {unit}: {e}");
            false
        }
    }
}

impl Daemon {
    fn emit(&self, id: &str, state: &str) {
        let _ = self.conn.emit_signal(None::<&str>, dbus::PATH, dbus::IFACE, "StateChanged", &(id, state));
    }

    fn touchable(&self, id: &str) -> bool {
        !listed(&self.cfg.never_touch, id)
    }

    /// Сообщить композитору полный список PID «тихих» клиентов (замораживаемые и замороженные).
    /// Композитор перестаёт слать им frame callbacks/configure: иначе буфер сокета замороженного
    /// клиента переполняется и его отключают. Список — аренда: при изменении шлём сразу,
    /// неизменный подтверждаем раз в `QUIET_RENEW_MS`.
    /// false — композитор не ответил: заморозку начинать нельзя.
    fn sync_quiet(&mut self) -> bool {
        let pids = policy::merge_pids(
            self.apps
                .values()
                .filter(|t| t.quiet_since.is_some() || t.app.frozen)
                .map(|t| t.scopes.iter().flat_map(|s| cgroup::pids(&s.dir)).collect::<Vec<i32>>()),
        );
        if pids.is_empty() && !self.quiet_sent {
            return true;
        }
        let now = now_ms(self.t0);
        if !quiet_due(&pids, self.quiet_last.as_ref(), now) {
            return true;
        }
        if self.comp.is_none() {
            self.comp = comp_conn();
        }
        let ok = self.comp.as_ref().is_some_and(|c| call_comp_quiet(c, &pids));
        if ok {
            self.quiet_sent = !pids.is_empty();
            self.quiet_last = Some((pids, now));
        } else {
            self.quiet_last = None;
            // Шина могла перезапуститься: мёртвое соединение не держим, в следующий раз заведём новое.
            self.comp = None;
            eprintln!("n9-appd: композитор (org.n9.Comp1.SetQuiet) не ответил — заморозку не начинаю");
        }
        ok
    }

    fn unquiet(&mut self, key: &str) {
        if let Some(t) = self.apps.get_mut(key) {
            if t.quiet_since.take().is_some() {
                self.sync_quiet();
            }
        }
    }

    fn freeze(&mut self, key: &str, on: bool) {
        // Последний рубеж: защищённое не замораживаем ни при какой ошибке политики.
        if on && !self.touchable(key) {
            return;
        }
        let Some(t) = self.apps.get_mut(key) else { return };
        if t.app.frozen == on {
            return;
        }
        let ok = t.scopes.iter().all(|s| cgroup::set_frozen(&s.dir, on));
        t.app.frozen = on;
        if !on {
            t.quiet_since = None;
        }
        eprintln!("n9-appd: {} {key}{}", if on { "заморожено" } else { "разморожено" }, if ok { "" } else { " (ошибка записи cgroup.freeze)" });
        if !on {
            // Сначала разморозили, потом разрешили композитору слать: догонит configure и кадры.
            self.sync_quiet();
        }
    }

    fn audio_scopes(&mut self, now: u64) -> BTreeSet<String> {
        if let Some((at, s)) = &self.audio {
            if now < at + AUDIO_CACHE_MS {
                return s.clone();
            }
        }
        if self.mpris.is_none() {
            self.mpris = audio::mpris_conn();
        }
        let frozen: BTreeSet<String> = self
            .apps
            .values()
            .filter(|t| t.app.frozen)
            .flat_map(|t| t.scopes.iter().map(|s| s.unit.clone()))
            .collect();
        let s = audio::playing_scopes(self.mpris.as_ref(), &frozen);
        self.audio = Some((now, s.clone()));
        s
    }

    fn plays_audio(&mut self, key: &str, now: u64) -> bool {
        let set = self.audio_scopes(now);
        self.apps.get(key).is_some_and(|t| t.scopes.iter().any(|s| set.contains(&s.unit)))
    }

    /// Собрать scope'ы, обновить учёт.
    fn scan(&mut self, now: u64) {
        let mut groups: BTreeMap<String, Vec<cgroup::Scope>> = BTreeMap::new();
        for s in cgroup::scan(&self.slice) {
            if cgroup::populated(&s.dir) || !s.dir.join("cgroup.events").exists() {
                groups.entry(s.app_id.clone()).or_default().push(s);
            }
        }
        // Исчезнувшие.
        let gone: Vec<String> = self.apps.keys().filter(|k| !groups.contains_key(*k)).cloned().collect();
        for k in gone {
            self.apps.remove(&k);
            eprintln!("n9-appd: {k} завершилось");
            self.emit(&k, "gone");
        }
        // Повторный запуск замороженного (новый scope того же приложения): второй экземпляр зовёт первый
        // по D-Bus (n9-settings Open) — мороженый не ответит и окно не появится. Размораживаем.
        let mut relaunched = Vec::new();
        for (key, scopes) in groups {
            let tokens: Vec<String> = scopes.iter().filter_map(|s| cgroup::scope_instance(&s.unit).map(str::to_string)).collect();
            let new_warm = tokens.iter().any(|t| self.pending.iter().any(|(p, _, _)| p == t));
            for t in &tokens {
                if let Some(i) = self.pending.iter().position(|(p, _, _)| p == t) {
                    self.pending.remove(i);
                }
            }
            let mem = scopes.iter().map(|s| cgroup::memory(&s.dir)).sum();
            match self.apps.get_mut(&key) {
                Some(t) => {
                    if t.app.frozen && scopes.iter().any(|s| !t.scopes.iter().any(|o| o.unit == s.unit)) {
                        relaunched.push(key.clone());
                    }
                    t.scopes = scopes;
                    t.app.mem = mem;
                }
                None => {
                    let frozen = scopes.iter().any(|s| cgroup::is_frozen(&s.dir));
                    if !new_warm && !self.first_scan {
                        self.usage.bump(&key);
                    }
                    let app = App { id: key.clone(), warm: new_warm, frozen, bg_since: now, spawned: now, mem, ..Default::default() };
                    eprintln!("n9-appd: {key} запущено{}", if new_warm { " (предзапуск)" } else { "" });
                    if !new_warm && !frozen && !self.first_scan {
                        // Холодный запуск: тап ≈ создание cgroup (его mtime), а не момент опроса.
                        let age = scopes.iter().filter_map(|s| cgroup::age_ms(&s.dir)).min().unwrap_or(0);
                        self.taps.tap(&key, "cold", now.saturating_sub(age));
                    }
                    self.apps.insert(key.clone(), Tracked { scopes, app, killing: None, quiet_since: None, weight: None, last_state: String::new(), closing_until: 0 });
                    // Наследство прошлого запуска демона (упал, не успел разморозить).
                    if frozen && self.first_scan {
                        self.freeze(&key, false);
                    }
                }
            }
        }
        for k in relaunched {
            self.freeze(&k, false);
            if let Some(t) = self.apps.get_mut(&k) {
                t.app.bg_since = now;
            }
        }
        self.first_scan = false;
        self.pending.retain(|(_, _, at)| now < at + PENDING_MS);
        let fg = self.fg.clone();
        for t in self.apps.values_mut() {
            let is_fg = fg.as_deref().is_some_and(|f| id_matches(f, &t.app.id));
            if t.app.fg && !is_fg {
                t.app.bg_since = now;
            }
            if is_fg {
                t.app.last_fg = now;
            }
            t.app.fg = is_fg;
        }
    }

    fn apply_priorities(&mut self) {
        let p = self.cfg.priority.clone();
        if !p.enabled {
            return;
        }
        let keys: Vec<String> = self.apps.keys().cloned().collect();
        for k in keys {
            if !self.touchable(&k) {
                continue;
            }
            let t = self.apps.get_mut(&k).unwrap();
            let w = if t.app.fg { p.fg_weight } else { p.bg_weight };
            if t.weight == Some(w) {
                continue;
            }
            t.weight = Some(w);
            for s in &t.scopes {
                cgroup::set_weight(&s.dir, &s.unit, w);
                if p.fg_uclamp_min_pct > 0 {
                    cgroup::set_uclamp_min(&s.dir, if t.app.fg { p.fg_uclamp_min_pct } else { 0 });
                }
            }
        }
    }

    /// Знаем, какое приложение на переднем плане: оболочка сообщала, а непустой app_id опознан среди scope'ов.
    fn fg_trusted(&self) -> bool {
        policy::fg_trusted(self.fg_known, self.fg.as_deref(), self.apps.keys())
    }

    fn apply_freeze(&mut self, now: u64) {
        let keys: Vec<String> = self.apps.keys().cloned().collect();
        for k in &keys {
            let t = &self.apps[k];
            // Передний план всегда разморожен (переключение из «Недавних» и т. п.).
            if t.app.fg && t.app.frozen {
                self.freeze(k, false);
                continue;
            }
            if t.killing.is_some() || t.app.frozen {
                continue;
            }
            if now < t.closing_until {
                self.unquiet(k);
                continue;
            }
            // Передний план неизвестен или не опознан среди приложений — не гадаем, фон (не тёплое) не трогаем.
            let eligible = policy::should_freeze(&t.app, now, &self.cfg)
                && (t.app.warm || self.fg_trusted())
                && !(self.cfg.freeze.skip_audio && self.plays_audio(k, now));
            if !eligible {
                // Передумали (вернулось на передний план, заиграл звук) — композитору снова слать можно.
                self.unquiet(k);
                continue;
            }
            // Две фазы: сперва композитору («не шли события»), на следующем шаге — cgroup.freeze.
            match policy::freeze_step(self.apps[k].quiet_since, now) {
                policy::FreezeStep::Announce => {
                    self.apps.get_mut(k).unwrap().quiet_since = Some(now);
                    if !self.sync_quiet() {
                        self.apps.get_mut(k).unwrap().quiet_since = None;
                    }
                }
                policy::FreezeStep::Wait => {}
                policy::FreezeStep::Freeze => {
                    // Обновить список (у приложения могли появиться процессы) и только потом морозить.
                    if self.sync_quiet() {
                        self.freeze(k, true);
                    }
                }
            }
        }
    }

    fn lmk(&mut self, now: u64) {
        // Добить тех, кто не ушёл по SIGTERM.
        for t in self.apps.values() {
            if t.killing.is_some_and(|d| now >= d) {
                for s in &t.scopes {
                    cgroup::kill_all(&s.dir);
                }
            }
        }
        let avail = sysinfo::mem_available_mb();
        let psi = sysinfo::psi_memory();
        if !policy::pressure(avail, psi, &self.cfg) {
            return;
        }
        if self.last_kill.is_some_and(|l| now < l + self.cfg.lmk.cooldown_s * 1000) {
            return;
        }
        let keys: Vec<String> = self.apps.iter().filter(|(_, t)| t.killing.is_none()).map(|(k, _)| k.clone()).collect();
        let views: Vec<App> = keys.iter().map(|k| self.apps[k].app.clone()).collect();
        let audio = if self.cfg.freeze.skip_audio { self.audio_scopes(now) } else { BTreeSet::new() };
        let apps = &self.apps;
        let plays = |a: &App| apps.get(&a.id).is_some_and(|t| t.scopes.iter().any(|s| audio.contains(&s.unit)));
        let Some(i) = policy::pick_victim(&views, &plays, &self.cfg) else { return };
        let k = keys[i].clone();
        eprintln!("n9-appd: нехватка памяти (MemAvailable {avail:?} МБ, PSI {psi:?}) — выгружаю {k}");
        self.terminate(&k, now);
        self.last_kill = Some(now);
    }

    fn terminate(&mut self, key: &str, now: u64) {
        if !self.touchable(key) {
            return;
        }
        let timeout = self.cfg.lmk.kill_timeout_s * 1000;
        self.freeze(key, false);
        let Some(t) = self.apps.get_mut(key) else { return };
        for s in &t.scopes {
            cgroup::signal_all(&s.dir, libc::SIGTERM);
        }
        t.killing = Some(now + timeout);
    }

    fn prelaunch(&mut self, now: u64) {
        let p = self.cfg.prelaunch.clone();
        if !p.enabled || now < p.delay_s * 1000 || now < self.last_prelaunch + p.gap_s * 1000 {
            return;
        }
        if self.last_kill.is_some_and(|l| now < l + p.after_kill_pause_s * 1000) || !self.pending.is_empty() {
            return;
        }
        // Предыдущее тёплое ещё не нарисовало первый кадр — подождать.
        if self.apps.values().any(|t| t.app.warm && t.app.ready.is_none() && now < t.app.spawned + self.cfg.freeze.warm_fallback_s * 1000) {
            return;
        }
        let warm_now = self.apps.values().filter(|t| t.app.warm).count() + self.pending.len();
        if !policy::prelaunch_allowed(sysinfo::mem_available_mb(), sysinfo::battery(), sysinfo::psi_memory(), warm_now, &self.cfg) {
            return;
        }
        self.failed.retain(|(_, until)| now < *until);
        let cands = policy::candidates(&self.cfg, &self.usage.items);
        let mut busy: Vec<String> = self.apps.keys().cloned().collect();
        busy.extend(self.fg.iter().cloned());
        busy.extend(self.failed.iter().map(|(id, _)| id.clone()));
        let Some(id) = policy::choose_prelaunch(&cands, &busy, &self.prelaunched, &self.cfg) else { return };
        self.last_prelaunch = now;
        let Some(entry) = desktop::find(&id) else {
            eprintln!("n9-appd: предзапуск {id}: .desktop не найден");
            self.failed.push((id, now + FAIL_PAUSE_MS));
            return;
        };
        let token = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(now));
        let unit = scope_unit(&entry.id, &token);
        eprintln!("n9-appd: предзапуск {id} ({unit}): {}", entry.exec);
        if spawn_scope(&unit, &entry.exec, Some(&token)) {
            self.pending.push((token, id.clone(), now));
            self.prelaunched.push(id);
        } else {
            self.failed.push((id, now + FAIL_PAUSE_MS));
        }
    }

    fn state_of(t: &Tracked) -> &'static str {
        match (t.killing.is_some(), t.app.fg, t.app.warm, t.app.frozen) {
            (true, ..) => "killing",
            (_, true, ..) => "foreground",
            (_, _, true, true) => "warm-frozen",
            (_, _, true, false) => "warm",
            (_, _, false, true) => "frozen",
            _ => "background",
        }
    }

    fn publish(&mut self) {
        let mut rows: Vec<Row> = Vec::new();
        let mut changed = Vec::new();
        for (k, t) in self.apps.iter_mut() {
            let st = Self::state_of(t);
            if t.last_state != st {
                t.last_state = st.to_string();
                changed.push((k.clone(), st));
            }
            rows.push((k.clone(), st.to_string(), t.scopes.first().map(|s| s.unit.clone()).unwrap_or_default(), t.app.mem));
        }
        if let Ok(mut r) = self.shared.rows.lock() {
            *r = rows;
        }
        for (k, st) in changed {
            self.emit(&k, st);
        }
        self.usage.save();
    }

    fn tick(&mut self) {
        let now = now_ms(self.t0);
        self.scan(now);
        self.apply_priorities();
        self.apply_freeze(now);
        self.lmk(now);
        self.prelaunch(now);
        self.publish();
        // Аренда у композитора: подтверждать, пока есть кого беречь (`sync_quiet` сам решит, пора ли).
        if self.quiet_sent || self.apps.values().any(|t| t.app.frozen || t.quiet_since.is_some()) {
            self.sync_quiet();
        }
    }

    /// Ключи приложений, совпадающих с app_id окна.
    fn matching(&self, id: &str) -> Vec<String> {
        self.apps.keys().filter(|k| id_matches(k, id)).cloned().collect()
    }

    /// Оболочка показывает окно по тапу: запомнить вид и момент для «тап → окно», затем разморозить.
    fn shown(&mut self, id: &str, now: u64) {
        for k in self.matching(id) {
            if let Some(t) = self.apps.get(&k) {
                let kind = match (t.app.warm, t.app.frozen) {
                    (true, _) => "warm",
                    (_, true) => "frozen",
                    _ => "background",
                };
                self.taps.tap(&k, kind, now);
            }
        }
        self.shown_quiet(id);
    }

    fn shown_quiet(&mut self, id: &str) {
        for k in self.matching(id) {
            self.freeze(&k, false);
            if let Some(t) = self.apps.get_mut(&k) {
                if t.app.warm {
                    t.app.warm = false;
                    eprintln!("n9-appd: тёплое {k} показано");
                    self.usage.bump(&k);
                }
            }
        }
    }

    fn handle(&mut self, m: Msg) -> bool {
        let now = now_ms(self.t0);
        match m {
            Msg::Foreground(a) => {
                self.fg = (!a.is_empty()).then(|| a.clone());
                self.fg_known = true;
                if !a.is_empty() {
                    // Тап мог быть без Activate (смена окна жестом) — тогда измерения нет, только разморозка.
                    let pending = self.taps.shown(&a, now);
                    self.shown_quiet(&a);
                    if let Some((kind, ms)) = pending {
                        eprintln!("n9-appd: {}", tap::line(&a, kind, ms));
                    }
                }
            }
            Msg::Ready(a) => {
                for k in self.matching(&a) {
                    if let Some(t) = self.apps.get_mut(&k) {
                        if t.app.warm && t.app.ready.is_none() {
                            t.app.ready = Some(now);
                        }
                    }
                }
            }
            Msg::Activate(a) => self.shown(&a, now),
            Msg::ClosingPid(pid) => {
                let key = self.apps.iter().find(|(_, t)| t.scopes.iter().any(|s| cgroup::has_pid(&s.dir, pid))).map(|(k, _)| k.clone());
                match key {
                    Some(k) => {
                        eprintln!("n9-appd: {k} закрывается (pid {pid}) — разморожено, не морожу {} с", CLOSING_MS / 1000);
                        self.freeze(&k, false);
                        // в фазе Announce/Wait freeze(false) ничего не делает: снять «тишину» явно
                        self.unquiet(&k);
                        if let Some(t) = self.apps.get_mut(&k) {
                            t.app.bg_since = now;
                            t.closing_until = now + CLOSING_MS;
                        }
                    }
                    None => eprintln!("n9-appd: закрывается pid {pid} — не из app.slice, не трогаю"),
                }
            }
            Msg::Launch(a) => {
                if self.matching(&a).is_empty() {
                    if let Some(e) = desktop::find(&a) {
                        self.taps.tap(&a, "cold", now);
                        let token = format!("{:x}", now);
                        spawn_scope(&scope_unit(&e.id, &token), &e.exec, None);
                    }
                } else {
                    self.shown(&a, now);
                }
            }
            Msg::Kill(a) => {
                for k in self.matching(&a) {
                    if self.touchable(&k) {
                        self.terminate(&k, now);
                    }
                }
            }
            Msg::Pressure => {}
            Msg::Screen(on) => {
                if on != self.screen_on {
                    eprintln!("n9-appd: экран {}", if on { "включён" } else { "погашен" });
                }
                self.screen_on = on;
            }
            Msg::Quit => return false,
        }
        self.tick();
        true
    }

    fn thaw_all(&mut self) {
        let keys: Vec<String> = self.apps.keys().cloned().collect();
        for k in keys {
            self.freeze(&k, false);
        }
    }
}

/// Отдельное соединение для SetQuiet с потолком ответа: раньше на каждый вызов заводился
/// поток ОС, а при зависшем композиторе такие потоки копились.
fn comp_conn() -> Option<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session().ok()?.method_timeout(COMP_TIMEOUT).build().ok()
}

/// `org.n9.Comp1.SetQuiet(pids)`: зависший композитор держит не дольше `COMP_TIMEOUT`.
fn call_comp_quiet(conn: &zbus::blocking::Connection, pids: &[i32]) -> bool {
    conn.call_method(Some(COMP_DEST), COMP_PATH, Some(COMP_DEST), "SetQuiet", &(pids,)).is_ok()
}

/// Пора ли слать список композитору: изменился или пора подтвердить аренду.
fn quiet_due(pids: &[i32], last: Option<&(Vec<i32>, u64)>, now: u64) -> bool {
    match last {
        Some((sent, at)) => sent.as_slice() != pids || now >= at + QUIET_RENEW_MS,
        None => true,
    }
}

/// Такт демона: при погашенном экране реже.
fn tick_period(screen_on: bool) -> Duration {
    if screen_on { TICK } else { TICK_DARK }
}

/// Следить за `ScreenOn` у n9-powerd (PropertiesChanged), слать `Msg::Screen`.
/// n9-powerd ещё нет или шины нет — молчим: демон считает экран включённым (обычный такт).
fn spawn_screen_watch(tx: Sender<Msg>) {
    std::thread::spawn(move || {
        let Ok(conn) = zbus::blocking::Connection::session() else { return };
        let Ok(p) = zbus::blocking::Proxy::new(&conn, "org.n9.Power1", "/org/n9/Power", "org.n9.Power1") else { return };
        let changes = p.receive_property_changed::<bool>("ScreenOn");
        if let Ok(on) = p.get_property::<bool>("ScreenOn") {
            if tx.send(Msg::Screen(on)).is_err() {
                return;
            }
        }
        for ch in changes {
            if let Ok(on) = ch.get() {
                if tx.send(Msg::Screen(on)).is_err() {
                    return;
                }
            }
        }
    });
}

/// PSI-триггер: ядро будит, когда за 2 с набралось ≥150 мс ожидания памяти.
/// Непривилегированному окно должно быть кратно 2 с. Не вышло — главный цикл читает avg10 сам.
fn spawn_psi(tx: Sender<Msg>) {
    std::thread::spawn(move || {
        use std::os::fd::AsRawFd;
        let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open("/proc/pressure/memory") else { return };
        let fd = f.as_raw_fd();
        let trig = b"some 150000 2000000\0";
        if unsafe { libc::write(fd, trig.as_ptr() as *const libc::c_void, trig.len()) } < 0 {
            eprintln!("n9-appd: PSI-триггер недоступен ({}), только опрос", std::io::Error::last_os_error());
            return;
        }
        loop {
            let mut p = libc::pollfd { fd, events: libc::POLLPRI, revents: 0 };
            let r = unsafe { libc::poll(&mut p, 1, -1) };
            if r < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            if p.revents & libc::POLLERR != 0 {
                return;
            }
            if p.revents & libc::POLLPRI != 0 && tx.send(Msg::Pressure).is_err() {
                return;
            }
        }
    });
}

fn main() {
    let cfg = config::Config::load();
    eprintln!("n9-appd {} старт, config: {cfg:?}", env!("CARGO_PKG_VERSION"));
    let Some(slice) = cgroup::app_slice() else {
        eprintln!("n9-appd: не найден app.slice пользовательского systemd — выход");
        std::process::exit(1);
    };
    let (tx, rx) = channel::<Msg>();
    let shared = Arc::new(dbus::Shared { rows: Mutex::new(Vec::new()), never_touch: cfg.never_touch.clone() });
    let iface = dbus::AppManager { tx: Mutex::new(tx.clone()), shared: shared.clone() };
    let conn = zbus::blocking::connection::Builder::session()
        .and_then(|b| b.name(dbus::NAME))
        .and_then(|b| b.serve_at(dbus::PATH, iface))
        .and_then(|b| b.build())
        .unwrap_or_else(|e| {
            eprintln!("n9-appd: не удалось занять {}: {e}", dbus::NAME);
            std::process::exit(1);
        });
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut sigs = signal_hook::iterator::Signals::new([signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT]).expect("signals");
            if sigs.forever().next().is_some() {
                let _ = tx.send(Msg::Quit);
            }
        });
    }
    if cfg.lmk.enabled {
        spawn_psi(tx.clone());
    }
    spawn_screen_watch(tx.clone());
    drop(tx);

    let mut d = Daemon {
        cfg,
        slice,
        t0: Instant::now(),
        apps: BTreeMap::new(),
        first_scan: true,
        pending: Vec::new(),
        prelaunched: Vec::new(),
        failed: Vec::new(),
        fg: None,
        fg_known: false,
        taps: tap::TapTimer::default(),
        last_prelaunch: 0,
        last_kill: None,
        audio: None,
        usage: usage::Usage::load(),
        conn,
        mpris: None,
        shared,
        quiet_sent: false,
        quiet_last: None,
        comp: None,
        screen_on: true,
    };
    d.tick();
    let mut last_tick = Instant::now();
    loop {
        // Такт по часам, а не только по тишине в канале: частые сообщения не должны его
        // откладывать. Экран погашен — такт реже (TICK_DARK).
        let tick = tick_period(d.screen_on);
        let wait = tick.saturating_sub(last_tick.elapsed());
        match rx.recv_timeout(wait) {
            Ok(m) => {
                if !d.handle(m) {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if last_tick.elapsed() >= tick_period(d.screen_on) {
            d.tick();
            last_tick = Instant::now();
        }
    }
    // Ничего не оставлять замороженным: без демона некому будет разморозить.
    d.thaw_all();
    d.usage.save();
    eprintln!("n9-appd: выход");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_sent_only_on_change_or_renewal() {
        let last = (vec![10, 20], 1_000);
        assert!(quiet_due(&[10, 20], None, 0));
        assert!(!quiet_due(&[10, 20], Some(&last), 1_000 + QUIET_RENEW_MS - 1));
        assert!(quiet_due(&[10, 20], Some(&last), 1_000 + QUIET_RENEW_MS));
        assert!(quiet_due(&[10], Some(&last), 1_001));
        assert!(quiet_due(&[], Some(&last), 1_001));
    }

    #[test]
    fn dark_tick_is_slower_and_renewal_fits_lease() {
        assert_eq!(tick_period(true), TICK);
        assert!(tick_period(false) > TICK);
        // такт при погашенном экране и подтверждение аренды — с запасом внутри 60 с аренды композитора
        assert!(TICK_DARK.as_millis() as u64 + QUIET_RENEW_MS < 60_000 / 2);
    }

    #[test]
    fn unit_like_shell() {
        assert_eq!(scope_unit("org.kde.plasma-settings", "1f"), "app-org.kde.plasma_settings-1f.scope");
        assert_eq!(cgroup::scope_instance(&scope_unit("org.kde.kalk", "abc")), Some("abc"));
        assert_eq!(cgroup::scope_app_id(&scope_unit("org.kde.kalk", "abc")).as_deref(), Some("org.kde.kalk"));
    }
}

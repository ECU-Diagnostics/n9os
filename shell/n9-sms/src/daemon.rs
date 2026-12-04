//! Слушатель новых SMS. `run` зовёт только `main` с `--daemon`.
//! С модема удаляем лишь при `take_from_modem` и только если запись уже в базе.
//! Квитанцию удаляем только если статус исходящего реально сменился.
//! Уведомления шлём за события `poll`, не за первичный импорт.
//! Заблокированный входящий остаётся в базе, помечается прочитанным, без уведомления.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::mm::{AnyModem, Ingestor, Messaging};
use crate::model::{Message, MmSms, report_of};
use crate::notify::Notifier;
use crate::store::Store;

const MODEM_WAIT_MS: i32 = 30_000;
const RESYNC: Duration = Duration::from_secs(60);

pub struct DaemonOpts {
    pub db_path: PathBuf,
    pub take_from_modem: bool,
    pub mock: bool,
    pub once: bool,
}

pub fn run(opts: DaemonOpts) -> Result<(), String> {
    let mut store = Store::open_path(&opts.db_path).map_err(|e| e.to_string())?;
    store.load_contact_names();
    let mut modem = AnyModem::open(opts.mock);
    // На загрузке ModemManager может подняться позже нас: ждём, а не выходим
    // (иначе сообщения до перезапуска службы никто не заберёт).
    while !opts.mock && modem.is_offline() {
        if opts.once {
            return Err("модем недоступен".into());
        }
        std::thread::sleep(Duration::from_secs(5));
        modem = AnyModem::open(false);
    }
    let mut notifier = if opts.mock {
        Notifier::mock()
    } else {
        match Notifier::session() {
            Ok(n) => n,
            Err(e) => {
                eprintln!("n9-sms: уведомления недоступны: {e}");
                Notifier::mock()
            }
        }
    };
    import_existing(&mut store, modem.as_messaging(), opts.take_from_modem)?;
    let mut ingestor = Ingestor::default();
    let mut deleted = HashSet::new();
    if opts.once {
        modem.clear_wake();
        let batch = modem.poll(0).map_err(|e| e.to_string())?;
        apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, batch, opts.take_from_modem);
        drain_actions(&mut notifier);
        return Ok(());
    }
    let mut last_sync = Instant::now();
    loop {
        wait_modem(&modem);
        modem.clear_wake();
        // Страховка от потерянного сигнала Added (перезапуск ModemManager, сброс модема):
        // раз в RESYNC перечитываем список и обрабатываем так же, как поток событий.
        if last_sync.elapsed() >= RESYNC {
            last_sync = Instant::now();
            match modem.as_messaging().list() {
                Ok(all) => apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, all, opts.take_from_modem),
                Err(e) => {
                    eprintln!("n9-sms: пересчёт модема: {e}");
                    reopen_modem(&mut modem, opts.mock);
                }
            }
            if should_reopen(opts.mock, modem.is_offline(), false) {
                reopen_modem(&mut modem, opts.mock);
            }
        }
        match modem.poll(0) {
            Ok(batch) => apply(
                &mut store,
                &mut modem,
                &mut notifier,
                &mut ingestor,
                &mut deleted,
                batch,
                opts.take_from_modem,
            ),
            Err(e) => {
                eprintln!("n9-sms: модем: {e}");
                reopen_modem(&mut modem, opts.mock);
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        drain_actions(&mut notifier);
    }
}

/// Нужно ли переоткрыть модем: при ошибке вызова или если модем «Offline»
/// (ModemManager не был доступен). Мок не переоткрываем.
pub fn should_reopen(mock: bool, offline: bool, call_failed: bool) -> bool {
    !mock && (offline || call_failed)
}

/// Заменяет протухший объект модема новым. Старый объект (его соединение D-Bus
/// и фоновый поток) освобождается при присваивании; новый не создаём при mock.
fn reopen_modem(modem: &mut AnyModem, mock: bool) {
    if mock {
        return;
    }
    let fresh = AnyModem::open(false);
    if fresh.is_offline() {
        // ModemManager ещё не вернулся: оставляем прежний, попробуем через RESYNC.
        return;
    }
    *modem = fresh;
    eprintln!("n9-sms: модем переоткрыт");
}

/// Импорт уже лежащих на модеме полных SMS. БЕЗ уведомлений.
/// Удалять с модема только если take==true и upsert не вернул ошибку.
/// Неполные не удалять (их отфильтрует Ingestor / upsert).
/// Квитанция обновляет статус и удаляется только если статус сменился.
/// Вернуть число новых вставок (upsert вернул Some и это был новый id — считай Some как 1, даже если обновление текста; для первой синхронизации Some = новая запись).
pub fn import_existing(store: &mut Store, modem: &mut dyn Messaging, take: bool) -> Result<usize, String> {
    let existing = modem.list().map_err(|e| e.to_string())?;
    let mut ingestor = Ingestor::default();
    let mut deleted = HashSet::new();
    let mut n = 0usize;
    for sms in existing {
        if accept(store, modem, &mut ingestor, &mut deleted, sms, take).is_some() {
            n += 1;
        }
    }
    Ok(n)
}

/// true только для входящего, которого нет в чёрном списке.
pub fn notify_incoming(peer_blocked: bool, outgoing: bool) -> bool {
    !outgoing && !peer_blocked
}

fn apply(
    store: &mut Store,
    modem: &mut dyn Messaging,
    notifier: &mut Notifier,
    ingestor: &mut Ingestor,
    deleted: &mut HashSet<String>,
    batch: Vec<MmSms>,
    take: bool,
) {
    for sms in batch {
        let Some(msg) = accept(store, modem, ingestor, deleted, sms, take) else { continue };
        let blocked = crate::block::is_blocked(&msg.peer);
        if !msg.outgoing && blocked {
            if let Err(e) = store.mark_read(&msg.peer) {
                eprintln!("n9-sms: прочитано: {e}");
            }
        }
        if !notify_incoming(blocked, msg.outgoing) {
            continue;
        }
        let title = store.display_name(&msg.peer);
        if let Err(e) = notifier.notify_sms(&msg.peer, &title, &msg.body) {
            eprintln!("n9-sms: уведомление: {e}");
        }
    }
}

/// Квитанция применяется до upsert и не вставляется. Номер в stderr не пишем.
/// None от Ingestor — пропуск (неполное, отчёт, повтор того же текста).
/// Ошибка upsert — не удаляем. Ok и запись уже в базе — один Delete на path.
/// Отчёт удаляем только если статус исходящего сменился.
pub fn accept(
    store: &mut Store,
    modem: &mut dyn Messaging,
    ingestor: &mut Ingestor,
    deleted: &mut HashSet<String>,
    sms: MmSms,
    take: bool,
) -> Option<Message> {
    if let Some(rep) = report_of(&sms) {
        let applied = match store.apply_status_report(&rep.number, rep.message_reference, rep.delivery_state) {
            Ok(changed) => changed,
            Err(e) => {
                eprintln!("n9-sms: квитанция: {e}");
                false
            }
        };
        if take && applied {
            let path = sms.path.clone();
            if deleted.insert(path.clone()) {
                if let Err(e) = modem.delete(&path) {
                    eprintln!("n9-sms: не удалил {path}: {e}");
                    deleted.remove(&path);
                }
            }
        }
        return None;
    }
    let Some(done) = ingestor.observe(sms) else { return None };
    let path = done.path.clone();
    let added = match store.upsert_mm(&done) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("n9-sms: запись: {e}");
            return None;
        }
    };
    // Ok(None) без строки в базе — пустой номер или то, что upsert отбросил. Не удалять.
    if added.is_some() {
        // Новая запись под этим путём: прежнее удаление относилось к другому сообщению.
        deleted.remove(&path);
    }
    let in_db = added.is_some() || matches!(store.has_mm_path(&path), Ok(true));
    if take && in_db && deleted.insert(path.clone()) {
        if let Err(e) = modem.delete(&path) {
            eprintln!("n9-sms: не удалил {path}: {e}");
            deleted.remove(&path);
        }
    }
    added
}

fn drain_actions(notifier: &mut Notifier) {
    loop {
        match notifier.poll_action(0) {
            Ok(Some((id, key))) => {
                if key == "open" || key == "default" {
                    if let Some(peer) = notifier.peer_for(id) {
                        spawn_open(peer);
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                eprintln!("n9-sms: действие: {e}");
                break;
            }
        }
    }
}

/// Не `--daemon`: только окно беседы. Статус забирает поток, цикл демона не ждёт.
fn spawn_open(peer: &str) {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("n9-sms: current_exe: {e}");
            return;
        }
    };
    match std::process::Command::new(exe).arg("--open").arg(peer).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => eprintln!("n9-sms: не открыл беседу: {e}"),
    }
}

fn wait_modem(modem: &AnyModem) {
    match modem.wake_fd() {
        Some(fd) if fd >= 0 => wait_fd(fd, MODEM_WAIT_MS),
        _ => std::thread::sleep(Duration::from_secs(1)),
    }
}

fn wait_fd(fd: i32, timeout_ms: i32) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let ms = left.as_millis().min(i32::MAX as u128) as i32;
        if timeout_ms > 0 && ms == 0 {
            return;
        }
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // SAFETY: один pollfd на стеке, fd принадлежит модему на время вызова.
        let r = unsafe { libc::poll(&mut pfd, 1, ms) };
        if r < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            eprintln!("n9-sms: poll: {err}");
            std::thread::sleep(Duration::from_secs(1));
            return;
        }
        let rev = pfd.revents as i32;
        let bad = libc::POLLERR as i32 | libc::POLLHUP as i32 | libc::POLLNVAL as i32;
        if (rev & bad) != 0 {
            std::thread::sleep(Duration::from_secs(1));
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reopen_decision() {
        assert!(!super::should_reopen(true, true, true));
        assert!(!super::should_reopen(false, false, false));
        assert!(super::should_reopen(false, false, true));
        assert!(super::should_reopen(false, true, false));
    }

    use super::*;
    use crate::mm::MockModem;
    use crate::phone;
    use crate::model::{PDU_DELIVER, PDU_STATUS_REPORT, PDU_SUBMIT, STATE_RECEIVED, STATE_RECEIVING, STATE_SENT};

    fn sms(path: &str, state: u32, pdu: u32, text: &str) -> MmSms {
        MmSms {
            path: path.into(),
            number: "+996555111222".into(),
            text: text.into(),
            data: Vec::new(),
            state,
            pdu_type: pdu,
            timestamp: "2026-10-25T12:30:00Z".into(),
            message_reference: 0,
            delivery_state: 0,
            smsc: String::new(),
        }
    }

    fn incoming(path: &str, state: u32, text: &str) -> MmSms {
        sms(path, state, PDU_DELIVER, text)
    }

    #[test]
    fn import_received_keeps_modem_when_take_false() {
        let mut modem = MockModem::new();
        modem.push(incoming("/org/freedesktop/ModemManager1/SMS/1", STATE_RECEIVED, "Привет"));
        let mut store = Store::open_memory().unwrap();
        let n = import_existing(&mut store, &mut modem, false).unwrap();
        assert_eq!(n, 1);
        assert!(modem.deleted().is_empty());
        let msgs = store.messages("+996555111222").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].body, "Привет");
        assert!(!msgs[0].outgoing);
    }

    #[test]
    fn import_received_deletes_when_take_true() {
        let path = "/org/freedesktop/ModemManager1/SMS/1";
        let mut modem = MockModem::new();
        modem.push(incoming(path, STATE_RECEIVED, "Привет"));
        let mut store = Store::open_memory().unwrap();
        let n = import_existing(&mut store, &mut modem, true).unwrap();
        assert_eq!(n, 1);
        assert!(modem.deleted().iter().any(|p| p == path));
        assert_eq!(store.messages("+996555111222").unwrap().len(), 1);
    }

    #[test]
    fn second_import_take_deletes_stored_without_counting() {
        let path = "/org/freedesktop/ModemManager1/SMS/1";
        let mut modem = MockModem::new();
        modem.push(incoming(path, STATE_RECEIVED, "Привет"));
        let mut store = Store::open_memory().unwrap();
        assert_eq!(import_existing(&mut store, &mut modem, false).unwrap(), 1);
        assert!(modem.deleted().is_empty());
        assert_eq!(import_existing(&mut store, &mut modem, true).unwrap(), 0);
        assert!(modem.deleted().iter().any(|p| p == path));
        assert_eq!(store.messages("+996555111222").unwrap().len(), 1);
    }

    #[test]
    fn import_receiving_not_stored_nor_deleted() {
        let mut modem = MockModem::new();
        modem.push(incoming("/org/freedesktop/ModemManager1/SMS/2", STATE_RECEIVING, "кусок"));
        let mut store = Store::open_memory().unwrap();
        let n = import_existing(&mut store, &mut modem, true).unwrap();
        assert_eq!(n, 0);
        assert!(modem.deleted().is_empty());
        assert!(store.messages("+996555111222").unwrap().is_empty());
    }

    #[test]
    fn polled_incoming_notifies_outgoing_does_not() {
        let mut modem = MockModem::new();
        modem.push(incoming("/org/freedesktop/ModemManager1/SMS/3", STATE_RECEIVED, "Привет"));
        modem.push(sms("/org/freedesktop/ModemManager1/SMS/4", STATE_SENT, PDU_SUBMIT, "ок"));
        // MockModem::poll отдаёт одно событие за вызов (как один тик Added).
        let mut batch = modem.poll(0).unwrap();
        batch.extend(modem.poll(0).unwrap());
        assert_eq!(batch.len(), 2, "два push отдаются двумя poll");
        let mut store = Store::open_memory().unwrap();
        let mut notifier = Notifier::mock();
        let mut ingestor = Ingestor::default();
        let mut deleted = HashSet::new();
        apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, batch, false);
        assert!(modem.deleted().is_empty());
        assert_eq!(store.messages("+996555111222").unwrap().len(), 2);
        let sent = notifier.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, "Привет");
        assert_eq!(sent[0].0, phone::display("+996555111222"));
        assert_eq!(notifier.peer_for(1), Some("+996555111222"));
    }

    #[test]
    fn run_once_mock_on_empty_modem() {
        let path = std::env::temp_dir().join(format!(
            "n9-sms-daemon-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
        ));
        let r = run(DaemonOpts {
            db_path: path.clone(),
            take_from_modem: false,
            mock: true,
            once: true,
        });
        let _ = std::fs::remove_file(&path);
        let label = path.to_string_lossy();
        let _ = std::fs::remove_file(format!("{label}-wal"));
        let _ = std::fs::remove_file(format!("{label}-shm"));
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn reused_path_is_stored_and_deleted_again() {
        let path = "/org/freedesktop/ModemManager1/SMS/0";
        let mut modem = MockModem::new();
        let mut store = Store::open_memory().unwrap();
        let mut ingestor = Ingestor::default();
        let mut deleted = HashSet::new();
        let mut notifier = Notifier::mock();
        let mut first = incoming(path, STATE_RECEIVED, "Ок");
        first.timestamp = "2026-10-24T12:30:00Z".into();
        apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, vec![first], true);
        // Модем перезапущен, тот же путь и тот же текст, но другое время.
        let mut second = incoming(path, STATE_RECEIVED, "Ок");
        second.timestamp = "2026-10-25T12:30:00Z".into();
        apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, vec![second], true);
        assert_eq!(store.messages("+996555111222").unwrap().len(), 2);
        assert_eq!(notifier.sent().len(), 2);
        assert_eq!(modem.deleted().len(), 2, "второе сообщение тоже снято с модема");
    }

    #[test]
    fn resync_list_picks_up_missed_message_once() {
        let mut modem = MockModem::new();
        modem.push(incoming("/mm/9", STATE_RECEIVED, "пропущено"));
        let mut store = Store::open_memory().unwrap();
        let mut ingestor = Ingestor::default();
        let mut deleted = HashSet::new();
        let mut notifier = Notifier::mock();
        for _ in 0..2 {
            let all = modem.list().unwrap();
            apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, all, true);
        }
        assert_eq!(store.messages("+996555111222").unwrap().len(), 1);
        assert_eq!(notifier.sent().len(), 1);
        assert_eq!(modem.deleted().len(), 1);
    }

    #[test]
    fn notify_incoming_only_when_not_blocked_and_not_outgoing() {
        assert!(notify_incoming(false, false));
        assert!(!notify_incoming(true, false));
        assert!(!notify_incoming(false, true));
        assert!(!notify_incoming(true, true));
    }

    fn status_report(path: &str, reference: u32, delivery: u32) -> MmSms {
        let mut sms = sms(path, STATE_RECEIVED, PDU_STATUS_REPORT, "квитанция");
        sms.message_reference = reference;
        sms.delivery_state = delivery;
        sms.number = "0555 111 222".into();
        sms
    }

    #[test]
    fn report_updates_sent_deletes_and_does_not_notify() {
        let mut store = Store::open_memory().unwrap();
        let sent = store.insert("+996555111222", "ок", 1_000, true, true, None, "sent").unwrap();
        store.note_submit_ref(sent.id, "/mm/out", 7).unwrap();
        let mut modem = MockModem::new();
        modem.push(status_report("/mm/rep", 7, 0x00));
        modem.push(incoming("/mm/in", STATE_RECEIVED, "Привет"));
        let mut batch = modem.poll(0).unwrap();
        batch.extend(modem.poll(0).unwrap());
        let mut notifier = Notifier::mock();
        let mut ingestor = Ingestor::default();
        let mut deleted = HashSet::new();
        apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, batch, true);
        let msgs = store.messages("+996555111222").unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs.iter().find(|m| m.id == sent.id).unwrap().status, "delivered");
        assert!(msgs.iter().any(|m| m.body == "Привет" && !m.outgoing));
        assert!(!msgs.iter().any(|m| m.body == "квитанция"));
        assert_eq!(notifier.sent().len(), 1);
        assert_eq!(notifier.sent()[0].1, "Привет");
        assert!(modem.deleted().iter().any(|p| p == "/mm/rep"));
        assert!(modem.deleted().iter().any(|p| p == "/mm/in"));

        modem.push(status_report("/mm/rep2", 7, 0x00));
        let again = modem.poll(0).unwrap();
        let n_deleted = modem.deleted().len();
        apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, again, true);
        assert_eq!(modem.deleted().len(), n_deleted);
        assert_eq!(store.messages("+996555111222").unwrap().iter().find(|m| m.id == sent.id).unwrap().status, "delivered");
    }

    #[test]
    fn report_not_applied_stays_on_modem() {
        let mut store = Store::open_memory().unwrap();
        store.insert("+996555111222", "ок", 1_000, true, true, None, "sent").unwrap();
        let mut modem = MockModem::new();
        modem.push(status_report("/mm/rep", 7, 0x00));
        modem.push(status_report("/mm/tmp", 7, 0x21));
        let mut batch = modem.poll(0).unwrap();
        batch.extend(modem.poll(0).unwrap());
        let mut notifier = Notifier::mock();
        let mut ingestor = Ingestor::default();
        let mut deleted = HashSet::new();
        apply(&mut store, &mut modem, &mut notifier, &mut ingestor, &mut deleted, batch, true);
        assert!(modem.deleted().is_empty());
        assert!(notifier.sent().is_empty());
        let msgs = store.messages("+996555111222").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].status, "sent");
    }

    #[test]
    fn import_applies_report_without_counting_insert() {
        let mut store = Store::open_memory().unwrap();
        let sent = store.insert("+996555111222", "ок", 1_000, true, true, None, "sent").unwrap();
        store.note_submit_ref(sent.id, "/mm/out", 3).unwrap();
        let mut modem = MockModem::new();
        modem.push(status_report("/mm/rep", 3, 0x46));
        let n = import_existing(&mut store, &mut modem, true).unwrap();
        assert_eq!(n, 0);
        let msgs = store.messages("+996555111222").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].status, "undelivered");
        assert!(modem.deleted().iter().any(|p| p == "/mm/rep"));
    }
}

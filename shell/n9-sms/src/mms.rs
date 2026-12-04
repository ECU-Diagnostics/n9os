//! MMS через уже запущенный mmsd-tng (`org.ofono.mms`). Службу не стартуем,
//! сокет не открываем, HTTP к MMSC нет, бинарный PDU не разбираем.
//! Живой вызов описан строкой; без `N9_MMS_BUS` клиент сразу недоступен.

use std::path::Path;

/// Исходящая часть: тройка `(имя, mime, абсолютный путь)` для `SendMessage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutPart {
    pub name: String,
    pub mime: String,
    pub file_path: String,
}

/// Входящая часть. Байты не качаем: только имя, тип и длина, если она известна.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InPart {
    pub name: String,
    pub mime: String,
    pub bytes: u64,
}

/// Снимок `org.ofono.mms.Message` без тела PDU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MmsSnap {
    pub path: String,
    pub status: String,
    pub sender: String,
    pub recipients: Vec<String>,
    pub subject: String,
    pub date: String,
    pub parts: Vec<InPart>,
}

/// `draft→pending`, `sent→sent`, `received|read→received`, иначе `failed`.
pub fn map_status(mms_status: &str) -> &'static str {
    match mms_status.trim() {
        "draft" => "pending",
        "sent" => "sent",
        "received" | "read" => "received",
        _ => "failed",
    }
}

/// Проверка исходящего без чтения файла.
/// Ошибки: нет получателей, нет частей, путь не абсолютный, путь содержит `..`, пустой mime.
pub fn validate_out(recipients: &[String], parts: &[OutPart]) -> Result<(), String> {
    if !recipients.iter().any(|r| !r.trim().is_empty()) {
        return Err("нет получателей".into());
    }
    if parts.is_empty() {
        return Err("нет частей".into());
    }
    for p in parts {
        if p.mime.trim().is_empty() {
            return Err("пустой mime".into());
        }
        if p.file_path.contains("..") {
            return Err("путь содержит \"..\"".into());
        }
        if !Path::new(&p.file_path).is_absolute() {
            return Err("путь не абсолютный".into());
        }
    }
    Ok(())
}

const MAX_LOCAL: u64 = 1_048_576;

/// Локально допустимые типы и размер. Содержимое файла не смотрим.
pub fn accept_local(mime: &str, len: u64) -> bool {
    if len > MAX_LOCAL {
        return false;
    }
    matches!(
        mime.trim().to_ascii_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "text/plain" | "application/pdf"
    )
}

/// Запись исходящих и список входящих. Конструктор шину не трогает.
#[derive(Clone, Debug)]
pub struct ScriptedMms {
    inbox: Vec<MmsSnap>,
    outbox: Vec<MmsSnap>,
}

impl Default for ScriptedMms {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptedMms {
    pub fn new() -> Self {
        Self { inbox: Vec::new(), outbox: Vec::new() }
    }

    pub fn push_in(&mut self, snap: MmsSnap) {
        self.inbox.push(snap);
    }

    /// Только входящие (`push_in`), в порядке добавления.
    pub fn list(&self) -> Vec<MmsSnap> {
        self.inbox.clone()
    }

    /// Пишет исходящее и возвращает путь `/org/ofono/mms/test/N`. Файл не открывает.
    pub fn send(&mut self, recipients: &[String], parts: &[OutPart]) -> Result<String, String> {
        validate_out(recipients, parts)?;
        let n = self.outbox.len() as u64 + 1;
        let path = format!("/org/ofono/mms/test/{n}");
        self.outbox.push(MmsSnap {
            path: path.clone(),
            status: "sent".into(),
            sender: String::new(),
            recipients: recipients.to_vec(),
            subject: String::new(),
            date: String::new(),
            parts: parts
                .iter()
                .map(|p| InPart { name: p.name.clone(), mime: p.mime.clone(), bytes: 0 })
                .collect(),
        });
        Ok(path)
    }
}

/// Одна строка: какой вызов делался бы на уже запущенной службе. Сокет не открывается.
pub fn describe_service() -> &'static str {
    "org.ofono.mms /org/ofono/mms org.ofono.mms.Manager.GetServices() -> a(oa{sv}); org.ofono.mms.Service.SendMessage(as recipients, v a{sv} options, a(sss) attachments) -> o"
}

pub fn unavailable() -> String {
    "нет службы MMS".to_string()
}

/// Шину не опрашиваем: без явного клиента служба для нас закрыта.
pub fn service_available() -> bool {
    false
}

/// Живой `SendMessage`. Без `N9_MMS_BUS` сразу `unavailable()`, сокет не открывается.
pub fn send_live(recipients: &[String], parts: &[OutPart]) -> Result<String, String> {
    match std::env::var("N9_MMS_BUS") {
        Ok(v) if !v.trim().is_empty() => {
            validate_out(recipients, parts)?;
            // Адрес есть, но живую шину не занимаем и сокет не открываем.
            let _ = v;
            Err(unavailable())
        }
        _ => Err(unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(mime: &str, path: &str) -> OutPart {
        OutPart { name: "a.png".into(), mime: mime.into(), file_path: path.into() }
    }

    #[test]
    fn map_and_accept() {
        assert_eq!(map_status("draft"), "pending");
        assert_eq!(map_status("sent"), "sent");
        assert_eq!(map_status("received"), "received");
        assert_eq!(map_status("read"), "received");
        assert_eq!(map_status("bogus"), "failed");
        assert_eq!(map_status(""), "failed");
        assert!(accept_local("image/png", 1_048_576));
        assert!(accept_local("image/jpeg", 1));
        assert!(accept_local("image/gif", 0));
        assert!(accept_local("text/plain", 10));
        assert!(accept_local("application/pdf", 10));
        assert!(accept_local("IMAGE/PNG", 10));
        assert!(!accept_local("image/png", 1_048_577));
        assert!(!accept_local("image/webp", 10));
        assert!(!accept_local("text/plain; charset=utf-8", 10));
        assert!(!accept_local("", 0));
    }

    #[test]
    fn validate_rejects_without_reading() {
        let ok = part("image/png", "/tmp/n9-no-such-mms.png");
        assert_eq!(validate_out(&[], &[ok.clone()]).unwrap_err(), "нет получателей");
        assert_eq!(validate_out(&["  ".into()], &[ok.clone()]).unwrap_err(), "нет получателей");
        assert_eq!(validate_out(&["+996555111222".into()], &[]).unwrap_err(), "нет частей");
        assert_eq!(
            validate_out(&["+1".into()], &[part("", "/tmp/a.png")]).unwrap_err(),
            "пустой mime"
        );
        assert_eq!(
            validate_out(&["+1".into()], &[part("image/png", "/tmp/../etc/passwd")]).unwrap_err(),
            "путь содержит \"..\""
        );
        assert_eq!(
            validate_out(&["+1".into()], &[part("image/png", "rel/a.png")]).unwrap_err(),
            "путь не абсолютный"
        );
        assert!(validate_out(&["+996555111222".into()], &[ok]).is_ok());
    }

    #[test]
    fn scripted_records_without_bus() {
        let mut m = ScriptedMms::new();
        assert!(m.list().is_empty());
        m.push_in(MmsSnap {
            path: "/org/ofono/mms/in/1".into(),
            status: "received".into(),
            sender: "+996555111222".into(),
            recipients: vec![],
            subject: String::new(),
            date: String::new(),
            parts: vec![InPart { name: "фото.png".into(), mime: "image/png".into(), bytes: 12 }],
        });
        let p1 = m
            .send(&["+996700444555".into()], &[part("image/png", "/tmp/n9-no-such-mms.png")])
            .unwrap();
        let p2 = m
            .send(&["+996700444555".into()], &[part("application/pdf", "/tmp/n9-no-such-mms.pdf")])
            .unwrap();
        assert_eq!(p1, "/org/ofono/mms/test/1");
        assert_eq!(p2, "/org/ofono/mms/test/2");
        assert!(m.send(&[], &[part("image/png", "/tmp/a.png")]).is_err());
        let listed = m.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, "/org/ofono/mms/in/1");
        assert_eq!(map_status(&listed[0].status), "received");
        let line = describe_service();
        assert!(!line.contains('\n'));
        assert!(line.contains("GetServices"));
        assert!(line.contains("SendMessage"));
        assert_eq!(unavailable(), "нет службы MMS");
        assert!(!service_available());
        if std::env::var_os("N9_MMS_BUS").is_none() {
            assert_eq!(send_live(&[], &[]).unwrap_err(), "нет службы MMS");
        }
    }
}

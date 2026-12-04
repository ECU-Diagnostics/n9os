//! Общие типы. Публичные поля не переименовывать — на них сидят все модули.

/// Состояние SMS в ModemManager (`MMSmsState`).
pub const STATE_UNKNOWN: u32 = 0;
pub const STATE_STORED: u32 = 1;
pub const STATE_RECEIVING: u32 = 2;
pub const STATE_RECEIVED: u32 = 3;
pub const STATE_SENDING: u32 = 4;
pub const STATE_SENT: u32 = 5;

/// `MMSmsPduType`.
pub const PDU_UNKNOWN: u32 = 0;
pub const PDU_DELIVER: u32 = 1;
pub const PDU_SUBMIT: u32 = 2;
pub const PDU_STATUS_REPORT: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenId {
    List,
    Thread,
    New,
    Ussd,
}

impl ScreenId {
    pub fn parse(s: &str) -> Self {
        match s {
            "thread" | "conversation" | "talk" => Self::Thread,
            "new" | "compose" => Self::New,
            "ussd" => Self::Ussd,
            _ => Self::List,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Thread => "thread",
            Self::New => "new",
            Self::Ussd => "ussd",
        }
    }
}

/// Снимок одного объекта `org.freedesktop.ModemManager1.Sms`.
///
/// ModemManager 1.24 отдаёт одно D-Bus-объект на логическое SMS: части multipart
/// склеивает сам, UCS-2 уже декодирован в `text` (UTF-8). Пока `state == RECEIVING`,
/// текст может быть неполным — такое сообщение хранить и удалять с модема нельзя.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MmSms {
    pub path: String,
    pub number: String,
    pub text: String,
    pub data: Vec<u8>,
    pub state: u32,
    pub pdu_type: u32,
    pub timestamp: String,
    pub message_reference: u32,
    /// `MMSmsDeliveryState`. Нет свойства — 0.
    pub delivery_state: u32,
    pub smsc: String,
}

impl MmSms {
    pub fn is_complete(&self) -> bool {
        matches!(self.state, STATE_STORED | STATE_RECEIVED | STATE_SENT)
    }

    pub fn is_status_report(&self) -> bool {
        self.pdu_type == PDU_STATUS_REPORT
    }

    pub fn is_outgoing(&self) -> bool {
        self.pdu_type == PDU_SUBMIT || self.state == STATE_SENT || self.state == STATE_SENDING
    }
}

/// Квитанция оператора (PDU status-report). Это не сообщение в ленте.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusReport {
    pub number: String,
    pub message_reference: u32,
    pub delivery_state: u32,
}

/// Только PDU status-report с ненулевым `message_reference`.
pub fn report_of(sms: &MmSms) -> Option<StatusReport> {
    if !sms.is_status_report() || sms.message_reference == 0 {
        return None;
    }
    Some(StatusReport {
        number: sms.number.clone(),
        message_reference: sms.message_reference,
        delivery_state: sms.delivery_state,
    })
}

/// `MMSmsDeliveryState`: 0x00, 0x01, 0x02 → "delivered";
/// 0x20..=0x3F временно → None (оставить sent);
/// 0x40..=0x6F → "undelivered"; иначе None.
pub fn status_from_delivery(state: u32) -> Option<&'static str> {
    match state {
        0x00 | 0x01 | 0x02 => Some("delivered"),
        0x40..=0x6F => Some("undelivered"),
        // 0x20..=0x3F временно и любое другое значение — None, «sent» не трогаем.
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: i64,
    pub peer: String,
    pub body: String,
    pub ts_ms: i64,
    pub outgoing: bool,
    pub read: bool,
    pub mm_path: Option<String>,
    /// received | pending | sent | failed | delivered | undelivered
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversation {
    pub peer: String,
    pub title: String,
    pub last_body: String,
    pub last_ts_ms: i64,
    pub unread: u32,
    pub last_outgoing: bool,
}

/// Фиксированные данные для кадров и тестов. Не менять строки — на них завязан вид.
pub mod demo {
    pub const PEER_MAMA: &str = "+996555111222";
    pub const PEER_ANYA: &str = "+996700444555";
    pub const PEER_OK: &str = "+996777888999";
    pub const LONG_RU: &str = "Привет! Это длинное сообщение на кириллице, которое в UCS-2 не влезает в один сегмент SMS и должно уйти несколькими частями. ModemManager склеивает части в одно текстовое поле UTF-8.";
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bare(pdu: u32, reference: u32, delivery: u32) -> MmSms {
        MmSms {
            path: "/s".into(),
            number: "+996555111222".into(),
            text: String::new(),
            data: Vec::new(),
            state: STATE_RECEIVED,
            pdu_type: pdu,
            timestamp: String::new(),
            message_reference: reference,
            delivery_state: delivery,
            smsc: String::new(),
        }
    }

    #[test]
    fn status_from_delivery_groups() {
        assert_eq!(status_from_delivery(0x00), Some("delivered"));
        assert_eq!(status_from_delivery(0x01), Some("delivered"));
        assert_eq!(status_from_delivery(0x02), Some("delivered"));
        assert_eq!(status_from_delivery(0x21), None);
        assert_eq!(status_from_delivery(0x20), None);
        assert_eq!(status_from_delivery(0x3F), None);
        assert_eq!(status_from_delivery(0x46), Some("undelivered"));
        assert_eq!(status_from_delivery(0x40), Some("undelivered"));
        assert_eq!(status_from_delivery(0x6F), Some("undelivered"));
        assert_eq!(status_from_delivery(0x100), None);
        assert_eq!(status_from_delivery(0x03), None);
    }

    #[test]
    fn report_of_needs_status_pdu_and_reference() {
        assert!(report_of(&bare(PDU_STATUS_REPORT, 0, 0x00)).is_none());
        assert!(report_of(&bare(PDU_DELIVER, 7, 0x00)).is_none());
        assert!(report_of(&bare(PDU_SUBMIT, 7, 0x46)).is_none());
        let report = report_of(&bare(PDU_STATUS_REPORT, 7, 0x46)).unwrap();
        assert_eq!(report.number, "+996555111222");
        assert_eq!(report.message_reference, 7);
        assert_eq!(report.delivery_state, 0x46);
    }
}

//! Общая модель состояния. Каждая подсистема — своя структура; `Status` сравнивается целиком,
//! наблюдатель шлёт обновление только когда что-то реально изменилось.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetStatus {
    /// NetworkManager найден на шине.
    pub present: bool,
    pub wifi_enabled: bool,
    pub wwan_enabled: bool,
    /// Wi‑Fi устройство активно подключено к точке.
    pub wifi_connected: bool,
    pub wifi_ssid: String,
    /// Уровень сигнала активной точки, 0..100.
    pub wifi_strength: u8,
    /// Тип основного соединения: "802-11-wireless", "gsm", "ethernet", "" …
    pub primary_type: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BtStatus {
    pub present: bool,
    pub powered: bool,
    pub discovering: bool,
    pub connected_count: u32,
    /// Имя первого подключённого устройства.
    pub connected_name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SimState {
    #[default]
    Unknown,
    Absent,
    /// Нужен PIN/PUK.
    Locked,
    Ready,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModemStatus {
    pub present: bool,
    pub operator: String,
    /// Качество сигнала 0..100.
    pub signal: u8,
    /// "LTE", "5G", "3G", "2G" или "".
    pub tech: String,
    pub sim: SimState,
    /// Зарегистрирован в сети (домашняя или роуминг).
    pub registered: bool,
    pub roaming: bool,
    /// Мобильная передача данных подключена (bearer активен).
    pub data_connected: bool,
    /// Сырое состояние ModemManager (MMModemState).
    pub state: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BatteryStatus {
    pub present: bool,
    /// 0..100, -1 — неизвестно.
    pub percent: f64,
    pub charging: bool,
    pub full: bool,
    /// Секунд до разряда/до полной зарядки (0 — неизвестно).
    pub time_to_empty: i64,
    pub time_to_full: i64,
    /// Откуда: "upower" или "sysfs".
    pub source: &'static str,
    /// Ватты. 0 — неизвестно.
    pub energy_rate_w: f64,
    /// Градусы Цельсия. 0 — неизвестно.
    pub temperature_c: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioStatus {
    /// 0..1 (может быть >1 при усилении).
    pub volume: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HwStatus {
    /// Подсветка 0..1.
    pub brightness: f32,
    pub torch: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub net: NetStatus,
    pub bt: BtStatus,
    pub modem: ModemStatus,
    pub battery: BatteryStatus,
    pub audio: AudioStatus,
    pub hw: HwStatus,
}

/// Точка доступа Wi‑Fi (одна строка на SSID, лучший сигнал).
#[derive(Clone, Debug, PartialEq)]
pub struct AccessPoint {
    pub ssid: String,
    pub strength: u8,
    pub secured: bool,
    pub active: bool,
    /// Есть сохранённый профиль NetworkManager.
    pub saved: bool,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BtDevice {
    pub path: String,
    pub address: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
    pub rssi: Option<i16>,
    pub icon: String,
}

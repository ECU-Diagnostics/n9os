//! Звонилка N9. Модули пишут подагенты; этот файл — только сборка.
//! Звук разговора маршрутизирует n9-callaudiod. Здесь его не подменяем.

pub mod theme;
pub mod canvas;
pub mod call;
pub mod respawn;
pub mod ring;
pub mod mm;
pub mod mm_mock;
pub mod store;
pub mod block;
pub mod kpeople;
pub mod missed;
pub mod ui_chrome;
pub mod ui_pad;
pub mod ui_lists;
pub mod ui_incoming;
pub mod ui_incall;
pub mod ui_call;
pub mod win;
pub mod dump;

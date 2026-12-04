//! Разбор аргументов. Демон и удаление с модема выключены, пока их явно не попросили.
use crate::model::ScreenId;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Cli {
    pub daemon: bool,
    pub take_from_modem: bool,
    pub mock: bool,
    pub once: bool,
    pub open: Option<String>,
    pub new_conv: bool,
    pub dump: Option<PathBuf>,
    pub screen: ScreenId,
    pub db: Option<PathBuf>,
}

impl Default for Cli {
    fn default() -> Self {
        Self {
            daemon: false,
            take_from_modem: false,
            mock: false,
            once: false,
            open: None,
            new_conv: false,
            dump: None,
            screen: ScreenId::List,
            db: None,
        }
    }
}

impl Cli {
    pub fn from_env() -> Self {
        let mut args = std::env::args();
        let _argv0 = args.next();
        let mut cli = Self::parse(args);
        if cli.dump.is_none() {
            if let Ok(p) = std::env::var("N9_DUMP") {
                if !p.is_empty() {
                    cli.dump = Some(PathBuf::from(p));
                }
            }
        }
        if std::env::var("N9_SCREEN").is_ok() && cli.screen == ScreenId::List {
            if let Ok(s) = std::env::var("N9_SCREEN") {
                cli.screen = ScreenId::parse(&s);
            }
        }
        if std::env::var("N9_SMS_MOCK").ok().as_deref() == Some("1") {
            cli.mock = true;
        }
        if cli.db.is_none() {
            if let Ok(p) = std::env::var("N9_SMS_DB") {
                if !p.is_empty() {
                    cli.db = Some(PathBuf::from(p));
                }
            }
        }
        cli
    }

    pub fn parse<I>(args: I) -> Self
    where
        I: IntoIterator<Item = String>,
    {
        let mut cli = Self::default();
        let mut it = args.into_iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--daemon" => cli.daemon = true,
                "--take-from-modem" => cli.take_from_modem = true,
                "--mock" => cli.mock = true,
                "--once" => cli.once = true,
                "--new" => cli.new_conv = true,
                "--open" => cli.open = it.next(),
                "--db" => cli.db = it.next().map(PathBuf::from),
                "--dump" => cli.dump = it.next().map(PathBuf::from),
                "--screen" => {
                    if let Some(s) = it.next() {
                        cli.screen = ScreenId::parse(&s);
                    }
                }
                "-h" | "--help" => {
                    print_help();
                    std::process::exit(0);
                }
                other if other.starts_with('-') => {
                    eprintln!("n9-sms: неизвестный аргумент {other}");
                    print_help();
                    std::process::exit(2);
                }
                other => {
                    eprintln!("n9-sms: лишний аргумент {other}");
                    std::process::exit(2);
                }
            }
        }
        cli
    }
}

pub fn print_help() {
    eprintln!(
        "n9-sms — сообщения\n\
         \n\
         n9-sms [--mock] [--open НОМЕР | --new] [--db ПУТЬ]\n\
         n9-sms --daemon [--take-from-modem] [--mock] [--once] [--db ПУТЬ]\n\
         N9_DUMP=кадр.png N9_SCREEN=list|thread|new|ussd|mms|delivered|undelivered|pending|failed n9-sms\n\
         \n\
         --take-from-modem  удалить SMS с модема ПОСЛЕ записи в свою базу.\n\
                            По умолчанию модем не трогаем.\n\
         --daemon           слушатель новых SMS и уведомление «Открыть».\n\
                            Сам не запускается: пока жив spacebar-daemon, не включать.\n\
         --mock             модем-заглушка, без D-Bus."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_do_not_take_or_daemon() {
        let c = Cli::parse(std::iter::empty());
        assert!(!c.daemon);
        assert!(!c.take_from_modem);
        assert!(!c.mock);
    }

    #[test]
    fn flags() {
        let c = Cli::parse(["--daemon".into(), "--take-from-modem".into(), "--mock".into(), "--once".into()]);
        assert!(c.daemon && c.take_from_modem && c.mock && c.once);
        let c = Cli::parse(["--screen".into(), "thread".into(), "--new".into()]);
        assert_eq!(c.screen, ScreenId::Thread);
        assert!(c.new_conv);
    }
}

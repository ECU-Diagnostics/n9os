//! n9-sms: GUI, демон или offscreen-кадр (N9_DUMP).
mod app;

use n9_sms::cli::Cli;
use n9_sms::model::ScreenId;
use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = Cli::from_env();
    if let Some(path) = &cli.dump {
        let screen_name = std::env::var("N9_SCREEN").unwrap_or_default();
        let named = matches!(
            screen_name.as_str(),
            "mms" | "delivered" | "undelivered" | "pending" | "failed"
        );
        let result = if named {
            let pm = n9_sms::dump::render_named(&screen_name);
            n9_sms::dump::write_png(&pm, path)
        } else {
            n9_sms::dump::dump_to(path, screen_for_dump(&cli))
        };
        if let Err(e) = result {
            eprintln!("n9-sms: кадр: {e}");
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }
    if cli.daemon {
        let opts = n9_sms::daemon::DaemonOpts {
            db_path: cli.db.clone().unwrap_or_else(n9_sms::store::default_path),
            take_from_modem: cli.take_from_modem,
            mock: cli.mock,
            once: cli.once,
        };
        if let Err(e) = n9_sms::daemon::run(opts) {
            eprintln!("n9-sms: демон: {e}");
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }
    let launch = app::Launch {
        db: cli.db.clone().unwrap_or_else(n9_sms::store::default_path),
        mock: cli.mock,
        take_from_modem: cli.take_from_modem,
        open_peer: cli.open.clone(),
        new_conv: cli.new_conv,
    };
    if let Err(e) = app::run(launch) {
        eprintln!("n9-sms: {e}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn screen_for_dump(cli: &Cli) -> ScreenId {
    if cli.new_conv {
        ScreenId::New
    } else if cli.open.is_some() && cli.screen == ScreenId::List {
        ScreenId::Thread
    } else {
        cli.screen
    }
}

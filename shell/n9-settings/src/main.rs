fn main() {
    if let Ok(path) = std::env::var("N9_DUMP") {
        let page = n9_settings::app::page_arg().or_else(|| std::env::var("N9_PAGE").ok()).unwrap_or_else(|| "home".into());
        if let Err(e) = n9_settings::dump::dump_main(&path, &page) {
            eprintln!("n9-settings: {e}");
            std::process::exit(1);
        }
        return;
    }
    n9_settings::app::SettingsApp::run();
}

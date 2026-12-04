//! Registry probe. argv[1] is the output file.
//!
//! After one roundtrip it writes `globals im2=0/1 im1=0/1 text3=0/1` and
//! keeps the connection open until it is killed.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::process::ExitCode;

use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

struct App {
    im2: bool,
    im1: bool,
    text3: bool,
}

impl Dispatch<WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            match interface.as_str() {
                "zwp_input_method_manager_v2" => state.im2 = true,
                "zwp_input_method_v1" => state.im1 = true,
                "zwp_text_input_manager_v3" => state.text3 = true,
                _ => {}
            }
        }
    }
}

fn main() -> ExitCode {
    let Some(path) = env::args().nth(1) else {
        eprintln!("n9-im: нужен путь к файлу (argv[1])");
        return ExitCode::from(2);
    };
    if let Err(err) = run(&path) {
        eprintln!("n9-im: {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn run(path: &str) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|err| format!("wayland: {err}"))?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut app = App {
        im2: false,
        im1: false,
        text3: false,
    };
    queue
        .roundtrip(&mut app)
        .map_err(|err| format!("roundtrip: {err}"))?;

    let line = format!(
        "globals im2={} im1={} text3={}\n",
        u8::from(app.im2),
        u8::from(app.im1),
        u8::from(app.text3)
    );
    let mut file = fs::File::create(path).map_err(|err| format!("файл: {err}"))?;
    file.write_all(line.as_bytes())
        .map_err(|err| format!("запись: {err}"))?;
    file.flush().map_err(|err| format!("flush: {err}"))?;
    let _ = io::stdout().flush();

    loop {
        if queue.blocking_dispatch(&mut app).is_err() {
            break;
        }
    }
    Ok(())
}

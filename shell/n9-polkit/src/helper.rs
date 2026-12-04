// Протокол polkit-agent-helper-1 (polkitagentsession.c): запускаем помощника с именем пользователя,
// первой строкой в stdin отдаём cookie, дальше читаем из stdout строки PAM_* и отвечаем PIN-ом в stdin.
// Итог: SUCCESS -> AuthenticationAgentResponse2(uid, cookie); FAILURE или обрыв -> отказ.
use crate::agent::{Cmd, Ev, Notifier};
use std::ffi::CStr;
use std::io::{BufRead, BufReader, Write};
use std::os::raw::c_char;
use std::process::{Child, Command, Stdio};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use zbus::blocking::Connection;

pub const HELPER: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";

pub struct Job {
    pub cookie: String,
    pub uid: u32,
    pub cmd: Receiver<Cmd>,
    pub pid: Arc<AtomicI32>,
    pub cancelled: Arc<AtomicBool>,
    pub reply: async_channel::Sender<bool>,
    pub notifier: Notifier,
    pub conn: Connection,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Msg<'a> {
    Prompt(&'a str),
    Info(&'a str),
    Error(&'a str),
    Success,
    Failure,
    Other,
}

/// Разбор строки помощника: «PAM_PROMPT_ECHO_OFF текст», «PAM_ERROR_MSG текст», «SUCCESS», «FAILURE».
pub fn parse_line(line: &str) -> Msg<'_> {
    let line = line.trim_end_matches(|c| c == '\r' || c == '\n');
    let (kw, rest) = match line.find(' ') {
        Some(i) => (&line[..i], &line[i + 1..]),
        None => (line, ""),
    };
    match kw {
        "PAM_PROMPT_ECHO_OFF" | "PAM_PROMPT_ECHO_ON" => Msg::Prompt(rest),
        "PAM_ERROR_MSG" => Msg::Error(rest),
        "PAM_TEXT_INFO" => Msg::Info(rest),
        "SUCCESS" => Msg::Success,
        "FAILURE" => Msg::Failure,
        _ => Msg::Other,
    }
}

fn user_name(uid: u32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut res: *mut libc::passwd = null_mut();
    let rc = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr() as *mut c_char, buf.len(), &mut res) };
    if rc != 0 || res.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(pw.pw_name) }.to_string_lossy().into_owned())
}

/// Поток одного запроса. Всегда завершается событием Done.
pub fn run(job: Job) {
    drive(&job);
    job.notifier.send(Ev::Done { cookie: job.cookie.clone() });
    // ответ методу BeginAuthentication: true = отменено
    let _ = job.reply.send_blocking(job.cancelled.load(Ordering::SeqCst));
}

/// Диалог с помощником по протоколу: cookie первой строкой, затем PAM_*-строки и ответы.
/// Возвращает (успех, жив ли обмен). Секрет уходит только в `writer`, в события и в журнал не попадает.
/// Неверный пароль: помощник сам повторяет PAM_PROMPT_*, UI получает Error и новый Prompt.
pub fn converse<R: BufRead, W: Write>(
    cookie: &str,
    reader: R,
    writer: &mut W,
    cmd: &Receiver<Cmd>,
    emit: &dyn Fn(Ev),
) -> (bool, bool) {
    if writeln!(writer, "{cookie}").and_then(|_| writer.flush()).is_err() {
        return (false, false);
    }
    let cookie_s = || cookie.to_string();
    for line in reader.lines() {
        let Ok(line) = line else { break };
        match parse_line(&line) {
            Msg::Prompt(text) => {
                emit(Ev::Prompt { cookie: cookie_s(), text: text.trim().to_string() });
                match cmd.recv() {
                    Ok(Cmd::Respond(pin)) => {
                        if writeln!(writer, "{pin}").and_then(|_| writer.flush()).is_err() {
                            return (false, false);
                        }
                    }
                    _ => return (false, false),
                }
            }
            Msg::Info(t) => emit(Ev::Info { cookie: cookie_s(), text: t.to_string() }),
            Msg::Error(t) => emit(Ev::Error { cookie: cookie_s(), text: t.to_string() }),
            Msg::Success => return (true, true),
            Msg::Failure => return (false, true),
            Msg::Other => {}
        }
    }
    (false, true)
}

fn drive(job: &Job) -> bool {
    let Some(user) = user_name(job.uid) else {
        eprintln!("n9-polkit: нет пользователя с uid {}", job.uid);
        return false;
    };
    let mut child: Child = match Command::new(HELPER)
        .arg(&user)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("n9-polkit: не запущен {HELPER}: {e}");
            return false;
        }
    };
    job.pid.store(child.id() as i32, Ordering::SeqCst);
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let (ok, alive) = converse(&job.cookie, BufReader::new(stdout), &mut stdin, &job.cmd, &|ev| job.notifier.send(ev));
    drop(stdin);
    if !ok {
        let _ = child.kill();
    }
    let _ = child.wait();
    if !alive && !ok {
        return false;
    }
    if ok {
        let reply = job.conn.call_method(
            Some(crate::agent::AUTHORITY_DEST),
            crate::agent::AUTHORITY_PATH,
            Some(crate::agent::AUTHORITY_IF),
            "AuthenticationAgentResponse2",
            &(job.uid, job.cookie.as_str()),
        );
        if let Err(e) = reply {
            eprintln!("n9-polkit: AuthenticationAgentResponse2 не отправлен: {e}");
            return false;
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pam_lines() {
        assert_eq!(parse_line("PAM_PROMPT_ECHO_OFF Password: "), Msg::Prompt("Password: "));
        assert_eq!(parse_line("PAM_PROMPT_ECHO_ON Login:"), Msg::Prompt("Login:"));
        assert_eq!(parse_line("PAM_ERROR_MSG Неверный пароль\r"), Msg::Error("Неверный пароль"));
        assert_eq!(parse_line("PAM_TEXT_INFO"), Msg::Info(""));
        assert_eq!(parse_line("SUCCESS"), Msg::Success);
        assert_eq!(parse_line("FAILURE"), Msg::Failure);
        assert_eq!(parse_line("что-то другое"), Msg::Other);
    }

    fn run_conv(input: &str, cmds: Vec<Cmd>) -> (bool, bool, Vec<String>, String) {
        use std::cell::RefCell;
        let (tx, rx) = std::sync::mpsc::channel();
        for c in cmds {
            tx.send(c).unwrap();
        }
        drop(tx);
        let evs = RefCell::new(Vec::new());
        let mut out = Vec::new();
        let (ok, alive) = converse("COOKIE1", input.as_bytes(), &mut out, &rx, &|e| {
            evs.borrow_mut().push(match e {
                Ev::Prompt { text, .. } => format!("prompt:{text}"),
                Ev::Error { text, .. } => format!("error:{text}"),
                Ev::Info { text, .. } => format!("info:{text}"),
                _ => "other".into(),
            })
        });
        (ok, alive, evs.into_inner(), String::from_utf8(out).unwrap())
    }

    #[test]
    fn success_sends_cookie_then_secret() {
        let (ok, alive, evs, out) =
            run_conv("PAM_PROMPT_ECHO_OFF Password:\nSUCCESS\n", vec![Cmd::Respond("s3cret".into())]);
        assert!(ok && alive);
        assert_eq!(out, "COOKIE1\ns3cret\n");
        assert_eq!(evs, vec!["prompt:Password:"]);
    }

    #[test]
    fn wrong_password_repeats_prompt_and_secret_not_in_events() {
        let (ok, _, evs, out) = run_conv(
            "PAM_PROMPT_ECHO_OFF Password:\nPAM_ERROR_MSG Неверный\nPAM_PROMPT_ECHO_OFF Password:\nSUCCESS\n",
            vec![Cmd::Respond("bad".into()), Cmd::Respond("good".into())],
        );
        assert!(ok);
        assert_eq!(out, "COOKIE1\nbad\ngood\n");
        assert_eq!(evs, vec!["prompt:Password:", "error:Неверный", "prompt:Password:"]);
        assert!(evs.iter().all(|e| !e.contains("bad") && !e.contains("good")));
    }

    #[test]
    fn failure_is_not_ok_but_alive() {
        let (ok, alive, _, _) = run_conv("PAM_PROMPT_ECHO_OFF P:\nFAILURE\n", vec![Cmd::Respond("x".into())]);
        assert!(!ok && alive);
    }

    #[test]
    fn cancel_during_prompt_stops_without_secret() {
        let (ok, alive, _, out) = run_conv("PAM_PROMPT_ECHO_OFF P:\nSUCCESS\n", vec![Cmd::Cancel]);
        assert!(!ok && !alive);
        assert_eq!(out, "COOKIE1\n");
    }

    #[test]
    fn eof_without_verdict_is_failure() {
        let (ok, _, evs, _) = run_conv("PAM_TEXT_INFO hello\n", vec![]);
        assert!(!ok);
        assert_eq!(evs, vec!["info:hello"]);
    }
}

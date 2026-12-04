// Проверка PIN или пароля через PAM (сервис снаружи, обычно "n9-lock").
// Свои FFI к libpam. Секрет не хранится и не логируется.
use std::ffi::{c_char, c_int, c_void, CString};
use std::ptr;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}
#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}
#[repr(C)]
struct PamConv {
    conv: extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int,
    appdata: *mut c_void,
}

const PAM_SUCCESS: c_int = 0;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;

#[link(name = "pam")]
extern "C" {
    fn pam_start(service: *const c_char, user: *const c_char, conv: *const PamConv, h: *mut *mut c_void) -> c_int;
    fn pam_authenticate(h: *mut c_void, flags: c_int) -> c_int;
    fn pam_acct_mgmt(h: *mut c_void, flags: c_int) -> c_int;
    fn pam_fail_delay(h: *mut c_void, usec: u32) -> c_int;
    fn pam_end(h: *mut c_void, status: c_int) -> c_int;
}

extern "C" fn conv(n: c_int, msgs: *mut *const PamMessage, resp: *mut *mut PamResponse, appdata: *mut c_void) -> c_int {
    unsafe {
        if n <= 0 || n > 32 || msgs.is_null() || resp.is_null() || appdata.is_null() {
            return PAM_CONV_ERR;
        }
        let r = libc::calloc(n as usize, std::mem::size_of::<PamResponse>()) as *mut PamResponse;
        if r.is_null() {
            return PAM_CONV_ERR;
        }
        for i in 0..n as usize {
            let m = &**msgs.add(i);
            if m.msg_style == PAM_PROMPT_ECHO_OFF || m.msg_style == PAM_PROMPT_ECHO_ON {
                let d = libc::strdup(appdata as *const c_char);
                if d.is_null() {
                    for j in 0..i {
                        let p = (*r.add(j)).resp;
                        if !p.is_null() {
                            zero_free(p);
                        }
                    }
                    libc::free(r as *mut c_void);
                    return PAM_CONV_ERR;
                }
                (*r.add(i)).resp = d;
            }
        }
        *resp = r;
        PAM_SUCCESS
    }
}

unsafe fn zero_free(p: *mut c_char) {
    let n = libc::strlen(p);
    for i in 0..n {
        ptr::write_volatile(p.add(i), 0);
    }
    libc::free(p as *mut c_void);
}

/// pam_unix на стадии account форкает помощника и в потомке зовёт setuid(0). Для не-root это ожидаемый отказ:
/// модуль пишет «setuid failed: Operation not permitted» уровнем DEBUG и идёт дальше (setuid-root unix_chkpwd
/// получает права при exec). Ни на проверку, ни на безопасность это не влияет, но шумит в журнале при каждом входе.
/// Решение: маска syslog процесса отсекает только DEBUG (потомок наследует маску). INFO и выше — ошибки PAM,
/// отказы аутентификации — остаются. Проверка account (срок/блокировка учётки) не ослаблена.
pub fn quiet_pam_debug() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        libc::setlogmask((1 << (libc::LOG_INFO + 1)) - 1); // LOG_UPTO(LOG_INFO)
    });
}

/// true, если секрет (PIN или пароль пользователя) принят. Блокирующая — вызывать из потока.
/// Копии секрета затираются; результат — только bool.
/// Пустой секрет не идёт в PAM.
pub fn check(service: &str, user: &str, secret: &[u8]) -> bool {
    // Пустой секрет не идёт в PAM: отказ до pam_start, без обращения к libpam.
    if secret.is_empty() {
        return false;
    }
    let (Ok(svc), Ok(usr), Ok(mut pw)) = (CString::new(service), CString::new(user), CString::new(secret.to_vec())) else {
        return false;
    };
    quiet_pam_debug();
    let ok = unsafe {
        let c = PamConv { conv, appdata: pw.as_ptr() as *mut c_void };
        let mut h: *mut c_void = ptr::null_mut();
        if pam_start(svc.as_ptr(), usr.as_ptr(), &c, &mut h) != PAM_SUCCESS {
            false
        } else {
            pam_fail_delay(h, 0);
            let mut rc = pam_authenticate(h, 0);
            if rc == PAM_SUCCESS {
                rc = pam_acct_mgmt(h, 0);
            }
            pam_end(h, rc);
            rc == PAM_SUCCESS
        }
    };
    // затереть копию в CString
    let mut raw = std::mem::take(&mut pw).into_bytes();
    crate::pin::wipe(&mut raw);
    ok
}

/// Имя пользователя процесса (не из окружения, чтобы не подменили).
pub fn current_user() -> Option<String> {
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_user_rejected_without_crash() {
        // Несуществующий сервис/пользователь: PAM падает в "other"/deny, функция возвращает false.
        assert!(!super::check("n9-lock-no-such-service", "n9-no-such-user", b"0000"));
        assert!(!super::check("n9-lock-no-such-service", "bad\0user", b"0000"));
    }

    #[test]
    fn debug_messages_are_masked_but_errors_are_not() {
        super::quiet_pam_debug();
        // setlogmask(0) только читает текущую маску.
        let m = unsafe { libc::setlogmask(0) };
        assert_eq!(m & (1 << libc::LOG_DEBUG), 0, "DEBUG должен быть отсечён");
        for lvl in [libc::LOG_INFO, libc::LOG_NOTICE, libc::LOG_WARNING, libc::LOG_ERR, libc::LOG_CRIT] {
            assert_ne!(m & (1 << lvl), 0, "уровень {lvl} должен остаться");
        }
    }

    #[test]
    fn empty_secret_rejected() {
        // Пустой секрет возвращается до pam_start. Непустой сюда не передавать: это уже libpam.
        assert!(!super::check("n9-lock", "nobody-n9", b""));
    }
}

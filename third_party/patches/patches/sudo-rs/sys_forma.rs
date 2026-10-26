//! FormaOS PAM backend — `sys_forma.rs`。
//!
//! 对外形参面与 `sys_linuxpam.rs` 同构（同名类型/常量/函数），但实现为
//! 进程内 Rust：认证 = 读 /Config/accounts/shadow + libsystem crypt(3)
//! （$5$/$6$，与 login/chpasswd 同一哈希体系）；`pam_chauthtok` = 同面
//! 写回 shadow（`/Config/accounts/.pwd.lock` fcntl 互斥，与 shadow-utils
//! 的 lckpwdf 半区互操作）。无 PAM 服务栈/模块机制——对话回调直接驱动
//! CLI 密码提示。
//!
//! 本文件是 FormaOS 的 backend 增量（经 cfg_attr 注册，上游主逻辑零改动），
//! 结构上对齐提交上游所需的形态。

#![allow(nonstandard_style)]
#![allow(unsafe_code)]

use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};

// ---------------------------------------------------------------------------
// 类型与常量（与 sys_linuxpam 同值同构）
// ---------------------------------------------------------------------------

/// 不透明句柄标记（linux 后端同款：实际指向 FormaHandle）。
pub type pam_handle_t = u8;

#[repr(C)]
pub struct pam_message {
    pub msg_style: c_int,
    pub msg: *const c_char,
}

#[repr(C)]
pub struct pam_response {
    pub resp: *mut c_char,
    pub resp_retcode: c_int,
}

#[repr(C)]
pub struct pam_conv {
    pub conv: Option<
        unsafe extern "C" fn(
            num_msg: c_int,
            msg: *mut *const pam_message,
            resp: *mut *mut pam_response,
            appdata_ptr: *mut c_void,
        ) -> c_int,
    >,
    pub appdata_ptr: *mut c_void,
}

pub const PAM_SUCCESS: u32 = 0;
pub const PAM_OPEN_ERR: u32 = 1;
pub const PAM_SYMBOL_ERR: u32 = 2;
pub const PAM_SERVICE_ERR: u32 = 3;
pub const PAM_SYSTEM_ERR: u32 = 4;
pub const PAM_BUF_ERR: u32 = 5;
pub const PAM_PERM_DENIED: u32 = 6;
pub const PAM_AUTH_ERR: u32 = 7;
pub const PAM_CRED_INSUFFICIENT: u32 = 8;
pub const PAM_AUTHINFO_UNAVAIL: u32 = 9;
pub const PAM_USER_UNKNOWN: u32 = 10;
pub const PAM_MAXTRIES: u32 = 11;
pub const PAM_NEW_AUTHTOK_REQD: u32 = 12;
pub const PAM_ACCT_EXPIRED: u32 = 13;
pub const PAM_SESSION_ERR: u32 = 14;
pub const PAM_CRED_UNAVAIL: u32 = 15;
pub const PAM_CRED_EXPIRED: u32 = 16;
pub const PAM_CRED_ERR: u32 = 17;
pub const PAM_NO_MODULE_DATA: u32 = 18;
pub const PAM_CONV_ERR: u32 = 19;
pub const PAM_AUTHTOK_ERR: u32 = 20;
pub const PAM_AUTHTOK_RECOVERY_ERR: u32 = 21;
pub const PAM_AUTHTOK_LOCK_BUSY: u32 = 22;
pub const PAM_AUTHTOK_DISABLE_AGING: u32 = 23;
pub const PAM_TRY_AGAIN: u32 = 24;
pub const PAM_IGNORE: u32 = 25;
pub const PAM_ABORT: u32 = 26;
pub const PAM_AUTHTOK_EXPIRED: u32 = 27;
pub const PAM_MODULE_UNKNOWN: u32 = 28;
pub const PAM_BAD_ITEM: u32 = 29;
pub const PAM_SILENT: u32 = 32768;
pub const PAM_DISALLOW_NULL_AUTHTOK: u32 = 1;
pub const PAM_REINITIALIZE_CRED: u32 = 8;
pub const PAM_CHANGE_EXPIRED_AUTHTOK: u32 = 32;
pub const PAM_USER: u32 = 2;
pub const PAM_TTY: u32 = 3;
pub const PAM_RUSER: u32 = 8;
pub const PAM_DATA_SILENT: u32 = 1073741824;
pub const PAM_PROMPT_ECHO_OFF: u32 = 1;
pub const PAM_PROMPT_ECHO_ON: u32 = 2;
pub const PAM_ERROR_MSG: u32 = 3;
pub const PAM_TEXT_INFO: u32 = 4;
pub const PAM_MAX_RESP_SIZE: u32 = 512;

const PAM_ITEM_USER: c_int = PAM_USER as c_int;
const PAM_ITEM_TTY: c_int = PAM_TTY as c_int;
const PAM_ITEM_RUSER: c_int = PAM_RUSER as c_int;

// ---------------------------------------------------------------------------
// FormaOS 句柄：保存 service/user/tty/ruser 与对话函数
// ---------------------------------------------------------------------------

struct FormaHandle {
    service: CString,
    user: Option<CString>,
    tty: Option<CString>,
    ruser: Option<CString>,
    conv: pam_conv,
}

unsafe fn handle<'a>(pamh: *mut pam_handle_t) -> &'a mut FormaHandle {
    &mut *(pamh as *mut FormaHandle)
}

/// 对话：发一条消息、收一个响应；返回后响应数组由调用方释放约定
/// （calloc 数组 + 泄漏字符串——此处统一 libc::free 回收）。
unsafe fn converse_one(h: &FormaHandle, style: u32, msg_text: &str) -> Result<Option<String>, u32> {
    let prompt = CString::new(msg_text).map_err(|_| PAM_CONV_ERR)?;
    let mut msg = pam_message {
        msg_style: style as c_int,
        msg: prompt.as_ptr(),
    };
    let mut msgs: [*const pam_message; 1] = [&msg];
    let mut resp: *mut pam_response = core::ptr::null_mut();
    let conv_fn = h.conv.conv.ok_or(PAM_CONV_ERR)?;
    let rc = conv_fn(1, msgs.as_mut_ptr(), &mut resp, h.conv.appdata_ptr);
    // 消息字符串是本函数的栈上 CString，随作用域释放，不得 free。
    if rc != 0 {
        if !resp.is_null() {
            libc::free(resp.cast());
        }
        return Err(PAM_CONV_ERR);
    }
    if resp.is_null() {
        return Err(PAM_CONV_ERR);
    }
    let out = if (*resp).resp.is_null() {
        None
    } else {
        Some(CStr::from_ptr((*resp).resp).to_string_lossy().into_owned())
    };
    libc::free((*resp).resp.cast());
    libc::free(resp.cast());
    Ok(out)
}

// ---------------------------------------------------------------------------
// 口令校验与 shadow 写回
// ---------------------------------------------------------------------------

const SHADOW_PATH: &str = "/Config/accounts/shadow";
const PWD_LOCK_PATH: &str = "/Config/accounts/.pwd.lock";

fn read_shadow() -> std::io::Result<Vec<(String, String)>> {
    let text = std::fs::read_to_string(SHADOW_PATH)?;
    let mut out = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let mut f = line.split(':');
        if let (Some(name), Some(hash)) = (f.next(), f.next()) {
            out.push((name.to_string(), hash.to_string()));
        }
    }
    Ok(out)
}

/// 常量时间口令比较（与 login 同款逐字节异或）。
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn verify_password(user: &str, pass: &str) -> bool {
    let entries = match read_shadow() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let setting = match entries.iter().find(|(n, _)| n == user).map(|(_, h)| h) {
        Some(h) if h.starts_with('$') => h.clone(),
        _ => return false, // 锁定/未设哈希：fail-closed
    };
    let cpass = match CString::new(pass) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let csalt = match CString::new(setting.as_str()) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let ret = unsafe { libc::crypt(cpass.as_ptr(), csalt.as_ptr()) };
    if ret.is_null() {
        return false;
    }
    let got = unsafe { CStr::from_ptr(ret) }.to_bytes();
    ct_eq(got, setting.as_bytes())
}

/// fcntl 记录锁（F_SETLK 阻塞重试）——与 shadow-utils 的 .pwd.lock 互操作。
unsafe fn pwd_lock(fd: c_int, lock: c_int) -> c_int {
    let ret = libc::fcntl(fd, libc::F_SETLK as c_int, &libc::flock {
        l_start: 0,
        l_len: 0,
        l_pid: 0,
        l_type: lock as libc::c_short,
        l_whence: 0,
    });
    ret
}

fn crypt_sha512(pass: &str) -> Option<String> {
    const SALT_CHARS: &[u8] =
        b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut rnd = [0u8; 12];
    let rc = unsafe { libc::getrandom(rnd.as_mut_ptr() as *mut libc::c_void, rnd.len(), 0) };
    if (rc as isize) < 0 {
        return None;
    }
    let mut salt = String::with_capacity(12);
    for &b in rnd.iter() {
        salt.push(SALT_CHARS[(b % SALT_CHARS.len() as u8) as usize] as char);
    }
    let setting = format!("$6${salt}$");
    let cpass = CString::new(pass).ok()?;
    let csalt = CString::new(setting).ok()?;
    let ret = unsafe { libc::crypt(cpass.as_ptr(), csalt.as_ptr()) };
    if ret.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(ret) }.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------------------
// pam_* 接口实现
// ---------------------------------------------------------------------------

pub unsafe fn pam_start(
    service_name: *const c_char,
    user: *const c_char,
    pam_conversation: *const pam_conv,
    pamh: *mut *mut pam_handle_t,
) -> c_int {
    if pamh.is_null() || pam_conversation.is_null() {
        return PAM_BUF_ERR as c_int;
    }
    let service = CStr::from_ptr(service_name).to_string_lossy().into_owned();
    let user = if user.is_null() {
        None
    } else {
        Some(CStr::from_ptr(user).to_string_lossy().into_owned())
    };
    let handle = FormaHandle {
        service: CString::new(service).unwrap_or_default(),
        user: user.map(|u| CString::new(u).unwrap_or_default()),
        tty: None,
        ruser: None,
        conv: pam_conv {
            conv: (*pam_conversation).conv,
            appdata_ptr: (*pam_conversation).appdata_ptr,
        },
    };
    *pamh = Box::into_raw(Box::new(handle)) as *mut pam_handle_t;
    PAM_SUCCESS as c_int
}

pub unsafe fn pam_set_item(pamh: *mut pam_handle_t, item_type: c_int, item: *const c_void) -> c_int {
    let h = handle(pamh);
    let s = if item.is_null() {
        None
    } else {
        Some(CStr::from_ptr(item as *const c_char).to_string_lossy().into_owned())
    };
    match item_type {
        x if x == PAM_ITEM_USER => {
            h.user = s.map(|u| CString::new(u).unwrap_or_default());
        }
        x if x == PAM_ITEM_TTY => {
            h.tty = s.map(|u| CString::new(u).unwrap_or_default());
        }
        x if x == PAM_ITEM_RUSER => {
            h.ruser = s.map(|u| CString::new(u).unwrap_or_default());
        }
        _ => return PAM_BAD_ITEM as c_int,
    }
    PAM_SUCCESS as c_int
}

pub unsafe fn pam_get_item(
    pamh: *const pam_handle_t,
    item_type: c_int,
    item: *mut *const c_void,
) -> c_int {
    let h = &*(pamh as *const FormaHandle);
    let slot: Option<&CString> = match item_type {
        x if x == PAM_ITEM_USER => h.user.as_ref(),
        x if x == PAM_ITEM_TTY => h.tty.as_ref(),
        x if x == PAM_ITEM_RUSER => h.ruser.as_ref(),
        _ => return PAM_BAD_ITEM as c_int,
    };
    *item = match slot {
        Some(c) => c.as_ptr() as *const c_void,
        None => core::ptr::null(),
    };
    PAM_SUCCESS as c_int
}

pub unsafe fn pam_authenticate(pamh: *mut pam_handle_t, flags: c_int) -> c_int {
    let h = handle(pamh);
    let user = match &h.user {
        Some(u) => u.to_string_lossy().into_owned(),
        None => return PAM_USER_UNKNOWN as c_int,
    };
    let pass = match converse_one(h, PAM_PROMPT_ECHO_OFF, "Password: ") {
        Ok(Some(p)) if !p.is_empty() => p,
        Ok(_) => {
            // 空口令一律拒绝（fail-closed，与 login 口令体系一致）。
            let _ = flags & (PAM_DISALLOW_NULL_AUTHTOK as c_int);
            return PAM_AUTH_ERR as c_int;
        }
        Err(e) => return e as c_int,
    };
    if verify_password(&user, &pass) {
        PAM_SUCCESS as c_int
    } else {
        PAM_AUTH_ERR as c_int
    }
}

pub unsafe fn pam_acct_mgmt(_pamh: *mut pam_handle_t, _flags: c_int) -> c_int {
    // FormaOS 无账号过期语义（shadow 老化字段全空）。
    PAM_SUCCESS as c_int
}

pub unsafe fn pam_setcred(_pamh: *mut pam_handle_t, _flags: c_int) -> c_int {
    // 凭据即身份三元组，exec 时由内核 DAC S_ISUID 语义完成切换。
    PAM_SUCCESS as c_int
}

pub unsafe fn pam_open_session(_pamh: *mut pam_handle_t, _flags: c_int) -> c_int {
    PAM_SUCCESS as c_int
}

pub unsafe fn pam_close_session(_pamh: *mut pam_handle_t, _flags: c_int) -> c_int {
    PAM_SUCCESS as c_int
}

pub unsafe fn pam_chauthtok(pamh: *mut pam_handle_t, _flags: c_int) -> c_int {
    let h = handle(pamh);
    let user = match &h.user {
        Some(u) => u.to_string_lossy().into_owned(),
        None => return PAM_USER_UNKNOWN as c_int,
    };

    // 当前口令校验（root 改他人口令时也要求先验证自己——与 sudo 语义一致）。
    let current = match converse_one(h, PAM_PROMPT_ECHO_OFF, "Current password: ") {
        Ok(Some(p)) => p,
        Ok(None) => return PAM_AUTHTOK_ERR as c_int,
        Err(e) => return e as c_int,
    };
    if !verify_password(&user, &current) {
        return PAM_AUTH_ERR as c_int;
    }

    let new1 = match converse_one(h, PAM_PROMPT_ECHO_OFF, "New password: ") {
        Ok(Some(p)) if !p.is_empty() => p,
        _ => return PAM_AUTHTOK_ERR as c_int,
    };
    let new2 = match converse_one(h, PAM_PROMPT_ECHO_OFF, "Retype new password: ") {
        Ok(Some(p)) => p,
        Ok(None) => return PAM_AUTHTOK_ERR as c_int,
        Err(e) => return e as c_int,
    };
    if new1 != new2 {
        return PAM_AUTHTOK_ERR as c_int;
    }
    let hash = match crypt_sha512(&new1) {
        Some(h) => h,
        None => return PAM_AUTHTOK_ERR as c_int,
    };

    // .pwd.lock（fcntl F_SETLK，与 shadow-utils 互操作）+ shadow 写回。
    let cpath = CString::new(PWD_LOCK_PATH).unwrap_or_default();
    let lock_fd = libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_CREAT, 0o600);
    if lock_fd < 0 {
        return PAM_SYSTEM_ERR as c_int;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if pwd_lock(lock_fd, 1 /* F_WRLCK */) == 0 {
            break;
        }
        if std::time::Instant::now() > deadline {
            libc::close(lock_fd);
            return PAM_AUTHTOK_LOCK_BUSY as c_int;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let rc = (|| {
        let text = match std::fs::read_to_string(SHADOW_PATH) {
            Ok(v) => v,
            Err(_) => return PAM_SYSTEM_ERR as c_int,
        };
        let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        let entry = format!("{user}:{hash}:::::::");
        let mut found = false;
        for l in lines.iter_mut() {
            if l.split(':').next() == Some(user.as_str()) {
                *l = entry.clone();
                found = true;
            }
        }
        if !found {
            lines.push(entry);
        }
        let mut out = lines.join("\n");
        out.push('\n');
        if std::fs::write(SHADOW_PATH, out).is_err() {
            return PAM_SYSTEM_ERR as c_int;
        }
        PAM_SUCCESS as c_int
    })();

    pwd_lock(lock_fd, 2 /* F_UNLCK */);
    libc::close(lock_fd);
    rc
}

pub unsafe fn pam_getenvlist(_pamh: *mut pam_handle_t) -> *mut *mut c_char {
    // FormaOS 无 PAM 环境注入：返回仅含 NULL 的 malloc 数组（消费方按
    // 约定遍历至 NULL 并 free 整个数组）。
    let list = libc::malloc(core::mem::size_of::<*mut c_char>()) as *mut *mut c_char;
    if !list.is_null() {
        *list = core::ptr::null_mut();
    }
    list
}

pub unsafe fn pam_strerror(_pamh: *mut pam_handle_t, _errnum: c_int) -> *const c_char {
    b"FormaOS PAM error\0".as_ptr() as *const c_char
}

pub unsafe fn pam_end(pamh: *mut pam_handle_t, _pam_status: c_int) -> c_int {
    if !pamh.is_null() {
        drop(Box::from_raw(pamh as *mut FormaHandle));
    }
    PAM_SUCCESS as c_int
}

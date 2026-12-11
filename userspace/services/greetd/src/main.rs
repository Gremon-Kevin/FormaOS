//! greetd — FormaOS 的图形登录管理器（0013）。
//!
//! 它是**唯一**持 `svc:session` 票、**唯一**改内核会话锁位的进程，也是
//! 图形会话的父进程：登录页 → 认证 → 派生 `sessiond` → 注销/锁屏后回到
//! 登录页或锁屏页。
//!
//! 为什么常驻：票按 pid 记，compd 建锁窗时要求发送方 pid 与票主一致
//! （`objects.rs` 的 `lock_ticket_ok`）——登录页可以消失，但**进程不能死**，
//! 否则锁屏就再也画不出来了。
//!
//! 为什么不自己画像素：旧 sessiond 直接往 framebuffer 上画画，锁屏和桌面
//! 是两套字、两套皮肤。现在界面全部是 ObjectUI 元素 + kit 控件，和
//! Workbench、dockd 同一套光栅器。
//!
//! 进程内三个线程各管一件事，边界很硬：
//!   1. 主线程（ObjectUI 事件循环）——窗口、锁位、认证、会话表；
//!   2. `greet::serve` 的接收线程——只往队列里压请求，`post_wake` 叫醒主线程；
//!   3. 每个会话一条 `waitpid` 守候线程——只置 `ended` 标志。

mod auth;
mod greet;
mod session;
mod theme;
mod ui;

use std::ffi::CString;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use objectui_core as gpui;
use gpui::{
    div, point, px, rgb, size, App, AppContext, Application, Bounds, Context, IntoElement,
    QuitMode, Render, Styled, Window, WindowBounds, WindowKind, WindowOptions,
};
use objectui_forma::FormaPlatform;

use crate::ui::Greeter;

/// 登录页首帧标记（验收脚本按这行判 UI 上屏）。
static FIRST_FRAME: AtomicBool = AtomicBool::new(true);

/// 全局快捷键修饰位（与 `libwire::proto::system::HK_ALT` 同值）。
const HK_ALT: u8 = 1;

/// 锁窗上该画哪一页。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Show {
    /// 没有人登录：账户选择页。
    Login,
    /// 会话中锁屏：直接是 `<user>` 的密码页，按钮是「解锁」。
    Unlock(String),
}

/// 主线程待办：Anchor 每帧取一次，一次只处理一扇窗。
static PENDING: Mutex<Option<Show>> = Mutex::new(None);
/// 屏上是否已经有一扇锁窗（登录页 / 锁屏页）。
///
/// 这是 greetd 唯一的窗口状态，必须有：`window_destroy()` 打的是"本进程
/// **最后创建**的那个窗口"，一旦叠了两扇锁窗，销毁就落到新窗上、旧窗
/// 永远留在屏上。所有开窗路径都要在 `UI_UP` 为假时才动。
static UI_UP: AtomicBool = AtomicBool::new(false);

fn serial(msg: &str) {
    let mut v = Vec::with_capacity(msg.len() + 1);
    v.extend_from_slice(msg.as_bytes());
    v.push(b'\n');
    unsafe { libsystem::api::console_write_kernel(v.as_ptr(), v.len()) };
}

/// 请求主线程开一扇锁窗。任何线程可调。
pub fn request_show(show: Show) {
    {
        let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        *p = Some(show);
    }
    FormaPlatform::post_wake();
}

fn take_pending() -> Option<Show> {
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    p.take()
}

/// fork + execve（fd 继承，env 继承）。用于 `/textmode` 起 `forma-target`。
///
/// 必须由子进程去发换目标请求：`disable greetd` 会把调用者杀掉，父进程
/// 自己跑过去就没人给用户画登录页了（0013 §4.6）。
pub fn spawn_detached(path: &str, args: &[&str]) -> bool {
    let Ok(cpath) = CString::new(path) else { return false };
    let mut owned: Vec<CString> = Vec::with_capacity(args.len());
    for a in args {
        match CString::new(*a) {
            Ok(c) => owned.push(c),
            Err(_) => return false,
        }
    }
    let mut argv: Vec<*const libc::c_char> = Vec::with_capacity(owned.len() + 2);
    argv.push(cpath.as_ptr());
    for c in &owned {
        argv.push(c.as_ptr());
    }
    argv.push(core::ptr::null());
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return false;
    }
    if pid == 0 {
        unsafe {
            libc::execve(cpath.as_ptr(), argv.as_ptr(), core::ptr::null());
            libc::_exit(127);
        }
    }
    true
}

/// 关掉当前这扇锁窗（登录成功 / 解锁成功 / 注销后换页）。
///
/// 只发 `window::DESTROY` 不够、只 `remove_window()` 也不够：前者留下 gpui
/// 的窗口对象（0 窗口时事件循环没有视图可调），后者只是本地标记——
/// compd 收到的是"缩到 1×1"的 `MOVE_REQUEST`，那块旧像素会钉在屏上。
pub fn close_login(window: &mut Window) {
    FormaPlatform::window_destroy();
    window.remove_window();
    UI_UP.store(false, Ordering::Relaxed);
}

/// 建一扇全屏锁窗并画 `show`。锁位已置（幂等）。
fn open_login(app: &mut App, show: Show) {
    if UI_UP.load(Ordering::Relaxed) {
        // 已有锁窗：不叠第二层（否则 window_destroy 会打错窗口）。
        return;
    }
    if !FormaPlatform::session_lock(true) {
        serial("[greetd] lock failed");
        return;
    }
    let k = objectui_forma::output_scale();
    let mut opts = WindowOptions::default();
    opts.kind = WindowKind::Lock;
    opts.show = true;
    opts.focus = true;
    opts.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
        point(px(0.0), px(0.0)),
        size(px(1920.0 / k), px(1080.0 / k)),
    )));
    let built = match &show {
        Show::Login => app.open_window(opts, |_w, cx| cx.new(Greeter::new)),
        Show::Unlock(user) => {
            let user = user.clone();
            app.open_window(opts, move |_w, cx| cx.new(|cx| Greeter::new_locked(cx, user)))
        }
    };
    match built {
        Ok(_) => {
            UI_UP.store(true, Ordering::Relaxed);
            serial(match show {
                Show::Login => "[greetd] login window up",
                Show::Unlock(_) => "[greetd] lock window up",
            });
        }
        Err(e) => eprintln!("[greetd] lock window failed: {e:#}"),
    }
}

/// 锚窗：1×1 的面板，永不关闭。
///
/// 它不解锁、不画界面，只做三件主线程才能做的事：
///   1. 把 `svc:greet` 收到的请求（锁定/注销）落到锁位与窗口上；
///   2. 把全局快捷键（Alt+L）从平台队列里取走；
///   3. 每秒被秒脉冲叫一次，检查会话表——会话结束就重新上锁并重建登录页。
///
/// 为什么需要它：登录成功后登录页窗口是**真的销毁**（`remove_window`），
/// 进程里会一个窗口都没有；gpui 在 0 窗口时不再回调任何视图，没有任何
/// 地方能执行"会话结束 → 回登录页"。留一个 1px 的锚，循环就一直在跑。
struct Anchor;

impl Render for Anchor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // ① 外壳请求：锁定 / 注销。受理判据在 greet.rs（进程组），这里只执行。
        while let Some(req) = greet::take() {
            match req {
                greet::Req::Lock => {
                    if session::is_running() && !FormaPlatform::session_locked() {
                        let user = session::state().user.clone().unwrap_or_default();
                        eprintln!("[greetd] lock requested user={user}");
                        request_show(Show::Unlock(user));
                    }
                }
                greet::Req::Logout => {
                    if session::is_running() {
                        eprintln!("[greetd] logout requested");
                        session::terminate();
                        // 锁屏态的那条注销路径不在这里：它带着确认框，
                        // 由 `Greeter` 自己关窗 + 换页（见 ui.rs）。
                    }
                }
            }
        }
        // ② 全局快捷键：Alt+L 立刻锁定（会话中才有效）。
        while let Some((mods, code, _obj)) = FormaPlatform::hotkey_take() {
            if mods & HK_ALT != 0 && code == b'l' {
                if session::is_running() && !FormaPlatform::session_locked() {
                    let user = session::state().user.clone().unwrap_or_default();
                    eprintln!("[greetd] hotkey alt+l -> lock");
                    request_show(Show::Unlock(user));
                }
            }
        }
        // ③ 会话结束 → 回收 → 重新上锁 → 回账户页（不是密码页）。
        let ended = {
            let s = session::state();
            s.ended
        };
        if ended {
            eprintln!("[greetd] session ended, back to login");
            session::clear();
            if !FormaPlatform::session_lock(true) {
                serial("[greetd] re-lock failed");
            }
            request_show(Show::Login);
        }
        // ④ 开窗（必须放在最后：上面几步可能刚把 `Show` 换成 Login）。
        //
        // 换页（锁屏 → 账户页）由**持有那扇窗的视图**负责关窗再请求：
        // 这里没有那扇窗的句柄，`window_destroy()` 也只能打最新的一扇，
        // 在锚窗里替别人关窗只会关错。`open_login` 自己带 `UI_UP` 守卫，
        // 所以重复请求最多是空转一次。
        if let Some(show) = take_pending() {
            open_login(cx, show);
        }
        div().size_full().bg(rgb(0x00_00_00))
    }
}

fn main() {
    serial("[greetd] start");
    if !libservice::require("greetd") {
        serial("[greetd] not started by sysmgr; abort");
        return;
    }
    libservice::mark(b"greetd");

    // 1) 连 compd。连不上就没必要碰锁位——锁上了却画不出登录页，等于把
    //    用户锁在一个没有界面的会话里（旧 sessiond 的教训，0013 §3.2）。
    let mut platform = None;
    for attempt in 1..=200 {
        match FormaPlatform::new_sized(1920, 1080) {
            Ok(p) => {
                serial("[greetd] svc:ui connected");
                platform = Some(p);
                break;
            }
            Err(e) => {
                if attempt <= 3 {
                    eprintln!("[greetd] platform init attempt {attempt} failed: {e:#}");
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
    let Some(platform) = platform else {
        serial("[greetd] giving up: svc:ui unreachable");
        return;
    };

    // 2) 先领票，再上锁。顺序不能反：票拿不到就没有画锁屏的资格，锁位却已
    //    经是 1——用户被锁死。
    let ticket = match FormaPlatform::session_ticket() {
        Ok(fd) => fd,
        Err(e) => {
            eprintln!("[greetd] session ticket: {e:#}");
            serial("[greetd] no ticket; abort");
            return;
        }
    };
    serial(&format!("[greetd] ticket cap={ticket}"));
    if !FormaPlatform::session_lock(true) {
        serial("[greetd] lock failed; abort");
        return;
    }
    serial("[greetd] locked");

    // 3) `svc:greet`：dockd 的锁定/注销只能走这里（0013 §5.6）。
    greet::serve();
    if !greet::published() {
        // 不是致命错误：登录/认证/会话都在主线程，只是外壳的锁定按钮变哑。
        serial("[greetd] svc:greet missing; shell lock/logout unavailable");
    }
    // 4) 时钟/会话轮询：秒脉冲。
    FormaPlatform::enable_second_ticks();
    // 5) 全局快捷键 Alt+L（锁屏入口）。
    FormaPlatform::hotkey_register(HK_ALT, b'l', 1);

    let plat = Rc::new(platform);
    Application::with_platform(plat)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |app: &mut App| {
            // 锚窗（1×1 面板）：进程的心跳，见 `Anchor` 的注释。
            let mut anchor = WindowOptions::default();
            anchor.kind = WindowKind::PopUp;
            anchor.show = true;
            anchor.focus = false;
            anchor.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(1.0), px(1.0)),
            )));
            match app.open_window(anchor, |_w, cx| cx.new(|_| Anchor)) {
                Ok(_) => serial("[greetd] anchor window up"),
                Err(e) => eprintln!("[greetd] anchor window failed: {e:#}"),
            }
            // 登录页：全屏锁窗。锁位已置，票已随进程持有。
            open_login(app, Show::Login);
        });
}

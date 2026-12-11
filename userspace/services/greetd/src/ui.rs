//! 登录页视图（0013 §6）。
//!
//! 一个状态机驱动的单视图，不是三个窗口、也不是路由：卡片尺寸与内容随
//! 状态变，时钟与底行不动。三页 = `Picker` / `OtherUser` / `Password`，
//! 坐标全部按 §6.4 / §6.5 的标尺表写死（相对卡片），窗口缩放只改两处：
//! 卡片在屏幕上的居中位置、以及 roomy/compact 两档的尺寸参数。
//!
//! 不支持方向键 / Home / End：compd 的字节流里它们是 ESC 序列，ObjectUI 会
//! 拆成 3 个字符（`forma/src/window.rs` 的 `byte_to_keystroke` 只映射单
//! 字节）。密码框不需要它们，这是已知限制，不是 bug。

use std::time::{Duration, Instant};

use objectui_core as gpui;
use gpui::{
    div, linear_color_stop, linear_gradient3, px, rgb, rgba, AnyElement, App, AppContext, Context,
    Div, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window,
};
use objectui_forma::FormaPlatform;
use objectui_kit::{render_input, Avatar, Button, Card, TextInputState};

use crate::auth;
use crate::session;
use crate::theme;

/// 三页 + 会话启动中的短暂态。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Picker,
    OtherUser,
    Password,
    Starting,
}

/// 一档尺寸参数（§6.11 两档：roomy / compact）。
#[derive(Clone, Copy)]
struct Scale {
    clock_px: f32,
    clock_h: f32,
    date_px: f32,
    /// 密码卡片尺寸。
    pw_w: f32,
    pw_h: f32,
    /// 账户瓦片边长 / 间距 / 卡片内边距 / 头像边长。
    tile: f32,
    gap: f32,
    pad: f32,
    avatar: f32,
    /// 卡片内部 0.9 收缩（compact 用；roomy 恒 1.0）。
    k: f32,
}

pub struct Greeter {
    users: Vec<auth::User>,
    stage: Stage,
    /// 账户页当前高亮的瓦片（`users.len()` = 「其他用户」）。
    sel: usize,
    /// 密码页对应的账户名。
    user: String,
    /// 失败提示（None = 空态提示语）。
    err: Option<SharedStatic>,
    fails: u32,
    backoff_until: Option<Instant>,
    /// 会话启动中（窗口即将销毁，按钮文案「正在启动会话…」）。
    starting: Option<String>,
    /// §6.8 verifying：判定已经出来了，但在等 200ms 最短展示过去。
    ///
    /// 本地认证只要 1–3ms，直接切结果的话用户只会看到卡片"跳"一下，看不出
    /// 到底有没有在验证。这里把结果压住 200ms，期间输入禁用、按钮显示「…」。
    verify: Option<Verify>,
    /// 判定成功后的收尾（等淡出 120ms 再销毁窗口 / 解锁 / 派生会话）。
    commit: Option<(String, Instant)>,
    /// §6.10 动效：当前时间轴（`None` = 静止）。
    anim: Option<Anim>,
    /// 首帧入场动画是否已经放过了。
    entered: bool,
    /// 确认框打开的时刻（scrim 淡入用）。
    confirm_at: Option<Instant>,
    other_input: gpui::Entity<TextInputState>,
    pass_input: gpui::Entity<TextInputState>,
    root: FocusHandle,
    /// 切页后要把焦点交给谁：true = 当前页的输入框。
    want_focus: bool,
    /// 电源按钮的第一下（3 秒内再点才真关）。
    power_armed: Option<Instant>,
    /// 按钮要求的「下一帧提交」：kit::Button 的回调只给 `&mut App`，拿不到
    /// `&mut Window`（销毁窗口要用），所以按钮只置标记，真正提交在 render 顶部做。
    want_submit: bool,
    /// 整屏逻辑尺寸（首帧从 `window.bounds()` 取，之后不变）。
    screen: (f32, f32),
    /// 锁定态（会话中锁屏）：密码页就是锁屏页。
    ///
    /// 它只改四处（§6.6）：账户行尾词、卡片底部 ghost 的去向、主按钮文案、
    /// 空态提示语。别的像素与登录态完全一致，不做锁头图标、不做磨砂。
    locked: bool,
    /// 切换账户确认框的焦点（`Some(0)` = 取消、`Some(1)` = 切换账户、
    /// `None` = 没开）。默认落在「取消」上——防手滑注销（§6.7）。
    confirm: Option<u8>,
    /// 确认框里的「切换账户」：注销要 `&mut Window`（关锁窗），
    /// 按钮回调只有 `&mut App`，所以置标记、在 render 顶部执行。
    want_logout: bool,
    /// 把焦点收到根上（确认框是模态的：打字不能再进密码框）。
    want_root: bool,
}

/// `err` 用 `&'static str` 就够：文案全部固定（§6.12），不做字符串拼接。
type SharedStatic = &'static str;

/// 一次「已验证、等展示」的判定结果。
#[derive(Clone, Copy)]
struct Verify {
    /// 最早可以落地时刻（提交时刻 + 200ms）。
    at: Instant,
    /// 判定结果（read 时一次性取走）。
    ok: bool,
}

/// §6.10 动的四种场景（锁定进入明确**不**动，安全优先）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AnimKind {
    /// 首帧入场：y +8 → 0，opacity 0 → 1（120ms）。
    Enter,
    /// 换页：新页 opacity 0 → 1（140ms，不做横向滑）。
    PageIn,
    /// 口令错误：x ±6px 三段衰减（240ms）。
    Shake,
}

struct Anim {
    kind: AnimKind,
    start: Instant,
    ms: f32,
}

/// `FORMA_REDUCE_MOTION=1` → §6.10 的降级档：全部瞬切。
fn reduce_motion() -> bool {
    static CACHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        std::env::var_os("FORMA_REDUCE_MOTION")
            .map(|v| v != "0" && !v.is_empty())
            .unwrap_or(false)
    })
}

/// 一帧的动效求值结果（逻辑像素 / 0..1）。
struct Frame {
    dx: f32,
    dy: f32,
    alpha: f32,
}

/// ease-out（三次）：§6.10 只要求"出场减速"，不用日历级的曲线。
fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// 抖动三段衰减：`sin` 三周 + 线性衰减，±6px（§6.10「3 段衰减」）。
fn shake_offset(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    6.0 * (1.0 - t) * (t * core::f32::consts::TAU * 3.0).sin()
}

const TXT_PW_HINT: &str = "输入密码以登录";
const TXT_UNLOCK_HINT: &str = "输入密码以解锁";
const TXT_WRONG: &str = "密码不正确";
const TXT_VERIFYING: &str = "验证中";
const TXT_STARTING: &str = "正在启动会话…";
const TXT_OTHER_HINT: &str = "输入用户名";
/// 锁定态确认框（§6.7）。文案固定，不做"N 个程序未保存"这类探测：
/// compd 没有会话内应用清单（0012 §3）。
const TXT_SWITCH_TITLE: &str = "切换账户将结束当前会话";
const TXT_SWITCH_CANCEL: &str = "取消";
const TXT_SWITCH_OK: &str = "切换账户";

/// §6.8：「验证中」这一态的最短展示时长（ms）。本地认证 1–3ms，不压这一下
/// 用户看不到任何反馈。
const VERIFY_MIN_MS: u64 = 200;

impl Greeter {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let users = auth::accounts();
        eprintln!("[greetd] accounts: {:?}", users.iter().map(|u| &u.name).collect::<Vec<_>>());
        let mut g = Self::blank(cx);
        g.users = users;
        g
    }

    /// 锁屏页：直接落在 `<user>` 的密码页上，按钮是「解锁」。
    pub fn new_locked(cx: &mut Context<Self>, user: String) -> Self {
        let mut g = Self::blank(cx);
        g.users = auth::accounts();
        g.stage = Stage::Password;
        g.user = user.clone();
        g.locked = true;
        // 节流计数跨开机（§4.2）：重启不是绕过退避的入口。
        g.fails = auth::fails_load(&user);
        g.want_focus = true;
        eprintln!("[greetd] lock screen for {user} (fails={})", g.fails);
        g
    }

    fn blank(cx: &mut Context<Self>) -> Self {
        // 回车提交必须挂在输入框自己身上：焦点在输入框上时 gpui 只把键投给
        // 焦点路径，`enter` 不会冒泡到根节点的 `on_key_down`（登录页曾经的
        // 现象：口令输进去了，回车没反应，永远停在密码页）。
        let other_ent = cx.entity().downgrade();
        let other_input = cx.new(|cx| {
            let mut s = TextInputState::new("", cx).bare();
            s.on_change(|_t, _cx| {});
            s.on_submit(move |_w, cx| {
                let _ = other_ent.update(cx, |g, cx| g.submit_other(cx));
            });
            s
        });
        let pass_ent = cx.entity().downgrade();
        let pass_input = cx.new(|cx| {
            let mut s = TextInputState::new("", cx).bare().obscure('•');
            s.on_change(|_t, _cx| {});
            s.on_submit(move |w, cx| {
                let _ = pass_ent.update(cx, |g, cx| g.submit_password(w, cx));
            });
            s
        });
        Self {
            users: Vec::new(),
            stage: Stage::Picker,
            sel: 0,
            user: String::new(),
            err: None,
            fails: 0,
            backoff_until: None,
            starting: None,
            other_input,
            pass_input,
            root: cx.focus_handle(),
            // 首帧就要把焦点落到根上：gpui 的 `on_key_down` 只投给**有焦点**
            // 的元素，Picker 页没有任何输入框，不主动 focus 根节点就一个键
            // 都收不到（实测：登录页画得出来，回车/Tab 全无反应）。
            want_focus: true,
            power_armed: None,
            want_submit: false,
            screen: (1920.0, 1080.0),
            locked: false,
            confirm: None,
            want_logout: false,
            want_root: false,
            verify: None,
            commit: None,
            anim: None,
            entered: false,
            confirm_at: None,
        }
    }

    fn scale(&self) -> Scale {
        let (_, h) = self.screen;
        if h >= 900.0 {
            Scale {
                clock_px: 48.0,
                clock_h: 56.0,
                date_px: 13.0,
                pw_w: 360.0,
                pw_h: 406.0,
                tile: 160.0,
                gap: 16.0,
                pad: 32.0,
                avatar: 72.0,
                k: 1.0,
            }
        } else {
            Scale {
                clock_px: 40.0,
                clock_h: 44.0,
                date_px: 12.0,
                pw_w: 360.0,
                pw_h: 366.0,
                tile: 136.0,
                gap: 14.0,
                pad: 24.0,
                avatar: 60.0,
                k: 0.9,
            }
        }
    }

    /// 卡片顶部 y：roomy 由整栈高 530 反推，compact 由 466 反推（§6.11）。
    fn clock_y(&self) -> f32 {
        let (_, h) = self.screen;
        let stack = if h >= 900.0 { 530.0 } else { 466.0 };
        ((h - stack) / 2.0).max(8.0)
    }

    fn card_y(&self) -> f32 {
        self.clock_y() + if self.screen.1 >= 900.0 { 124.0 } else { 100.0 }
    }

    fn account_w(&self, n: usize) -> f32 {
        let s = self.scale();
        s.pad * 2.0 + n as f32 * s.tile + (n as f32 - 1.0) * s.gap
    }

    fn backoff_left(&self) -> u32 {
        match self.backoff_until {
            Some(t) => {
                let left = t.saturating_duration_since(Instant::now());
                left.as_secs() as u32 + u32::from(left.subsec_millis() > 0)
            }
            None => 0,
        }
    }

    fn to_picker(&mut self, cx: &mut Context<Self>) {
        self.stage = Stage::Picker;
        // 换页必须整窗重画：新旧两页的元素树完全不同，只按"增量脏区"合成
        // 会在屏上留下上一页的边框/焦点环残影（实测：账户页→密码页后，
        // 卡片右边缘那条 1px 亮线一直挂在原地）。
        FormaPlatform::request_full_repaint();
        self.err = None;
        self.user.clear();
        self.pass_input.update(cx, |s, _| s.set_text(""));
        self.want_focus = false;
        self.verify = None;
        self.start_anim(AnimKind::PageIn, 140.0, cx);
        cx.notify();
    }

    /// 关掉确认框，焦点回密码框，口令内容保留（§6.7「拒绝」）。
    fn dismiss_confirm(&mut self, cx: &mut Context<Self>) {
        self.confirm = None;
        self.confirm_at = None;
        self.want_focus = true;
        cx.notify();
    }

    /// 确认切换账户：注销当前会话并回账户页。
    ///
    /// 顺序不能反：先请求换页（`request_show` 是幂等的标记），再关窗；
    /// 反过来的话 `close_login` 之后 `UI_UP` 已是假，Anchor 若抢先开窗，
    /// 会开到"还没换页"的位置上。
    fn confirm_logout(&mut self, cx: &mut Context<Self>) {
        self.confirm = None;
        self.want_logout = true;
        cx.notify();
    }

    fn to_password(&mut self, user: String, cx: &mut Context<Self>) {
        self.stage = Stage::Password;
        // 见 `to_picker`：换页整窗重画，否则上一页的边框留着当"残影"。
        FormaPlatform::request_full_repaint();
        self.user = user;
        self.err = None;
        // 节流计数从磁盘读：同一个账户上一轮失败过，这一轮接着算。
        self.fails = auth::fails_load(&self.user);
        self.backoff_until = None;
        self.pass_input.update(cx, |s, _| {
            s.set_text("");
            s.cursor_to_end();
        });
        self.want_focus = true;
        self.start_anim(AnimKind::PageIn, 140.0, cx);
        cx.notify();
    }

    /// 起一条动效时间轴（降级档直接不起，等于瞬切）。
    fn start_anim(&mut self, kind: AnimKind, ms: f32, cx: &mut Context<Self>) {
        if reduce_motion() {
            self.anim = None;
            return;
        }
        self.anim = Some(Anim {
            kind,
            start: Instant::now(),
            ms,
        });
        // 主循环平时只等脏标记；动效必须自己排下一帧，否则会停在中途。
        FormaPlatform::post_wake_after(16);
        cx.notify();
    }

    /// 求值当前帧的位移/透明度。动画结束时顺手清掉时间轴。
    fn frame(&mut self) -> Frame {
        let mut f = Frame {
            dx: 0.0,
            dy: 0.0,
            alpha: 1.0,
        };
        // 成功后的淡出占用整卡片透明度：它比 `anim` 优先级高（两者不会同时
        // 存在——进 commit 时 verify 已经清了）。
        if let Some((_, at)) = &self.commit {
            let t = (at.elapsed().as_secs_f32() * 1000.0 / 120.0).clamp(0.0, 1.0);
            f.alpha = 1.0 - t;
            if t < 1.0 {
                FormaPlatform::post_wake_after(16);
            }
            return f;
        }
        let Some(a) = &self.anim else { return f };
        let t = (a.start.elapsed().as_secs_f32() * 1000.0 / a.ms).clamp(0.0, 1.0);
        if t >= 1.0 {
            self.anim = None;
            return f;
        }
        match a.kind {
            AnimKind::Enter => {
                let e = ease_out(t);
                f.dy = 8.0 * (1.0 - e);
                f.alpha = e;
            }
            AnimKind::PageIn => f.alpha = ease_out(t),
            AnimKind::Shake => f.dx = shake_offset(t),
        }
        FormaPlatform::post_wake_after(16);
        f
    }

    /// 提交口令（§6.8）。
    ///
    /// 判定本身是同步的（sha-crypt，1–3ms），但**结果不当场落地**：先记进
    /// `verify`，200ms 后再由 `apply_verify` 生效。这就是 §6.8 里唯一的人为
    /// 延时——为了让"验证中"这个状态真的被看见，而不是一帧都抓不到。
    fn submit_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stage != Stage::Password || self.starting.is_some() {
            return;
        }
        if self.verify.is_some() || self.commit.is_some() {
            return; // 已经在验证/正在淡出：连按回车不该排第二次
        }
        if self.backoff_left() > 0 {
            return;
        }
        let mut pw = self.pass_input.read(cx).text().to_string();
        if pw.is_empty() {
            cx.notify();
            return;
        }
        let user = self.user.clone();
        let ok = auth::verify(&user, &pw);
        auth::burn(&mut pw);
        self.pass_input.update(cx, |s, _| s.set_text(""));
        self.err = None;
        self.verify = Some(Verify {
            at: Instant::now() + Duration::from_millis(VERIFY_MIN_MS),
            ok,
        });
        // 200ms 后必须有一帧来落地结果（否则要等 1Hz 秒脉冲）。
        FormaPlatform::post_wake_after(VERIFY_MIN_MS + 8);
        cx.notify();
        let _ = window;
    }

    /// 200ms 最短展示到点：把 `verify` 的结果落到界面上。
    fn apply_verify(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.verify.take() else {
            return;
        };
        let user = self.user.clone();
        if !v.ok {
            self.fails = self.fails.saturating_add(1);
            // 落盘：重启不是绕过退避的入口（见 auth.rs 的说明）。
            auth::fails_store(&user, self.fails);
            let wait = auth::backoff_secs(self.fails);
            if wait > 0 {
                self.backoff_until = Some(Instant::now() + Duration::from_secs(wait as u64));
            }
            self.err = Some(TXT_WRONG);
            eprintln!(
                "[greetd] {}: password rejected (fails={} wait={}s)",
                user, self.fails, wait
            );
            self.want_focus = true;
            self.start_anim(AnimKind::Shake, 240.0, cx);
            return;
        }
        // 成功：先淡出 120ms，再收尾（销毁窗口要 `&mut Window`，只能在 render 里做）。
        self.fails = 0;
        auth::fails_store(&user, 0);
        self.commit = Some((user, Instant::now()));
        FormaPlatform::post_wake_after(16);
        cx.notify();
    }

    /// 淡出走完：真正解锁 / 派生会话 / 关窗。
    fn finish_commit(&mut self, window: &mut Window, cx: &mut Context<Self>, user: String) {
        self.commit = None;

        // 锁定态与登录态在这里分岔：锁屏只清锁位、销毁锁窗，
        // **不**派生会话（会话一直在跑，只是被盖住了）。
        if self.locked {
            if !FormaPlatform::session_lock(false) {
                eprintln!("[greetd] unlock failed");
                self.err = Some("无法解锁");
                self.starting = None;
                cx.notify();
                return;
            }
            eprintln!("[greetd] unlocked user={user}");
            crate::close_login(window);
            return;
        }

        // 登录态：写 wtmp（串口打一行 Last login）、解锁、派生会话、销毁锁窗。
        if let Some(line) = auth::record_login(&user) {
            println!("[greetd] {line}");
        }
        let Some(acct) = auth::account(&user) else {
            self.err = Some("账户不存在");
            cx.notify();
            return;
        };
        self.starting = Some(TXT_STARTING.to_string());
        cx.notify();

        if !FormaPlatform::session_lock(false) {
            eprintln!("[greetd] unlock failed; not starting session");
            self.starting = None;
            self.err = Some("无法解锁");
            cx.notify();
            return;
        }
        match session::spawn(&user, &acct) {
            Some(pid) => {
                eprintln!("[greetd] sessiond pid={pid} user={user} uid={}", acct.uid);
                session::mark_running(pid, &user);
                // 锁窗必须真的消失：compd 的窗口是**不透明**合成，缩到 1×1
                // 也会留一块（`MOVE_REQUEST` 只改位置不改尺寸），所以显式
                // 发 `window::DESTROY` 再让 gpui 摘掉窗口对象。
                // `close_login` 里的 `window_destroy()` 打的是「本进程最后
                // 创建的那个窗口」——登录页永远是最新开的那个（锚窗在启动
                // 时就开好了，且 `UI_UP` 保证不会叠第二扇锁窗）。
                crate::close_login(window);
            }
            None => {
                eprintln!("[greetd] sessiond spawn failed");
                let _ = FormaPlatform::session_lock(true);
                self.starting = None;
                self.err = Some("无法启动会话");
                cx.notify();
            }
        }
    }

    /// 其他用户输入页提交：① `/textmode` → 换目标；② 账户存在 → 密码页；
    /// ③ 不存在 → 错误行。
    fn submit_other(&mut self, cx: &mut Context<Self>) {
        let raw = self.other_input.read(cx).text().trim().to_string();
        if raw.is_empty() {
            return;
        }
        if raw == "/textmode" {
            eprintln!("[greetd] /textmode: handing over to forma-target");
            self.other_input.update(cx, |s, _| s.set_text(""));
            // 子进程发：`disable greetd` 会把我们（调用者）杀掉，父进程不能
            // 自己跑去换组（0013 §4.6）。
            let ok = crate::spawn_detached("/Apps/system/forma-target/forma-target", &["tty"]);
            if !ok {
                self.err = Some("文本模式不可用");
                cx.notify();
            }
            return;
        }
        if auth::account(&raw).is_none() {
            self.other_input.update(cx, |s, _| s.set_text(""));
            self.err = Some("用户不存在");
            cx.notify();
            return;
        }
        self.other_input.update(cx, |s, _| s.set_text(""));
        self.to_password(raw, cx);
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;
        // 首键一行串口：登录页"画得出来但按键没反应"最常见的原因是焦点
        // 没落在任何元素上（gpui 只把键投给 focused handle），没有这行就
        // 只能靠猜是焦点问题还是投递问题。
        {
            use std::sync::atomic::{AtomicBool, Ordering};
            static FIRST_KEY: AtomicBool = AtomicBool::new(true);
            if FIRST_KEY.swap(false, Ordering::Relaxed) {
                eprintln!("[greetd] first key key={key} stage={:?} locked={}", self.stage, self.locked);
            }
        }
        if mods.control || mods.platform || mods.alt {
            return;
        }
        // 确认框是模态的：键盘只在两颗按钮之间走，别的键一律吞掉
        // （§6.7：`Dialog` 不做焦点陷阱，由这里手工限制）。
        if self.confirm.is_some() {
            match key {
                "escape" => self.dismiss_confirm(cx),
                "tab" => {
                    let cur = self.confirm.unwrap_or(0);
                    self.confirm = Some(1 - cur);
                    cx.notify();
                }
                "enter" | "space" => {
                    if self.confirm == Some(1) {
                        self.confirm_logout(cx);
                    } else {
                        self.dismiss_confirm(cx);
                    }
                }
                _ => {}
            }
            return;
        }
        // 锁定态：Esc 没有退路（不能把锁屏关掉去看桌面），只认回车。
        if self.locked {
            if key == "enter" {
                self.submit_password(window, cx);
            }
            return;
        }
        match self.stage {
            Stage::Picker => match key {
                "enter" | "space" => {
                    if self.sel < self.users.len() {
                        let user = self.users[self.sel].name.clone();
                        self.to_password(user, cx);
                    } else {
                        self.stage = Stage::OtherUser;
                        FormaPlatform::request_full_repaint();
                        self.err = None;
                        self.want_focus = true;
                        cx.notify();
                    }
                }
                "tab" => {
                    // Picker 里 Tab 在瓦片间横向走：焦点环就是 `sel`。
                    let n = self.users.len() + 1;
                    if mods.shift {
                        self.sel = (self.sel + n - 1) % n;
                    } else {
                        self.sel = (self.sel + 1) % n;
                    }
                    cx.notify();
                }
                _ => {}
            },
            Stage::OtherUser => match key {
                "enter" => self.submit_other(cx),
                "escape" => self.to_picker(cx),
                _ => {}
            },
            Stage::Password => match key {
                "enter" => self.submit_password(window, cx),
                "escape" => self.to_picker(cx),
                _ => {}
            },
            Stage::Starting => {}
        }
    }

    // ── 视图 ──────────────────────────────────────────────────────────

    /// 一张账户瓦片（§6.4.1：20 / 72 / 12 / 20 / 2 / 16 / 18 = 160）。
    fn tile(
        &self,
        idx: usize,
        name: &str,
        role: &str,
        plus: bool,
        s: &Scale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = idx == self.sel;
        let avatar = if plus {
            Avatar::new("＋")
                .size(s.avatar)
                .bg(rgb(theme::TILE_HOVER))
                .fg(rgb(theme::DIM))
                .font_size(s.avatar * 0.45)
                .into_any_element()
        } else {
            let ch = name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());
            Avatar::new(ch)
                .size(s.avatar)
                .bg(rgb(theme::AVATAR_BG))
                .fg(rgb(theme::AVATAR_FG))
                .font_size(s.avatar * 0.4)
                .into_any_element()
        };
        let k = s.k;
        let body = div()
            .flex()
            .flex_col()
            .items_center()
            .child(div().h(px(20.0 * k)))
            .child(avatar)
            .child(div().h(px(12.0 * k)))
            .child(
                div()
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .text_size(px(15.0))
                    .text_color(rgb(theme::TEXT))
                    .child(name.to_string()),
            )
            .child(div().h(px(2.0)))
            .child(
                div()
                    .h(px(16.0))
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .text_color(rgb(theme::DIM))
                    .child(role.to_string()),
            );
        div()
            .id(("tile", idx))
            .w(px(s.tile))
            .h(px(s.tile))
            .flex()
            .flex_col()
            .items_center()
            .bg(rgb(theme::TILE))
            .border_1()
            .border_color(rgb(if selected { theme::FOCUS } else { theme::TILE }))
            .rounded(px(12.0))
            .hover(move |mut st: gpui::StyleRefinement| {
                st.background = Some(rgb(theme::TILE_HOVER).into());
                st
            })
            .child(body)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |me, _ev: &gpui::MouseDownEvent, _w, cx| {
                    me.sel = idx;
                    if idx < me.users.len() {
                        let user = me.users[idx].name.clone();
                        me.to_password(user, cx);
                    } else {
                        me.stage = Stage::OtherUser;
                        FormaPlatform::request_full_repaint();
                        me.err = None;
                        me.want_focus = true;
                        cx.notify();
                    }
                }),
            )
            .into_any_element()
    }

    fn picker(&self, w: f32, card_y: f32, s: &Scale, cx: &mut Context<Self>) -> AnyElement {
        let n = self.users.len() + 1;
        let cw = self.account_w(n);
        let ch = s.pad * 2.0 + s.tile;
        let x = (w - cw) / 2.0;
        let mut tiles: Vec<AnyElement> = Vec::with_capacity(n);
        for (i, u) in self.users.iter().enumerate() {
            let role = if u.admin { "管理员" } else { "标准用户" };
            tiles.push(self.tile(i, &u.display, role, false, s, cx));
        }
        tiles.push(self.tile(self.users.len(), "其他用户", "", true, s, cx));

        let card = Card::new()
            .bg(rgba(theme::CARD_BG))
            .fg(rgb(theme::TEXT))
            .border(rgb(theme::LINE))
            .radius(16.0)
            .padding(s.pad)
            .w(px(cw))
            .h(px(ch))
            .child(div().flex().flex_row().gap(px(s.gap)).children(tiles));

        div()
            .absolute()
            .left(px(x))
            .top(px(card_y))
            .w(px(cw))
            .h(px(ch))
            .child(card)
            .into_any_element()
    }

    fn hint_line(&self, w: f32, card_y: f32, s: &Scale) -> AnyElement {
        let y = card_y + s.pad * 2.0 + s.tile + 24.0;
        div()
            .absolute()
            .left(px(0.0))
            .top(px(y))
            .w(px(w))
            .h(px(20.0))
            .flex()
            .justify_center()
            .items_center()
            .text_size(px(13.0))
            .text_color(rgb(theme::DIM))
            .child("选择账户以登录 · 输入 /textmode 进入文本模式")
            .into_any_element()
    }

    /// 其他用户输入页（360×238，§6.3.1）。
    fn other_page(&self, w: f32, card_y: f32, s: &Scale, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let cw = 360.0;
        let ch = 238.0;
        let x = (w - cw) / 2.0;
        let focused = self.other_input.read(cx).focus_handle().is_focused(window);
        let this = cx.entity();
        let btn = {
            let this = this.clone();
            Button::new("继续")
                .bg(rgb(theme::BTN))
                .text_color(rgb(theme::BTN_TEXT))
                .hover_bg(rgb(theme::BTN_HOVER))
                .pressed_bg(rgb(theme::BTN_PRESSED))
                .height(px(44.0))
                .width(px(296.0))
                .radius(px(8.0))
                .font_size(px(14.0))
                .id("other-continue")
                .on_click(move |app: &mut App| {
                    this.update(app, |me, cx| {
                        me.want_submit = true;
                        cx.notify();
                    });
                })
        };
        let inner = div()
            .relative()
            .w(px(cw))
            .h(px(ch))
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(32.0))
                    .w(px(296.0))
                    .h(px(20.0))
                    .text_size(px(14.0))
                    .text_color(rgb(theme::DIM))
                    .child("用户名"),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(72.0))
                    .w(px(296.0))
                    .h(px(44.0))
                    .flex()
                    .items_center()
                    .px(px(14.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme::FIELD))
                    .border_1()
                    .border_color(rgb(if focused { theme::FOCUS } else { theme::LINE }))
                    .text_size(px(14.0))
                    .child(render_input(self.other_input.clone())),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(128.0))
                    .w(px(296.0))
                    .h(px(18.0))
                    .text_size(px(11.0))
                    .text_color(rgb(if self.err.is_some() { theme::ERROR } else { theme::DIM }))
                    .child(self.err.unwrap_or(TXT_OTHER_HINT)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(162.0))
                    .w(px(296.0))
                    .h(px(44.0))
                    .child(btn),
            );
        let card = Card::new()
            .bg(rgba(theme::CARD_BG))
            .fg(rgb(theme::TEXT))
            .border(rgb(theme::LINE))
            .radius(16.0)
            .padding(0.0)
            .w(px(cw))
            .h(px(ch))
            .child(inner);
        let _ = s;
        div()
            .absolute()
            .left(px(x))
            .top(px(card_y + 40.0))
            .w(px(cw))
            .h(px(ch))
            .child(card)
            .into_any_element()
    }

    /// 密码页（360×406，§6.5.1）。
    fn password_page(
        &self,
        w: f32,
        card_y: f32,
        s: &Scale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cw = s.pw_w;
        let ch = s.pw_h;
        let x = (w - cw) / 2.0;
        let k = s.k;
        let inner_w = cw - 64.0;
        let u = self.users.iter().find(|u| u.name == self.user);
        let display = u.map(|u| u.display.clone()).unwrap_or_else(|| self.user.clone());
        // §6.6 差异一：登录态是身份（管理员/标准用户），锁定态是**状态**（已锁定）。
        let role = if self.locked {
            "已锁定"
        } else if u.map(|u| u.admin).unwrap_or(false) {
            "管理员"
        } else {
            "标准用户"
        };
        let acct_line = format!("{} · {}", self.user, role);
        let focused = self.pass_input.read(cx).focus_handle().is_focused(window);
        let avatar = Avatar::new(
            display
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string()),
        )
        .size(96.0 * k)
        .bg(rgb(theme::AVATAR_BG))
        .fg(rgb(theme::AVATAR_FG))
        .font_size(40.0 * k)
        .into_any_element();

        let starting = self.starting.is_some();
        let verifying = self.verify.is_some();
        let backoff = self.backoff_left();
        // §6.10「验证中」：省略号按 200ms 一步走（`. / .. / ...`）。本地认证
        // 快到只有一步，慢口令（sha-crypt 在 QEMU 里）才看得到后两步。
        let dots = if let Some(v) = self.verify {
            let remaining = v.at.saturating_duration_since(Instant::now()).as_millis() as u64;
            let elapsed = VERIFY_MIN_MS.saturating_sub(remaining);
            ".".repeat((elapsed / 200).min(2) as usize + 1)
        } else {
            String::new()
        };
        let status = if starting {
            TXT_STARTING.to_string()
        } else if verifying {
            format!("{TXT_VERIFYING}{dots}")
        } else if backoff > 0 {
            format!("请等待 {backoff} 秒")
        } else if let Some(e) = self.err {
            e.to_string()
        } else if self.locked {
            // §6.6 差异四：空态提示语。
            TXT_UNLOCK_HINT.to_string()
        } else {
            TXT_PW_HINT.to_string()
        };
        let status_err = !starting && !verifying && (backoff > 0 || self.err.is_some());

        let this = cx.entity();
        let submit = {
            let this = this.clone();
            // §6.6 差异三：解锁 vs 登录。§6.8：验证中按钮是「…」。
            let label = if starting {
                TXT_STARTING
            } else if verifying {
                "…"
            } else if self.locked {
                "解锁"
            } else {
                "登录"
            };
            Button::new(label)
                .bg(rgb(theme::BTN))
                .text_color(rgb(theme::BTN_TEXT))
                .hover_bg(rgb(theme::BTN_HOVER))
                .pressed_bg(rgb(theme::BTN_PRESSED))
                .height(px(44.0 * k))
                .width(px(inner_w))
                .radius(px(8.0))
                .font_size(px(14.0))
                .id("pw-submit")
                .disabled(starting || verifying || backoff > 0)
                .on_click(move |app: &mut App| {
                    this.update(app, |me, cx| {
                        me.want_submit = true;
                        cx.notify();
                    });
                })
        };
        let ghost = {
            let this = cx.entity();
            // §6.6 差异二：登录态回账户页；锁定态先弹确认框（会话里有未保存内容）。
            let label = if self.locked { TXT_SWITCH_OK } else { "使用其他账户" };
            Button::new(label)
                .bg(rgba(0x00_00_00_00))
                .text_color(rgb(theme::DIM))
                .hover_bg(rgb(theme::TILE_HOVER))
                .height(px(26.0))
                .width(px(inner_w))
                .font_size(px(13.0))
                .id("pw-other")
                .on_click(move |app: &mut App| {
                    this.update(app, |me, cx| {
                        if me.locked {
                            me.confirm = Some(0);
                            me.confirm_at = Some(Instant::now());
                            me.err = None;
                            me.want_focus = false;
                            // 焦点交给根：确认框是模态的，键不该再进密码框
                            // （文本输入框自己的 handler 会先吃掉字母）。
                            me.want_root = true;
                            // §6.10：scrim 淡入 100ms。
                            FormaPlatform::post_wake_after(16);
                            cx.notify();
                        } else {
                            me.to_picker(cx);
                        }
                    });
                })
        };

        let inner = div()
            .relative()
            .w(px(cw))
            .h(px(ch))
            .child(
                div()
                    .absolute()
                    .left(px((cw - 96.0 * k) / 2.0))
                    .top(px(32.0 * k))
                    .w(px(96.0 * k))
                    .h(px(96.0 * k))
                    .child(avatar),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(144.0 * k))
                    .w(px(inner_w))
                    .h(px(28.0))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(20.0))
                    .text_color(rgb(theme::TEXT))
                    .child(display),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(176.0 * k))
                    .w(px(inner_w))
                    .h(px(18.0))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(rgb(theme::DIM))
                    .child(acct_line),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(214.0 * k))
                    .w(px(inner_w))
                    .h(px(44.0 * k))
                    .flex()
                    .items_center()
                    .px(px(14.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme::FIELD))
                    .border_1()
                    .border_color(rgb(if focused { theme::FOCUS } else { theme::LINE }))
                    .text_size(px(14.0))
                    .child(render_input(self.pass_input.clone())),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(266.0 * k))
                    .w(px(inner_w))
                    .h(px(20.0))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(rgb(if status_err { theme::ERROR } else { theme::DIM }))
                    .child(status),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(294.0 * k))
                    .w(px(inner_w))
                    .h(px(44.0 * k))
                    .child(submit),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.0))
                    .top(px(348.0 * k))
                    .w(px(inner_w))
                    .h(px(26.0))
                    .child(ghost),
            );

        let card = Card::new()
            .bg(rgba(theme::CARD_BG))
            .fg(rgb(theme::TEXT))
            .border(rgb(theme::LINE))
            .radius(16.0)
            .padding(0.0)
            .w(px(cw))
            .h(px(ch))
            .child(inner);

        // 返回 `‹`：24×24，卡片顶上方 36（§6.5.1 最后一行）。
        // 锁定态**没有**返回：锁屏没有"退回去"这回事（§6.6 只允许四处差异，
        // 少一颗按钮属于同一处的去向变化，不额外加装饰）。
        let back = if self.locked {
            div().into_any_element()
        } else {
            let this = cx.entity();
            Button::new("‹")
                .bg(rgba(0x00_00_00_00))
                .text_color(rgb(theme::DIM))
                .hover_bg(rgb(theme::TILE_HOVER))
                .height(px(24.0))
                .width(px(24.0))
                .font_size(px(16.0))
                .pad_x(px(0.0))
                .id("pw-back")
                .on_click(move |app: &mut App| {
                    this.update(app, |me, cx| me.to_picker(cx));
                })
                .into_any_element()
        };

        div()
            .absolute()
            .left(px(x))
            .top(px(card_y))
            .w(px(cw))
            .h(px(ch))
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(-36.0))
                    .w(px(24.0))
                    .h(px(24.0))
                    .child(back),
            )
            .child(card)
            .into_any_element()
    }

    /// 切换账户确认框（§6.7）：400×188 居中，scrim 0.55，默认焦点在「取消」。
    ///
    /// 不用 `kit::Dialog`：它是 v2 的"滑入抽屉"形态（无遮罩、p16、min_w 240），
    /// 与这里要的定尺卡片（400×188、r12、0.55 遮罩、"点遮罩不关"）不同。
    /// Card / Button 仍然是 kit 的——本页唯一自绘的只有遮罩层的定位。
    fn confirm_dialog(&self, w: f32, h: f32, cx: &mut Context<Self>) -> AnyElement {
        let cw = 400.0;
        let ch = 188.0;
        let x = (w - cw) / 2.0;
        let y = (h - ch) / 2.0;
        let sel = self.confirm.unwrap_or(0);

        let cancel = {
            let this = cx.entity();
            Button::new(TXT_SWITCH_CANCEL)
                .bg(rgba(0x00_00_00_00))
                .text_color(rgb(theme::TEXT))
                .hover_bg(rgb(theme::TILE_HOVER))
                .height(px(32.0))
                .width(px(88.0))
                .radius(px(8.0))
                .font_size(px(13.0))
                .id("cf-cancel")
                .on_click(move |app: &mut App| {
                    this.update(app, |me, cx| me.dismiss_confirm(cx));
                })
        };
        let switch = {
            let this = cx.entity();
            Button::new(TXT_SWITCH_OK)
                .bg(rgb(theme::BTN))
                .text_color(rgb(theme::BTN_TEXT))
                .hover_bg(rgb(theme::BTN_HOVER))
                .pressed_bg(rgb(theme::BTN_PRESSED))
                .height(px(32.0))
                .width(px(104.0))
                .radius(px(8.0))
                .font_size(px(13.0))
                .id("cf-switch")
                .on_click(move |app: &mut App| {
                    this.update(app, |me, cx| me.confirm_logout(cx));
                })
        };
        // 焦点环：`sel` 是键盘焦点，画在当前那颗按钮外面（Button 没有 focused 态）。
        let ring = |focused: bool, child: AnyElement| -> AnyElement {
            div()
                .rounded(px(9.0))
                .border_1()
                .border_color(rgb(if focused { theme::FOCUS } else { 0x00_00_00 }))
                .child(child)
                .into_any_element()
        };

        let detail = format!("{} 中的程序会被关闭，未保存的\n内容会丢失。", self.user);
        let card = Card::new()
            .bg(rgba(theme::CARD_BG))
            .fg(rgb(theme::TEXT))
            .border(rgb(theme::LINE))
            .radius(12.0)
            .padding(0.0)
            .w(px(cw))
            .h(px(ch))
            .child(
                div()
                    .relative()
                    .w(px(cw))
                    .h(px(ch))
                    .child(
                        div()
                            .absolute()
                            .left(px(24.0))
                            .top(px(24.0))
                            .w(px(cw - 48.0))
                            .h(px(24.0))
                            .text_size(px(16.0))
                            .text_color(rgb(theme::TEXT))
                            .child(TXT_SWITCH_TITLE),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(24.0))
                            .top(px(60.0))
                            .w(px(cw - 48.0))
                            .h(px(40.0))
                            .text_size(px(13.0))
                            .line_height(px(20.0))
                            .text_color(rgb(theme::DIM))
                            .child(detail),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(168.0))
                            .top(px(124.0))
                            .w(px(88.0))
                            .h(px(32.0))
                            .child(ring(sel == 0, cancel.into_any_element())),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(264.0))
                            .top(px(124.0))
                            .w(px(104.0))
                            .h(px(32.0))
                            .child(ring(sel == 1, switch.into_any_element())),
                    ),
            );

        // §6.10：scrim + 卡片 100ms 淡入。缩放（0.97 → 1）没做——`Styled`
        // 只有位移没有 scale，为一次确认框改光栅器不值得，记在文档偏差里。
        let mut alpha = 1.0;
        if let Some(at) = self.confirm_at {
            let t = (at.elapsed().as_secs_f32() * 1000.0 / 100.0).clamp(0.0, 1.0);
            if t < 1.0 {
                alpha = ease_out(t);
                FormaPlatform::post_wake_after(16);
            }
        }

        div()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(w))
            .h(px(h))
            .opacity(alpha)
            .bg(rgba(0x00_00_00_8c)) // 0.55 scrim
            .child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(cw))
                    .h(px(ch))
                    .child(card),
            )
            .into_any_element()
    }

    /// 底部右：电源 + 辅助，两颗 40×40（§6.4.1 最后一行）。
    fn bottom_bar(&self, w: f32, cx: &mut Context<Self>) -> AnyElement {
        let y = if self.screen.1 >= 900.0 { self.screen.1 - 104.0 } else { self.screen.1 - 96.0 };
        let armed = self
            .power_armed
            .map(|t| t.elapsed() < Duration::from_secs(3))
            .unwrap_or(false);
        let power = {
            let this = cx.entity();
            Button::new(if armed { "确认" } else { "⏻" })
                .bg(rgb(if armed { 0x7A_3A_3A } else { theme::TILE }))
                .text_color(rgb(theme::TEXT))
                .hover_bg(rgb(theme::TILE_HOVER))
                .height(px(40.0))
                .width(px(40.0))
                .radius(px(10.0))
                .font_size(px(if armed { 12.0 } else { 16.0 }))
                .id("power")
                .on_click(move |app: &mut App| {
                    this.update(app, |me, _cx| {
                        let now = Instant::now();
                        let again = me
                            .power_armed
                            .map(|t| now.duration_since(t) < Duration::from_secs(3))
                            .unwrap_or(false);
                        if again {
                            eprintln!("[greetd] power off (confirmed)");
                            unsafe { libsystem::api::poweroff() };
                        } else {
                            me.power_armed = Some(now);
                        }
                    });
                })
        };
        let help = {
            let this = cx.entity();
            Button::new("♿")
                .bg(rgb(theme::TILE))
                .text_color(rgb(theme::DIM))
                .hover_bg(rgb(theme::TILE_HOVER))
                .height(px(40.0))
                .width(px(40.0))
                .radius(px(10.0))
                .font_size(px(16.0))
                .id("a11y")
                .on_click(move |app: &mut App| {
                    this.update(app, |me, cx| {
                        me.err = Some("辅助选项尚未实现");
                        cx.notify();
                    });
                })
        };
        div()
            .absolute()
            .left(px(w - 184.0))
            .top(px(y))
            .w(px(120.0))
            .h(px(40.0))
            .flex()
            .flex_row()
            .gap(px(8.0))
            .child(power)
            .child(help)
            .into_any_element()
    }
}

impl Render for Greeter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 首帧从窗口拿整屏**逻辑**尺寸（物理尺寸由 forma 乘 scale）。
        let b = window.bounds();
        let (bw, bh) = (b.size.width.as_f32(), b.size.height.as_f32());
        if bw > 1.0 && bh > 1.0 {
            self.screen = (bw, bh);
        }
        // 退避到点自动解锁按钮。
        if self.backoff_until.is_some() && self.backoff_left() == 0 {
            self.backoff_until = None;
            cx.notify();
        }
        // §6.8：200ms 最短展示到点 → 落地判定结果。
        if let Some(v) = self.verify {
            if Instant::now() >= v.at {
                self.apply_verify(cx);
                // 失败只改文案与抖动，继续画这一帧；成功会进 commit（淡出），
                // 也不需要在这里提前返回。
            }
        }
        // §6.10：淡出走完 → 本次登录/解锁的收尾（销毁窗口要用 `&mut Window`）。
        if let Some((user, at)) = self.commit.clone() {
            if at.elapsed() >= Duration::from_millis(120) {
                self.finish_commit(window, cx, user);
                return div().size_full().into_any_element();
            }
        }
        // §6.10 首帧入场：只放一次。
        if !self.entered {
            self.entered = true;
            self.start_anim(AnimKind::Enter, 120.0, cx);
        }
        let frame = self.frame();
        // 确认框里的「切换账户」：注销 + 换回账户页。
        //
        // 必须在这里做（render 顶部）：关锁窗要 `&mut Window`，而按钮回调
        // 只有 `&mut App`。顺序：先请求换页、再关窗——`request_show` 只是
        // 置标记，`close_login` 之后 `UI_UP` 已经是假，Anchor 下一帧才开窗。
        if self.want_logout {
            self.want_logout = false;
            eprintln!("[greetd] switch-user confirmed (session logout)");
            session::terminate();
            crate::request_show(crate::Show::Login);
            crate::close_login(window);
            return div().size_full().into_any_element();
        }
        // 锁屏期间会话没了（崩溃 / 被 kill / 从文本模式踢掉）：
        // 锁屏已经没有对象，直接回账户页，别让用户对着一个空桌面输口令。
        if self.locked && !session::is_running() && !self.want_logout {
            eprintln!("[greetd] locked session gone, back to accounts");
            self.locked = false;
            self.confirm = None;
            crate::request_show(crate::Show::Login);
            crate::close_login(window);
            return div().size_full().into_any_element();
        }
        // 焦点交接（切页 / 提交后回填）。真焦点是 gpui 的 focus 通路，
        // 击键才会进输入框的 EntityInputHandler。
        if self.want_root {
            self.want_root = false;
            let r = self.root.clone();
            window.focus(&r, cx);
        }
        if self.want_focus {
            self.want_focus = false;
            let handle = match self.stage {
                Stage::Password => Some(self.pass_input.read(cx).focus_handle().clone()),
                Stage::OtherUser => Some(self.other_input.read(cx).focus_handle().clone()),
                _ => None,
            };
            match handle {
                Some(h) => window.focus(&h, cx),
                None => {
                    let r = self.root.clone();
                    window.focus(&r, cx);
                }
            }
        }
        // 按钮请求的提交（需要 &mut Window 才能销毁窗口）。
        if self.want_submit {
            self.want_submit = false;
            match self.stage {
                Stage::Password => self.submit_password(window, cx),
                Stage::OtherUser => self.submit_other(cx),
                _ => {}
            }
        }

        let (w, h) = self.screen;
        let s = self.scale();
        let (hhmm, date) = now_strings();
        let clock_y = self.clock_y();
        let card_y = self.card_y();

        let page: AnyElement = match self.stage {
            Stage::Picker => self.picker(w, card_y, &s, cx),
            Stage::OtherUser => self.other_page(w, card_y, &s, window, cx),
            Stage::Password | Stage::Starting => self.password_page(w, card_y, &s, window, cx),
        };
        // §6.10：位移/透明度套在整页外面（translate 走 paint 层，不触发
        // taffy 重排）；静止帧不进这层包装，省一次布局。
        let page: AnyElement = if frame.dx != 0.0 || frame.dy != 0.0 || frame.alpha < 1.0 {
            div()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(w))
                .h(px(h))
                .opacity(frame.alpha.clamp(0.0, 1.0))
                .translate_x(px(frame.dx))
                .translate_y(px(frame.dy))
                .child(page)
                .into_any_element()
        } else {
            page
        };
        let hint = if self.stage == Stage::Picker {
            self.hint_line(w, card_y, &s)
        } else {
            div().into_any_element()
        };
        let bottom = self.bottom_bar(w, cx);

        let root = self.root.clone();
        let root_div = div()
            .relative()
            .size_full()
            .text_color(rgb(theme::TEXT))
            // 比例中文字面（§7 字体）：镜像里有 `/System/fonts/NotoSansSC-Regular.otf`
            // 就用它，没装则 cosmic 自己回退到 CJK 兜底字体，不会出方框。
            .font_family("Noto Sans SC")
            .track_focus(&root)
            .on_key_down(cx.listener(Self::on_key))
            // 壁纸层：与 Workbench 同一套三段渐变，锁窗是整屏不透明的，
            // 只有和桌面同色才不会有"从黑屏跳进桌面"的突兀感。
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(w))
                    .h(px(h))
                    .bg(linear_gradient3(
                        165.0,
                        linear_color_stop(rgb(0x0a0d14), 0.0),
                        linear_color_stop(rgb(0x1a2536), 0.5),
                        linear_color_stop(rgb(0x2b2239), 1.0),
                    )),
            )
            // 压暗层。
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(w))
                    .h(px(h))
                    .bg(rgba(theme::SCRIM)),
            )
            // 时钟（各页位置相同，换页不跳）。
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(clock_y))
                    .w(px(w))
                    .h(px(s.clock_h))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(s.clock_px))
                    .text_color(rgb(theme::CLOCK))
                    .child(hhmm),
            )
            // 日期。
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(clock_y + s.clock_h + 4.0))
                    .w(px(w))
                    .h(px(20.0))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(s.date_px))
                    .text_color(rgb(theme::DIM))
                    .child(date),
            )
            .child(page)
            .child(hint)
            .child(bottom);

        // 确认框压在最上层（整屏遮罩 + 居中卡片，§6.7）。它只在锁定态出现。
        let root_div = if self.confirm.is_some() {
            root_div.child(self.confirm_dialog(w, h, cx))
        } else {
            root_div
        };

        // 首帧标记（验收脚本按这行判登录页已经上屏）。
        if crate::FIRST_FRAME.swap(false, std::sync::atomic::Ordering::SeqCst) {
            println!("[greetd] GREETER READY");
        }
        root_div.into_any_element()
    }
}

const WEEKDAY: [&str; 7] = ["星期四", "星期五", "星期六", "星期日", "星期一", "星期二", "星期三"];

/// 1970-01-01 起的天数 → (年, 月, 日)。Howard Hinnant 的 civil_from_days。
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 系统时区偏移（秒），从 `/Config/system/timezone` 读一次并缓存。
///
/// 内核 `CLOCK_REALTIME` 一律是 UTC（文件时间戳/日志要的是绝对时刻），
/// 界面上的钟必须是**本地时间**——以前这里直接打印 UTC，在中国时区看起来
/// 就是"比真实时间慢 8 小时"，跨零点还显示成前一天（"慢一天"的由来）。
/// 只认常见写法：`UTC`/空 → 0；`UTC+8`/`GMT-5:30` → 带符号小时；
/// 少数 IANA 名（`Asia/Shanghai` 等）走内置表；不认识的一律按 UTC。
fn local_offset_secs() -> i64 {
    use std::sync::OnceLock;
    static CACHE: OnceLock<i64> = OnceLock::new();
    *CACHE.get_or_init(|| {
        let raw = std::fs::read_to_string("/Config/system/timezone").unwrap_or_default();
        let tz = raw.trim();
        let tz = tz.strip_prefix("TZ=").unwrap_or(tz);
        match tz {
            "" | "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" => 0,
            "Asia/Shanghai" | "Asia/Chongqing" | "Asia/Harbin" | "Asia/Urumqi" | "PRC"
            | "Asia/Singapore" | "Asia/Hong_Kong" | "Asia/Taipei" | "Asia/Macau" => 8 * 3600,
            "Asia/Tokyo" | "Asia/Seoul" => 9 * 3600,
            "Europe/London" => 0,
            "Europe/Paris" | "Europe/Berlin" => 3600,
            "America/New_York" => -5 * 3600,
            "America/Los_Angeles" => -8 * 3600,
            other => {
                // `UTC+8` / `GMT+05:30` / `UTC-3`
                let rest = other
                    .strip_prefix("UTC")
                    .or_else(|| other.strip_prefix("GMT"));
                match rest {
                    Some(r) if r.starts_with('+') || r.starts_with('-') => {
                        let sign = if r.starts_with('-') { -1 } else { 1 };
                        let body = &r[1..];
                        let (h, m) = match body.split_once(':') {
                            Some((h, m)) => (h, m),
                            None => (body, "0"),
                        };
                        let h: i64 = h.trim().parse().unwrap_or(0);
                        let m: i64 = m.trim().parse().unwrap_or(0);
                        sign * (h * 3600 + m * 60)
                    }
                    _ => 0,
                }
            }
        }
    })
}

/// 本地时间的 (HH:MM, "YYYY年M月D日 星期X")。
fn now_strings() -> (String, String) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        + local_offset_secs();
    let days = secs.div_euclid(86_400);
    let (y, m, d) = civil(days);
    // 1970-01-01 是星期四：0 = 周四。
    let wd = WEEKDAY[(days.rem_euclid(7)) as usize];
    let hh = (secs.rem_euclid(86_400)) / 3600;
    let mm = (secs % 3600) / 60;
    (format!("{hh:02}:{mm:02}"), format!("{y}年{m}月{d}日 {wd}"))
}

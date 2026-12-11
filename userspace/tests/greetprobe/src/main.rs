//! greetprobe — 锁窗探针（0013 P0/P1 的验收工具）。
//!
//! 它只证明一条链路：**票 → 锁位 → 全屏锁窗 → 键盘到窗口**。
//! 不做认证、不做会话，任何一步失败都在串口上直接说出来。
//!
//! 跑法（root，GUI 目标下从 dockd 控制中心起的终端里）：
//!   /Apps/system/tests/greetprobe
//! `Esc` 退出并解锁（不退出就会一直锁着 — 这是锁屏该有的行为）。

use std::rc::Rc;

use objectui_core as gpui;
use gpui::{
    div, point, px, rgb, size, App, AppContext, Application, Bounds, Context, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, QuitMode, Render, Styled,
    Window, WindowBounds, WindowKind, WindowOptions,
};
use objectui_forma::FormaPlatform;

struct Probe {
    typed: String,
    focus: FocusHandle,
}

impl Probe {
    fn new(cx: &mut Context<Self>) -> Self {
        Self { typed: String::new(), focus: cx.focus_handle() }
    }

    fn key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        if k == "escape" {
            eprintln!("[greetprobe] esc -> unlock + exit");
            let _ = FormaPlatform::session_lock(false);
            std::process::exit(0);
        }
        if k == "backspace" {
            self.typed.pop();
        } else if k.chars().count() == 1 {
            self.typed.push_str(k);
        }
        cx.notify();
        let _ = window;
    }
}

impl Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 首帧：把焦点给根节点，击键才会进 on_key_down。
        if window.bounds().size.width.as_f32() > 1.0 {
            let f = self.focus.clone();
            window.focus(&f, cx);
        }
        let f = self.focus.clone();
        div()
            .size_full()
            .bg(rgb(0x10_14_18))
            .text_color(rgb(0xD6_DA_E2))
            .track_focus(&f)
            .on_key_down(cx.listener(Self::key))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(div().text_size(px(28.0)).child("greetprobe · 锁窗"))
            .child(
                div()
                    .text_size(px(14.0))
                    .text_color(rgb(0x8A_92_A2))
                    .child("票 / 锁位 / 全屏锁窗 / 键盘 四件都通了，Esc 解锁退出"),
            )
            .child(div().text_size(px(20.0)).child(format!("输入：{}", self.typed)))
    }
}

fn main() {
    let mut platform = None;
    for attempt in 1..=200 {
        match FormaPlatform::new_sized(1920, 1080) {
            Ok(p) => {
                platform = Some(p);
                break;
            }
            Err(e) => {
                if attempt <= 3 {
                    eprintln!("[greetprobe] platform attempt {attempt}: {e:#}");
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
    let Some(platform) = platform else {
        eprintln!("[greetprobe] svc:ui unreachable");
        return;
    };
    match FormaPlatform::session_ticket() {
        Ok(fd) => eprintln!("[greetprobe] ticket cap={fd}"),
        Err(e) => {
            eprintln!("[greetprobe] ticket failed: {e:#}");
            return;
        }
    }
    if !FormaPlatform::session_lock(true) {
        eprintln!("[greetprobe] lock failed (root?)");
        return;
    }
    eprintln!("[greetprobe] locked");

    // `svc:greet` 的 QUERY 往返（客户端读 EV_STATE）。没有 greetd 时这里是
    // "no EV_STATE"，锁窗本身仍然能开——两条链路互不依赖。
    match FormaPlatform::greet_query() {
        Some(st) => eprintln!(
            "[greetprobe] query locked={} phase={:?} user={:?}",
            st.locked, st.phase, st.user
        ),
        None => eprintln!("[greetprobe] query: no EV_STATE (svc:greet unavailable)"),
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

    Application::with_platform(Rc::new(platform))
        .with_quit_mode(QuitMode::Explicit)
        .run(move |app: &mut App| match app.open_window(opts, |_w, cx| cx.new(Probe::new)) {
            Ok(_) => eprintln!("[greetprobe] LOCK WINDOW UP"),
            Err(e) => eprintln!("[greetprobe] open_window failed: {e:#}"),
        });
}

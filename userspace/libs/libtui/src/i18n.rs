//! 管理 TUI 的最小中英词条：默认中文；LC_ALL/LANG 为 C/POSIX/C.* 时英文。

use core::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub fn init_from_env() {
    let locale = std::env::var("LC_ALL")
        .ok()
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    // 系统语言优先：zh* 中文，其余（含 C / POSIX / 空）英文。
    set_english(!locale.starts_with("zh"));
}

/// 按 config 的 `ui.language` 偏好 + 系统 locale 初始化。
/// `zh` = 中文，`en` = 英文，`auto`/缺失 = 跟随 LC_ALL/LANG。
pub fn init_from_system() {
    let home = std::env::var("HOME").unwrap_or_else(|_| {
        if unsafe { libc::geteuid() } == 0 {
            "/Home/root".to_string()
        } else {
            "/Home/user1".to_string()
        }
    });
    let path = format!("{}/.config/config/settings.conf", home.trim_end_matches('/'));
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let line = line.trim();
            if let Some(value) = line.strip_prefix("language=") {
                match value.trim() {
                    "en" => {
                        set_english(true);
                        return;
                    }
                    "zh" => {
                        set_english(false);
                        return;
                    }
                    _ => {}
                }
            }
        }
    }
    init_from_env();
}

pub fn tr(zh: &str, en: &str) -> String {
    if english() {
        en.to_string()
    } else {
        zh.to_string()
    }
}

/// 对整行做片段翻译（与 config 的 i18n 行为一致：默认中文，LC=C 英文）。
/// 长词条优先，避免“操作”先于“操作项”被替换。
pub fn tr_text(text: &str) -> String {
    if !english() {
        return text.to_string();
    }
    let mut out = text.to_string();
    for (zh, en) in FRAGMENTS {
        if out.contains(zh) {
            out = out.replace(zh, en);
        }
    }
    out
}

const FRAGMENTS: &[(&str, &str)] = &[
    ("系统管理器 · 服务", "System Manager · Services"),
    ("设备管理器 · 设备", "Devices Manager · Devices"),
    ("系统管理器 › 服务 ›", "System Manager › Service ›"),
    ("设备管理器 › 设备 ›", "Devices Manager › Device ›"),
    ("系统管理器 › 服务", "System Manager › Services"),
    ("设备管理器 › 设备", "Devices Manager › Devices"),
    ("系统管理器 · 服务", "System Manager · Services"),
    ("设备管理器 · 设备", "Devices Manager · Devices"),
    ("设备管理器 › 驱动 / kmod", "Devices Manager › Drivers / kmod"),
    ("设备管理器 › 驱动", "Devices Manager › Drivers"),
    ("设备管理器 › /dev 命名空间", "Devices Manager › /dev namespace"),
    ("系统管理器 › /sys", "System Manager › /sys"),
    ("开机顺序", "Boot order"),
    ("按需启动", "On demand"),
    ("退出程序", "Exit"),
    ("运行状态", "Run state"),
    ("开机启动", "Enabled at boot"),
    ("启动顺序", "Boot order"),
    ("绑定驱动", "Bind driver"),
    ("解绑驱动", "Unbind driver"),
    ("重置设备", "Reset device"),
    ("绑定状态", "Binding"),
    ("名称", "Name"),
    ("操作", "Action"),
    ("说明", "Notes"),
    ("路径", "Path"),
    ("依赖", "Deps"),
    ("运行身份", "Identity"),
    ("项目", "Field"),
    ("值", "Value"),
    ("状态", "State"),
    ("服务", "Services"),
    ("设备", "Devices"),
    ("驱动", "Drivers"),
    ("日志", "Logs"),
    ("保存", "Save"),
    ("撤销", "Revert"),
    ("查找", "Search"),
    ("帮助", "Help"),
    ("退出", "Exit"),
    ("只读", "read-only"),
    ("内核驱动", "kernel driver"),
    ("用户态驱动", "user driver"),
    ("内核", "kernel"),
    ("用户态", "user"),
    ("没有匹配的", "no matching "),
    ("未保存", "unsaved"),
    ("已进入操作项", "item focused"),
    ("需要 root", "root required"),
    ("后端尚未接入", "backend not wired"),
];


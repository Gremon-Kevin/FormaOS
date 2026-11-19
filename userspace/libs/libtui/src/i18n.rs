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
    set_english(locale == "c" || locale == "posix" || locale.starts_with("c."));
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
    ("System Manager · 服务", "System Manager · Services"),
    ("Devices Manager · 设备", "Devices Manager · Devices"),
    ("sysmgr › 服务 ›", "System Manager › Service ›"),
    ("devmgr › 设备 ›", "Devices Manager › Device ›"),
    ("sysmgr › 服务", "System Manager › Services"),
    ("devmgr › 设备", "Devices Manager › Devices"),
    ("sysmgr 服务", "System Manager · Services"),
    ("devmgr 设备", "Devices Manager · Devices"),
    ("devmgr › 驱动 / kmod", "Devices Manager › Drivers / kmod"),
    ("devmgr › 驱动", "Devices Manager › Drivers"),
    ("devmgr › /dev 命名空间", "Devices Manager › /dev namespace"),
    ("sysmgr › /sys", "System Manager › /sys"),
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


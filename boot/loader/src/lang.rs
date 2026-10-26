//! Boot configuration read from `\EFI\FormaOS\config.toml`.
//!
//! Config file (optional, at \EFI\FormaOS\config.toml):
//!   [lang]
//!   code = "zh"   # or "en"
//!
//! Default: zh (Chinese).

use crate::bootinfo::BootTarget;
use uefi::fs::FileSystem;
use uefi::CString16;

#[derive(Copy, Clone)]
pub enum Lang {
    Zh,
    En,
}

impl Default for Lang {
    fn default() -> Self {
        Self::Zh
    }
}

pub struct LangConfig {
    pub lang: Lang,
    pub resolution: (usize, usize),
    pub default_target: BootTarget,
    pub menu_timeout_ms: u32,
    pub mouse_divisor: i32,
    pub kernel_path: [u8; 128],
    pub kernel_path_len: usize,
    pub cmdline: [u8; 256],
    pub cmdline_len: usize,
}

impl Default for LangConfig {
    fn default() -> Self {
        let mut kernel_path = [0u8; 128];
        let default_path = b"\\EFI\\FormaOS\\kernel.elf";
        kernel_path[..default_path.len()].copy_from_slice(default_path);
        Self {
            lang: Lang::Zh,
            resolution: (1920, 1080),
            default_target: BootTarget::Gui,
            menu_timeout_ms: 2_000,
            mouse_divisor: 4,
            kernel_path,
            kernel_path_len: default_path.len(),
            cmdline: [0; 256],
            cmdline_len: 0,
        }
    }
}

pub fn default_config() -> LangConfig {
    LangConfig::default()
}

/// Read config.toml from EFI file system. Returns default on any error.
pub fn read_config() -> LangConfig {
    let image = uefi::boot::image_handle();
    let fs_handle = match uefi::boot::get_image_file_system(image) {
        Ok(h) => h,
        Err(_) => return default_config(),
    };
    let mut fs = FileSystem::new(fs_handle);
    let path = match CString16::try_from("\\EFI\\FormaOS\\config.toml") {
        Ok(p) => p,
        Err(_) => return default_config(),
    };
    let data = match fs.read(path.as_ref()) {
        Ok(d) => d,
        Err(_) => return default_config(),
    };
    parse_config(&data)
}

pub fn write_config(config: &LangConfig) -> bool {
    let image = uefi::boot::image_handle();
    let Ok(fs_handle) = uefi::boot::get_image_file_system(image) else {
        return false;
    };
    let mut fs = FileSystem::new(fs_handle);
    let Ok(path) = CString16::try_from("\\EFI\\FormaOS\\config.toml") else {
        return false;
    };
    let lang = match config.lang {
        Lang::Zh => "zh",
        Lang::En => "en",
    };
    let target = match config.default_target {
        BootTarget::Gui => "gui",
        BootTarget::Tty => "tty",
        BootTarget::Vga => "vga",
    };
    let kernel = core::str::from_utf8(&config.kernel_path[..config.kernel_path_len])
        .unwrap_or("\\EFI\\FormaOS\\kernel.elf");
    let cmdline = core::str::from_utf8(&config.cmdline[..config.cmdline_len]).unwrap_or("");
    let text = alloc::format!(
        "[display]\nresolution = \"{}x{}\"\n\n[lang]\ncode = \"{}\"\n\n[boot]\ndefault = \"{}\"\nmenu_timeout_ms = {}\nkernel = \"{}\"\ncmdline = \"{}\"\n\n[input]\nmouse_divisor = {}\n",
        config.resolution.0, config.resolution.1, lang, target, config.menu_timeout_ms, kernel, cmdline, config.mouse_divisor);
    fs.write(path.as_ref(), text.as_bytes()).is_ok()
}

/// Minimal TOML parser for the small, fixed boot configuration schema.
fn parse_config(data: &[u8]) -> LangConfig {
    let s = match core::str::from_utf8(data) {
        Ok(s) => s,
        Err(_) => return default_config(),
    };
    let mut config = default_config();
    let mut section = "";
    for line in s.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim();
            continue;
        }
        let Some((key, raw_value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = raw_value.trim().trim_matches('"').trim_matches('\'');
        if section == "lang" && key == "code" {
            config.lang = match value {
                "en" | "EN" | "En" => Lang::En,
                "zh" | "ZH" | "Zh" | "zh-CN" | "zh_CN" => Lang::Zh,
                _ => config.lang,
            };
        } else if section == "display" && key == "resolution" {
            if let Some((width, height)) = value.split_once('x') {
                if let (Ok(width), Ok(height)) = (
                    width.trim().parse::<usize>(),
                    height.trim().parse::<usize>(),
                ) {
                    if width >= 640 && height >= 480 {
                        config.resolution = (width, height);
                    }
                }
            }
        } else if section == "boot" && key == "default" {
            config.default_target = match value {
                "gui" => BootTarget::Gui,
                "tty" => BootTarget::Tty,
                "vga" => BootTarget::Vga,
                _ => config.default_target,
            };
        } else if section == "boot" && key == "menu_timeout_ms" {
            if let Ok(timeout) = value.parse::<u32>() {
                config.menu_timeout_ms = timeout.min(30_000);
            }
        } else if section == "input" && key == "mouse_divisor" {
            if let Ok(divisor) = value.parse::<i32>() {
                if (1..=16).contains(&divisor) {
                    config.mouse_divisor = divisor;
                }
            }
        } else if section == "boot" && key == "kernel" {
            let bytes = value.as_bytes();
            let len = bytes.len().min(config.kernel_path.len());
            config.kernel_path[..len].copy_from_slice(&bytes[..len]);
            config.kernel_path_len = len;
        } else if section == "boot" && key == "cmdline" {
            let bytes = value.as_bytes();
            let len = bytes.len().min(config.cmdline.len());
            config.cmdline[..len].copy_from_slice(&bytes[..len]);
            config.cmdline_len = len;
        }
    }
    config
}

/// Get localized string by key.
pub fn get<'a>(key: &'a str, lang: Lang) -> &'a str {
    match lang {
        Lang::Zh => get_zh(key),
        Lang::En => get_en(key),
    }
}

fn get_zh<'a>(key: &'a str) -> &'a str {
    match key {
        "target_gui" => "启动",
        "target_tty" => "维护模式",
        "target_vga" => "急救模式",
        "detail_gui" => "图形界面",
        "detail_tty" => "全屏命令行",
        "detail_vga" => "最小文本",
        "booting" => "启动中…",
        "restart" => "正在重启…",
        "shutdown" => "正在关机…",
        "restart_btn" => "重启(R)",
        "shutdown_btn" => "关机(F4)",
        "kernel_fail" => "内核加载失败",
        "kernel_ok" => "内核加载成功",
        "target_label" => "启动目标: ",
        "mem_fail" => "内存分配失败",
        "retry_prompt" => "按 R 重试 / 按 Esc 退出",
        "user_exit" => "用户退出",
        "kernel_stop" => "内核加载失败，系统已停止",
        "sys_stop" => "系统已停止",
        _ => key,
    }
}

fn get_en<'a>(key: &'a str) -> &'a str {
    match key {
        "target_gui" => "Boot",
        "target_tty" => "Maintenance",
        "target_vga" => "Recovery",
        "detail_gui" => "Graphical UI",
        "detail_tty" => "Full-screen shell",
        "detail_vga" => "Minimal text",
        "booting" => "Booting…",
        "restart" => "Restarting…",
        "shutdown" => "Shutting down…",
        "restart_btn" => "Restart(R)",
        "shutdown_btn" => "Shutdown(F4)",
        "kernel_fail" => "Kernel load failed",
        "kernel_ok" => "Kernel loaded",
        "target_label" => "Target: ",
        "mem_fail" => "Memory alloc failed",
        "retry_prompt" => "R=Retry / Esc=Exit",
        "user_exit" => "User aborted",
        "kernel_stop" => "Kernel load failed, system halted",
        "sys_stop" => "System halted",
        _ => key,
    }
}

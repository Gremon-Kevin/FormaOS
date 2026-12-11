//! 唯一的中英词条层：默认中文；`ui.language=en` 或 `LC_ALL=C`/`LANG=C`
//! 切英文。JSON（以 `{`/`[` 开头）不翻译。

use std::borrow::Cow;
use std::sync::OnceLock;

static ENGLISH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn init_from_env() {
    let locale = std::env::var("LC_ALL")
        .ok()
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    set_english(locale == "c" || locale == "posix" || locale.starts_with("c."));
}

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

pub fn tr(text: &str) -> Cow<'_, str> {
    if !english() {
        return Cow::Borrowed(text);
    }
    if let Some(english) = exact(text) {
        return Cow::Borrowed(english);
    }
    let mut out = text.to_string();
    let mut changed = false;
    for (zh, en) in fragments() {
        if out.contains(zh) {
            out = out.replace(zh, en);
            changed = true;
        }
    }
    if changed {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(text)
    }
}

pub fn tr_text(text: &str) -> String {
    tr(text).into_owned()
}

pub fn tr_owned(text: &str) -> String {
    tr(text).into_owned()
}

pub fn tr_output(text: &str) -> String {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return text.to_string();
    }
    tr(text).into_owned()
}

fn exact(text: &str) -> Option<&'static str> {
    EXACT.iter().find(|(zh, _)| *zh == text).map(|(_, en)| *en)
}

fn fragments() -> &'static [(&'static str, &'static str)] {
    static SORTED: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    SORTED.get_or_init(|| {
        let mut table = FRAGMENTS.to_vec();
        table.sort_by_key(|(zh, _)| std::cmp::Reverse(zh.chars().count()));
        table
    })
}

const EXACT: &[(&str, &str)] = &[
    ("只读", "read-only"),
    ("可写", "writable"),
    ("默认", "default"),
    ("启用", "enabled"),
    ("停用", "disabled"),
    ("派生", "derived"),
    ("无", "none"),
    ("详情", "details"),
    ("系统", "system"),
    ("用户", "user"),
    ("警告", "warning"),
    ("提示", "info"),
    ("错误", "error"),
    ("退出", "exit"),
    ("网络", "network"),
    ("服务", "service"),
    ("账号", "accounts"),
    ("路径", "path"),
    ("外部配置", "external"),
    ("配置", "config"),
    ("工具", "tools"),
    ("统摄索引：可写的在对应分组编辑，其余请用对应工具。",
     "index only: editable files are edited in their own group; use the owning tool for the rest."),
    ("由对应工具维护，config 只索引", "maintained by its own tool; config only indexes it"),
    ("行级编辑只在已知分组里进行", "line-level edits happen only in the known groups"),
    ("系统槽位", "system slot"),
    ("信任根", "trust root"),
    ("升级历史", "upgrade history"),
    ("未识别文件", "unrecognized files"),
    ("文件系统", "filesystem"),
    ("服务与功能", "services & features"),
    ("系统变量", "system variables"),
    ("用户变量", "user variables"),
    ("用户覆盖", "user override"),
    ("开机启用", "enabled at boot"),
    ("不存在", "missing"),
    ("与默认值不同", "differs from defaults"),
    ("没有未保存的修改", "no unsaved changes"),
    ("没有匹配 '{}' 的配置项。", "no configuration keys match '{}'."),
    ("没有与默认值不同的已知键。", "no known keys differ from defaults."),
    ("（无）", "(none)"),
    ("（未设置）", "(not set)"),
    ("（默认值）", "(default)"),
    ("（默认）", "(default)"),
    ("已从 {path} 删除 {key}", "removed {key} from {path}"),
    ("已保存 {saved} 项", "saved {saved} item(s)"),
    ("已撤销 {count} 项修改", "undid {count} change(s)"),
    ("已暂存 {key}（Ctrl-S 保存，Ctrl-Z 撤销）", "staged {key} (Ctrl-S save, Ctrl-Z undo)"),
    ("值不能包含 NUL 或换行", "value must not contain NUL or newline"),
    ("变量名不合法", "invalid variable name"),
    ("只允许 true 或 false", "only true or false is allowed"),
    ("该键当前不可编辑", "this key is not editable"),
    ("修改系统变量需要 root", "changing system variables requires root"),
    ("修改文件系统配置需要 root", "changing filesystem config requires root"),
    ("修改网络配置需要 root", "changing network config requires root"),
    ("修改服务声明需要 root", "changing service declarations requires root"),
    ("服务 '{name}' 不存在", "service '{name}' does not exist"),
    ("服务键格式应为 svc.<name>.<field>", "service key must be svc.<name>.<field>"),
    ("当前构建没有 DNS 解析器；net.dns 只读", "this build has no DNS resolver; net.dns is read-only"),
    ("网关 {gateway} 不在 {address} 的子网内", "gateway {gateway} is outside {address}"),
    ("{name} 被登录或其它服务依赖；不能在此停用", "{name} is used by login or another service; cannot disable here"),
    ("{} 是关键服务，停用后可能无法登录。仍然停用？", "{} is critical; you may lose login. Disable anyway?"),
    ("未保存的更改", "Unsaved changes"),
    ("有 {} 项未保存，放弃并退出？", "{} item(s) unsaved. Discard and exit?"),
    ("有 {} 项未保存，退出将丢失这些修改。", "{} item(s) unsaved. Exiting will lose these changes."),
    ("有 {} 项未保存，保存并退出？", "{} item(s) unsaved. Save and exit?"),
    ("暂存 {} = {} ?", "Stage {} = {}?"),
    ("保存失败（已写入 {saved} 项）: {error}", "Save failed (wrote {saved} item(s)): {error}"),
    ("config 不维护待应用的变更；写入即落盘。", "config keeps no pending apply; writes land on disk."),
    ("用户/系统变量在下次登录生效，网络与服务声明在下次启动生效。", "Environment changes apply at next login; network/service changes at next boot."),
    ("只比较默认值；不判断“是否已应用”。", "Compares defaults only; does not track whether applied."),
    ("检查 4 个已知文件...", "Checking 4 known files..."),
    ("外部文件（未校验，不影响）", "External files (not validated, ignored)"),
    ("外部文件：{} 个（未校验，原样保留）", "External files: {} (not validated, preserved)"),
    ("以上文件只读展示；fpm/账号/升级请使用对应工具修改。", "Read-only summary; use fpm/account tools to change these."),
    ("config: 未检测到交互终端，菜单需要 TTY。", "config: no interactive terminal; the menu needs a TTY."),
    ("config: 无法进入全屏 TUI（需要终端）。", "config: cannot enter the full-screen TUI (terminal required)."),
    ("改用批处理：config <键> [值]，或 config list / config check。", "Use batch mode: config <key> [value], or config list / config check."),
    ("运行 config help 查看用法。", "Run config help for usage."),
    ("未知配置项", "unknown configuration key"),
    ("值必须是 true/false", "value must be true/false"),
    ("影响 shell 路径补全；不影响内核 VFS", "affects shell completion only, not the kernel VFS"),
    ("用户 UI 偏好；不进系统域", "user UI preferences; not part of the system domain"),
    ("由 svc.{}... 派生；只读", "derived from svc.<service>.enabled; read-only"),
    ("当前构建的消费者尚未读取该键。", "no consumer in this build reads this key."),
    ("该键尚未接入写入路径。", "this key has no write path yet."),
    ("当前构建没有 DNS 解析器；该键只保留声明。", "this build has no DNS resolver; the key is declaration-only."),
    ("确认影响后加 --force。", "add --force after confirming the impact."),
    ("先调整 pipefrom，或加 --force。", "adjust pipefrom first, or add --force."),
    ("未修改文件；重新执行或检查权限。", "no file was changed; retry or check permissions."),
    ("config list svc. 查看服务声明。", "use config list svc. to inspect service declarations."),
];

const FRAGMENTS: &[(&str, &str)] = &[
    ("系统管理器 > ", "System Manager > "),
    ("设备管理器 > 设备 > ", "Devices Manager > Device > "),
    ("设备管理器 > 驱动 > ", "Devices Manager > Driver > "),
    ("设备管理器 > ", "Devices Manager > "),
    ("配置 > ", "config > "),
    ("系统管理器", "System Manager"),
    ("设备管理器", "Devices Manager"),
    ("跟随", "follow"),
    ("系统管理器 · 服务", "System Manager · Services"),
    ("设备管理器 · 设备", "Devices Manager · Devices"),
    ("系统管理器 › 服务 ›", "System Manager › Service ›"),
    ("设备管理器 › 设备 ›", "Devices Manager › Device ›"),
    ("系统管理器 › 服务", "System Manager › Services"),
    ("设备管理器 › 设备", "Devices Manager › Devices"),
    ("设备管理器 › 驱动 / kmod", "Devices Manager › Drivers / kmod"),
    ("设备管理器 › 驱动", "Devices Manager › Drivers"),
    ("设备管理器 › /dev 命名空间", "Devices Manager › /dev namespace"),
    ("系统管理器 › /sys", "System Manager › /sys"),
    ("系统变量", "system variables"),
    ("用户变量", "user variables"),
    ("环境变量", "environment variables"),
    ("配置文件", "Config file"),
    ("服务与功能", "services & features"),
    ("外部配置", "external"),
    ("文件系统", "filesystem"),
    ("未保存", "unsaved"),
    ("已写入", "wrote"),
    ("已从", "removed from"),
    ("未设置", "not set"),
    ("未识别", "unrecognized"),
    ("默认值", "default"),
    ("当前值", "current"),
    ("生效值", "effective"),
    ("会话值", "session"),
    ("用户值", "user value"),
    ("系统值", "system value"),
    ("作用域", "scope"),
    ("行号", "line"),
    ("说明", "note"),
    ("原因", "reason"),
    ("处理", "action"),
    ("状态", "status"),
    ("来源", "source"),
    ("结果", "result"),
    ("错误", "error"),
    ("警告", "warning"),
    ("检查", "check"),
    ("校验", "validate"),
    ("未知配置项", "unknown configuration key"),
    ("未知网络键", "unknown network key"),
    ("未知服务字段", "unknown service field"),
    ("变量名不合法", "invalid variable name"),
    ("值不能包含", "value must not contain"),
    ("服务键格式应为", "service key must be"),
    ("服务不存在", "service does not exist"),
    ("服务名", "service name"),
    ("开机顺序", "Boot order"),
    ("按需启动", "On demand"),
    ("清空日志", "Clear log"),
    ("日志已清空", "log cleared"),
    ("清空失败", "clear failed"),
    ("有未保存修改，退出并丢弃？", "Unsaved changes. Discard and exit?"),
    ("退出程序", "Exit"),
    ("运行状态", "Run state"),
    ("开机启动", "Enabled at boot"),
    ("启动顺序", "Boot order"),
    ("绑定驱动", "Bind driver"),
    ("解绑驱动", "Unbind driver"),
    ("重置设备", "Reset device"),
    ("绑定状态", "Binding"),
    ("运行身份", "Identity"),
    ("内核驱动", "kernel driver"),
    ("用户态驱动", "user driver"),
    ("已进入操作项", "item focused"),
    ("需要 root", "root required"),
    ("后端尚未接入", "backend not wired"),
    ("服务", "service"),
    ("网络", "network"),
    ("网关", "gateway"),
    ("子网", "subnet"),
    ("地址", "address"),
    ("名称", "Name"),
    ("操作", "Action"),
    ("路径", "Path"),
    ("依赖", "Deps"),
    ("项目", "Field"),
    ("值", "Value"),
    ("文件", "file"),
    ("目录", "directory"),
    ("账号", "accounts"),
    ("用户", "user"),
    ("系统", "system"),
    ("提供者", "provider"),
    ("派生视图", "derived view"),
    ("只读", "read-only"),
    ("可写", "writable"),
    ("默认", "default"),
    ("启用", "enabled"),
    ("停用", "disabled"),
    ("项未保存", "unsaved"),
    ("项", "item(s)"),
    ("条", "record(s)"),
    ("个", ""),
    ("正在", "in progress"),
    ("没有", "no"),
    ("无法", "cannot"),
    ("未", "not "),
    ("已", ""),
    ("当前构建", "this build"),
    ("下次启动", "next boot"),
    ("下次登录", "next login"),
    ("生效", "apply"),
    ("写入", "write"),
    ("读取", "read"),
    ("修改", "change"),
    ("保存", "save"),
    ("撤销", "undo"),
    ("退出", "exit"),
    ("返回", "back"),
    ("移动", "move"),
    ("进入", "enter"),
    ("详情", "details"),
    ("编辑", "edit"),
    ("暂存", "stage"),
    ("删除", "delete"),
    ("回落", "fall back to"),
    ("原样保留", "preserved"),
    ("只提示", "informational only"),
    ("只读保留", "preserved read-only"),
    ("不影响", "does not affect"),
    ("支持", "support"),
    ("不允许", "not allowed"),
    ("必须", "must"),
    ("不是", "is not"),
    ("不能", "cannot"),
    ("超过", "exceeds"),
    ("缺少", "missing"),
    ("格式", "format"),
    ("数字", "number"),
    ("为空", "is empty"),
    ("重复", "duplicate"),
    ("不存在", "does not exist"),
    ("不可写", "is not writable"),
    ("未接线", "not wired"),
    ("尚未", "not yet"),
    ("无效", "invalid"),
    ("合法", "valid"),
    ("失败", "failed"),
    ("成功", "ok"),
    ("当前", "current"),
    ("内置", "built-in"),
    ("。", "."),
    ("：", ": "),
    ("，", ", "),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_is_default() {
        set_english(false);
        assert_eq!(tr("只读"), "只读");
    }

    #[test]
    fn english_replaces_labels_and_keeps_values() {
        set_english(true);
        assert_eq!(tr("只读"), "read-only");
        assert_eq!(tr("已写入 env.PATH = /bin"), "wrote env.PATH = /bin");
        assert_eq!(tr("错误  net.dns 当前不可写。"), "error  net.dns current is not writable.");
        set_english(false);
    }
}

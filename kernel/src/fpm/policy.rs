// kernel/src/fpm/policy.rs — PermissionPolicy 授权强制（K4）
//
// 规则在 exec 时随 bundle 整体注入，运行期不可变。当前强制 fs:read/fs:write
// 路径规则；规则中的 $SELF 占位替换为 bundle id。raw_rules 为空（传统程序/
// 基线策略）时保持允许，兼容存量进程。
use crate::fpm::entry::PermissionPolicy;
use alloc::string::String;
use alloc::vec::Vec;

/// 路径是否在授权目录边界内（相同或为其子路径）。
fn within(allowed: &str, target: &str) -> bool {
    if allowed == target {
        return true;
    }
    // 根路径前缀：`/` 之后没有额外分隔符，单独处理。
    if allowed == "/" {
        return target.starts_with('/');
    }
    if let Some(rest) = target.strip_prefix(allowed) {
        rest.is_empty() || rest.starts_with('/')
    } else {
        false
    }
}

/// 展开规则路径中的 $SELF 占位。
fn expand(rule_path: &str, bundle_id: &str) -> String {
    rule_path.replace("$SELF", bundle_id)
}

/// 规范化安全检查：拒绝含 "/../"、以 "/.." 结尾或 "//" 的可疑路径，
/// 防止符号链接式目录逃逸绕过前缀匹配。
fn path_safe(path: &str) -> bool {
    !path.contains("/../") && !path.ends_with("/..") && !path.contains("//")
}

impl PermissionPolicy {
    /// 文件系统授权。
    /// `write`=true 表示打开后可写（O_WRONLY/O_RDWR/O_CREAT/O_TRUNC）；
    /// false 为只读。
    pub fn authorize_fs(&self, write: bool, path: &str, bundle_id: &str) -> bool {
        // 传统程序基线：无规则即放行；bundle 策略：无规则即默认拒绝。
        if self.raw_rules.is_empty() {
            return !self.default_deny;
        }
        if !path_safe(path) {
            return false;
        }
        let mut allow_read = false;
        let mut allow_write = false;
        // raw_rules 为 NUL 分隔的规则字符串字节帧。
        for chunk in self.raw_rules.split(|&b| b == 0) {
            let rule = match core::str::from_utf8(chunk) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let fields: Vec<&str> = rule.split(':').collect();
            match fields.as_slice() {
                ["fs", "read", rp] => {
                    if within(&expand(rp, bundle_id), path) {
                        allow_read = true;
                    }
                }
                ["fs", "write", rp] => {
                    // 写规则隐含同路径读。
                    if within(&expand(rp, bundle_id), path) {
                        allow_read = true;
                        allow_write = true;
                    }
                }
                _ => {}
            }
        }
        if write {
            allow_write
        } else {
            allow_read
        }
    }
}

//! 认证与账户枚举（0013 §4.1、§4.2）。
//!
//! 口令校验只有一条路：`libconfig::auth::verify_password`（sha-crypt，恒定
//! 时间比较）。这里**不**碰 shadow 文件、不自己解析哈希——两套实现对不上
//! 就是安全事故。

use libconfig::Account;

/// 登录页上的一张账户条目。
#[derive(Clone, Debug)]
pub struct User {
    pub name: String,
    /// 显示名（gecos 为空时退回账户名）。
    pub display: String,
    pub admin: bool,
    pub uid: u32,
    pub gid: u32,
}

/// 枚举可登录账户：读 `/Config/accounts/passwd`。
///
/// 不过滤系统账户（uid < 1000）：FormaOS 首版只有 root 与 user1，过滤规则
/// 反而会让"root 显示在列表里"这个已定决策看起来像 bug。`root` 标管理员。
pub fn accounts() -> Vec<User> {
    let text = match std::fs::read_to_string(libconfig::ACCOUNTS_PASSWD) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[greetd] passwd read: {e}");
            String::new()
        }
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split(':');
        let (Some(name), Some(_pw), Some(uid), Some(gid)) =
            (it.next(), it.next(), it.next(), it.next())
        else {
            continue;
        };
        let (Ok(uid), Ok(gid)) = (uid.parse::<u32>(), gid.parse::<u32>()) else {
            continue;
        };
        let gecos = it.next().unwrap_or("").trim().to_string();
        // 保留字段：useradd 会在 gecos 里塞逗号分隔的五段，首段才是真名。
        let real = gecos.split(',').next().unwrap_or("").trim();
        out.push(User {
            name: name.to_string(),
            display: if real.is_empty() { name.to_string() } else { real.to_string() },
            admin: uid == 0,
            uid,
            gid,
        });
    }
    out
}

/// 按名字取账户（passwd 一行都没有 = None）。
pub fn account(user: &str) -> Option<Account> {
    libconfig::account_of(user)
}

/// 校验口令。额外把「账户被锁」当作失败：`account_locked` 为真时即使口令
/// 正确也不放行（语义同 shadow 的 `!` 前缀）。
pub fn verify(user: &str, pass: &str) -> bool {
    if libconfig::auth::account_locked(user) {
        eprintln!("[greetd] {user}: account locked");
        return false;
    }
    libconfig::auth::verify_password(user, pass)
}

/// 失败节流（§4.2）：1–2 次立即重试，3 次 5s，4 次 15s，5 次起 60s。
pub fn backoff_secs(fails: u32) -> u32 {
    match fails {
        0..=2 => 0,
        3 => 5,
        4 => 15,
        _ => 60,
    }
}

/// 失败计数落盘（0013 §4.2）。
///
/// 为什么必须落盘：greetd 常驻，但**开机**会清零。离线爆破的人只要每次
/// 失败后重启就能永远停在"1–2 次立即重试"这一档，节流形同虚设。
///
/// 位置在 `/State`（可写的持久区）而不是 `/Config`：这是运行时状态，不归
/// 镜像管。格式是每行 `account<TAB>n`，账户名里不可能有 TAB；读不出来的行
/// 直接跳过，坏文件最多让节流退化成"本次开机以来"。
const FAILS_DIR: &str = "/State/greetd";
const FAILS_FILE: &str = "/State/greetd/fails";

fn fails_table() -> Vec<(String, u32)> {
    let Ok(text) = std::fs::read_to_string(FAILS_FILE) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((name, n)) = line.split_once('\t') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if let Ok(n) = n.trim().parse::<u32>() {
            out.push((name.to_string(), n));
        }
    }
    out
}

/// 读某账户的累计失败次数（没有记录 = 0）。
pub fn fails_load(user: &str) -> u32 {
    fails_table()
        .into_iter()
        .find(|(n, _)| n == user)
        .map(|(_, c)| c)
        .unwrap_or(0)
}

/// 写回某账户的累计失败次数。`0` 表示清零（成功后调用）。
///
/// 整表重写：这张表只会有几个账户、几行，读改写在一次调用里做完，比"追加
/// 日志再扫一遍"简单，也不会长出无限长的文件。
pub fn fails_store(user: &str, count: u32) {
    let mut table = fails_table();
    table.retain(|(n, _)| n != user);
    if count > 0 {
        table.push((user.to_string(), count));
    }
    if let Err(e) = std::fs::create_dir_all(FAILS_DIR) {
        eprintln!("[greetd] fails mkdir {FAILS_DIR}: {e}");
        return;
    }
    let mut text = String::new();
    for (n, c) in &table {
        text.push_str(n);
        text.push('\t');
        text.push_str(&c.to_string());
        text.push('\n');
    }
    if let Err(e) = std::fs::write(FAILS_FILE, text) {
        eprintln!("[greetd] fails write: {e}");
    }
}

/// 把一个 String 的内容就地抹零再清空。
///
/// 目的是缩短口令在堆上的存活时间：验证完立刻调用，别等 drop（drop 只还
/// 内存，不写零）。
pub fn burn(s: &mut String) {
    if s.is_empty() {
        return;
    }
    unsafe {
        for b in s.as_bytes_mut() {
            *b = 0;
        }
    }
    s.clear();
}

/// 上次登录一行（写 wtmp 并取旧记录）。首次登录返回 None。
pub fn record_login(user: &str) -> Option<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    libconfig::wtmp_last_login(user, "greeter", now)
}

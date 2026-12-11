#![feature(restricted_std)]


// ===== init：系统首个用户态进程（PID 1，点火器 + sysmgr 重启器） =====
//
// 职责（刻意精简）：
//   1. 加载环境（/Config/system/*.conf）
//   2. 启动 sysmgr（服务管理器），随后 sysmgr 接管所有服务编排
//   3. sysmgr 退出则重启（waitpid 兜底）
//
// init 不做活性监测——内核 sched watchdog（soft lockup panic）+
// sysmgr 崩溃退避已覆盖「内核卡死」与「服务崩溃」两类故障。原 init
// report-only 看门狗已删：它对 sysmgr/tty 的 last_sched 轮询在 tickless
// 下会误判轻负载服务，且 killing sysmgr 曾触发 pty alloc -16 重启风暴。

use libc;
use libsystem::util::{put_str, put_u64};

// ===== 系统调用（保持 ABI 一致） =====

extern "C" {
    fn fpm_bundle_system_lease(op: u32, pid: u32, update_id: *const u8) -> i64;
    fn fpm_bundle_install_system_index(path: *const u8) -> i64;
}

fn fork() -> i64 { unsafe { libc::fork() as i64 } }

fn waitpid_flags(pid: i64, status: &mut i32, flags: i32) -> i64 {
    unsafe { libc::waitpid(pid as i32, status, flags) as i64 }
}
const WNOHANG: i32 = 1;
fn waitpid_nohang(pid: i64, status: &mut i32) -> i64 {
    waitpid_flags(pid, status, WNOHANG)
}
fn exec(path: &[u8]) -> i64 {
    let argv = [path.as_ptr(), core::ptr::null()];
    unsafe {
        libc::execve(
            path.as_ptr() as *const libc::c_char,
            argv.as_ptr() as *const *const libc::c_char,
            core::ptr::null(),
        ) as i64
    }
}

/// 所有系统程序的 fpm bundle 目录（payload 在目录内，manifest.json 是数据文件）。
const PROGRAM_DIRS: &[&str] = &[
    "/Apps/system/init",
    "/Apps/system/sysmgr",
    "/Apps/system/sh",
    "/Apps/system/zsh",
    "/Apps/system/fpm",
    "/Apps/system/fpmd",
    "/Apps/system/login",
    "/Apps/system/tty",
    "/Apps/system/console",
    "/Apps/system/devmgr",
    "/Apps/system/netutils",
    "/Apps/system/netdrv",
    "/Apps/system/usbdrv",
    "/Apps/system/sudo",
    "/Apps/system/su",
    "/Apps/system/diskutils",
    "/Apps/system/coreutils",
    "/Apps/system/shadow",
    "/Apps/system/tools",
    "/Apps/system/config",
    "/Apps/system/tests",
];
fn exit(code: i64) -> ! {
    unsafe { libc::exit(code as i32) }
}

fn load_environment_file(path: &[u8]) {
    let fd = unsafe { libc::open((path).as_ptr() as *const libc::c_char, libc::O_RDONLY as libc::c_int, 0) };
    if fd < 0 { return; }
    let mut buf = [0u8; 4096];
    let n = unsafe { libc::read(fd as u32 as i32, (&mut buf).as_mut_ptr() as *mut libc::c_void, (&mut buf).len() as usize) };
    unsafe { libc::close(fd as u32 as i32) };
    if n <= 0 { return; }
    let data = &buf[..(n as usize).min(buf.len())];
    let mut start = 0usize;
    for i in 0..=data.len() {
        if i != data.len() && data[i] != b'\n' { continue; }
        let line = &data[start..i];
        if let Some(eq) = line.iter().position(|&c| c == b'=') {
            if eq > 0 && eq < 64 {
                let mut key = [0u8; 64];
                let mut val = [0u8; 1024];
                key[..eq].copy_from_slice(&line[..eq]);
                let vn = (line.len() - eq - 1).min(val.len() - 1);
                val[..vn].copy_from_slice(&line[eq + 1..eq + 1 + vn]);
                key[eq] = 0;
                val[vn] = 0;
                let _ = unsafe { libc::setenv(key.as_ptr() as *const libc::c_char, val.as_ptr() as *const libc::c_char, 1) };
            }
        }
        start = i + 1;
    }
}

fn load_environment() {
    load_environment_file(b"/Config/system/path.conf\0");
    load_environment_file(b"/Config/system/environment.conf\0");
}

// ===== 输出（直写，不经 std 缓冲；统一来自 libsystem::util） =====

fn dump_boot_log() {
    let path = b"/State/boot.log\0";
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644) };
    if fd < 0 { return; }
    // 大缓冲一次写完:每次 write 都是一个 redoxfs 事务,4K 循环写会把
    // boot 日志拆成十几个同步落盘事务。
    let mut buf = Vec::with_capacity(64 * 1024);
    buf.resize(64 * 1024, 0);
    loop {
        let n = unsafe { libsystem::api::boot_log_dump(buf.as_mut_ptr(), buf.len()) };
        if n <= 0 { break; }
        // write 受内核单段上限约束(旧 4K/现 32K)会短写——此前不重试,
        // boot.log 被静默截断到单段长度。批内循环写满为止。
        let mut off = 0usize;
        while off < n as usize {
            let w = unsafe { libc::write(fd, buf[off..].as_ptr() as *const libc::c_void, n as usize - off) };
            if w <= 0 { break; }
            off += w as usize;
        }
        if off == 0 { break; }
        if (n as usize) < buf.len() { break; }
    }
    unsafe { libc::close(fd); }
}

// 控制台写闸走 libSystem 绑定层声明的 system_write 封装(原手抄
// forma_system_write 双胞胎已删,2026-10-21 符号统一);
// 程序禁止裸 syscall(用户约束,verify 强制)。

/// 首启镜像权限自修复。Windows 宿主打包（redoxfs-ar）无法表达执行位与
/// 属主：所有文件落盘为 0644、uid/gid 全 0。这里以 root + /System 维护
/// 令牌把 DAC 元数据修正到位（redoxfs 落盘持久）；幂等，重复执行无副作用。
///
/// 启动开销控制：chmod/chown 是完整写事务（节点 CoW 链+分配器日志+头代际，
/// 全部同步落盘），stat 只是只读查找。逐项先 stat，模式/属主已正确即跳过；
/// 全部通过后落 /State/.permfix 标记，后续启动单次探测即返回。镜像重打包
/// 时 disk.img 重建，标记自然消失，fixup 会重新跑一遍。
fn fixup_image_permissions() {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;
    // 标记存在 → 已修复过，直接返回（1 次只读查找）。
    if std::fs::metadata("/State/.permfix").is_ok() {
        return;
    }
    let chmod = |path: &str, mode: u32| {
        if let Ok(md) = std::fs::metadata(path) {
            if md.permissions().mode() & 0o7777 == mode {
                return;
            }
        }
        let _ = std::fs::set_permissions(path, PermissionsExt::from_mode(mode));
    };
    // /System 写保护需要显式维护令牌。
    unsafe { libsystem::api::system_write(1) };

    // 可执行区：每个程序在自己的 /Apps/system/<name> bundle 目录里；sudo/su
    // 特例 4755（setuid root——提权由内核 DAC exec 的 S_ISUID 语义完成），
    // manifest.json 是 bundle 数据文件，保持 0644。
    for dir in PROGRAM_DIRS {
        chmod(dir, 0o755);
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let mode = if matches!(name.as_ref(), "sudo" | "su") {
                    0o4755
                } else if name.as_ref() == "manifest.json" {
                    0o644
                } else {
                    0o755
                };
                let p = entry.path();
                if let Ok(md) = std::fs::metadata(&p) {
                    if md.permissions().mode() & 0o7777 == mode {
                        continue;
                    }
                }
                let _ = std::fs::set_permissions(&p, PermissionsExt::from_mode(mode));
            }
        }
    }
    // 库与配置：0644。账号敏感文件（shadow/gshadow）例外走 0400。
    for dir in ["/System/lib", "/Config/system", "/Config/accounts"] {
        chmod(dir, 0o755);
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let mode = if matches!(name.as_ref(), "shadow" | "gshadow") {
                    0o400
                } else {
                    0o644
                };
                let p = entry.path();
                if let Ok(md) = std::fs::metadata(&p) {
                    if md.permissions().mode() & 0o7777 == mode {
                        continue;
                    }
                }
                let _ = std::fs::set_permissions(&p, PermissionsExt::from_mode(mode));
            }
        }
    }
    // 用户家目录：属主划给本人，0700（属主已对则跳过 chown）。
    if let Ok(md) = std::fs::metadata("/Home/user1") {
        if !(md.uid() == 1000 && md.gid() == 1000) {
            let _ = unsafe { libc::chown(b"/Home/user1\0".as_ptr() as *const libc::c_char, 1000, 1000) };
        }
    }
    chmod("/Home/user1", 0o700);
    if let Ok(md) = std::fs::metadata("/Home/root") {
        if !(md.uid() == 0 && md.gid() == 0) {
            let _ = unsafe { libc::chown(b"/Home/root\0".as_ptr() as *const libc::c_char, 0, 0) };
        }
    }
    chmod("/Home/root", 0o700);
    // 临时目录保持全员可写（sticky）。
    chmod("/State/temp", 0o1777);

    unsafe { libsystem::api::system_write(0) };
    // 全部通过才落标记;中途失败(进程崩溃)下次启动会重跑。
    // fsync:硬复位/QEMU kill 后盘上状态必须推进到标记点,否则标记丢失
    // 只会导致重复 fixup(幂等,无害,但每次首启都要付 5s 全量代价)。
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open("/State/.permfix")
    {
        use std::io::Write;
        let _ = f.write_all(b"ok");
        let _ = f.sync_all();
    }
}

/// 首启口令迁移：/Config/accounts/passwd 的字段 2 明文（旧镜像种子）
/// 哈希进 /Config/accounts/shadow（$6$，经 libsystem crypt(3) sha-crypt
/// 后端），passwd 字段 2 改 "x"。幂等：已迁移行不动；重复跑无副作用。
/// 盐来自 libc::getrandom（12 字节映射 crypt(3) 盐字母表）。
fn migrate_password_to_shadow() {
    use std::os::unix::fs::PermissionsExt;
    const PASSWD_PATH: &str = "/Config/accounts/passwd";
    const SHADOW_PATH: &str = "/Config/accounts/shadow";
    let passwd = match std::fs::read_to_string(PASSWD_PATH) {
        Ok(v) => v,
        Err(_) => return, // 无账号文件：无事可做
    };
    let mut sh_lines: Vec<String> = std::fs::read_to_string(SHADOW_PATH)
        .unwrap_or_default()
        .lines()
        .map(|s| s.to_string())
        .collect();

    let mut pw_out: Vec<String> = Vec::new();
    let mut pw_changed = false;
    let mut sh_changed = false;
    for line in passwd.lines() {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() < 7 {
            pw_out.push(line.to_string());
            continue;
        }
        let (name, field2) = (f[0], f[1]);
        let shadow_exists = sh_lines.iter().any(|l| l.split(':').next() == Some(name));
        if field2 == "x" {
            // 已迁移：shadow 缺行则补锁定行（防明文回迁窗口）。
            if !shadow_exists {
                sh_lines.push(format!("{name}:!:::::::"));
                sh_changed = true;
            }
            pw_out.push(line.to_string());
            continue;
        }
        // 该行需要迁移（明文 / '$' 哈希内联 / 锁定符）。
        let entry = if field2.starts_with('$') {
            format!("{name}:{field2}:::::::")
        } else if field2 == "!" || field2 == "*" {
            format!("{name}:{field2}:::::::")
        } else if field2.is_empty() {
            // 空口令拒绝化：锁定（fail-closed）。
            format!("{name}:!:::::::")
        } else {
            match crypt_sha512(field2) {
                Some(h) => format!("{name}:{h}:::::::"),
                None => {
                    put_str("[init] password migration: crypt failed, account locked\n");
                    format!("{name}:!:::::::")
                }
            }
        };
        if shadow_exists {
            // shadow 已有同名行：以 passwd 侧为准覆盖。
            if let Some(slot) = sh_lines.iter_mut().find(|l| l.split(':').next() == Some(name)) {
                if *slot != entry {
                    *slot = entry;
                    sh_changed = true;
                }
            }
        } else {
            sh_lines.push(entry);
            sh_changed = true;
        }
        let mut parts: Vec<String> = line.split(':').map(|s| s.to_string()).collect();
        parts[1] = "x".to_string(); // 仅字段 2 改写；同值的其他字段不受影响
        pw_out.push(parts.join(":"));
        pw_changed = true;
    }

    // 存量修复:此前先把 passwd 字段 2 改写成 "x" 落盘,之后才写 shadow
    // ——shadow open 失败或写中途断掉时,明文口令已抹掉、账号永久无法
    // 登录。现先写 shadow 并读回校验,全部成功才改写 passwd。
    let mut shadow_ok = true;
    if sh_changed {
        let mut content = sh_lines.join("\n");
        content.push('\n');
        // O_CREAT 时即给终态模式 0400（root DAC 写豁免，security.rs allows）。
        // 不走 create→write→path-chmod 流程：运行时创建的文件在 path-chmod
        // 后 size 元数据被清零（redoxfs 事务一致性，内核侧待查，Phase 2 项）。
        let cpath = b"/Config/accounts/shadow\0";
        let fd = unsafe {
            libc::open(
                cpath.as_ptr() as *const libc::c_char,
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                0o400,
            )
        };
        if fd >= 0 {
            let bytes = content.as_bytes();
            let mut off = 0usize;
            while off < bytes.len() {
                let n = unsafe {
                    libc::write(fd, bytes[off..].as_ptr() as *const libc::c_void, bytes.len() - off)
                };
                if n <= 0 {
                    break;
                }
                off += n as usize;
            }
            unsafe { libc::close(fd) };
            // 读回验证:写满且长度一致才视为成功——失败则不动 passwd,
            // 下次启动重试迁移(明文仍在,账号可救)。
            let expect = content.len() as u64;
            let rb = std::fs::metadata(SHADOW_PATH).map(|m| m.len()).unwrap_or(u64::MAX);
            shadow_ok = rb == expect;
            if shadow_ok {
                // 迁移成功：静默落盘，不向控制台输出哈希内容。
            } else {
                put_str("[init] password migration: shadow write incomplete, keeping passwd plaintext\n");
            }
        } else {
            shadow_ok = false;
            put_str("[init] password migration: shadow open failed, keeping passwd plaintext\n");
        }
    }
    if pw_changed && shadow_ok {
        let mut content = pw_out.join("\n");
        content.push('\n');
        if std::fs::write(PASSWD_PATH, content).is_ok() {
            // passwd 已更新为无密码字段：静默。
        }
    }
}

/// 生成盐 + 调 libsystem crypt(3) 做 $6$（SHA-512）哈希。失败返 None。
fn crypt_sha512(pass: &str) -> Option<String> {
    const SALT_CHARS: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut rnd = [0u8; 12];
    let rc = unsafe { libc::getrandom(rnd.as_mut_ptr() as *mut libc::c_void, rnd.len(), 0) };
    if (rc as isize) < 0 {
        return None;
    }
    let mut salt = String::with_capacity(12);
    for &b in rnd.iter() {
        salt.push(SALT_CHARS[(b % SALT_CHARS.len() as u8) as usize] as char);
    }
    // rounds=1000(sha-crypt 规范下限):默认 5000 轮在 TCG 下一次
    // crypt 要 7-20s,首启迁移和之后每次登录校验都付这个成本。
    let setting = format!("$6$rounds=1000${salt}");
    let cpass = std::ffi::CString::new(pass).ok()?;
    let csalt = std::ffi::CString::new(setting).ok()?;
    let ret = unsafe { libc::crypt(cpass.as_ptr(), csalt.as_ptr()) };
    if ret.is_null() {
        return None;
    }
    let hash = unsafe { std::ffi::CStr::from_ptr(ret) }.to_string_lossy().into_owned();
    Some(hash)
}

/// 阶段一(快速):仅保证 /Apps/system 下的程序可执行。打包器在 Windows 上把
/// 文件一律写成 0644,服务 exec 的 x 位是 sysmgr/devmgr/... 的前置条件。
/// 条目逐项 stat 门控:chmod 是完整同步写事务(节点 CoW 链,毫秒级),
/// stat 只是只读查找——已修复过的启动全走 stat 短路,零写事务
/// (此前无条件 chmod,每次启动都付 ~15-20 个写事务)。
/// 返回 (stat 次数, 实际 chmod 次数)——启动归因:chmod>0 说明镜像
/// 元数据未烘焙到位(permfix 清单漏项/redoxfs-ar 未应用),每次启动
/// 都在付同步写事务;chmod==0 时本阶段纯 stat 成本。
fn stage1_chmod_programs() -> (u32, u32) {
    use std::os::unix::fs::PermissionsExt;
    // 探测门:permfix 清单烘焙生效时 init 落盘即带执行位——单次 stat
    // 命中即跳过整个目录扫描(manifest 生效时 chmod=0,扫描纯浪费)。
    if let Ok(md) = std::fs::metadata("/Apps/system/init/init") {
        if md.permissions().mode() & 0o111 == 0o111 {
            return (1, 0);
        }
    }
    let mut stats = 0u32;
    let mut chmods = 0u32;
    let chmod = |path: &str, mode: u32, stats: &mut u32, chmods: &mut u32| {
        *stats += 1;
        if let Ok(md) = std::fs::metadata(path) {
            if md.permissions().mode() & 0o7777 == mode {
                return;
            }
        }
        *chmods += 1;
        let _ = std::fs::set_permissions(path, PermissionsExt::from_mode(mode));
    };
    for dir in PROGRAM_DIRS {
        chmod(dir, 0o755, &mut stats, &mut chmods);
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy().into_owned();
                let mode = if matches!(name.as_str(), "sudo" | "su") {
                    0o4755
                } else if name == "manifest.json" {
                    0o644
                } else {
                    0o755
                };
                chmod(&entry.path().to_string_lossy(), mode, &mut stats, &mut chmods);
            }
        }
    }
    (stats, chmods)
}

/// boot 就绪标记:全量 fixup + 口令迁移完成后写入。login 经
/// service.conf 的 `after /State/.bootready` 声明依赖;sysmgr 只认
/// `after` 机制本身,不知道本标记含义(解耦:依赖声明在配置,不在代码)。
fn write_bootready() {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open("/State/.bootready")
    {
        use std::io::Write;
        let _ = f.write_all(b"ok");
    }
}

/// 升级租约请求（文件协议）：fpm 写 pid/update_id，init 授予后写 granted。
/// 租约只给 install_system 授权；系统包的内容仍必须通过内核验签与路径校验。
fn service_lease_requests() {
    const REQUEST: &str = "/State/fpm/lease.request";
    const GRANTED: &str = "/State/fpm/lease.granted";
    let text = match std::fs::read_to_string(REQUEST) {
        Ok(text) => text,
        Err(error) => {
            let code = error.raw_os_error().unwrap_or(0);
            // 只打印非 ENOENT（轮询常态），避免刷屏。
            if code != 2 {
                put_str("[init] lease read err=");
                put_u64(code as u64);
                put_str("\n");
            }
            return;
        }
    };
    let mut lines = text.lines();
    let pid: u32 = lines.next().and_then(|value| value.trim().parse().ok()).unwrap_or(0);
    let update_id = lines.next().unwrap_or("").trim();
    if pid == 0 || update_id.is_empty() {
        // 可能是 fpm 正在写 request：不要删除，下一轮再读。
        return;
    }
    let Ok(update) = std::ffi::CString::new(update_id) else {
        let _ = std::fs::remove_file(REQUEST);
        return;
    };
    let result = unsafe { fpm_bundle_system_lease(1, pid, update.as_ptr() as *const u8) };
    if result == 0 {
        let _ = std::fs::write(GRANTED, format!("{pid}\n{update_id}\n"));
    } else {
        // 授权失败不能静默：fpm 侧只会看到 25s 超时，根因在这里。
        put_str("[init] lease grant failed err=");
        put_u64((-result) as u64);
        put_str(" pid=");
        put_u64(pid as u64);
        put_str("\n");
    }
    let _ = std::fs::remove_file(REQUEST);
}

/// 从单文件索引 /Config/manifests/system.jsonl 注册 system bundle。
/// 内核 install_system_index 逐行验签、校验文件树并幂等登记；每行是
/// 一个独立的签名 manifest，因此单次装载不会削弱包级签名/撤销语义。
fn register_system_bundles() {
    const REGISTRY: &str = "/Config/fpm/registry.db";
    // C3：镜像构建期已烘焙 registry.db，boot 不再依赖内核 install_system_index。
    // 只有空/缺失注册表的镜像（升级/最小镜像）才走旧的引导安装路径。
    if let Ok(meta) = std::fs::metadata(REGISTRY) {
        if meta.len() > 128 {
            put_str("[init] system registry preinstalled\n");
            return;
        }
    }
    const INDEX: &str = "/Config/manifests/system.jsonl";
    let Ok(term) = std::ffi::CString::new(INDEX) else { return };
    let result = unsafe { fpm_bundle_install_system_index(term.as_ptr() as *const u8) };
    put_str("[init] system bundle index ");
    put_str(INDEX);
    if result >= 0 {
        put_str(" ok (");
        put_u64(result as u64);
        put_str(" bundle(s))\n");
    } else {
        put_str(" failed err=");
        put_u64((-result) as u64);
        put_str("\n");
    }
}

fn main() {
    put_str("FormaOS init started\n");
    let _ = std::fs::create_dir("/State/fpm");
    load_environment();
    let (st1_stats, st1_chmods) = stage1_chmod_programs();
    let _ = (st1_stats, st1_chmods);

    fixup_image_permissions();
    migrate_password_to_shadow();
    dump_boot_log();
    write_bootready();
    register_system_bundles();

    // 写窗口已关闭,拉起 sysmgr;login 的 after 门退化为防御性检查。
    let mut ssm_pid = fork();
    if ssm_pid == 0 {
        libservice::mark(b"sysmgr");
        if exec(b"/Apps/system/sysmgr/sysmgr\0") < 0 {
            exit(127);
        }
        exit(127);
    }
    put_str(&format!("[init] started sysmgr pid={ssm_pid}\n"));

    loop {
        service_lease_requests();
        // 回收退出的子进程；sysmgr 退出则重启（sysmgr 自身崩溃由 init 兜底）。
        let mut status = 0i32;
        let pid = waitpid_nohang(-1, &mut status);
        if pid == ssm_pid {
            put_str("[init] sysmgr exited, restarting\n");
            ssm_pid = fork();
            if ssm_pid == 0 {
                libservice::mark(b"sysmgr");
                if exec(b"/Apps/system/sysmgr/sysmgr\0") < 0 {
                    exit(127);
                }
                exit(127);
            }
            put_str(&format!("[init] restarted sysmgr pid={ssm_pid}\n"));
        }

        let req = libc::timespec { tv_sec: 0, tv_nsec: 100_000_000 };
        let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
    }
}

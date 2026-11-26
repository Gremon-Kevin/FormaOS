// src/procfs.rs — 只读合成文件系统 /State/proc
//
// 与磁盘上的 RedoxFS 无关：/State/proc 下的文件内容在被读取时**动态生成**，
// 反映内核运行时状态（内存、CPU、进程表）。VFS 层在 resolve 后拦截
// 以 "/State/proc" 开头的路径，转交本模块处理，从不落盘。
// 兼容别名：/proc 仍被识别（旧工具与回归测试依赖它）。
//
// 支持的条目：
//   /State/proc          目录（列出下列文件）
//   /State/proc/meminfo  物理内存总量 / 空闲量（KiB）
//   /State/proc/cpuinfo  CPU 厂商串 / 特性（CPUID）
//   /State/proc/process  进程表文本（PID PPID STATE NAME），ps 读取它
//   /State/proc/uptime   系统运行时长（秒）
//   /State/proc/rtc      当前 CMOS RTC 时间（YYYY-MM-DD HH:MM:SS）

use crate::pmm;
use crate::process;

/// /State/proc 下的合成条目（供目录列举使用）。
pub const ENTRIES: [&str; 11] = ["meminfo", "cpuinfo", "process", "uptime", "rtc",
    "version", "cmdline", "mounts", "loadavg", "stat", "roster"];

/// 每个 /State/proc/<pid>/ 目录下的合成条目。
pub const PID_ENTRIES: [&str; 3] = ["status", "environ", "cwd"];

/// 主挂载点：rootfs 的 /State 目录（运行时状态）之下的合成 proc 视图。
pub const MOUNT: &str = "/State/proc";
/// 兼容挂载点：/proc（保留给依赖旧路径的工具与测试）。
const LEGACY_MOUNT: &str = "/proc";
/// 安全挂载点：DAC 审计日志（/State/security/dac）。
pub const SEC_MOUNT: &str = "/State/security";
/// 审计日志文件。
const SEC_DAC: &str = "/State/security/dac";

/// 判断绝对路径是否属于 procfs（"/State/proc"、兼容别名 "/proc"、
/// 或安全挂载点 "/State/security"）。
/// Phase P：/proc 与 /State/proc 数据面迁 sysmgr（svc:sys 通道），
/// 内核 procfs 仅保留安全审计（/State/security）。
pub fn is_procfs(abs: &str) -> bool {
    abs == SEC_MOUNT || abs.starts_with("/State/security/")
}

/// proc 数据面（已迁 sysmgr）：/proc 与 /State/proc 前缀走 svc:sys 通道。
pub fn is_service_proc(abs: &str) -> bool {
    abs == MOUNT
        || abs.starts_with("/State/proc/")
        || abs == LEGACY_MOUNT
        || abs.starts_with("/proc/")
}

/// procfs 路径是否为目录（只有挂载点本身是目录）。
pub fn is_dir(abs: &str) -> bool {
    if let Some(n) = crate::vfs::mount::match_len(abs, crate::fs_driver::FsBackend::Proc) {
        if n == abs.len() {
            return true;
        }
    }
    abs == MOUNT || abs == LEGACY_MOUNT || abs == SEC_MOUNT || pid_dir(abs).is_some()
}

/// procfs 路径是否存在。
/// procfs 路径是否存在。
pub fn exists(abs: &str) -> bool {
    if is_dir(abs) {
        return true;
    }
    if abs == SEC_DAC {
        return true;
    }
    if pid_file(abs).is_some() {
        return true;
    }
    match proc_name(abs) {
        Some(name) => ENTRIES.iter().any(|&e| e == name),
        None => false,
    }
}

/// 取 "/State/proc/xxx"（或任意 Proc 挂载前缀下的 "xxx"，无子目录）。
fn proc_name(abs: &str) -> Option<&str> {
    let rest = proc_rest(abs)?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    Some(rest)
}
/// 挂载点（含动态 mount(2) 前缀）之后的剩余路径；挂载点本身返回 None。
fn proc_rest<'a>(abs: &'a str) -> Option<&'a str> {
    let n = crate::vfs::mount::match_len(abs, crate::fs_driver::FsBackend::Proc)?;
    let rest = &abs[n..];
    if rest.is_empty() {
        return None;
    }
    Some(rest.trim_start_matches('/'))
}

/// "/State/proc/<pid>"（或别名）解析为存活进程的 pid；仅 pid 目录本身。
fn pid_dir(abs: &str) -> Option<u32> {
    let rest = proc_rest(abs)?;
    if rest.contains('/') {
        return None;
    }
    let pid = rest.parse::<u32>().ok()?;
    if process::alive(pid) {
        Some(pid)
    } else {
        None
    }
}

/// "/State/proc/<pid>/<file>"（或别名）解析为 (pid, 条目名)；文件必须
/// 属于 PID_ENTRIES 且进程存活。
fn pid_file(abs: &str) -> Option<(u32, &str)> {
    let rest = proc_rest(abs)?;
    let (pid_s, file) = rest.split_once('/')?;
    if file.contains('/') {
        return None;
    }
    let pid = pid_s.parse::<u32>().ok()?;
    if !process::alive(pid) {
        return None;
    }
    if !PID_ENTRIES.iter().any(|&e| e == file) {
        return None;
    }
    Some((pid, file))
}

// -----------------------------------------------------------------------
// 简易字节缓冲写入器（no_std，无 alloc）
// -----------------------------------------------------------------------
struct Buf<'a> {
    data: &'a mut [u8],
    len: usize,
}
impl<'a> Buf<'a> {
    fn new(data: &'a mut [u8]) -> Self {
        Buf { data, len: 0 }
    }
    fn put(&mut self, s: &[u8]) {
        let n = s.len().min(self.data.len() - self.len);
        self.data[self.len..self.len + n].copy_from_slice(&s[..n]);
        self.len += n;
    }
    fn put_str(&mut self, s: &str) {
        self.put(s.as_bytes());
    }
    fn put_u32(&mut self, mut v: u32) {
        let mut tmp = [0u8; 10];
        let mut i = 0;
        if v == 0 {
            self.put(b"0");
            return;
        }
        while v > 0 {
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
            i += 1;
        }
        let mut out = [0u8; 10];
        for j in 0..i {
            out[j] = tmp[i - 1 - j];
        }
        self.put(&out[..i]);
    }
    fn put_u64(&mut self, mut v: u64) {
        let mut tmp = [0u8; 20];
        let mut i = 0;
        if v == 0 {
            self.put(b"0");
            return;
        }
        while v > 0 {
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
            i += 1;
        }
        for j in (0..i).rev() {
            self.put(&tmp[j..j + 1]);
        }
    }
}

/// 生成 `abs` 对应的完整内容，写入 `out`，返回内容字节数。
/// 未知路径返回 0。
pub fn generate(abs: &str, out: &mut [u8]) -> usize {
    let mut b = Buf::new(out);
    if abs == SEC_DAC {
        gen_dac(&mut b);
        return b.len;
    }
    // Phase P：其余 proc 文件（meminfo/stat/process/roster/<pid> 等）已迁
    // sysmgr（svc:sys 通道），内核不再合成。
    let _ = b;
    0
}

fn gen_meminfo(b: &mut Buf) {
    let total = pmm::total_kb();
    let free = pmm::free_kb();
    let used = total.saturating_sub(free);
    b.put(b"MemTotal:   ");
    b.put_u64(total as u64);
    b.put(b" kB\n");
    b.put(b"MemFree:    ");
    b.put_u64(free as u64);
    b.put(b" kB\n");
    b.put(b"MemUsed:    ");
    b.put_u64(used as u64);
    b.put(b" kB\n");
    let (swap_used, swap_max, passes, pages) = crate::vmm::reclaim_stats();
    let page_kb = pmm::PAGE_SIZE / 1024;
    b.put(b"SwapUsed:   ");
    b.put_u64((swap_used * page_kb) as u64);
    b.put(b" kB\n");
    b.put(b"SwapMax:    ");
    b.put_u64((swap_max * page_kb) as u64);
    b.put(b" kB\n");
    b.put(b"ReclaimPasses: ");
    b.put_u64(passes);
    b.put(b"\nReclaimPages:  ");
    b.put_u64(pages);
    b.put(b"\n");
}

fn gen_cpuinfo(b: &mut Buf) {
    let (vendor, feat_sse, feat_pae) = cpuid_info();
    b.put(b"vendor_id\t: ");
    b.put(&vendor);
    b.put(b"\n");
    b.put(b"arch\t\t: x86 (i686, 32-bit protected mode)\n");
    b.put(b"flags\t\t: fpu");
    if feat_pae {
        b.put(b" pae");
    }
    if feat_sse {
        b.put(b" sse");
    }
    if crate::fpu::xsave_enabled() {
        b.put(b" xsave avx");
        if crate::fpu::xsave_mask() & (1 << 5) != 0 {
            b.put(b" avx512f");
        }
    }
    b.put(b"\n");
    if crate::fpu::xsave_enabled() {
        // XCR0 掩码与 XSAVE 区域大小:验证 AVX 状态保存范围。
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let m = crate::fpu::xsave_mask();
        b.put(b"xcr0\t\t: 0x");
        let mut started = false;
        for i in (0..16usize).rev() {
            let shift = i * 4;
            let nib = ((m >> shift) & 0xF) as usize;
            if nib != 0 || started || shift == 0 {
                b.put(&[HEX[nib]]);
                started = true;
            }
        }
        b.put(b"\nxsave_area\t: ");
        b.put_u32(crate::fpu::xsave_area_size());
        b.put(b" bytes\n");
    }
}

fn gen_process(b: &mut Buf) {
    b.put(b"  PID  PPID  STATE  NAME\n");
    process::list(|p| {
        b.put(b"  ");
        b.put_u32(p.pid);
        b.put(b"    ");
        b.put_u32(p.ppid);
        b.put(b"    ");
        b.put_str(p.state_str());
        b.put(b"     ");
        let nlen = p.name_len as usize;
        b.put(&p.name[..nlen]);
        b.put(b"\n");
    });
}

/// /State/proc/<pid>/status — 进程状态摘要（快照自进程控制块）。
fn gen_status(pid: u32, b: &mut Buf) {
    let _ = process::with_process(pid, |p| {
        b.put(b"Name:\t");
        b.put(&p.name[..p.name_len as usize]);
        b.put(b"\n");
        b.put(b"State:\t");
        b.put_str(p.state_str());
        b.put(b"\n");
        b.put(b"Pid:\t");
        b.put_u32(p.pid);
        b.put(b"\n");
        b.put(b"PPid:\t");
        b.put_u32(p.ppid);
        b.put(b"\n");
        b.put(b"Pgid:\t");
        b.put_u32(p.pgid);
        b.put(b"\n");
        b.put(b"Sid:\t");
        b.put_u32(p.sid);
        b.put(b"\n");
        b.put(b"Tty:\t");
        b.put_u32(p.tty);
        b.put(b"\n");
        b.put(b"Threads:\t");
        b.put_u32(p.thread_count() as u32);
        b.put(b"\n");
        b.put(b"Priority:\t");
        let prio = p.threads.iter().find(|t| t.tid == p.pid).map(|t| t.priority).unwrap_or(0);
        b.put_u32(prio as u32);
        b.put(b"\n");
    });
}

fn gen_uptime(b: &mut Buf) {
    let s = crate::time::seconds();
    b.put_u64(s);
    b.put(b" seconds\n");
}

fn gen_version(b: &mut Buf) {
    b.put(b"FormaOS version 0.1.0 (x86_64-Rust) #1 SMP ");
    b.put_u64(crate::time::seconds());
    b.put(b" x86_64
");
}

fn gen_cmdline(b: &mut Buf) {
    b.put(b"root=/dev/ahci0 rw
");
}

fn gen_mounts(b: &mut Buf) {
    b.put(b"rootfs / redoxfs rw,relatime 0 0
");
    b.put(b"procfs /State/proc proc rw,noexec,nosuid,nodev 0 0
");
}

fn gen_loadavg(b: &mut Buf) {
    b.put(b"0.00 0.00 0.00 1/1
");
}

fn gen_stat(b: &mut Buf) {
    b.put(b"cpu  ");
    b.put_u64(crate::sched::idle_ticks());
    b.put(b" 0 0 0 0 0 0
");
    b.put(b"ctxt ");
    b.put_u64(crate::sched::context_switches());
    b.put(b"
");
}

fn gen_environ(pid: u32, b: &mut Buf) {
    let _ = process::with_process(pid, |p| {
        let n = (p.env_len as usize).min(p.env.len());
        b.put(&p.env[..n]);
    });
}

fn gen_cwd(pid: u32, b: &mut Buf) {
    let _ = process::with_process(pid, |p| {
        b.put_str(p.cwd.as_str());
        b.put(b"
");
    });
}

/// /State/security/dac — DAC 审计环导出（最旧→最新）。
/// 格式：`pid=42 euid=1000 op=open obj=/etc/shadow -> EACCES`。
fn gen_dac(b: &mut Buf) {
    let (total, dropped) = crate::audit::stats();
    b.put(b"# dac audit total=");
    b.put_u64(total);
    b.put(b" dropped=");
    b.put_u64(dropped);
    b.put(b"\n");
    crate::audit::snapshot(|e| {
        b.put(b"seq=");
        b.put_u64(e.seq);
        b.put(b" class=");
        b.put_u32(e.class);
        b.put(b" pid=");
        b.put_u32(e.pid);
        b.put(b" euid=");
        b.put_u32(e.euid);
        b.put(b" op=");
        let op_end = e.op.iter().position(|&c| c == 0).unwrap_or(e.op.len());
        b.put(&e.op[..op_end]);
        b.put(b" obj=");
        let obj_end = e.obj.iter().position(|&c| c == 0).unwrap_or(e.obj.len());
        b.put(&e.obj[..obj_end]);
        b.put(b" -> ");
        if e.granted {
            b.put(b"OK");
        } else {
            let en_end = e.errno.iter().position(|&c| c == 0).unwrap_or(e.errno.len());
            b.put(&e.errno[..en_end]);
        }
        b.put(b"\n");
    });
}

fn gen_rtc(b: &mut Buf) {
    let dt = crate::time::DateTime::read();
    // "YYYY-MM-DD HH:MM:SS\n"
    let mut tmp = [b'0'; 4];
    let mut y = dt.year;
    for i in (0..4).rev() {
        tmp[i] = b'0' + (y % 10) as u8;
        y /= 10;
    }
    b.put(&tmp);
    b.put(b"-");
    b.put(&[b'0' + dt.month / 10, b'0' + dt.month % 10]);
    b.put(b"-");
    b.put(&[b'0' + dt.day / 10, b'0' + dt.day % 10]);
    b.put(b" ");
    b.put(&[b'0' + dt.hour / 10, b'0' + dt.hour % 10]);
    b.put(b":");
    b.put(&[b'0' + dt.minute / 10, b'0' + dt.minute % 10]);
    b.put(b":");
    b.put(&[b'0' + dt.second / 10, b'0' + dt.second % 10]);
    b.put(b"\n");
}

/// 目录列举：把条目名写成 "name\n" 追加进 out（从 start 项开始）。
/// 挂载点下列出静态条目 + 运行中进程的 pid 子目录；pid 目录下列出
/// 该进程的条目。返回 (写入字节数, 实际发出的条目数)。
pub fn list_dir(abs: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
    if let Some(pid) = pid_dir(abs) {
        return list_pid_dir(pid, start, out);
    }
    if abs == SEC_MOUNT {
        return list_static(&["dac"], start, out);
    }
    let mut written = 0usize;
    let mut emitted = 0usize;
    let mut idx = 0usize;
    // 静态条目
    for name in ENTRIES.iter() {
        if idx >= start {
            let nm = name.as_bytes();
            if written + nm.len() + 1 > out.len() {
                return (written, emitted);
            }
            out[written..written + nm.len()].copy_from_slice(nm);
            written += nm.len();
            out[written] = b'\n';
            written += 1;
            emitted += 1;
        }
        idx += 1;
    }
    // 运行中进程的 pid 子目录（十进制名）
    let mut full = false;
    process::list(|p| {
        if full {
            return;
        }
        if idx < start {
            idx += 1;
            return;
        }
        let mut tmp = [0u8; 10];
        let mut n = 0usize;
        let mut v = p.pid;
        if v == 0 {
            tmp[0] = b'0';
            n = 1;
        }
        while v > 0 {
            tmp[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
        }
        if written + n + 1 > out.len() {
            full = true;
            return;
        }
        for i in 0..n {
            out[written + i] = tmp[n - 1 - i];
        }
        written += n;
        out[written] = b'\n';
        written += 1;
        emitted += 1;
        idx += 1;
    });
    (written, emitted)
}

/// pid 目录列举（/State/proc/<pid>/ 下的条目）。
fn list_pid_dir(_pid: u32, start: usize, out: &mut [u8]) -> (usize, usize) {
    list_static(&PID_ENTRIES, start, out)
}

/// 静态条目列表输出（"name\n"，跳过前 start 项）。
fn list_static(entries: &[&str], start: usize, out: &mut [u8]) -> (usize, usize) {
    let mut written = 0usize;
    let mut emitted = 0usize;
    for (i, name) in entries.iter().enumerate() {
        if i < start {
            continue;
        }
        let nm = name.as_bytes();
        if written + nm.len() + 1 > out.len() {
            break;
        }
        out[written..written + nm.len()].copy_from_slice(nm);
        written += nm.len();
        out[written] = b'\n';
        written += 1;
        emitted += 1;
    }
    (written, emitted)
}

// -----------------------------------------------------------------------
// CPUID: 厂商串（EBX/EDX/ECX @ leaf 0）+ 少量特性位（leaf 1 EDX）
// -----------------------------------------------------------------------
fn cpuid_info() -> ([u8; 12], bool, bool) {
    let mut vendor = [0u8; 12];
    let (ebx, ecx, edx);
    unsafe {
        let (b, c, d): (u64, u32, u32);
        core::arch::asm!(
            "mov {tmp}, rbx",   // preserve rbx (LLVM reserves it)
            "cpuid",
            "xchg {tmp}, rbx",
            tmp = out(reg) b,
            inout("eax") 0u32 => _,
            out("ecx") c,
            out("edx") d,
            options(nostack, preserves_flags),
        );
        ebx = b as u32;
        ecx = c;
        edx = d;
    }
    vendor[0..4].copy_from_slice(&ebx.to_le_bytes());
    vendor[4..8].copy_from_slice(&edx.to_le_bytes());
    vendor[8..12].copy_from_slice(&ecx.to_le_bytes());

    // leaf 1: feature flags in EDX
    let feat_edx: u32;
    unsafe {
        let (d, tmp): (u32, u64);
        core::arch::asm!(
            "mov {tmp}, rbx",
            "cpuid",
            "xchg {tmp}, rbx",
            tmp = out(reg) tmp,
            inout("eax") 1u32 => _,
            out("ecx") _,
            out("edx") d,
            options(nostack, preserves_flags),
        );
        let _ = tmp;
        feat_edx = d;
    }
    let feat_pae = feat_edx & (1 << 6) != 0;
    let feat_sse = feat_edx & (1 << 25) != 0;
    (vendor, feat_sse, feat_pae)
}

// -----------------------------------------------------------------------
// FileSystem trait impl
//
// ProcFs 是 FileSystem trait 的实现者，将 procfs 只读合成 API 适配到统一接口。
// -----------------------------------------------------------------------
use crate::filesystem::{FileSystem, FsError};
use crate::inode::Inode as VfsInode;
use crate::inode::InodeKind;

/// 合成文件节点的 inode 号:按路径做 FNV-1a 哈希(稳定、可区分)。
/// 此前所有 procfs 文件都报 ino == 2 → 同一"文件"的多个别名无法
/// 区分(硬链接检测、缓存键、/proc 里的 inode 表全乱)。
fn path_ino(path: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in path.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    // 置高位:0 保留给"未知"
    hash | (1u64 << 63)
}

/// 零尺寸标记结构体，实现 FileSystem trait（只读）。
pub struct ProcFs;

impl FileSystem for ProcFs {
    fn exists(&self, path: &str) -> bool {
        exists(path)
    }
    fn readonly(&self) -> bool {
        true
    }

    fn lookup(&self, path: &str) -> Result<VfsInode, FsError> {
        if !exists(path) {
            return Err(FsError::NotFound);
        }
        if is_dir(path) {
            return Ok(VfsInode {
                ino: 1,
                kind: InodeKind::Directory,
                size: 0,
                nlink: 2,
                uid: 0,
                gid: 0,
                mode: 0o555,
                ctime: 0,
                mtime: 0,
            });
        }
        let mut tmp = [0u8; 1024];
        let size = generate(path, &mut tmp) as u64;
        Ok(VfsInode {
            ino: path_ino(path),
            kind: InodeKind::Virtual,
            size,
            nlink: 1,
            uid: 0,
            gid: 0,
            mode: 0o444,
            ctime: 0,
            mtime: 0,
        })
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let offset = usize::try_from(offset).map_err(|_| FsError::InvalidArg)?;
        if !exists(path) {
            return Err(FsError::NotFound);
        }
        // 目录自防(与 lookup 的目录语义一致):vfs::read 已不再对
        // 后端做前置 is_dir 全价查找(每笔 read 一笔查找事务),目录
        // 判定下沉到各后端自身——这里 generate 目录路径无意义。
        if is_dir(path) {
            return Err(FsError::IsDir);
        }
        let mut content = [0u8; 1024];
        let total = generate(path, &mut content);
        if offset >= total {
            return Ok(0);
        }
        let avail = total - offset;
        let n = avail.min(buf.len());
        buf[..n].copy_from_slice(&content[offset..offset + n]);
        Ok(n)
    }

    fn write_at(&self, _path: &str, _offset: u64, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::ReadOnly)
    }
    fn append(&self, _path: &str, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::ReadOnly)
    }
    fn truncate(&self, _path: &str, _len: u64) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }
    fn create(&self, _path: &str, _mode: u32) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }
    fn unlink(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }
    fn mkdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }
    fn rmdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }
    fn rename(&self, _old: &str, _new: &str) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }
    fn chmod(&self, _path: &str, _mode: u16) -> Result<(), FsError> {
        Err(FsError::ReadOnly)
    }

    fn readdir(&self, path: &str, start: usize, out: &mut [u8]) -> (usize, usize) {
        list_dir(path, start, out)
    }
}

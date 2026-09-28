#![feature(restricted_std)]


// ===== DriverMgr：设备服务管理器（devfs 的服务化） =====
//
// 职责：管理设备与驱动的生命周期。本程序是 SysMgr 管辖下的用户态服务：
//   - 启动时经 sys_dsm_devlist(351) 枚举内核设备表，建立本地设备节点
//   - 轮询设备事件队列（354）：感知驱动注册/注销/状态变化（M3 热插拔）
//   - 心跳监测（355）：用户态驱动僵死（心跳超时）→ 记 Faulted + SIGKILL
//   - 故障恢复：驱动进程崩溃由 SysMgr waitpid 捕获重启，重新注册后
//     DriverMgr 看到 Added 事件 → 重置设备状态（M3）
//
// 内核态驱动（time/ahci/console 等）以 kernel=1 标记，经 dsm_ctl 代理管理；
// 用户态驱动（M4 迁移）以 kernel=0 标记，由 SysMgr 拉启/重启、本服务心跳监测。
use libc;

// ===== 系统调用（统一经 libsystem-sys / libc 封装，无裸 syscall） =====
fn dsm_devlist(buf: u64, max: u32) -> i64 {
    unsafe { libsystem::forma_api::forma_devlist(buf as *mut u8, max as usize) }
}
fn dsm_events(buf: u64, max: u32) -> i64 {
    unsafe { libsystem::forma_api::forma_events(buf as *mut u8, max as usize) }
}
fn dsm_hb_age(slot: u64) -> i64 {
    unsafe { libsystem::forma_api::forma_hb_age(slot as u32) }
}
fn sys_kill(pid: u64, sig: u64) -> i64 {
    unsafe { libc::kill(pid as i32, sig as i32) as i64 }
}
fn dsm_shm_lookup(name: &[u8]) -> i64 {
    unsafe { libsystem::forma_api::forma_dsm_lookup(name.as_ptr() as *const libc::c_char) }
}
fn dsm_shm_attach(shm: u64) -> i64 {
    unsafe { libsystem::forma_api::forma_dsm_attach(shm) }
}
fn dsm_shm_create(name: &[u8], pages: u64) -> i64 {
    unsafe { libsystem::forma_api::forma_shm_create(name.as_ptr() as *const libc::c_char, pages) }
}
fn svc_register(which: u64, shm: u64) -> i64 {
    unsafe { libsystem::forma_api::forma_svc_register(which, shm) }
}
fn svc_query(which: u64) -> i64 {
    unsafe { libsystem::forma_api::forma_svc_query(which) }
}

// ===== 设备表 ABI（与内核 DriverEntry 一致） =====
const DEV_NAME_LEN: usize = 24;
const DEV_REC_SIZE: usize = 44; // name[24] + class u32 + state u32 + kernel u32 + active u32 + slot u32

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DeviceNode {
    pub name: [u8; DEV_NAME_LEN],
    pub class: u32,
    pub state: u32,
    pub kernel: u32,
    pub active: u32,
    pub slot: u32,
}

const MAX_DEVICES: usize = 16;
const EV_REC_SIZE: usize = 24;

fn parse_records(buf: &[u8], out: &mut [DeviceNode; MAX_DEVICES]) {
    for i in 0..MAX_DEVICES {
        let rec = &buf[i * DEV_REC_SIZE..i * DEV_REC_SIZE + DEV_REC_SIZE];
        let mut node = DeviceNode { name: [0; DEV_NAME_LEN], class: 0, state: 0, kernel: 0, active: 0, slot: 0 };
        node.name.copy_from_slice(&rec[..DEV_NAME_LEN]);
        node.class = u32::from_le_bytes([rec[24], rec[25], rec[26], rec[27]]);
        node.state = u32::from_le_bytes([rec[28], rec[29], rec[30], rec[31]]);
        node.kernel = u32::from_le_bytes([rec[32], rec[33], rec[34], rec[35]]);
        node.active = u32::from_le_bytes([rec[36], rec[37], rec[38], rec[39]]);
        node.slot = u32::from_le_bytes([rec[40], rec[41], rec[42], rec[43]]);
        out[i] = node;
    }
}

// ===== 输出 =====
fn put_str(s: &str) {
    let _ = unsafe { libc::write(1 as i32, s.as_bytes().as_ptr() as *const libc::c_void, s.as_bytes().len() as usize) };
}
fn put_u64(v: u64) {
    if v == 0 {
        put_str("0");
        return;
    }
    let mut buf = [0u8; 20];
    let mut n = v;
    let mut i = 19;
    while n > 0 {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i -= 1;
    }
    let _ = unsafe { libc::write(1 as i32, (&buf[i + 1..]).as_ptr() as *const libc::c_void, (&buf[i + 1..]).len() as usize) };
}
fn put_name(name: &[u8]) {
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    let _ = unsafe { libc::write(1 as i32, (&name[..end]).as_ptr() as *const libc::c_void, (&name[..end]).len() as usize) };
}

fn class_name(class: u32) -> &'static str {
    match class {
        0 => "console",
        1 => "keyboard",
        2 => "block",
        3 => "display",
        4 => "timer",
        5 => "network",
        6 => "audio",
        _ => "unknown",
    }
}
fn state_name(state: u32) -> &'static str {
    match state {
        0 => "present",
        1 => "bound",
        2 => "ready",
        3 => "faulted",
        _ => "unknown",
    }
}

/// 枚举内核设备表，填充本地节点数组（按槽位索引）。
/// 内核输出全部 MAX_DRIVERS 槽位（含空槽，active=0）。
fn enumerate(nodes: &mut [DeviceNode; MAX_DEVICES]) -> usize {
    let mut buf = [0u8; 4 + MAX_DEVICES * DEV_REC_SIZE];
    let got = dsm_devlist(buf.as_mut_ptr() as u64, MAX_DEVICES as u32);
    if got < 0 {
        put_str("[devmgr] devlist syscall failed err=");
        put_u64((-got) as u64);
        put_str("\n");
        return 0;
    }
    // 内核把 u32 count 写入 buf[0..4]，记录从 buf[4..] 开始。
    parse_records(&buf[4..], nodes);
    MAX_DEVICES
}

/// 轮询设备事件队列，维护 slot→pid 映射（added 事件记录注册进程 pid，
/// 供僵死 kill 使用；removed 清零）。不打印：启动期事件刷屏会淹没
/// login 提示符，误导为系统卡死。需要排障时临时恢复。
fn drain_events(pids: &mut [u32; MAX_DEVICES]) {
    let mut buf = [0u8; MAX_DEVICES * EV_REC_SIZE];
    loop {
        let got = dsm_events(buf.as_mut_ptr() as u64, MAX_DEVICES as u32);
        if got <= 0 {
            break;
        }
        let n = got as usize;
        for i in 0..n {
            let rec = &buf[i * EV_REC_SIZE..i * EV_REC_SIZE + EV_REC_SIZE];
            let kind = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]);
            let slot = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
            let pid = u32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]]);
            if slot < MAX_DEVICES as u32 {
                match kind {
                    0 => pids[slot as usize] = pid, // added
                    1 => pids[slot as usize] = 0,   // removed
                    _ => {}
                }
            }
        }
        if n < MAX_DEVICES {
            break;
        }
    }
}

/// 心跳监测：对每个用户态驱动（kernel=0 且 active）检查心跳年龄，
/// 超过阈值（boot ticks，100Hz → 500 tick = 5s）进入 stale 计数，
/// 连续 HB_STALL_HITS 轮仍 stale 才判僵死 → SIGKILL；心跳恢复即清零。
/// 遍历全部槽位（slot 稳定，跳过空槽）。
fn hb_scan(nodes: &mut [DeviceNode; MAX_DEVICES], pids: &mut [u32; MAX_DEVICES], hb_stale: &mut [u32; MAX_DEVICES]) {
    const HB_STALL_TICKS: i64 = 500;
    const HB_STALL_HITS: u32 = 5;
    for i in 0..MAX_DEVICES {
        if nodes[i].active == 0 || nodes[i].kernel != 0 {
            continue;
        }
        let age = dsm_hb_age(i as u64);
        if age < 0 {
            continue; // 槽位已释放
        }
        if age > HB_STALL_TICKS {
            hb_stale[i] += 1;
            if hb_stale[i] < HB_STALL_HITS {
                continue;
            }
            put_str("[devmgr] hb-stall slot=");
            put_u64(i as u64);
            put_str(" age=");
            put_u64(age as u64);
            put_str(" pid=");
            put_u64(pids[i] as u64);
            put_str(" -> kill\n");
            nodes[i].state = 3; // Faulted
            if pids[i] != 0 {
                // SIGKILL 僵死驱动进程；SysMgr waitpid 捕获后按策略重启，
                // 重启后重新注册（复用空槽，槽位号不变）。
                let _ = sys_kill(pids[i] as u64, 9);
                pids[i] = 0;
                hb_stale[i] = 0;
            }
        } else {
            hb_stale[i] = 0;
        }
    }
}

// ===== P4 按需启动：设备类 -> 绑定驱动服务（读 services.conf） =====
// devmgr 从服务配置里读 bindclass 条目：发现该类设备且无用户态驱动
// 绑定时，经 "sysmgr-ctl" 共享通道请求 SysMgr 拉起对应驱动服务。
const CONF_PATH: &[u8] = b"/System/etc/services.conf\0";
const MAX_OND: usize = 8;

#[derive(Clone, Copy)]
struct OnDemand {
    name: [u8; 24],
    class: u32,
}
const EMPTY_OD: OnDemand = OnDemand { name: [0; 24], class: 0 };

fn class_from_str(b: &[u8]) -> u32 {
    match b {
        b"console" => 0,
        b"keyboard" => 1,
        b"block" => 2,
        b"display" => 3,
        b"timer" => 4,
        b"network" => 5,
        b"audio" => 6,
        _ => 0xFFFF_FFFF,
    }
}

fn load_ondemand(out: &mut [OnDemand; MAX_OND]) -> usize {
    let mut count = 0usize;
    let fd = unsafe { libc::open((CONF_PATH).as_ptr() as *const libc::c_char, libc::O_RDONLY as libc::c_int, 0) };
    if fd < 0 {
        return 0;
    }
    let mut buf = [0u8; 4096];
    let n = unsafe { libc::read(fd as u32 as i32, (&mut buf).as_mut_ptr() as *mut libc::c_void, (&mut buf).len() as usize) };
    let _ = unsafe { libc::close(fd as u32 as i32) };
    if n <= 0 {
        return 0;
    }
    let data = &buf[..(n as usize).min(buf.len())];
    let mut start = 0usize;
    for i in 0..=data.len() {
        if i != data.len() && data[i] != b'\n' {
            continue;
        }
        let line = &data[start..i];
        start = i + 1;
        let line = if let Some(h) = line.iter().position(|&c| c == b'#') {
            &line[..h]
        } else {
            line
        };
        let mut fields = line.split(|&c| c == b' ' || c == b'\t').filter(|f| !f.is_empty());
        let Some(name) = fields.next() else { continue };
        let _ = fields.next(); // path
        let _ = fields.next(); // restart
        let _ = fields.next(); // pipefrom
        let Some(bc) = fields.next() else { continue };
        let class = class_from_str(bc);
        if class == 0xFFFF_FFFF || count >= MAX_OND {
            continue;
        }
        out[count].name[..name.len().min(23)].copy_from_slice(&name[..name.len().min(23)]);
        out[count].class = class;
        count += 1;
    }
    count
}

/// 控制通道 push：向 sysmgr-ctl 共享帧写入一条 "cmd args" 请求。
/// 存量修复:此前单槽——同轮两条 on-demand 请求互相覆盖丢失。现与 /sys
/// io 环同构(head@0/tail@4,buf@16 起 CTL_RING 槽)。
const CTL_HEADER: usize = 16;
const CTL_SLOT: usize = 256;
const CTL_RING: usize = (4096 - CTL_HEADER) / CTL_SLOT;

fn ctl_push(ptr: *mut u8, cmd: &[u8], arg: &[u8]) {
    if ptr.is_null() {
        return;
    }
    let mut msg = [0u8; 128];
    let mut n = 0usize;
    for &c in cmd {
        if n < 127 {
            msg[n] = c;
            n += 1;
        }
    }
    for &c in arg {
        if n < 127 {
            msg[n] = c;
            n += 1;
        }
    }
    unsafe {
        let head = core::ptr::read_volatile(ptr as *const u32);
        let tail = core::ptr::read_volatile(ptr.add(4) as *const u32);
        if head.wrapping_sub(tail) >= CTL_RING as u32 {
            // 环满:丢弃(sysmgr 停摆时驱动路径不被阻塞)。
            return;
        }
        let slot = ptr.add(CTL_HEADER + (head as usize % CTL_RING) * CTL_SLOT);
        core::ptr::write_bytes(slot, 0, CTL_SLOT);
        core::ptr::copy_nonoverlapping(msg.as_ptr(), slot, 128);
        core::ptr::write_volatile(ptr as *mut u32, head.wrapping_add(1));
    }
}

/// 扫描设备表，为缺失用户驱动的设备类请求按需驱动。
/// 每次先刷新设备表。幂等：若已有用户态同类驱动（kernel=0），不重复请求。
fn ondemand_scan(nodes: &mut [DeviceNode; MAX_DEVICES], od: &[OnDemand; MAX_OND], od_n: usize, ctl: *mut u8) {
    let _ = enumerate(nodes);
    for i in 0..od_n {
        let class = od[i].class;
        let present = nodes[..MAX_DEVICES].iter().any(|d| d.active != 0 && d.class == class);
        if !present {
            continue;
        }
        let bound = nodes[..MAX_DEVICES].iter().any(|d| d.active != 0 && d.class == class && d.kernel == 0);
        if bound {
            continue;
        }
        let end = od[i].name.iter().position(|&b| b == 0).unwrap_or(od[i].name.len());
        put_str("[devmgr] on-demand request: start ");
        put_name(&od[i].name);
        put_str("\n");
        ctl_push(ctl, b"start ", &od[i].name[..end]);
    }
}

// ===== /dev io 服务：响应内核 VFS 转发（POSIX 兼容层） =====
// 程序 open/read/stat/readdir /dev/* 时，内核经 devmgr-io 共享通道把请求
// 转发到本服务。协议与内核 service_fs.rs 一致：
//   帧头 [0..4]head [4..8]tail [8..12]done；槽 256B（16 + idx*256）
//   请求 [0]op [1..129]path [129..137]offset [137..139]len
//   响应 [139..143]err [143..151]size [151..155]is_dir [155..157]mode
//         [157..165]ctime [165..173]mtime [173..175]dlen [175..255]data
const IO_HEADER: usize = 16;
const IO_SLOT: usize = 256;
const IO_RING: usize = (4096 - IO_HEADER) / IO_SLOT;
const IO_DATA_MAX: usize = 80;

fn io_rsp(slot: *mut u8, err: i32, size: u64, is_dir: bool, data: &[u8]) {
    // DAC 语义：目录 0755（other r-x，可穿越搜索）、设备节点 0666
    //（本期设备全开，组位授权下一期）。0444 会在登录用户降权后挡住
    // pts 读写。
    let mode: u16 = if is_dir { 0o755 } else { 0o666 };
    unsafe {
        core::ptr::write_volatile(slot.add(139) as *mut i32, err);
        core::ptr::write_volatile(slot.add(143) as *mut u64, size);
        core::ptr::write_volatile(slot.add(151) as *mut u32, is_dir as u32);
        core::ptr::write_volatile(slot.add(155) as *mut u16, mode);
        core::ptr::write_volatile(slot.add(157) as *mut u64, 0);
        core::ptr::write_volatile(slot.add(165) as *mut u64, 0);
        let n = data.len().min(IO_DATA_MAX);
        if n > 0 {
            core::ptr::copy_nonoverlapping(data.as_ptr(), slot.add(175), n);
        }
        core::ptr::write_volatile(slot.add(173) as *mut u16, n as u16);
    }
}

fn find_device<'a>(nodes: &'a [DeviceNode; MAX_DEVICES], name: &[u8]) -> Option<&'a DeviceNode> {
    nodes.iter().find(|d| {
        d.active != 0
            && {
                let end = d.name.iter().position(|&b| b == 0).unwrap_or(d.name.len());
                &d.name[..end] == name
            }
    })
}

/// 生成设备条目内容：`class=.. state=.. kind=.. slot=..\n`。
fn device_line(d: &DeviceNode, out: &mut [u8; 80]) -> usize {
    fn put(dst: &mut [u8], at: usize, s: &[u8]) -> usize {
        let n = s.len().min(dst.len().saturating_sub(at));
        dst[at..at + n].copy_from_slice(&s[..n]);
        at + n
    }
    fn put_u(dst: &mut [u8], at: usize, v: u32) -> usize {
        let mut tmp = [0u8; 12];
        let mut n = v;
        let mut i = 11;
        loop {
            tmp[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
            i -= 1;
        }
        put(dst, at, &tmp[i..])
    }
    let mut at = 0;
    at = put(out, at, b"class=");
    at = put(out, at, class_name(d.class).as_bytes());
    at = put(out, at, b" state=");
    at = put(out, at, state_name(d.state).as_bytes());
    at = put(out, at, b" kind=");
    at = put(out, at, if d.kernel != 0 { b"kernel" } else { b"user" });
    at = put(out, at, b" slot=");
    at = put_u(out, at, d.slot);
    at = put(out, at, b"\n");
    at
}

/// 处理 /dev 转发请求（每次刷新设备表，热插拔即时可见）。
fn io_serve(ptr: *mut u8, nodes: &mut [DeviceNode; MAX_DEVICES]) {
    unsafe {
        let head = core::ptr::read_volatile(ptr as *const u32);
        let tail = core::ptr::read_volatile(ptr.add(4) as *const u32);
        if tail == head {
            return;
        }
        let slot = ptr.add(IO_HEADER + (tail as usize % IO_RING) * IO_SLOT);
        let op = *slot.add(0);
        let mut plen = 0usize;
        while plen < 128 && *slot.add(1 + plen) != 0 {
            plen += 1;
        }
        let path = core::slice::from_raw_parts(slot.add(1), plen);
        let _ = enumerate(nodes);

        let name = match path.strip_prefix(b"/dev/") {
            Some(n) if !n.is_empty() => Some(n),
            _ => None,
        };
        match op {
            1 => { // exists
                let ok = if name.is_none() {
                    path == b"/dev"
                } else {
                    name.unwrap() == b"null" || find_device(nodes, name.unwrap()).is_some()
                };
                io_rsp(slot, if ok { 0 } else { 1 }, 0, false, b"");
            }
            2 | 3 => { // stat / read
                if path == b"/dev" {
                    if op == 3 {
                        io_rsp(slot, 5, 0, true, b""); // read dir -> EISDIR
                    } else {
                        io_rsp(slot, 0, 0, true, b"");
                    }
                } else if let Some(nm) = name {
                    if nm == b"null" {
                        io_rsp(slot, 0, 0, false, b"");
                    } else if let Some(d) = find_device(nodes, nm) {
                        let mut line = [0u8; 80];
                        let ln = device_line(d, &mut line);
                        io_rsp(slot, 0, ln as u64, false, &line[..ln]);
                    } else {
                        io_rsp(slot, 1, 0, false, b"");
                    }
                } else {
                    io_rsp(slot, 4, 0, false, b"");
                }
            }
            4 => { // readdir
                if path == b"/dev" {
                    let mut list = [0u8; IO_DATA_MAX];
                    let mut n2 = 0usize;
                    for i in 0..MAX_DEVICES {
                        if nodes[i].active == 0 {
                            continue;
                        }
                        let end = nodes[i].name.iter().position(|&b| b == 0).unwrap_or(nodes[i].name.len());
                        if n2 + end + 1 > IO_DATA_MAX {
                            break;
                        }
                        list[n2..n2 + end].copy_from_slice(&nodes[i].name[..end]);
                        n2 += end;
                        list[n2] = b'\n';
                        n2 += 1;
                    }
                    for p2 in [b"null".as_slice()] {
                        list[n2..n2 + p2.len()].copy_from_slice(p2);
                        n2 += p2.len();
                        list[n2] = b'\n';
                        n2 += 1;
                    }
                    io_rsp(slot, 0, n2 as u64, true, &list[..n2]);
                } else {
                    io_rsp(slot, 4, 0, false, b"");
                }
            }
            6 => { // open: exists + is_dir merged
                if path == b"/dev" {
                    io_rsp(slot, 0, 0, true, b"");
                } else if let Some(nm) = name {
                    if nm == b"null" || find_device(nodes, nm).is_some() {
                        io_rsp(slot, 0, 0, false, b"");
                    } else {
                        io_rsp(slot, 1, 0, false, b"");
                    }
                } else {
                    io_rsp(slot, 4, 0, false, b"");
                }
            }
            5 => { // is_dir
                io_rsp(slot, 0, 0, path == b"/dev", b"");
            }            7 => { // write:仅 null 伪设备(丢弃);其余 /dev 信息节点不可写
                let ok = if path == b"/dev" {
                    false
                } else {
                    name == Some(b"null".as_slice())
                };
                io_rsp(slot, if ok { 0 } else { 4 }, 0, false, b"");
            }
            _ => io_rsp(slot, 4, 0, false, b""), // EINVAL
        }
        core::ptr::write_volatile(ptr.add(4) as *mut u32, tail.wrapping_add(1));
        core::ptr::write_volatile(ptr.add(8) as *mut u32, tail.wrapping_add(1));
    }
}

fn main() {
    put_str("[devmgr] FormaOS device service manager\n");

    let mut nodes = [DeviceNode { name: [0; DEV_NAME_LEN], class: 0, state: 0, kernel: 0, active: 0, slot: 0 }; MAX_DEVICES];
    let mut count = enumerate(&mut nodes);

    put_str("[devmgr] enumerated ");
    put_u64(count as u64);
    put_str(" slots\n");
    // 设备明细仅在内核侧 dmesg 保留;此处只输出汇总行,避免串口刷屏拖慢启动。
    let _ = nodes;

    // 连接 SysMgr 控制通道（按需启动请求）：句柄经固定槽位 2 获取，不按名查找。
    let ctl: *mut u8 = {
        let shm = svc_query(2);
        if shm <= 0 {
            put_str("[devmgr] ctl query failed\n");
            core::ptr::null_mut()
        } else {
            let va = dsm_shm_attach(shm as u64);
            if va <= 0 {
                put_str("[devmgr] ctl attach failed err=");
                put_u64((-va) as u64);
                put_str("\n");
                core::ptr::null_mut()
            } else {
                va as *mut u8
            }
        }
    };

    // /dev io 通道：创建 devmgr-io 共享对象，内核 VFS 转发 /dev 访问到此。
    let io_ptr: *mut u8 = {
        let shm = dsm_shm_create(b"devmgr-io\0", 1);
        if shm <= 0 {
            put_str("[devmgr] io shm create failed err=");
            put_u64((-shm) as u64);
            put_str("\n");
            core::ptr::null_mut()
        } else {
            // 句柄显式上报内核（固定槽位 0，不按名查找）。
            let r = svc_register(0, shm as u64);
            if r < 0 {
                put_str("[devmgr] io svc_register failed err=");
                put_u64((-r) as u64);
                put_str("\n");
            }
            let va = dsm_shm_attach(shm as u64);
            if va <= 0 {
                put_str("[devmgr] io shm attach failed err=");
                put_u64((-va) as u64);
                put_str("\n");
                core::ptr::null_mut()
            } else {
                put_str("[devmgr] io channel ready\n");
                va as *mut u8
            }
        }
    };

    // 按需驱动表（services.conf 的 bindclass 条目）。
    let mut od = [EMPTY_OD; MAX_OND];
    let od_n = load_ondemand(&mut od);
    if od_n > 0 {
        put_str("[devmgr] on-demand classes: ");
        for i in 0..od_n {
            put_name(&od[i].name);
            put_str("=");
            put_str(class_name(od[i].class));
            put_str(" ");
        }
        put_str("\n");
    }

    // 首次扫描：设备已出现即请求对应驱动。
    ondemand_scan(&mut nodes, &od, od_n, ctl);

    // M3 事件循环：轮询事件队列 + 心跳监测 + 按需补拉 + /dev 转发。每 10ms 一轮
    // （响应转发请求的关键：内核 rpc 睡 1 tick(10ms) 后重发，devmgr 需在
    // 同等粒度内消费请求，否则 open/read 等复合操作收敛慢）。
    let mut pids = [0u32; MAX_DEVICES];
    let mut hb_stale = [0u32; MAX_DEVICES];
    let mut rounds: u64 = 0;
    loop {
        drain_events(&mut pids);
        hb_scan(&mut nodes, &mut pids, &mut hb_stale);
        if !io_ptr.is_null() {
            io_serve(io_ptr, &mut nodes);
        }
        rounds += 1;
        if rounds % 25 == 0 {
            // 周期刷新设备表（热插拔后节点数可能变化），并补拉缺失驱动。
            ondemand_scan(&mut nodes, &od, od_n, ctl);
        }
        let req = libc::timespec { tv_sec: 0, tv_nsec: 10_000_000 };
        let _ = unsafe { libc::nanosleep(&req as *const libc::timespec, core::ptr::null_mut()) };
    }
}

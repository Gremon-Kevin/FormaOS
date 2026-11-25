#![feature(restricted_std)]


// ===== devmgr：设备管理器器（devfs 的服务化） =====
//
// 职责：管理设备与驱动的生命周期。本程序是 SysMgr 管辖下的用户态服务：
//   - 启动时经 sys_devmgr_devlist(351) 枚举内核设备表，建立本地设备节点
//   - 轮询设备事件队列（354）：感知驱动注册/注销/状态变化（M3 热插拔）
//   - 心跳监测（355）：用户态驱动僵死（心跳超时）→ 记 Faulted + SIGKILL
//   - 故障恢复：驱动进程崩溃由 SysMgr waitpid 捕获重启，重新注册后
//     devmgr 看到 Added 事件 → 重置设备状态（M3）
//
// 内核态驱动（time/ahci/console 等）以 kernel=1 标记，经 devmgr_ctl 代理管理；
// 用户态驱动（M4 迁移）以 kernel=0 标记，由 SysMgr 拉启/重启、本服务心跳监测。
use libc;
use libsystem::util::{put_str, put_u64};
use libtui::{Key, Tui};

// ===== 系统调用（统一经 libsystem-sys / libc 封装，无裸 syscall） =====
fn devmgr_devlist(buf: u64, max: u32) -> i64 {
    unsafe { libsystem::api::devlist(buf as *mut u8, max as usize) }
}
fn devmgr_events(buf: u64, max: u32) -> i64 {
    unsafe { libsystem::api::events(buf as *mut u8, max as usize) }
}
fn devmgr_hb_age(slot: u64) -> i64 {
    unsafe { libsystem::api::hb_age(slot as u32) }
}
fn sys_kill(pid: u64, sig: u64) -> i64 {
    unsafe { libc::kill(pid as i32, sig as i32) as i64 }
}
fn devmgr_shm_lookup(name: &[u8]) -> i64 {
    unsafe { libsystem::api::devmgr_lookup(name.as_ptr() as *const libc::c_char) }
}
fn devmgr_shm_attach(shm: u64) -> i64 {
    unsafe { libsystem::api::devmgr_attach(shm) }
}
fn devmgr_shm_create(name: &[u8], pages: u64) -> i64 {
    unsafe { libsystem::api::shm_create(name.as_ptr() as *const libc::c_char, pages) }
}
fn svc_register(which: u64, shm: u64) -> i64 {
    unsafe { libsystem::api::svc_register(which, shm) }
}
fn svc_query(which: u64) -> i64 {
    unsafe { libsystem::api::svc_query(which) }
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

// ===== 输出（put_str/put_u64 统一来自 libsystem::util） =====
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
    let got = devmgr_devlist(buf.as_mut_ptr() as u64, MAX_DEVICES as u32);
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
/// 供僵死 kill 使用；removed 清零）。`announce=false` 时静默吞掉启动期
/// 积压（启动事件刷屏会淹没 login 提示符，误导为系统卡死）；运行期
/// `announce=true`，热插拔事件向控制台输出一行连接/断开提示。
fn drain_events(
    pids: &mut [u32; MAX_DEVICES],
    nodes: &mut [DeviceNode; MAX_DEVICES],
    announce: bool,
) {
    let mut buf = [0u8; MAX_DEVICES * EV_REC_SIZE];
    // removed 事件后该槽位会被清空，先快照旧名供断开提示使用。
    let mut old_names = [[0u8; DEV_NAME_LEN]; MAX_DEVICES];
    if announce {
        for s in 0..MAX_DEVICES {
            old_names[s].copy_from_slice(&nodes[s].name);
        }
    }
    let mut refreshed = false;
    loop {
        let got = devmgr_events(buf.as_mut_ptr() as u64, MAX_DEVICES as u32);
        if got <= 0 {
            break;
        }
        let n = got as usize;
        if announce && !refreshed {
            // 刷新设备表，added 事件才能拿到新设备名。
            enumerate(nodes);
            refreshed = true;
        }
        for i in 0..n {
            let rec = &buf[i * EV_REC_SIZE..i * EV_REC_SIZE + EV_REC_SIZE];
            let kind = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]);
            let slot = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
            let pid = u32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]]);
            if slot < MAX_DEVICES as u32 {
                let s = slot as usize;
                match kind {
                    0 => {
                        pids[s] = pid; // added
                        if announce {
                            announce_device(&nodes[s].name, slot, true);
                        }
                    }
                    1 => {
                        pids[s] = 0; // removed
                        if announce {
                            announce_device(&old_names[s], slot, false);
                        }
                    }
                    _ => {}
                }
            }
        }
        if n < MAX_DEVICES {
            break;
        }
    }
}

/// 设备连接/断开控制台提示：`Device '<name>' connected` / `disconnected`；
/// 名字缺失时用槽位号兜底。
fn announce_device(name: &[u8], slot: u32, connected: bool) {
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    if end > 0 {
        put_str("Device '");
        put_name(&name[..end]);
        if connected {
            put_str("' connected\n");
        } else {
            put_str("' disconnected\n");
        }
    } else {
        put_str("Device slot=");
        put_u64(slot as u64);
        if connected {
            put_str(" connected\n");
        } else {
            put_str(" disconnected\n");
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
        let age = devmgr_hb_age(i as u64);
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

// ===== P4 按需启动：设备类 -> 绑定驱动服务（读 service.conf） =====
// devmgr 从服务配置里读 bindclass 条目：发现该类设备且无用户态驱动
// 绑定时，经 "sysmgr-ctl" 共享通道请求 SysMgr 拉起对应驱动服务。
const CONF_PATH: &[u8] = b"/Config/system/service.conf\0";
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

/// 控制通知（Phase D）：向 sysmgr 的 "svc:ctl" 请求端口单向 port_send
/// 一条 "cmd args" 记录。无回复（与旧环形 ctl 的 fire-and-forget 语义一致；
/// sysmgr 停摆即丢弃，不阻塞驱动路径）。
fn ns_lookup_cap(name: &[u8]) -> i64 {
    let mut cap: u32 = 0;
    let r = unsafe { libsystem::api::ns_lookup(name.as_ptr(), &mut cap) };
    if r < 0 { -1 } else { cap as i64 }
}

fn ctl_send(ctl_cap: &mut i64, cmd: &[u8], arg: &[u8]) {
    if *ctl_cap < 0 {
        *ctl_cap = ns_lookup_cap(abi::ipc::SVC_NS_CTL);
        if *ctl_cap < 0 {
            return;
        }
    }
    let mut msg = [0u8; 192];
    let mut n = 0usize;
    for &c in cmd {
        if n < 190 {
            msg[n] = c;
            n += 1;
        }
    }
    for &c in arg {
        if n < 190 {
            msg[n] = c;
            n += 1;
        }
    }
    if let Ok(token) = std::fs::read_to_string("/State/services/ctl/0.token") {
        let token = token.trim();
        if n + 1 + token.len() < msg.len() {
            msg[n] = b' ';
            n += 1;
            msg[n..n + token.len()].copy_from_slice(token.as_bytes());
            n += token.len();
        }
    }
    let r = unsafe { libsystem::api::port_send(*ctl_cap, msg.as_ptr(), n, core::ptr::null(), 0) };
    if r < 0 {
        // 端口失效（sysmgr 重启）：丢弃本次，下次重查。
        *ctl_cap = -1;
    }
}

/// 扫描设备表，为缺失用户驱动的设备类请求按需驱动。
/// 每次先刷新设备表。幂等：若已有用户态同类驱动（kernel=0），不重复请求。
fn ondemand_scan(nodes: &mut [DeviceNode; MAX_DEVICES], od: &[OnDemand; MAX_OND], od_n: usize, ctl_cap: &mut i64) {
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
        ctl_send(ctl_cap, b"start ", &od[i].name[..end]);
    }
}

// ===== /dev io 服务：响应内核 VFS 转发（POSIX 兼容层，Phase D port 化） =====
// 程序 open/read/stat/readdir /dev/* 时，内核把请求记录发到本服务的
// 请求端口（发布名 "svc:dev"），caps[0] 携带内核回复端口能力；本服务
// 处理后经该能力发回响应记录（correlation 原样回带）。
const IO_DATA_MAX: usize = 80;

/// 响应帧构造：[RecordHeader(what/correlation 原样)][SvcRspBody]。
fn io_rsp_frame(corr: u64, what: u32, err: i32, size: u64, is_dir: bool, data: &[u8]) -> ([u8; 192], usize) {
    // DAC 语义：目录 0755（other r-x，可穿越搜索）、设备节点 0666
    //（本期设备全开，组位授权下一期）。0444 会在登录用户降权后挡住
    // pts 读写。
    let mode: u16 = if is_dir { 0o755 } else { 0o666 };
    let hdr = abi::ipc::RecordHeader {
        magic: abi::ipc::REC_MAGIC,
        flags: 0,
        what,
        _pad: 0,
        correlation: corr,
        reply_to: 0,
        reserved: 0,
    };
    let mut d = [0u8; IO_DATA_MAX];
    let n = data.len().min(IO_DATA_MAX);
    d[..n].copy_from_slice(&data[..n]);
    let body = abi::ipc::SvcRspBody {
        err,
        size,
        is_dir: is_dir as u8,
        mode,
        ctime: 0,
        mtime: 0,
        dlen: n as u32,
        _pad: 0,
        data: d,
    };
    let mut frame = [0u8; 192];
    unsafe {
        core::ptr::copy_nonoverlapping(
            &hdr as *const abi::ipc::RecordHeader as *const u8,
            frame.as_mut_ptr(),
            abi::ipc::REC_HDR_SIZE,
        );
        core::ptr::copy_nonoverlapping(
            &body as *const abi::ipc::SvcRspBody as *const u8,
            frame.as_mut_ptr().add(abi::ipc::REC_HDR_SIZE),
            core::mem::size_of::<abi::ipc::SvcRspBody>(),
        );
    }
    (frame, abi::ipc::REC_HDR_SIZE + core::mem::size_of::<abi::ipc::SvcRspBody>())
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

/// Phase Q：把设备表发布进 "dev" namespace（"dev/<名>" → 本解析端口）。
/// ns_register_named 幂等（无变更不通知），周期调用无副作用。
fn publish_devices(nodes: &[DeviceNode; MAX_DEVICES], dev_ns: i32, req_fd: i32) {
    if dev_ns < 0 || req_fd < 0 {
        return;
    }
    for d in nodes.iter() {
        if d.active == 0 {
            continue;
        }
        let end = d.name.iter().position(|&b| b == 0).unwrap_or(d.name.len());
        let mut nm = [0u8; 68];
        nm[..4].copy_from_slice(b"dev/");
        nm[4..4 + end].copy_from_slice(&d.name[..end]);
        unsafe { libsystem::api::ns_register_named(dev_ns as i64, nm.as_ptr(), req_fd as i64) };
    }
}

/// 处理一条 /dev 转发请求（port 版；每次刷新设备表，热插拔即时可见）。
/// 收一条请求记录（无消息 10ms 返回，保持事件循环粒度），处理后经
/// caps[0]（内核回复端口能力）发回响应记录。
fn io_serve_port(req_fd: i32, nodes: &mut [DeviceNode; MAX_DEVICES]) {
    let mut buf = [0u8; abi::ipc::SVC_REQ_FRAME];
    let mut rcaps = [0u32; 4];
    let n = unsafe {
        libsystem::api::port_recv_timeout(
            req_fd as i64, buf.as_mut_ptr(), buf.len(), rcaps.as_mut_ptr(), 4, 2000,
        )
    };
    if n < abi::ipc::SVC_NATIVE_FRAME as i64 {
        return; // 无消息或短帧
    }
    // 帧长度按动词族判定：DIAL（原生帧 120B）与兼容族（192B）。
    let what_pre = unsafe { *(buf.as_ptr().add(8) as *const u32) };
    if what_pre != abi::ipc::SVC_OP_DIAL
        && n < (abi::ipc::REC_HDR_SIZE + core::mem::size_of::<abi::ipc::SvcReqBody>()) as i64
    {
        return; // 兼容族短帧
    }
    let (what, corr, path, off) = unsafe {
        let rh = &*(buf.as_ptr() as *const abi::ipc::RecordHeader);
        let body = &*(buf.as_ptr().add(abi::ipc::REC_HDR_SIZE) as *const abi::ipc::SvcReqBody);
        let end = body.path.iter().position(|&b| b == 0).unwrap_or(abi::ipc::PATH_LEN);
        (rh.what, rh.correlation, &body.path[..end], body.offset)
    };
    let op = what as u8;
    let _ = enumerate(nodes);
    // DIAL 响应可携带能力（驱动端口的 fd）；其余臂为空。
    let mut dial_cap: u32 = 0;

    let name = match path.strip_prefix(b"/dev/") {
        Some(n) if !n.is_empty() => Some(n),
        _ => None,
    };
    let rsp = match op {
        x if x == abi::ipc::SVC_OP_DIAL as u8 => { // 原生 DIAL：SvcNativeReq.name=设备名（无路径形状）
            if n < abi::ipc::SVC_NATIVE_FRAME as i64 {
                io_rsp_frame(corr, what, 6, 0, false, b"") // EINVAL：短帧
            } else {
                let dev_name: &[u8] = unsafe {
                    let body = &*(buf.as_ptr().add(abi::ipc::REC_HDR_SIZE) as *const abi::ipc::SvcNativeReq);
                    let end = body.name.iter().position(|&b| b == 0).unwrap_or(abi::ipc::SVC_NATIVE_FRAME);
                    &body.name[..end]
                };
                let d = find_device(nodes, dev_name);
                if d.is_some() {
                    // 驱动/服务已发布 "devdrv/<名>" 端口 → 响应 caps 携带其能力；
                    // 未发布 → 信息应答（body=设备行，err=0）。
                    let mut full = [0u8; 72];
                    full[..7].copy_from_slice(b"devdrv/");
                    full[7..7 + dev_name.len()].copy_from_slice(dev_name);
                    let mut dcap: u32 = 0;
                    let r = unsafe { libsystem::api::ns_lookup(full.as_ptr(), &mut dcap) };
                    if r >= 0 && dcap != 0 {
                        dial_cap = dcap;
                    }
                    let mut line = [0u8; 80];
                    let ln = device_line(d.unwrap(), &mut line);
                    io_rsp_frame(corr, what, 0, ln as u64, false, &line[..ln])
                } else {
                    io_rsp_frame(corr, what, 1, 0, false, b"") // ENOENT
                }
            }
        }
            1 => { // exists
                let ok = if name.is_none() {
                    path == b"/dev"
                } else {
                    name.unwrap() == b"null" || find_device(nodes, name.unwrap()).is_some()
                };
                io_rsp_frame(corr, what, if ok { 0 } else { 1 }, 0, false, b"")
            }
            2 | 3 => { // stat / read
                if path == b"/dev" {
                    if op == 3 {
                        io_rsp_frame(corr, what, 5, 0, true, b"") // read dir -> EISDIR
                    } else {
                        io_rsp_frame(corr, what, 0, 0, true, b"")
                    }
                } else if let Some(nm) = name {
                    if nm == b"null" {
                        io_rsp_frame(corr, what, 0, 0, false, b"")
                    } else if let Some(d) = find_device(nodes, nm) {
                        let mut line = [0u8; 80];
                        let ln = device_line(d, &mut line);
                        // 信息节点一次性内容：offset >= len 即 EOF（内核 fd
                        // 偏移递增；不判 EOF 会让 std::fs::read/cat 永远读下去）。
                        if op == 3 && off >= ln as u64 {
                            io_rsp_frame(corr, what, 0, 0, false, b"")
                        } else {
                            io_rsp_frame(corr, what, 0, ln as u64, false, &line[..ln])
                        }
                    } else {
                        io_rsp_frame(corr, what, 1, 0, false, b"")
                    }
                } else {
                    io_rsp_frame(corr, what, 4, 0, false, b"")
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
                    io_rsp_frame(corr, what, 0, n2 as u64, true, &list[..n2])
                } else {
                    io_rsp_frame(corr, what, 4, 0, false, b"")
                }
            }
            6 => { // open: exists + is_dir merged
                if path == b"/dev" {
                    io_rsp_frame(corr, what, 0, 0, true, b"")
                } else if let Some(nm) = name {
                    if nm == b"null" || find_device(nodes, nm).is_some() {
                        io_rsp_frame(corr, what, 0, 0, false, b"")
                    } else {
                        io_rsp_frame(corr, what, 1, 0, false, b"")
                    }
                } else {
                    io_rsp_frame(corr, what, 4, 0, false, b"")
                }
            }
            5 => { // is_dir
                io_rsp_frame(corr, what, 0, 0, path == b"/dev", b"")
            }            7 => { // write:仅 null 伪设备(丢弃);其余 /dev 信息节点不可写
                let ok = if path == b"/dev" {
                    false
                } else {
                    name == Some(b"null".as_slice())
                };
                io_rsp_frame(corr, what, if ok { 0 } else { 4 }, 0, false, b"")
            }
            _ => io_rsp_frame(corr, what, 4, 0, false, b""), // EINVAL
        };
        // 响应发送：caps[0] = 内核回复端口能力（用完即关）；
        // DIAL 响应额外携带驱动端口能力（发送即复制，devmgr 保留己方 fd）。
        if rcaps[0] != 0 {
            let (frame, len) = rsp;
            unsafe {
                if dial_cap != 0 {
                    libsystem::api::port_send(rcaps[0] as i64, frame.as_ptr(), len, &dial_cap, 1);
                    libsystem::api::cap_close(dial_cap as i64);
                } else {
                    libsystem::api::port_send(rcaps[0] as i64, frame.as_ptr(), len, core::ptr::null(), 0);
                }
                libsystem::api::cap_close(rcaps[0] as i64);
            }
        }
}

// ===== 原生查询 CLI（Phase Q：multicall 子命令，直达 svc:dev 记录协议） =====
fn cli_out(s: &[u8]) {
    unsafe { libc::write(1, s.as_ptr() as *const libc::c_void, s.len()) };
}
fn cli_num(v: u64) {
    let mut tmp = [0u8; 20];
    let mut i = 20;
    let mut v = v;
    if v == 0 { i = 19; tmp[19] = b'0'; }
    while v > 0 { i -= 1; tmp[i] = b'0' + (v % 10) as u8; v /= 10; }
    cli_out(&tmp[i..]);
}
fn cli_nul(s: &[u8]) {
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    cli_out(&s[..end]);
}

fn cli_devices() {
    const REC: usize = 44; // name[24] + class/state/kernel/active/slot
    const MAX: usize = 16;
    let mut hdr = [0u8; 4];
    let n = unsafe { libsystem::api::devlist(hdr.as_mut_ptr(), 0) };
    if n < 0 {
        cli_out(b"[devmgr] devlist failed\n");
        return;
    }
    let count = u32::from_le_bytes(hdr) as usize;
    if count == 0 {
        cli_out(b"no devices\n");
        return;
    }
    let mut buf = [0u8; 4 + MAX * REC];
    let got = unsafe { libsystem::api::devlist(buf.as_mut_ptr(), MAX) };
    if got < 0 {
        cli_out(b"[devmgr] devlist read failed\n");
        return;
    }
    cli_out(b"device          class     state     kind\n");
    for i in 0..count.min(MAX) {
        let rec = &buf[4 + i * REC..4 + i * REC + REC];
        let name = &rec[..24];
        let class = u32::from_le_bytes(rec[24..28].try_into().unwrap());
        let state = u32::from_le_bytes(rec[28..32].try_into().unwrap());
        let kernel = u32::from_le_bytes(rec[32..36].try_into().unwrap());
        cli_nul(name);
        for _ in name.iter().position(|&b| b == 0).unwrap_or(24)..16 {
            cli_out(b" ");
        }
        cli_out(match class {
            0 => b"console ",
            1 => b"keyboard",
            2 => b"block   ",
            3 => b"display ",
            4 => b"timer   ",
            5 => b"network ",
            6 => b"audio   ",
            _ => b"unknown ",
        });
        cli_out(b" ");
        cli_out(match state {
            0 => b"present",
            1 => b"bound  ",
            2 => b"ready  ",
            3 => b"faulted",
            _ => b"unknown",
        });
        cli_out(b" ");
        cli_out(if kernel != 0 { b"kernel" } else { b"user  " });
        cli_out(b"\n");
    }
}

fn cli_kmods() {
    let need = unsafe { libsystem::api::kmod_status(core::ptr::null_mut(), 0) };
    if need < 0 {
        cli_out(b"[devmgr] kmod_status failed\n");
        return;
    }
    let mut buf = [0u8; 4096];
    let n = unsafe { libsystem::api::kmod_status(buf.as_mut_ptr(), buf.len()) };
    if n < 0 {
        cli_out(b"[devmgr] kmod_status read failed\n");
        return;
    }
    let len = (n as usize).min(buf.len());
    cli_out(&buf[..len]);
}

fn cli_main(cmd: &str, arg: Option<&str>) {
    match cmd {
        "devices" | "list" => {
            cli_devices();
        }
        "kmods" => {
            cli_kmods();
        }
        "kmod-unload" => {
            let Some(name) = arg else {
                cli_out(b"usage: devmgr kmod-unload <name>\n");
                return;
            };
            let mut raw = [0u8; 32];
            let n = name.len().min(31);
            raw[..n].copy_from_slice(&name.as_bytes()[..n]);
            let r = unsafe { libsystem::api::kmod_unload(raw.as_ptr() as *const libc::c_char) };
            if r < 0 {
                cli_out(b"kmod-unload failed err=");
                cli_num((-r) as u64);
                cli_out(b"\n");
            } else {
                cli_out(b"kmod-unload ok\n");
            }
        }
        "bind" | "unbind" | "reset" => {
            let Some(name) = arg else {
                cli_out(b"usage: devmgr <bind|unbind|reset> <device>\n");
                return;
            };
            let devices = load_devices_tui();
            let Some(dev) = devices.iter().find(|dev| dev.name == name) else {
                cli_out(b"unknown device\n");
                return;
            };
            let op = match cmd {
                "bind" => 0,
                "unbind" => 1,
                _ => 2,
            };
            let mut msg = String::new();
            apply_device_op(dev, op, &mut msg);
            cli_out(msg.as_bytes());
            cli_out(b"\n");
        }
        "kmod-load" => {
            let Some(name) = arg else {
                cli_out(b"usage: devmgr kmod-load <name>\n");
                return;
            };
            let mut raw = [0u8; 32];
            let n = name.len().min(31);
            raw[..n].copy_from_slice(&name.as_bytes()[..n]);
            let r = unsafe { libsystem::api::kmod_load(raw.as_ptr() as *const libc::c_char) };
            if r < 0 {
                cli_out(b"kmod-load failed err=");
                cli_num((-r) as u64);
                cli_out(b"\n");
            } else {
                cli_out(b"kmod-load ok\n");
            }
        }
        "ls" => {
            // 原生 roster：NS_LIST_EX 过滤 dev/ 前缀条目
            let mut entries = [[0u8; 128]; 32];
            let flat = unsafe { core::mem::transmute::<&mut [[u8; 128]; 32], &mut [u8; 32 * 128]>(&mut entries) };
            let n = unsafe { libsystem::api::ns_list_ex(flat.as_mut_ptr(), 32 * 128) };
            for e in entries.iter_mut().take((n as usize).min(32)) {
                let nm = &e[abi::ipc::NS_LEX_NAME..abi::ipc::NS_LEX_NAME + 64];
                let end = nm.iter().position(|&b| b == 0).unwrap_or(nm.len());
                if nm[..end].starts_with(b"dev/") {
                    cli_out(&nm[4..end]); cli_out(b"\n");
                }
            }
        }
        "dial" => {
            let Some(name) = arg else { cli_out(b"usage: devmgr dial <device>\n"); return; };
            // 解析端口：ns_lookup("svc:dev")
            let mut cap: u32 = 0;
            let r = unsafe { libsystem::api::ns_lookup(abi::ipc::SVC_NS_DEV.as_ptr(), &mut cap) };
            if r < 0 { cli_out(b"resolver unreachable\n"); return; }
            // 原生帧：RecordHeader + SvcNativeReq（无路径形状）
            let mut frame = [0u8; abi::ipc::SVC_NATIVE_FRAME];
            let hdr = abi::ipc::RecordHeader {
                magic: abi::ipc::REC_MAGIC,
                flags: abi::ipc::REC_FLAG_REPLY,
                what: abi::ipc::SVC_OP_DIAL,
                _pad: 0,
                correlation: 0,
                reply_to: 0,
                reserved: 0,
            };
            unsafe {
                core::ptr::copy_nonoverlapping(
                    &hdr as *const abi::ipc::RecordHeader as *const u8,
                    frame.as_mut_ptr(), abi::ipc::REC_HDR_SIZE);
                let body = &mut *(frame.as_mut_ptr().add(abi::ipc::REC_HDR_SIZE) as *mut abi::ipc::SvcNativeReq);
                let n = name.len().min(63);
                body.name[..n].copy_from_slice(&name.as_bytes()[..n]);
            }
            // RPC 往返（内联）：回复端口 + 携带能力发送 + 超时收响应。
            let reply_fd = unsafe { libsystem::api::port_create(0) };
            if reply_fd < 0 { cli_out(b"reply port failed\n"); return; }
            let hdr = {
                let mut h = abi::ipc::RecordHeader {
                    magic: abi::ipc::REC_MAGIC,
                    flags: abi::ipc::REC_FLAG_REPLY,
                    what: abi::ipc::SVC_OP_DIAL,
                    _pad: 0,
                    correlation: 1,
                    reply_to: 0,
                    reserved: 0,
                };
                // 头 + 原生请求体合一帧
                let mut f = [0u8; abi::ipc::SVC_NATIVE_FRAME];
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        &h as *const abi::ipc::RecordHeader as *const u8,
                        f.as_mut_ptr(), abi::ipc::REC_HDR_SIZE);
                    core::ptr::copy_nonoverlapping(
                        frame[abi::ipc::REC_HDR_SIZE..].as_ptr(),
                        f.as_mut_ptr().add(abi::ipc::REC_HDR_SIZE),
                        abi::ipc::SVC_NATIVE_FRAME - abi::ipc::REC_HDR_SIZE);
                }
                let _ = &mut h;
                f
            };
            let reply_fd32 = reply_fd as u32;
            let sr = unsafe { libsystem::api::port_send(cap as i64, hdr.as_ptr(), hdr.len(), &reply_fd32, 1) };
            if sr < 0 {
                cli_out(b"dial send failed\n");
                unsafe { libsystem::api::cap_close(reply_fd) };
                unsafe { libsystem::api::cap_close(cap as i64) };
                return;
            }
            let mut reply = [0u8; 4096];
            let mut rcaps = [0u32; 4];
            let rr = unsafe { libsystem::api::port_recv_timeout(reply_fd, reply.as_mut_ptr(), 4096, rcaps.as_mut_ptr(), 4, 2000) };
            if rr < 0 {
                cli_out(b"dial timeout/err r="); cli_num((-rr) as u64); cli_out(b"\n");
                unsafe { libsystem::api::cap_close(reply_fd) };
                unsafe { libsystem::api::cap_close(cap as i64) };
                return;
            }
            cli_out(b"dial ok caps0="); cli_num(rcaps[0] as u64);
            cli_out(b"\n");
            // 响应体：设备信息行（err=0 时）
            if (rr as usize) > abi::ipc::REC_HDR_SIZE + 16 {
                let body = unsafe { &*(reply.as_ptr().add(abi::ipc::REC_HDR_SIZE) as *const abi::ipc::SvcRspBody) };
                if body.err == 0 && body.dlen > 0 {
                    let dn = (body.dlen as usize).min(80);
                    cli_out(&body.data[..dn]);
                }
            }
            // 归还能力（smoke 测试不持久持有）
            if rcaps[0] != 0 {
                unsafe { libsystem::api::cap_close(rcaps[0] as i64) };
            }
            unsafe { libsystem::api::cap_close(reply_fd) };
            unsafe { libsystem::api::cap_close(cap as i64) };
        }
        _ => cli_out(b"usage: devmgr <devices|kmods|kmod-load <name>|kmod-unload <name>|bind|unbind|reset <device>|ls|dial <device>>\n"),
    }
}

// devmgr 前台管理 TUI（read-only Phase 3）：设备/驱动/kmod/命名空间。

#[derive(Clone)]
struct DevView {
    name: String,
    class: u32,
    state: u32,
    kernel: bool,
    active: bool,
    slot: u32,
}

#[derive(Clone)]
struct KmodView {
    name: String,
    slot: u32,
    state: String,
    version: String,
    path: String,
    error: String,
}

#[derive(Clone)]
struct NsView {
    name: String,
    kind: u32,
    port: u32,
}

#[derive(Clone)]
enum DevPage {
    Devices,
    Kmods,
    Namespace,
    Device(String),
    Kmod(String),
    Help,
}

fn dstr(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn ondemand_for_class(class: u32) -> Option<String> {
    let mut od = [EMPTY_OD; MAX_OND];
    let n = load_ondemand(&mut od);
    od[..n]
        .iter()
        .find(|entry| entry.class == class)
        .map(|entry| dstr(&entry.name))
}

const BIND_PATH: &str = "/State/devmgr/bindings";

fn binding_for(device: &str) -> Option<String> {
    let text = std::fs::read_to_string(BIND_PATH).ok()?;
    for line in text.lines() {
        if let Some((dev, svc)) = line.trim().split_once('=') {
            if dev == device && !svc.is_empty() {
                return Some(svc.to_string());
            }
        }
    }
    None
}

fn set_binding(device: &str, service: &str) -> Result<(), String> {
    let _ = std::fs::create_dir_all("/State/devmgr");
    let mut lines: Vec<String> = std::fs::read_to_string(BIND_PATH)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim_start().starts_with(&format!("{device}=")))
        .map(str::to_string)
        .collect();
    lines.push(format!("{device}={service}"));
    std::fs::write(BIND_PATH, lines.join("\n") + "\n").map_err(|e| e.to_string())
}

fn clear_binding(device: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(BIND_PATH).unwrap_or_default();
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim_start().starts_with(&format!("{device}=")))
        .collect();
    std::fs::write(BIND_PATH, lines.join("\n") + if lines.is_empty() { "" } else { "\n" })
        .map_err(|e| e.to_string())
}

fn binding_in_use(service: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(BIND_PATH) else {
        return false;
    };
    text.lines().any(|line| {
        line.split_once('=')
            .map(|(_, svc)| svc == service)
            .unwrap_or(false)
    })
}

fn dev_service_ctl(action: &str, name: &str) -> Result<(), String> {
    let mut cap = 0u32;
    let rc = unsafe { libsystem::api::ns_lookup(abi::ipc::SVC_NS_CTL.as_ptr(), &mut cap) };
    if rc < 0 {
        return Err("sysmgr 控制端口不可用".to_string());
    }
    let payload = format!("{action} {name}");
    let rc = unsafe {
        libsystem::api::port_send(
            cap as i64,
            payload.as_ptr(),
            payload.len(),
            core::ptr::null(),
            0,
        )
    };
    if rc < 0 { Err(format!("控制请求失败 ({rc})")) } else { Ok(()) }
}

fn apply_device_op(dev: &DevView, op: usize, message: &mut String) {
    if unsafe { libc::geteuid() } != 0 {
        *message = "只读：该操作需要 root".to_string();
        return;
    }
    if dev.kernel {
        let mut raw = [0u8; 32];
        let n = dev.name.len().min(31);
        raw[..n].copy_from_slice(&dev.name.as_bytes()[..n]);
        let rc = unsafe {
            match op {
                0 => libsystem::api::kmod_bind(raw.as_ptr() as *const libc::c_char),
                1 => libsystem::api::kmod_unbind(raw.as_ptr() as *const libc::c_char),
                _ => libsystem::api::kmod_reset(raw.as_ptr() as *const libc::c_char),
            }
        };
        if rc < 0 {
            *message = format!(
                "{} {} failed err={}",
                ["bind", "unbind", "reset"][op],
                dev.name,
                -rc
            );
        } else {
            *message = format!("{} {} ok", ["bind", "unbind", "reset"][op], dev.name);
        }
        return;
    }
    let bound = binding_for(&dev.name);
    let service = bound
        .clone()
        .or_else(|| ondemand_for_class(dev.class));
    let Some(service) = service else {
        *message = format!("没有 bindclass={} 的驱动服务", dev_class_name(dev.class));
        return;
    };
    let result = match op {
        0 => {
            if bound.is_some() {
                Ok(())
            } else {
                dev_service_ctl("start", &service)
            }
        }
        1 => {
            let stop = !binding_in_use(&service) || bound.as_deref() == Some(service.as_str());
            let result = if stop {
                dev_service_ctl("stop", &service)
            } else {
                Ok(())
            };
            if result.is_ok() {
                let _ = clear_binding(&dev.name);
            }
            result
        }
        2 => {
            if let Err(e) = dev_service_ctl("stop", &service) {
                Err(e)
            } else {
                std::thread::sleep(std::time::Duration::from_millis(150));
                dev_service_ctl("start", &service)
            }
        }
        _ => Ok(()),
    };
    if result.is_ok() && op == 0 {
        // 热插拔授权：服务起来后，把该类 PCI 设备的所有权交给它（驱动再
        // claim）。与内置 personality 同一套策略接口，只是粒度是类。
        grant_class_for(dev.class, &service);
        if let Err(e) = set_binding(&dev.name, &service) {
            *message = e;
            return;
        }
    }
    match result {
        Ok(()) => *message = format!("{} {}", ["bind", "unbind", "reset"][op], service),
        Err(e) => *message = e,
    }
}

fn dev_class_name(class: u32) -> &'static str {
    match class {
        0 => "console",
        1 => "keyboard",
        2 => "block",
        3 => "display",
        4 => "timer",
        5 => "network",
        6 => "audio",
        7 => "terminal",
        8 => "mouse",
        _ => "unknown",
    }
}

fn dev_state_name(state: u32) -> &'static str {
    match state {
        0 => "present",
        1 => "bound",
        2 => "ready",
        3 => "faulted",
        _ => "unknown",
    }
}

fn load_devices_tui() -> Vec<DevView> {
    let mut hdr = [0u8; 4];
    let n = unsafe { libsystem::api::devlist(hdr.as_mut_ptr(), 0) };
    if n < 0 {
        return Vec::new();
    }
    let total = u32::from_le_bytes(hdr) as usize;
    let max = total.min(32).max(1);
    let mut buf = vec![0u8; 4 + max * 44];
    let got = unsafe { libsystem::api::devlist(buf.as_mut_ptr(), max) };
    if got < 0 {
        return Vec::new();
    }
    let count = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let count = count.min(max);
    let mut out = Vec::new();
    for i in 0..count {
        let rec = &buf[4 + i * 44..4 + (i + 1) * 44];
        out.push(DevView {
            name: dstr(&rec[..24]),
            class: u32::from_le_bytes(rec[24..28].try_into().unwrap()),
            state: u32::from_le_bytes(rec[28..32].try_into().unwrap()),
            kernel: u32::from_le_bytes(rec[32..36].try_into().unwrap()) != 0,
            active: u32::from_le_bytes(rec[36..40].try_into().unwrap()) != 0,
            slot: u32::from_le_bytes(rec[40..44].try_into().unwrap()),
        });
    }
    out
}

fn load_kmods_tui() -> Vec<KmodView> {
    let need = unsafe { libsystem::api::kmod_status(core::ptr::null_mut(), 0) };
    if need <= 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; need as usize];
    let n = unsafe { libsystem::api::kmod_status(buf.as_mut_ptr(), buf.len()) };
    if n < 0 {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf[..(n as usize).min(buf.len())]);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rec = KmodView {
            name: String::new(),
            slot: 0,
            state: String::new(),
            version: String::new(),
            path: String::new(),
            error: String::new(),
        };
        for field in line.split_whitespace() {
            let Some((key, value)) = field.split_once('=') else { continue };
            match key {
                "name" => rec.name = value.to_string(),
                "slot" => rec.slot = value.parse().unwrap_or(0),
                "state" => rec.state = value.to_string(),
                "version" => rec.version = value.to_string(),
                "path" => rec.path = value.to_string(),
                "error" => rec.error = value.to_string(),
                _ => {}
            }
        }
        if !rec.name.is_empty() {
            out.push(rec);
        }
    }
    out
}

fn load_namespace_tui() -> Vec<NsView> {
    let mut entries = [[0u8; 128]; 32];
    let flat = unsafe {
        core::mem::transmute::<&mut [[u8; 128]; 32], &mut [u8; 32 * 128]>(&mut entries)
    };
    let n = unsafe { libsystem::api::ns_list_ex(flat.as_mut_ptr(), 32 * 128) };
    let count = (n as usize).min(32);
    let mut out = Vec::new();
    for entry in entries.iter().take(count) {
        let name = dstr(&entry[abi::ipc::NS_LEX_NAME..abi::ipc::NS_LEX_NAME + 64]);
        if !name.starts_with("dev/") {
            continue;
        }
        out.push(NsView {
            name,
            kind: u32::from_le_bytes(entry[64..68].try_into().unwrap()),
            port: u32::from_le_bytes(entry[68..72].try_into().unwrap()),
        });
    }
    out
}

fn dt_top(left: &str, right: &str, cols: usize) -> String {
    let used = libtui::width(left) + libtui::width(right);
    format!("  {}{}{}", left, " ".repeat(cols.saturating_sub(used + 2).max(1)), right)
}

fn dt_rule(cols: usize) -> String {
    format!("  {}", "─".repeat(cols.saturating_sub(4)))
}

fn dt_page_table(
    devices: &[DevView],
    filter: &str,
    cols: usize,
) -> (Vec<String>, Vec<usize>, Vec<usize>) {
    let needle = filter.to_lowercase();
    let mut table = libtui::Table::new(vec![
        libtui::Column::fixed("名称", 16),
        libtui::Column::fixed("class", 10),
        libtui::Column::fixed("state", 9),
        libtui::Column::right("slot", 6),
        libtui::Column::fixed("kind", 8),
        libtui::Column::flex("说明", 1),
        libtui::Column::right("active", 8),
    ])
    .empty("（没有匹配的设备）");
    for dev in devices {
        if !needle.is_empty()
            && !dev.name.to_lowercase().contains(&needle)
            && !dev_class_name(dev.class).contains(&needle)
        {
            continue;
        }
        table = table.row(libtui::Row::new(vec![
            dev.name.clone(),
            dev_class_name(dev.class).into(),
            dev_state_name(dev.state).into(),
            dev.slot.to_string(),
            (if dev.kernel { "kernel" } else { "user" }).into(),
            (if dev.kernel { "内核驱动" } else { "用户态驱动" }).into(),
            (if dev.active { "yes" } else { "no" }).into(),
        ]));
    }
    let r = table.render(cols);
    (r.lines, r.selectable, r.italic)
}

fn dt_kmod_table(
    kmods: &[KmodView],
    filter: &str,
    cols: usize,
) -> (Vec<String>, Vec<usize>, Vec<usize>) {
    let needle = filter.to_lowercase();
    let mut table = libtui::Table::new(vec![
        libtui::Column::fixed("名称", 14),
        libtui::Column::right("slot", 6),
        libtui::Column::fixed("version", 10),
        libtui::Column::flex("path", 1),
        libtui::Column::right("state", 10),
    ])
    .empty("（没有 kmod 状态）");
    for kmod in kmods {
        if !needle.is_empty() && !kmod.name.to_lowercase().contains(&needle) {
            continue;
        }
        table = table.row(libtui::Row::new(vec![
            kmod.name.clone(),
            kmod.slot.to_string(),
            kmod.version.clone(),
            kmod.path.clone(),
            kmod.state.clone(),
        ]));
    }
    let r = table.render(cols);
    (r.lines, r.selectable, r.italic)
}

fn dt_ns_table(ns: &[NsView], cols: usize) -> (Vec<String>, Vec<usize>, Vec<usize>) {
    let mut table = libtui::Table::new(vec![
        libtui::Column::flex("name", 2),
        libtui::Column::fixed("kind", 8),
        libtui::Column::right("port", 8),
    ])
    .empty("（没有 dev/ 命名空间条目）");
    for entry in ns {
        table = table.row(libtui::Row::new(vec![
            entry.name.clone(),
            entry.kind.to_string(),
            entry.port.to_string(),
        ]));
    }
    let r = table.render(cols);
    (r.lines, r.selectable, r.italic)
}

fn dt_device_detail(dev: &DevView, cols: usize) -> (Vec<String>, Vec<usize>, Vec<usize>) {
    let mut lines = vec![
        dt_top(&format!("设备管理器 › 设备 › {}", dev.name), "只读", cols),
        dt_rule(cols),
        String::new(),
    ];
    let mut table = libtui::Table::new(vec![
        libtui::Column::fixed("项目", 12),
        libtui::Column::flex("值", 3),
        libtui::Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    table = table
        .row(libtui::Row::plain(vec!["名称".into(), dev.name.clone(), String::new()]))
        .row(libtui::Row::plain(vec!["class".into(), dev_class_name(dev.class).into(), "设备类别".into()]))
        .row(libtui::Row::plain(vec!["state".into(), dev_state_name(dev.state).into(), "驱动/绑定状态".into()]))
        .row(libtui::Row::plain(vec![
            "kind".into(),
            (if dev.kernel { "kernel" } else { "user" }).into(),
            "驱动类型".into(),
        ]))
        .row(libtui::Row::plain(vec!["slot".into(), dev.slot.to_string(), "设备表槽位".into()]))
        .row(libtui::Row::plain(vec![
            "active".into(),
            (if dev.active { "yes" } else { "no" }).into(),
            String::new(),
        ]));
    let r = table.render(cols);
    lines.extend(r.lines);
    lines.push(String::new());
    lines.push("  操作".to_string());
    let root = unsafe { libc::geteuid() } == 0;
    let allowed = root && !dev.kernel && ondemand_for_class(dev.class).is_some();
    let mut ops = libtui::Table::new(vec![
        libtui::Column::fixed("操作", 12),
        libtui::Column::fixed("值", 18),
        libtui::Column::flex("说明", 1),
    ])
    .header(false)
    .rule(false);
    for (label, note) in [
        ("绑定驱动", "启动 bindclass 对应的用户态驱动服务"),
        ("解绑驱动", "停止该用户态驱动服务"),
        ("重置设备", "stop + start 驱动服务"),
    ] {
        ops = ops.row(libtui::Row::new(vec![
            label.to_string(),
            if allowed { "[执行]".into() } else { "[—]".into() },
            if dev.kernel {
                "内核驱动不支持".to_string()
            } else if !root {
                "需要 root".to_string()
            } else if !allowed {
                "没有 bindclass 驱动".to_string()
            } else {
                note.to_string()
            },
        ]));
    }
    let offset = lines.len();
    let op_render = ops.render(cols);
    lines.extend(op_render.lines);
    let selectable = op_render.selectable.iter().map(|i| i + offset).collect();
    (lines, selectable, op_render.italic)
}

fn dt_kmod_detail(kmod: &KmodView, cols: usize) -> (Vec<String>, Vec<usize>, Vec<usize>) {
    let mut lines = vec![
        dt_top(&format!("设备管理器 › 驱动 › {}", kmod.name), "只读", cols),
        dt_rule(cols),
        String::new(),
    ];
    let mut table = libtui::Table::new(vec![
        libtui::Column::fixed("项目", 12),
        libtui::Column::flex("值", 3),
        libtui::Column::flex("说明", 2),
    ])
    .header(false)
    .rule(false);
    table = table
        .row(libtui::Row::plain(vec!["名称".into(), kmod.name.clone(), String::new()]))
        .row(libtui::Row::plain(vec!["slot".into(), kmod.slot.to_string(), "kmod 槽位".into()]))
        .row(libtui::Row::plain(vec!["state".into(), kmod.state.clone(), "装载状态".into()]))
        .row(libtui::Row::plain(vec!["version".into(), kmod.version.clone(), String::new()]))
        .row(libtui::Row::plain(vec!["path".into(), kmod.path.clone(), String::new()]))
        .row(libtui::Row::plain(vec![
            "error".into(),
            if kmod.error.is_empty() { "-".into() } else { kmod.error.clone() },
            String::new(),
        ]));
    let r = table.render(cols);
    lines.extend(r.lines);
    lines.push(String::new());
    lines.push("  操作".to_string());
    let root = unsafe { libc::geteuid() == 0 };
    let mut ops = libtui::Table::new(vec![
        libtui::Column::fixed("操作", 12),
        libtui::Column::fixed("值", 18),
        libtui::Column::flex("说明", 1),
    ])
    .header(false)
    .rule(false);
    ops = ops
        .row(libtui::Row::new(vec!["装载".into(), if root { "[执行]" } else { "[—]" }.into(), "kmod-load".into()]))
        .row(libtui::Row::new(vec!["卸载".into(), if root { "[执行]" } else { "[—]" }.into(), "kmod-unload".into()]));
    let offset = lines.len();
    let op_render = ops.render(cols);
    lines.extend(op_render.lines);
    let selectable = op_render.selectable.iter().map(|i| i + offset).collect();
    (lines, selectable, op_render.italic)
}

fn apply_kmod_op(name: &str, op: usize, message: &mut String) {
    if unsafe { libc::geteuid() } != 0 {
        *message = "只读：该操作需要 root".to_string();
        return;
    }
    let mut raw = [0u8; 32];
    let n = name.len().min(31);
    raw[..n].copy_from_slice(&name.as_bytes()[..n]);
    let rc = unsafe {
        if op == 0 {
            libsystem::api::kmod_load(raw.as_ptr() as *const libc::c_char)
        } else {
            libsystem::api::kmod_unload(raw.as_ptr() as *const libc::c_char)
        }
    };
    if rc < 0 {
        *message = format!("{} failed err={}", if op == 0 { "kmod-load" } else { "kmod-unload" }, -rc);
    } else {
        *message = format!("{} ok", if op == 0 { "kmod-load" } else { "kmod-unload" });
    }
}

fn dt_help(cols: usize) -> (Vec<String>, Vec<usize>, Vec<usize>) {
    let lines = vec![
        dt_top("设备管理器 › 帮助", "只读", cols),
        dt_rule(cols),
        String::new(),
        "  Tab        切换 设备 / 驱动 / /dev 命名空间".into(),
        "  ↑/↓        移动".into(),
        "  Enter      进入详情".into(),
        "  /          查找设备".into(),
        "  Esc        返回上一级；主页面不退出".into(),
        "  Ctrl-C     退出程序".to_string(),
        String::new(),
        "  Phase 3 为只读；bind/unbind/reset 在 Phase 4 接入后端。".into(),
    ];
    (lines, Vec::new(), Vec::new())
}

fn dev_tui(mut tui: Tui) -> i32 {
    let mut page = DevPage::Devices;
    let mut selected = 0usize;
    let mut filter = String::new();
    let mut focus = false;
    let mut message: Option<String> = None;
    loop {
        let devices = load_devices_tui();
        let kmods = load_kmods_tui();
        let ns = load_namespace_tui();
        let (lines, selectable, italic, menu, status_default) = match &page {
            DevPage::Devices => {
                let mut lines = vec![
                    dt_top("设备管理器 · 设备", "root / 只读", tui.cols()),
                    dt_rule(tui.cols()),
                    if filter.is_empty() { String::new() } else { format!("  查找: {filter}") },
                ];
                let (body, sel, it) = dt_page_table(&devices, &filter, tui.cols());
                let offset = lines.len();
                lines.extend(body);
                let sel = sel.iter().map(|i| i + offset).collect();
                let it = it.iter().map(|i| i + offset).collect();
                (lines, sel, it, "  ↑/↓ 移动  Enter 详情  Tab 切换  / 查找  ? 帮助  Ctrl-C 退出".to_string(), String::new())
            }
            DevPage::Kmods => {
                let mut lines = vec![
                    dt_top("设备管理器 › 驱动 / kmod", "root / 只读", tui.cols()),
                    dt_rule(tui.cols()),
                    if filter.is_empty() { String::new() } else { format!("  查找: {filter}") },
                ];
                let (body, sel, it) = dt_kmod_table(&kmods, &filter, tui.cols());
                let offset = lines.len();
                lines.extend(body);
                let sel = sel.iter().map(|i| i + offset).collect();
                let it = it.iter().map(|i| i + offset).collect();
                (lines, sel, it, "  ↑/↓ 移动  Enter 详情  Tab 切换  / 查找  ? 帮助  Ctrl-C 退出".to_string(), String::new())
            }
            DevPage::Namespace => {
                let mut lines = vec![
                    dt_top("设备管理器 › /dev 命名空间", "只读", tui.cols()),
                    dt_rule(tui.cols()),
                    String::new(),
                ];
                let (body, _, _) = dt_ns_table(&ns, tui.cols());
                lines.extend(body);
                (lines, Vec::new(), Vec::new(), "  ↑/↓ 滚动  Tab 切换  Esc 返回  Ctrl-C 退出".to_string(), String::new())
            }
            DevPage::Device(name) => match devices.iter().find(|d| &d.name == name) {
                Some(dev) => {
                    let (lines, sel, it) = dt_device_detail(dev, tui.cols());
                    (
                        lines,
                        sel,
                        it,
                        "  ↑/↓ 选择  Space/Enter 进入  Enter 执行  Esc 返回  Ctrl-C 退出".to_string(),
                        String::new(),
                    )
                }
                None => {
                    page = DevPage::Devices;
                    continue;
                }
            },
            DevPage::Kmod(name) => match kmods.iter().find(|k| &k.name == name) {
                Some(kmod) => {
                    let (lines, sel, it) = dt_kmod_detail(kmod, tui.cols());
                    (
                        lines,
                        sel,
                        it,
                        "  ↑/↓ 选择  Space/Enter 进入  Enter 执行  Esc 返回  Ctrl-C 退出".to_string(),
                        String::new(),
                    )
                }
                None => {
                    page = DevPage::Kmods;
                    continue;
                }
            },
            DevPage::Help => {
                let (lines, _, _) = dt_help(tui.cols());
                (lines, Vec::new(), Vec::new(), "  Esc 返回  Ctrl-C 退出".to_string(), String::new())
            }
        };
        if selected >= selectable.len() {
            selected = selectable.len().saturating_sub(1);
        }
        let status = message.take().unwrap_or_else(|| {
            if !filter.is_empty() { format!("查找: {filter}") } else { status_default }
        });
        let highlight = selectable.get(selected).copied();
        let lines: Vec<String> = lines.iter().map(|line| libtui::i18n::tr_text(line)).collect();
        let menu = libtui::i18n::tr_text(&menu);
        let status = libtui::i18n::tr_text(&status);
        tui.frame(&lines, highlight, &italic, &menu, &status);
        let key = tui.read_key();
        match key {
            Key::CtrlC => {
                tui.leave();
                return 0;
            }
            Key::Char('q') => {}
            Key::Up | Key::Char('k') => {
                if selected > 0 { selected -= 1; }
                focus = false;
            }
            Key::Down | Key::Char('j') => {
                if selected + 1 < selectable.len() { selected += 1; }
                focus = false;
            }
            Key::Home => selected = 0,
            Key::End => selected = selectable.len().saturating_sub(1),
            Key::Esc => {
                if focus {
                    focus = false;
                } else if !matches!(page, DevPage::Devices | DevPage::Kmods) {
                    page = DevPage::Devices;
                    selected = 0;
                }
            }
            Key::Ctrl(b'i') => {
                page = match page {
                    DevPage::Devices => DevPage::Kmods,
                    DevPage::Kmods => DevPage::Namespace,
                    DevPage::Namespace => DevPage::Devices,
                    _ => DevPage::Devices,
                };
                selected = 0;
                filter.clear();
            }
            Key::Char('/') => {
                if let Some(text) = tui.prompt("查找", &filter) {
                    filter = text;
                    selected = 0;
                }
            }
            Key::Char('?') => {
                page = DevPage::Help;
                selected = 0;
            }
            Key::Enter | Key::Char(' ') => match &page {
                DevPage::Devices => {
                    if selected < selectable.len() {
                        let visible: Vec<&DevView> = devices.iter().filter(|d| {
                            filter.is_empty()
                                || d.name.to_lowercase().contains(&filter.to_lowercase())
                                || dev_class_name(d.class).contains(&filter.to_lowercase())
                        }).collect();
                        if let Some(dev) = visible.get(selected) {
                            page = DevPage::Device(dev.name.clone());
                            selected = 0;
                        }
                    }
                }
                DevPage::Kmods => {
                    if selected < selectable.len() {
                        let visible: Vec<&KmodView> = kmods.iter().filter(|k| {
                            filter.is_empty() || k.name.to_lowercase().contains(&filter.to_lowercase())
                        }).collect();
                        if let Some(kmod) = visible.get(selected) {
                            page = DevPage::Kmod(kmod.name.clone());
                            selected = 0;
                        }
                    }
                }
                DevPage::Kmod(name) => {
                    if !focus {
                        focus = true;
                    } else {
                        let mut msg = String::new();
                        apply_kmod_op(name, selected.min(1), &mut msg);
                        message = Some(msg);
                        focus = false;
                    }
                }
                DevPage::Device(name) => {
                    let Some(dev) = devices.iter().find(|d| &d.name == name) else {
                        page = DevPage::Devices;
                        continue;
                    };
                    if !focus {
                        focus = true;
                    } else {
                        let mut msg = String::new();
                        apply_device_op(dev, selected.min(2), &mut msg);
                        message = Some(msg);
                        focus = false;
                    }
                }
                _ => {}
            },
            Key::Mouse(event) if event.wheel != 0 => {
                if event.wheel < 0 {
                    if selected + 1 < selectable.len() { selected += 1; }
                } else if selected > 0 {
                    selected -= 1;
                }
            }
            Key::Mouse(event) if !event.release => {
                if let Some(position) = selectable.iter().position(|line| *line == event.y) {
                    if position == selected {
                        if let DevPage::Devices = page {
                            let visible: Vec<&DevView> = devices.iter().filter(|d| {
                                filter.is_empty()
                                    || d.name.to_lowercase().contains(&filter.to_lowercase())
                                    || dev_class_name(d.class).contains(&filter.to_lowercase())
                            }).collect();
                            if let Some(dev) = visible.get(position) {
                                page = DevPage::Device(dev.name.clone());
                                selected = 0;
                            }
                        } else if let DevPage::Kmods = page {
                            let visible: Vec<&KmodView> = kmods.iter().filter(|k| {
                                filter.is_empty() || k.name.to_lowercase().contains(&filter.to_lowercase())
                            }).collect();
                            if let Some(kmod) = visible.get(position) {
                                page = DevPage::Kmod(kmod.name.clone());
                                selected = 0;
                            }
                        }
                    } else {
                        selected = position;
                    }
                }
            }
            _ => {}
        }
    }
}

fn print_help() {
    if libtui::i18n::english() {
        println!(
            "FormaOS Devices Manager — device manager and /dev backend
\n\
Usage:
  devmgr                         open the device TUI
  devmgr devices                 device table
  devmgr kmods                   kernel module load status
  devmgr namespace               /dev namespace entries
  devmgr bind|unbind|reset <device>   control the bindclass driver service
  devmgr kmod-load|kmod-unload <name> kernel module runtime control
\n\
TUI keys:
  Up/Down        move
  Space/Enter    enter the selected operation item
  Enter          execute an action item
  Tab            switch Devices / Kmods / /dev namespace
  Esc            leave the item/page; does NOT exit on the main page
  /              search devices
  ?              help
  Ctrl-C         exit
  q              ignored
\n\
Semantics:
  - bind/unbind map the device class to a service.conf bindclass service.
  - kernel devices do not support runtime bind/unbind/reset.
  - kmod-load/unload require a free slot and an idle driver; busy devices
    return EBUSY.
  - /dev is served by this daemon.
\n\
Files:
  /Config/system/service.conf
  /System/drivers/kernel/kmods.manifest
  /sys/<name>"
        );
        return;
    }
    println!(
        "FormaOS devmgr — device manager (/dev backend)
\n\
Usage:
  devmgr                         open the device TUI (interactive)
  devmgr devices                 device table (CLI)
  devmgr kmods                   kernel module load status
  devmgr drivers                 device/driver rows (TUI/CLI view)
  devmgr namespace               /dev namespace entries
  devmgr status <device>         device detail
  devmgr bind <device>           start the bindclass driver service (root)
  devmgr unbind <device>         stop the bindclass driver service (root)
  devmgr reset <device>          stop + start the driver service (root)
  devmgr kmod-load <name>        load a non-boot kmod (root)
  devmgr kmod-unload <name>      unload an idle kmod (root)
\n\
TUI keys:
  Up/Down            move
  Space/Enter        enter the selected operation item
  Enter              execute an action item
  Tab                switch Devices / Kmods / /dev namespace
  Esc                leave the item/page; does NOT exit on the main page
  /                  search devices
  ?                  help
  Ctrl-C             exit
  q                  ignored
\n\
Semantics:
  - bind/unbind map the device class to a service.conf bindclass service.
    Kernel devices do not support runtime bind/unbind/reset.
  - kmod-load/unload require a free slot and an idle driver; active devices
    return EBUSY.
  - /dev is served by this daemon; drivers/user services consume it.
\n\
Files:
  /Config/system/service.conf
  /System/drivers/kernel/kmods.manifest
  /sys/<name>"
    );
}

/// 内置 dext 的设备匹配表：PCI vendor/device → 驱动进程名。
/// 这是 macOS `IOKit personality` 的最小形态；热插拔/bindclass 走
/// `apply_device_op` 的绑定表。
fn grant_builtin_drivers() {
    const MATCH: &[(u32, u32, &[u8])] = &[
        (0x1af4, 0x1000, b"netdrv\0"), // virtio-net（transitional）
        (0x1af4, 0x1041, b"netdrv\0"), // virtio-net（modern）
    ];
    for &(vendor, device, name) in MATCH {
        let mut raw = [0u8; core::mem::size_of::<abi::udrv::PciInfo>()];
        let r = unsafe {
            libsystem::api::udrv_pci_info(vendor, device, 0, raw.as_mut_ptr())
        };
        if r < 0 {
            continue;
        }
        let info = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const abi::udrv::PciInfo) };
        let rc = unsafe {
            libsystem::api::udrv_device_grant(
                info.bdf as u32,
                name.as_ptr() as *const libc::c_char,
            )
        };
        if rc < 0 {
            put_str("[devmgr] device grant failed err=");
            put_u64((-rc) as u64);
            put_str("\n");
        }
    }
    // HID 类消费面（usbdrv）：xHCI 主机控制器由 ring-0 kmod 拥有，usbdrv 只拿
    // "读 HID 报表 / 注入输入"的类能力。bus 0xFE 是能力命名空间，不是真实
    // PCI 设备，硬件原语（域/MMIO/DMA/IRQ）会拒绝它。
    let rc = unsafe {
        libsystem::api::udrv_device_grant(
            abi::udrv::AUTHORITY_HID as u32,
            b"usbdrv\0".as_ptr() as *const libc::c_char,
        )
    };
    if rc < 0 {
        put_str("[devmgr] HID authority grant failed err=");
        put_u64((-rc) as u64);
        put_str("\n");
    }
}

/// devmgr 设备类 → PCI 基类。只有能对应到 PCI 功能设备的类才授权；
/// USB 设备（xHCI 之下）不在此列——主机控制器由 kmod 拥有，类驱动经内核
/// family 拿报告，不拿 PCI 设备（与 macOS 的 kext/dext 分层一致）。
fn pci_base_class(class: u32) -> Option<u8> {
    match class {
        2 => Some(0x01), // block
        5 => Some(0x02), // network
        3 => Some(0x03), // display
        6 => Some(0x04), // audio
        _ => None,
    }
}

fn grant_class_for(class: u32, service: &str) {
    let Some(pci) = pci_base_class(class) else {
        return;
    };
    let mut name = [0u8; 32];
    let n = service.len().min(31);
    name[..n].copy_from_slice(&service.as_bytes()[..n]);
    name[n] = 0;
    let rc = unsafe {
        libsystem::api::udrv_device_grant_class(pci as u32, name.as_ptr() as *const libc::c_char)
    };
    if rc < 0 {
        put_str("[devmgr] class grant failed err=");
        put_u64((-rc) as u64);
        put_str("\n");
    }
}

fn main() {
    libtui::i18n::init_from_system();
    // multicall（Phase Q）：带子命令 = 原生 CLI，直达 svc:dev 记录协议。
    // 无参数 = 守护模式（boot 由 sysmgr 拉起）。
    let mut ai = std::env::args();
    let _ = ai.next();
    if let Some(cmd) = ai.next() {
        if cmd == "--help" || cmd == "-h" || cmd == "help" {
            print_help();
            return;
        }
        let rest: Vec<String> = ai.collect();
        let arg = if rest.is_empty() { None } else { Some(rest.join(" ")) };
        cli_main(&cmd, arg.as_deref());
        return;
    }
    if std::env::var("FORMA_SERVICE").ok().as_deref() != Some("devmgr") {
        // 与 sysmgr 一样是“守护进程 + 管理界面”一体：shell 直接运行进入 TUI。
        if let Some(tui) = Tui::enter() {
            let _ = dev_tui(tui);
            return;
        }
        cli_main("devices", None);
        cli_out(b"devmgr: daemon mode is managed by `service enable devmgr`\n");
        return;
    }
    // 内置 dext 匹配（IOKit personality 的最小形态）：virtio-net → netdrv。
    // 必须早于服务启动：netdrv 起来后会立刻 claim，拿不到授权就拒绝绑定。
    grant_builtin_drivers();
    let mut nodes = [DeviceNode { name: [0; DEV_NAME_LEN], class: 0, state: 0, kernel: 0, active: 0, slot: 0 }; MAX_DEVICES];
    let mut count = enumerate(&mut nodes);
    let _ = &nodes[..count];

    // /dev 请求端口（Phase D）：创建后经 namespace 发布，内核 VFS 转发
    // /dev 访问到该端口。ctl（按需启动通知）按需查 "svc:ctl"。
    let req_fd: i32 = {
        let fd = unsafe { libsystem::api::port_create(0) };
        if fd < 0 {
            put_str("[devmgr] request port create failed err=");
            put_u64((-fd) as u64);
            put_str("\n");
            -1
        } else {
            let ns = unsafe { libsystem::api::ns_create(abi::ipc::SVC_NS_DEV.as_ptr()) };
            if ns < 0 {
                put_str("[devmgr] ns create failed err=");
                put_u64((-ns) as u64);
                put_str("\n");
                -1
            } else {
                let r = unsafe { libsystem::api::ns_register(ns, fd) };
                if r < 0 {
                    put_str("[devmgr] ns register failed err=");
                    put_u64((-r) as u64);
                    put_str("\n");
                    -1
                } else {
                    fd as i32
                }
            }
        }
    };
    let mut ctl_cap: i64 = -1;

    // Phase Q：设备发布 namespace（"dev"）——每台设备一个 "dev/<名>" 条目
    // 指向本解析端口；原生客户端 ns_lookup("dev/<名>") → DIAL 记录。
    let dev_ns: i32 = {
        let ns = unsafe { libsystem::api::ns_create(b"dev\0".as_ptr()) };
        if ns < 0 { -1 } else { ns as i32 }
    };

    // 按需驱动表（service.conf 的 bindclass 条目）。
    let mut od = [EMPTY_OD; MAX_OND];
    let od_n = load_ondemand(&mut od);
    let _ = &od[..od_n];

    // 首次扫描：设备已出现即请求对应驱动。
    ondemand_scan(&mut nodes, &od, od_n, &mut ctl_cap);
    // Phase Q：首批设备发布进 "dev" namespace。
    publish_devices(&nodes, dev_ns, req_fd);

    // M3 事件循环：轮询事件队列 + 心跳监测 + 按需补拉 + /dev 转发。每 10ms 一轮
    // （响应转发请求的关键：内核 rpc 睡 1 tick(10ms) 后重发，devmgr 需在
    // 同等粒度内消费请求，否则 open/read 等复合操作收敛慢）。
    let mut pids = [0u32; MAX_DEVICES];
    let mut hb_stale = [0u32; MAX_DEVICES];
    let mut rounds: u64 = 0;
    loop {
        // 前 25 轮（250ms）静默启动期积压，之后热插拔事件向控制台提示。
        drain_events(&mut pids, &mut nodes, rounds >= 25);
        hb_scan(&mut nodes, &mut pids, &mut hb_stale);
        // USB 定位设备指针渲染:每轮取最新报表(渲染在内核、本调用仅为
        // 提供进程上下文——framebuffer 像素写 IRQ 禁入)。
        unsafe { libsystem::api::pointer_poll() };
        if req_fd >= 0 {
            io_serve_port(req_fd, &mut nodes);
        }
        rounds += 1;
        if rounds % 25 == 0 {
            // 周期刷新设备表（热插拔后节点数可能变化），并补拉缺失驱动。
            ondemand_scan(&mut nodes, &od, od_n, &mut ctl_cap);
            publish_devices(&nodes, dev_ns, req_fd);
            // USB MSC 热插拔对账（进程上下文:含 root 卷 FS 写,tick/IRQ
            // 禁入——SYS_VOL_SCAN 的调用纪律即本注释）。
            unsafe { libsystem::api::vol_scan() };
        }
        // 节拍由 io_serve_port 的 recv_timeout(10ms) 驱动（内核定时睡眠），
        // 不再叠加 nanosleep——双睡眠曾使响应粒度恶化到 ~20-30ms 且定时器
        // 堆进出翻倍。
    }
}

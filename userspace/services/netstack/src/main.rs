// netstack — 用户态网络栈服务(spec 网络模块 M3)。
//
// 数据面(SHM 环,与内核 virtio_net 驱动按名共享):
//   net0-rx  NIC→栈:以太网帧(driver IRQ 写,本服务读)
//   net0-tx  栈→NIC:以太网帧(本服务写,driver tick 排空)
//   net0-req app→栈:请求记录(u32 type | type0=egress [16B dst][16B src][payload]
//                              | type1=bind announce [16B local])
//   net0-res 栈→app:demux 记录 [16B dst(local)][16B src(remote)][payload]
//   环布局（V1）：唯一实现在 libioq::ring（64B 头 head/tail/cap/slot_size）。
//   槽区每槽 [u32 len][payload]；SPSC，序号单调，槽 = seq % cap。
//
// 协议:smoltcp(以太网 medium)。UDP 对外:bind announce → 建 smoltcp
// UDP socket;egress → 按 src 端口找 socket 发送;收包 → net0-res 交内核
// demux(内核按 UDP 绑定表路由到 socket 的记录端口)。
// TCP(M3b 后续):smoltcp TCP socket + 同款记录面。

use libsystem::api::{
    devmgr_attach, devmgr_lookup, driver_heartbeat, driver_register,
    driver_set_state, udrv_dbg_print,
};
use libsystem::util::{now_ms, sleep_ms};
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Loopback, Medium, RxToken, TxToken};
// note: HardwareAddress / wire types re-exported from smoltcp::wire
use smoltcp::socket::tcp;
use smoltcp::socket::udp;
use smoltcp::time::Instant as SmolInstant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr, IpAddress, Ipv4Address};

const GUEST_IP: [u8; 4] = [10, 0, 2, 15];
const GW_IP: [u8; 4] = [10, 0, 2, 2];
const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

// ---- SHM 环（V1：布局/读写唯一实现在 libioq::ring） ----

// V1：环布局/读写唯一实现在 libioq::ring。
struct Ring {
    inner: libioq::ring::Ring,
    id: i64,
}

impl Ring {
    fn attach(name: &[u8]) -> Option<Ring> {
        let id = unsafe { devmgr_lookup(name.as_ptr() as *const libc::c_char) };
        if id <= 0 {
            return None;
        }
        let base = unsafe { devmgr_attach(id as u64) };
        if base <= 0 {
            return None;
        }
        let inner = unsafe { libioq::ring::Ring::attach(base as usize) }?;
        Some(Ring { inner, id })
    }
    fn head(&self) -> u32 { self.inner.head() }
    fn tail(&self) -> u32 { self.inner.tail() }
    fn set_head(&self, v: u32) { self.inner.set_head(v) }
    fn set_tail(&self, v: u32) { self.inner.set_tail(v) }
    fn slot_ptr(&self, seq: u32) -> *mut u8 { self.inner.slot_ptr(seq) }
    fn cap(&self) -> u32 { self.inner.cap() }
    fn push(&self, data: &[u8]) -> bool { self.inner.push(data) }
    fn pop(&self, buf: &mut [u8]) -> Option<usize> { self.inner.pop(buf) }
    // MAC: net0-rx 头 +16 起 6 字节（驱动创建时写入）
    fn mac(&self) -> [u8; 6] {
        let mut m = [0u8; 6];
        unsafe {
            core::ptr::copy_nonoverlapping((self.inner.base() + 16) as *const u8, m.as_mut_ptr(), 6);
        }
        m
    }
}

// ---- smoltcp Device over net0-rx / net0-tx ----

struct NetDevice {
    rx: Ring,
    tx: Ring,
}

struct NetRxToken<'a> {
    ring: &'a Ring,
    tail: u32,
    len: usize,
}
struct NetTxToken<'a> {
    ring: &'a Ring,
}

impl<'a> RxToken for NetRxToken<'a> {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        let slot = self.ring.slot_ptr(self.ring.tail());
        let data = unsafe { core::slice::from_raw_parts(slot.add(4), self.len) };
        let r = f(data);
        self.ring.set_tail(self.ring.tail().wrapping_add(1));
        r
    }
}

impl<'a> TxToken for NetTxToken<'a> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let head = self.ring.head();
        let tail = self.ring.tail();
        if head.wrapping_sub(tail) >= self.ring.cap() {
            // 环满:f 仍需调用(smoltcp 语义),帧落丢弃缓冲
            let mut scratch = vec![0u8; len];
            return f(&mut scratch);
        }
        let slot = self.ring.slot_ptr(head);
        unsafe {
            let data = core::slice::from_raw_parts_mut(slot.add(4), len);
            let r = f(data);
            (slot as *mut u32).write_volatile(len as u32);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            self.ring.set_head(head.wrapping_add(1));
            r
        }
    }
}

fn main() {
    if !libservice::require("netstack") {
        std::process::exit(1);
    }
    klog("[netstack] service started\n");

    // devmgr 登记
    let slot = unsafe { driver_register(b"netstack\0".as_ptr() as *const libc::c_char, 5) };
    if slot >= 0 {
        unsafe { driver_set_state(slot as u32, 2 /* Ready */) };
    }

    // 等驱动建环(驱动可能后于本服务启动:bindclass 按需拉起时驱动
    // 一定已在;热插拔窗口期轮询等待)
    let (rx, tx, req, res) = loop {
        if let (Some(rx), Some(tx), Some(req), Some(res)) = (
            Ring::attach(b"net0-rx\0"),
            Ring::attach(b"net0-tx\0"),
            Ring::attach(b"net0-req\0"),
            Ring::attach(b"net0-res\0"),
        ) {
            break (rx, tx, req, res);
        }
        sleep_ms(100);
    };
    let mac = rx.mac();

    klog(&format!(
        "[netstack] rings attached mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}
",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    ));

    // 与 config(1) 共用 libconfig 的解析与默认值，避免两套 CIDR/默认值。
    let net = libconfig::read_network_config();
    let mode = match net.mode.as_str() {
        "off" => "off",
        "dhcp" => {
            // 当前构建没有 DHCP 客户端；保持可预期的静态回落。
            klog("[netstack] WARN mode=dhcp unsupported, using static config\n");
            "static"
        }
        _ => "static",
    };
    let (address, prefix) = match libconfig::parse_cidr(&net.address) {
        Some(parsed) => parsed,
        None => {
            klog(&format!("[netstack] WARN bad address={}, using default\n", net.address));
            (GUEST_IP, 24)
        }
    };
    let gateway = if net.gateway.is_empty() {
        None
    } else {
        match libconfig::parse_ipv4(&net.gateway) {
            Some(ip) => Some(ip),
            None => {
                klog(&format!("[netstack] WARN bad gateway={}, using default\n", net.gateway));
                Some(GW_IP)
            }
        }
    };

    let ring_id = rx.id;
    let mut device = NetDevice { rx, tx };
    let mut iface = Interface::new(
        Config::new(HardwareAddress::Ethernet(EthernetAddress(mac).into())),
        &mut device,
        SmolInstant::from_millis(now_ms() as i64),
    );
    match gateway {
        Some(gateway) => klog(&format!(
            "[netstack] iface mode={} address={}.{}.{}.{}/{} gateway={}.{}.{}.{}\n",
            mode,
            address[0], address[1], address[2], address[3], prefix,
            gateway[0], gateway[1], gateway[2], gateway[3],
        )),
        None => klog(&format!(
            "[netstack] iface mode={} address={}.{}.{}.{}/{} gateway=-\n",
            mode,
            address[0], address[1], address[2], address[3], prefix,
        )),
    }
    if mode != "off" {
        iface.update_ip_addrs(|addrs| {
            let ip = Ipv4Address::new(address[0], address[1], address[2], address[3]);
            addrs.push(IpCidr::new(ip.into(), prefix)).unwrap();
        });
        if let Some(gateway) = gateway {
            iface
                .routes_mut()
                .add_default_ipv4_route(Ipv4Address::new(
                    gateway[0],
                    gateway[1],
                    gateway[2],
                    gateway[3],
                ))
                .unwrap();
        }
    }

    let mut sockets = SocketSet::new(vec![]);
    // loopback interface（medium-ip）：TCP 自连/监听在同一 smoltcp 栈内完成，
    // 使用独立 SocketSet，避免与网卡接口互相抢发同一 socket。
    let mut lo_device = Loopback::new(Medium::Ip);
    let mut lo_iface = Interface::new(
        Config::new(HardwareAddress::Ip),
        &mut lo_device,
        SmolInstant::from_millis(now_ms() as i64),
    );
    lo_iface.update_ip_addrs(|addrs| {
        addrs
            .push(IpCidr::new(Ipv4Address::new(127, 0, 0, 1).into(), 8))
            .unwrap();
    });
    let mut lo_sockets = SocketSet::new(vec![]);
    let mut udp_by_port: Vec<(u16, smoltcp::iface::SocketHandle)> = Vec::new();

    // TCP 连接表(M3b):id = 内核 socket 槽位(出站)/ netstack 分配(入站)。
    // kind:0=outbound/child,1=listener;egress = smoltcp tx 满时暂存,逐轮重试。
    struct TcpConn {
        id: u32,
        h: smoltcp::iface::SocketHandle,
        kind: u8,
        port: u16,
        reported: bool,
        lo: bool,
        egress: Vec<Vec<u8>>,
    }
    let mut conns: Vec<TcpConn> = Vec::new();
    let mut closing: Vec<(smoltcp::iface::SocketHandle, bool)> = Vec::new();
    // 入站 conn_id 基址:避开内核 socket 槽位号(出站 id = 内核槽位,号小)
    let mut next_conn: u32 = 0x4000;
    // 出站 TCP 临时端口(smoltcp connect 要求本地端口非 0,不像 BSD 自动分配)
    let mut next_eph: u32 = 49152;

    const TCP_BUF: usize = 65536;
    fn tcp_socket_new() -> tcp::Socket<'static> {
        tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; TCP_BUF]),
            tcp::SocketBuffer::new(vec![0; TCP_BUF]),
        )
    }
    /// 内部 28B 地址编码 → smoltcp 端点。
    fn endpoint_from_internal(b: &[u8]) -> Option<smoltcp::wire::IpEndpoint> {
        if b.len() < 20 {
            return None;
        }
        let fam = u16::from_le_bytes([b[0], b[1]]);
        let port = u16::from_le_bytes([b[2], b[3]]);
        let mut o = [0u8; 16];
        o.copy_from_slice(&b[4..20]);
        let addr = match fam {
            2 => IpAddress::Ipv4(Ipv4Address::new(o[12], o[13], o[14], o[15])),
            _ => return None, // v6 TCP 待 proto-ipv6 feature(M3b 先 v4)
        };
        Some(smoltcp::wire::IpEndpoint::new(addr, port))
    }
    /// 端点 → 内部 28B 地址编码。
    fn sockaddr_ep(ep: &smoltcp::wire::IpEndpoint) -> [u8; 28] {
        let mut sa = [0u8; 28];
        match ep.addr {
            IpAddress::Ipv4(a) => {
                sa[0..2].copy_from_slice(&2u16.to_le_bytes());
                sa[16..20].copy_from_slice(&a.octets());
            }

        }
        sa[2..4].copy_from_slice(&ep.port.to_le_bytes());
        sa
    }
    /// 端点是否 loopback（TCP 走 lo_iface/lo_sockets）。
    fn is_loop_ep(ep: &smoltcp::wire::IpEndpoint) -> bool {
        match ep.addr {
            IpAddress::Ipv4(a) => a.octets()[0] == 127,
            _ => false,
        }
    }
    fn res_push(res: &Ring, parts: &[&[u8]]) {
        let mut rec = Vec::with_capacity(72);
        for p in parts {
            rec.extend_from_slice(p);
        }
        res.push(&rec);
    }

    // 主循环
    let mut req_buf = [0u8; 4096];
    let mut ring_check_ms = now_ms();
    loop {
        let now_ms = now_ms();
        let now = SmolInstant::from_millis(now_ms as i64);

        // 驱动热重启：netdrv 重建同名环后 shm id 会变化。旧环已无人消费，
        // 退出让 sysmgr 重启本服务（干净地重新 attach 新环）。
        if now_ms.wrapping_sub(ring_check_ms) >= 1000 {
            ring_check_ms = now_ms;
            let cur = unsafe { devmgr_lookup(b"net0-rx\0".as_ptr() as *const libc::c_char) };
            if cur > 0 && cur != ring_id {
                klog(&format!(
                    "[netstack] net0 ring changed ({} -> {}), restarting\n",
                    ring_id, cur
                ));
                std::process::exit(0);
            }
        }

        // req 记录处理
        loop {
            let n = match req.pop(&mut req_buf) {
                Some(n) => n,
                None => break,
            };
            if n < 4 {
                continue;
            }
            let ty = u32::from_le_bytes(req_buf[0..4].try_into().unwrap());
            match ty {
                0 => {
                    // egress:[4B type][28B dst][28B src][payload](内部编码:
                    // family LE 0..2、port LE 2..4、addr 4..20)
                    if n < 60 + 1 {
                        continue;
                    }
                    let src_port = u16::from_le_bytes([req_buf[34], req_buf[35]]);
                    let dst_port = u16::from_le_bytes([req_buf[6], req_buf[7]]);
                    let dst_ip = [req_buf[20], req_buf[21], req_buf[22], req_buf[23]];
                    let payload = &req_buf[60..n];
                    // loopback 由协议栈 owner 反射（N2）：内核不再直达。
                    // 反射记录与网卡收包同格式（type=2），由内核按端口 demux。
                    let family = u16::from_le_bytes([req_buf[4], req_buf[5]]);
                    let is_loop = (family == 2 && dst_ip[0] == 127)
                        || (family == 10
                            && req_buf[8..23].iter().all(|&b| b == 0)
                            && req_buf[23] == 1);
                    if is_loop {
                        let mut rec = Vec::with_capacity(4 + 56 + payload.len());
                        rec.extend_from_slice(&2u32.to_le_bytes());
                        rec.extend_from_slice(&req_buf[4..32]);
                        rec.extend_from_slice(&req_buf[32..60]);
                        rec.extend_from_slice(payload);
                        res.push(&rec);
                        continue;
                    }
                    // 按 src 端口找 smoltcp UDP socket
                    let handle = match udp_by_port.iter().find(|(p, _)| *p == src_port) {
                        Some((_, h)) => *h,
                        None => {
                            // 未登记(隐式绑定):临时建 socket
                            // (metadata 槽不可为 0:0 槽 = 一包都发不出/收不进)
                            let mut s = udp::Socket::new(
                                udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 2048]),
                                udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 2048]),
                            );
                            let _ = s.bind(smoltcp::wire::IpListenEndpoint::from(src_port));
                            let h = sockets.add(s);
                            udp_by_port.push((src_port, h));
                            h
                        }
                    };
                    let s = sockets.get_mut::<udp::Socket>(handle);
                    let dst = smoltcp::wire::IpEndpoint::new(
                        IpAddress::Ipv4(Ipv4Address::new(dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3])),
                        dst_port,
                    );
                    let _ = s.send_slice(payload, dst);
                }
                1 => {
                    // bind announce:[4B type][28B internal local]
                    if n < 32 {
                        continue;
                    }
                    let local_port = u16::from_le_bytes([req_buf[6], req_buf[7]]);
                    if udp_by_port.iter().any(|(p, _)| *p == local_port) {
                        continue;
                    }
                    let mut s = udp::Socket::new(
                        udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0u8; 4096]),
                        udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0u8; 2048]),
                    );
                    let _ = s.bind(smoltcp::wire::IpListenEndpoint::from(local_port));
                    let h = sockets.add(s);
                    udp_by_port.push((local_port, h));
                }
                3 => {
                    // TCP connect:[4B][u32 slot][28B dst]
                    if n < 36 {
                        continue;
                    }
                    let slot = u32::from_le_bytes(req_buf[4..8].try_into().unwrap());
                    let Some(remote) = endpoint_from_internal(&req_buf[8..36]) else { continue };
                    // 去重:内核 syscall 重放会重发同槽位 connect
                    if conns.iter().any(|c| c.id == slot && c.kind == 0) {
                        continue;
                    }
                    let is_loop = is_loop_ep(&remote);
                    next_eph = 49152 + (next_eph - 49152 + 1) % 16384;
                    let local = smoltcp::wire::IpListenEndpoint {
                        addr: None,
                        port: next_eph as u16,
                    };
                    if is_loop {
                        let h = lo_sockets.add(tcp_socket_new());
                        let r = lo_sockets
                            .get_mut::<tcp::Socket>(h)
                            .connect(lo_iface.context(), remote, local);
                        if r.is_err() {
                            klog("[netstack] tcp loopback connect failed\n");
                            lo_sockets.remove(h);
                            continue;
                        }
                        conns.push(TcpConn {
                            id: slot, h, kind: 0, port: 0, reported: false, lo: true, egress: vec![],
                        });
                    } else {
                        let h = sockets.add(tcp_socket_new());
                        let r = sockets
                            .get_mut::<tcp::Socket>(h)
                            .connect(iface.context(), remote, local);
                        if r.is_err() {
                            klog("[netstack] tcp connect failed\n");
                            sockets.remove(h);
                            continue;
                        }
                        conns.push(TcpConn {
                            id: slot, h, kind: 0, port: 0, reported: false, lo: false, egress: vec![],
                        });
                    }
                }
                4 => {
                    // TCP send:[4B][u32 slot][payload] → 入 conn 的 egress 队列
                    if n < 8 {
                        continue;
                    }
                    let id = u32::from_le_bytes(req_buf[4..8].try_into().unwrap());
                    if let Some(c) = conns.iter_mut().find(|c| c.id == id && c.kind == 0) {
                        c.egress.push(req_buf[8..n].to_vec());
                    }
                }
                5 => {
                    // TCP listen:[4B][u32 slot][u16 port][u16 backlog]
                    if n < 12 {
                        continue;
                    }
                    let slot = u32::from_le_bytes(req_buf[4..8].try_into().unwrap());
                    let port = u16::from_le_bytes([req_buf[8], req_buf[9]]);
                    let mut s = tcp_socket_new();
                    if s.listen(port).is_err() {
                        klog("[netstack] tcp listen failed\n");
                        continue;
                    }
                    let h = sockets.add(s);
                    conns.push(TcpConn {
                        id: slot, h, kind: 1, port, reported: false, lo: false, egress: vec![],
                    });
                    // 同端口也在 loopback 接口上监听（唯一实现，双接口各一条）。
                    let mut l = tcp_socket_new();
                    if l.listen(port).is_ok() {
                        let lh = lo_sockets.add(l);
                        conns.push(TcpConn {
                            id: slot, h: lh, kind: 1, port, reported: false, lo: true, egress: vec![],
                        });
                    }
                }
                9 => {
                    // TCP close:[4B][u32 slot]——优雅关闭:close() 让 smoltcp
                    // 先排空 tx 缓冲再发 FIN(abort 会丢已缓冲数据);换手
                    // 完成回到 Closed 后由泵摘除。
                    if n < 8 {
                        continue;
                    }
                    let id = u32::from_le_bytes(req_buf[4..8].try_into().unwrap());
                    while let Some(pos) = conns.iter().position(|c| c.id == id) {
                        let mut c = conns.remove(pos);
                        let set = if c.lo { &mut lo_sockets } else { &mut sockets };
                        if let Some(data) = if c.egress.is_empty() { None } else { Some(c.egress.remove(0)) } {
                            let _ = set.get_mut::<tcp::Socket>(c.h).send_slice(&data);
                        }
                        set.get_mut::<tcp::Socket>(c.h).close();
                        closing.push((c.h, c.lo));
                    }
                }
                _ => {}
            }
        }

        // 协议处理（两个接口；loopback 走 medium-ip 的 Loopback 设备）
        iface.poll(now, &mut device, &mut sockets);
        lo_iface.poll(now, &mut lo_device, &mut lo_sockets);

        // 收到的 UDP → net0-res
        let mut rbuf = [0u8; 4096];
        for (local_port, h) in udp_by_port.iter() {
            let s = sockets.get_mut::<udp::Socket>(*h);
            loop {
                match s.recv_slice(&mut rbuf) {
                    Ok((n, ep)) => {
                        let rip = match ep.endpoint.addr {
                            IpAddress::Ipv4(a) => a.octets(),
                            _ => [0; 4],
                        };
                        let mut rec = Vec::with_capacity(64 + n);
                        // 统一记录格式:[4B type=2][28B dst][28B src][payload]
                        rec.extend_from_slice(&2u32.to_le_bytes());
                        // dst = 本地(guest ip + local_port);src = 远端
                        rec.extend_from_slice(&sockaddr(GUEST_IP, *local_port));
                        rec.extend_from_slice(&sockaddr(rip, ep.endpoint.port));
                        rec.extend_from_slice(&rbuf[..n]);
                        res.push(&rec);
                    }
                    Err(_) => break,
                }
            }
        }

        // TCP 泵:①状态迁移上报(出站就绪 / listener 收到入连接)
        let mut i = 0;
        while i < conns.len() {
            let lo = conns[i].lo;
            let st = if lo {
                lo_sockets.get_mut::<tcp::Socket>(conns[i].h).state()
            } else {
                sockets.get_mut::<tcp::Socket>(conns[i].h).state()
            };
            let reported = conns[i].reported;
            let kind = conns[i].kind;
            if st != tcp::State::Established {
                i += 1;
                continue;
            }
            if kind == 0 && !reported {
                // 出站连接就绪 → res type=8 [slot][local][remote]
                let (local, remote) = {
                    let s = if lo {
                        lo_sockets.get_mut::<tcp::Socket>(conns[i].h)
                    } else {
                        sockets.get_mut::<tcp::Socket>(conns[i].h)
                    };
                    (
                        s.local_endpoint().map(|e| sockaddr_ep(&e)),
                        s.remote_endpoint().map(|e| sockaddr_ep(&e)),
                    )
                };
                if let (Some(local), Some(remote)) = (local, remote) {
                    res_push(&res, &[&8u32.to_le_bytes(), &conns[i].id.to_le_bytes(), &local, &remote]);
                    conns[i].reported = true;
                }
            } else if kind == 1 {
                // listener 收到入连接:上报 + 把已建立的 socket 迁移到新 conn,
                // 并为 listener 重建监听 socket(继续收后续连接)
                let (local, remote, lport) = {
                    let s = if lo {
                        lo_sockets.get_mut::<tcp::Socket>(conns[i].h)
                    } else {
                        sockets.get_mut::<tcp::Socket>(conns[i].h)
                    };
                    (
                        s.local_endpoint().map(|e| sockaddr_ep(&e)),
                        s.remote_endpoint().map(|e| sockaddr_ep(&e)),
                        conns[i].port,
                    )
                };
                if let (Some(local), Some(remote)) = (local, remote) {
                    let conn_id = next_conn;
                    next_conn += 1;
                    res_push(&res, &[
                        &6u32.to_le_bytes(),
                        &conns[i].id.to_le_bytes(),
                        &conn_id.to_le_bytes(),
                        &local,
                        &remote,
                    ]);
                    if lo {
                        let est = lo_sockets.remove(conns[i].h);
                        let nh = lo_sockets.add(est);
                        conns.push(TcpConn {
                            id: conn_id, h: nh, kind: 0, port: 0, reported: true, lo: true, egress: vec![],
                        });
                        let mut l = tcp_socket_new();
                        let _ = l.listen(lport);
                        conns[i].h = lo_sockets.add(l);
                    } else {
                        let est = sockets.remove(conns[i].h);
                        let nh = sockets.add(est);
                        conns.push(TcpConn {
                            id: conn_id, h: nh, kind: 0, port: 0, reported: true, lo: false, egress: vec![],
                        });
                        let mut l = tcp_socket_new();
                        let _ = l.listen(lport);
                        conns[i].h = sockets.add(l);
                    }
                }
            }
            i += 1;
        }

        // 关闭换手:FIN 交换完成回到 Closed 后摘除 socket
        closing.retain(|(h, lo)| {
            let st = if *lo {
                lo_sockets.get_mut::<tcp::Socket>(*h).state()
            } else {
                sockets.get_mut::<tcp::Socket>(*h).state()
            };
            if matches!(st, tcp::State::Closed) {
                if *lo {
                    lo_sockets.remove(*h);
                } else {
                    sockets.remove(*h);
                }
                false
            } else {
                true
            }
        });

        // TCP 泵:②egress 暂存重试 + 入站数据 → res type=3
        let mut rbuf_tcp = [0u8; 4096];
        conns.retain_mut(|c| {
            let s = if c.lo {
                lo_sockets.get_mut::<tcp::Socket>(c.h)
            } else {
                sockets.get_mut::<tcp::Socket>(c.h)
            };
            while !c.egress.is_empty() && s.state() == tcp::State::Established {
                match s.send_slice(&c.egress[0]) {
                    Ok(0) => break, // tx 满,等下轮
                    Ok(m) if m >= c.egress[0].len() => {
                        c.egress.remove(0);
                    }
                    Ok(m) => {
                        c.egress[0] = c.egress[0][m..].to_vec();
                    }
                    Err(_) => break,
                }
            }
            loop {
                match s.recv_slice(&mut rbuf_tcp) {
                    Ok(0) => break,
                    Ok(m) => {
                        res_push(&res, &[&3u32.to_le_bytes(), &c.id.to_le_bytes(), &rbuf_tcp[..m]]);
                    }
                    Err(_) => break,
                }
            }
            true
        });

        // 下次 poll 时间（两个接口取最早）
        let d1 = iface
            .poll_delay(now, &mut sockets)
            .map(|d| d.total_millis())
            .unwrap_or(1);
        let d2 = lo_iface
            .poll_delay(now, &mut lo_sockets)
            .map(|d| d.total_millis())
            .unwrap_or(1);
        let delay = d1.min(d2).clamp(1, 20);
        sleep_ms(delay);
        unsafe { driver_heartbeat(slot as u32) };
    }
}

/// 内部 28B 地址编码(与内核 addr_internal 一致):family LE、port LE
/// 主机序、addr 16B(v4 占 addr[12..16],即块内 16..20)。
fn sockaddr(ip: [u8; 4], port: u16) -> [u8; 28] {
    let mut sa = [0u8; 28];
    sa[0..2].copy_from_slice(&2u16.to_le_bytes()); // AF_INET
    sa[2..4].copy_from_slice(&port.to_le_bytes());
    sa[16..20].copy_from_slice(&ip);
    sa
}

fn klog(msg: &str) {
    // 驱动调试串口(SYS_UDRV_DBG_PRINT,root only)——stdout 在 sysmgr
    // 服务下没有 tty,write 不可见。
    unsafe { udrv_dbg_print(msg.as_ptr(), msg.len() as u32) };
}

// ---- smoltcp Device 实现(环上收发;token 持环指针) ----

impl Device for NetDevice {
    type RxToken<'a> = NetRxToken<'a> where Self: 'a;
    type TxToken<'a> = NetTxToken<'a> where Self: 'a;

    fn receive(&mut self, _timestamp: SmolInstant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let (head, tail) = (self.rx.head(), self.rx.tail());
        if head == tail {
            return None;
        }
        let slot = self.rx.slot_ptr(tail);
        let len = unsafe { (slot as *const u32).read_volatile() } as usize;
        Some((
            NetRxToken { ring: &self.rx, tail, len },
            NetTxToken { ring: &self.tx },
        ))
    }

    fn transmit(&mut self, _timestamp: SmolInstant) -> Option<Self::TxToken<'_>> {
        Some(NetTxToken { ring: &self.tx })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1536;
        caps
    }
}

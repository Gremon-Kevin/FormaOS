// netstack — 用户态网络栈服务(spec 网络模块 M3)。
//
// 数据面(SHM 环,与内核 virtio_net 驱动按名共享):
//   net0-rx  NIC→栈:以太网帧(driver IRQ 写,本服务读)
//   net0-tx  栈→NIC:以太网帧(本服务写,driver tick 排空)
//   net0-req app→栈:请求记录(u32 type | type0=egress [16B dst][16B src][payload]
//                              | type1=bind announce [16B local])
//   net0-res 栈→app:demux 记录 [16B dst(local)][16B src(remote)][payload]
//   环布局(与内核 virtio_net::ShmRing 一致):64B 头(head/tail/cap/slot_size
//   各 u32)+ 槽区,每槽 [u32 len][payload];SPSC,序号单调,槽 = seq % cap。
//
// 协议:smoltcp(以太网 medium)。UDP 对外:bind announce → 建 smoltcp
// UDP socket;egress → 按 src 端口找 socket 发送;收包 → net0-res 交内核
// demux(内核按 UDP 绑定表路由到 socket 的记录端口)。
// TCP(M3b 后续):smoltcp TCP socket + 同款记录面。

use libsystem_sys::forma_api::{
    forma_dsm_attach, forma_dsm_lookup, forma_driver_heartbeat, forma_driver_register,
    forma_driver_set_state, forma_udrv_dbg_print,
};
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
// note: HardwareAddress / wire types re-exported from smoltcp::wire
use smoltcp::socket::udp;
use smoltcp::time::Instant as SmolInstant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr, IpAddress, Ipv4Address};

const GUEST_IP: [u8; 4] = [10, 0, 2, 15];
const GW_IP: [u8; 4] = [10, 0, 2, 2];
const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

const RING_HDR: usize = 64;

// ---- SHM 环(用户侧;布局与内核 ShmRing 一致) ----

struct Ring {
    base: usize,
    cap: u32,
    slot_size: u32,
}

struct RingTx<'a> {
    base: &'a Ring,
}

impl Ring {
    fn attach(name: &[u8]) -> Option<Ring> {
        let id = unsafe { forma_dsm_lookup(name.as_ptr() as *const libc::c_char) };
        if id <= 0 {
            return None;
        }
        let base = unsafe { forma_dsm_attach(id as u64) };
        if base <= 0 {
            return None;
        }
        let base = base as usize;
        unsafe {
            let p = base as *const u32;
            let cap = p.add(2).read_volatile();
            let slot_size = p.add(3).read_volatile();
            if cap == 0 || slot_size == 0 {
                return None;
            }
            Some(Ring { base, cap, slot_size })
        }
    }
    fn head(&self) -> u32 {
        unsafe { (self.base as *const u32).add(0).read_volatile() }
    }
    fn tail(&self) -> u32 {
        unsafe { (self.base as *const u32).add(1).read_volatile() }
    }
    fn set_tail(&self, v: u32) {
        unsafe { (self.base as *mut u32).add(1).write_volatile(v) }
    }
    fn set_head(&self, v: u32) {
        unsafe { (self.base as *mut u32).add(0).write_volatile(v) }
    }
    fn slot_ptr(&self, seq: u32) -> *mut u8 {
        (self.base + RING_HDR + (seq % self.cap) as usize * self.slot_size as usize) as *mut u8
    }
    /// 读一条记录(读侧:net0-rx / net0-req)。
    fn pop(&self, buf: &mut [u8]) -> Option<usize> {
        let (head, tail) = (self.head(), self.tail());
        if head == tail {
            return None;
        }
        let slot = self.slot_ptr(tail);
        let len = unsafe { (slot as *const u32).read_volatile() } as usize;
        let n = len.min(buf.len());
        unsafe {
            core::ptr::copy_nonoverlapping(slot.add(4), buf.as_mut_ptr(), n);
        }
        self.set_tail(tail.wrapping_add(1));
        Some(n)
    }
    /// 写一条记录(写侧:net0-tx / net0-res)。满返回 false(丢弃)。
    fn push(&self, data: &[u8]) -> bool {
        if data.len() + 4 > self.slot_size as usize {
            return false;
        }
        let (head, tail) = (self.head(), self.tail());
        if head.wrapping_sub(tail) >= self.cap {
            return false;
        }
        let slot = self.slot_ptr(head);
        unsafe {
            (slot as *mut u32).write_volatile(data.len() as u32);
            core::ptr::copy_nonoverlapping(data.as_ptr(), slot.add(4), data.len());
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        }
        self.set_head(head.wrapping_add(1));
        true
    }
    // MAC:net0-rx 头 +16 起 6 字节(驱动创建时写入)
    fn mac(&self) -> [u8; 6] {
        let mut m = [0u8; 6];
        unsafe {
            core::ptr::copy_nonoverlapping((self.base + 16) as *const u8, m.as_mut_ptr(), 6);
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
        if head.wrapping_sub(tail) >= self.ring.cap {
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
    klog("[netstack] service started\n");

    // DSM 登记
    let slot = unsafe { forma_driver_register(b"netstack\0".as_ptr() as *const libc::c_char, 5) };
    if slot >= 0 {
        unsafe { forma_driver_set_state(slot as u32, 2 /* Ready */) };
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
        "[netstack] rings attached mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\n",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    ));

    let mut device = NetDevice { rx, tx };
    let mut iface = Interface::new(
        Config::new(HardwareAddress::Ethernet(EthernetAddress(mac).into())),
        &mut device,
        SmolInstant::from_millis(now_ms() as i64),
    );
    iface.update_ip_addrs(|addrs| {
        let ip = Ipv4Address::new(GUEST_IP[0], GUEST_IP[1], GUEST_IP[2], GUEST_IP[3]);
        addrs.push(IpCidr::new(ip.into(), 24)).unwrap();
    });
    iface
        .routes_mut()
        .add_default_ipv4_route(Ipv4Address::new(GW_IP[0], GW_IP[1], GW_IP[2], GW_IP[3]))
        .unwrap();

    let mut sockets = SocketSet::new(vec![]);
    let mut udp_by_port: Vec<(u16, smoltcp::iface::SocketHandle)> = Vec::new();

    // 主循环
    let mut req_buf = [0u8; 4096];
    loop {
        let now_ms = now_ms();
        let now = SmolInstant::from_millis(now_ms as i64);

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
                _ => {}
            }
        }

        // 协议处理
        iface.poll(now, &mut device, &mut sockets);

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

        // 下次 poll 时间
        let delay = iface
            .poll_delay(now, &mut sockets)
            .map(|d| d.total_millis())
            .unwrap_or(1)
            .clamp(1, 20);
        sleep_ms(delay);
        unsafe { forma_driver_heartbeat(slot as u32) };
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

fn sleep_ms(ms: u64) {
    let ts = libc::timespec { tv_sec: (ms / 1000) as i64, tv_nsec: ((ms % 1000) * 1_000_000) as i64 };
    unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
}

fn now_ms() -> u64 {
    let ts = unsafe {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        libc::clock_gettime(1 /* CLOCK_MONOTONIC */, &mut t);
        t
    };
    (ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000
}

fn klog(msg: &str) {
    // 驱动调试串口(SYS_UDRV_DBG_PRINT,root only)——stdout 在 sysmgr
    // 服务下没有 tty,write 不可见。
    unsafe { forma_udrv_dbg_print(msg.as_ptr(), msg.len() as u32) };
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
        let slot_off = RING_HDR + (tail % self.rx.cap) as usize * self.rx.slot_size as usize;
        let len = unsafe { ((self.rx.base + slot_off) as *const u32).read_volatile() } as usize;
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

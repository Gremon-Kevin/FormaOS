//! 客户端连接：`SYS_PORT_CREATE` 建 event port → `NS_LOOKUP` 找服务端口 →
//! `HELLO`（带 event port cap）→ 收 `WELCOME` → 正常收发。
//!
//! 只用 port，不碰 fd；消息里要带内存时用 cap（`ShmRegion`），由内核在
//! `PORT_CAP_MAX` 内搬运。

use crate::proto::{flags, system, WireHdr, MAX_CAPS, MAX_PAYLOAD, MSG_MAX, HDR_LEN};
use libsystem::api;

/// 连接失败原因。`Port` 里是内核返回的负 errno（去掉符号）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelError {
    Port(i64),
    /// 命名空间里没有这个服务。
    NotFound,
    /// 对端回了畸形报文。
    Protocol,
    /// 载荷 + 头超过 4096B。
    TooLarge,
    /// 对端不在（EPIPE）。
    PeerGone,
}

/// 一条收到的 wire 消息。
pub struct Message {
    pub hdr: WireHdr,
    pub payload: Vec<u8>,
    pub caps: Vec<u32>,
}

/// 一个到 `compd` 的连接。
pub struct Channel {
    /// 服务端口的权利（req/事件共用一条 port；事件按 `seq`/`object` 区分）。
    server: i64,
    /// 本进程的 event port，随 `HELLO` 交给服务端。
    events: i64,
    pub client_id: u32,
    pub epoch: u32,
    /// 握手时 `WELCOME` 尾巴带的全局快照（老服务端可能为空）。
    pub globals: Vec<(u32, u32, u32)>,
    next_seq: u32,
    next_object: u32,
}

impl Channel {
    /// 连 `svc:ui`（或其它服务名），`name` 必须以 NUL 结尾。
    pub fn connect(name: &[u8]) -> Result<Self, ChannelError> {
        Self::connect_version(name, 0)
    }

    /// `version` 为 ABI 版本号（0 = 当前）。
    pub fn connect_version(name: &[u8], version: u32) -> Result<Self, ChannelError> {
        let events = unsafe { api::port_create(0) };
        if events < 0 {
            return Err(ChannelError::Port(-events));
        }

        let mut server_cap: u32 = 0;
        let rc = unsafe { api::ns_lookup(name.as_ptr(), &mut server_cap) };
        if rc < 0 {
            return Err(ChannelError::NotFound);
        }
        let server = server_cap as i64;

        let mut ch = Channel {
            server,
            events,
            client_id: 0,
            epoch: 0,
            globals: Vec::new(),
            next_seq: 0,
            next_object: 1,
        };

        // HELLO：载荷只有 ABI 版本，event port 走 caps。
        let payload = version.to_le_bytes();
        let caps = [events as u32];
        ch.send(system::HELLO, 0, flags::NEED_ACK, &payload, &caps)?;

        // 同步等 WELCOME：握手阶段允许阻塞。
        loop {
            let msg = ch.recv()?;
            match msg.hdr.op {
                crate::proto::display::EV_WELCOME => {
                    if msg.payload.len() < 12 {
                        return Err(ChannelError::Protocol);
                    }
                    ch.epoch = u32::from_le_bytes(msg.payload[0..4].try_into().unwrap());
                    ch.client_id = u32::from_le_bytes(msg.payload[4..8].try_into().unwrap());
                    // 新服务端会在 features 之后附全局快照；老服务端没有尾巴。
                    if msg.payload.len() > 12 {
                        ch.globals =
                            crate::proto::display::parse_globals(&msg.payload[12..])
                                .unwrap_or_default();
                    }
                    return Ok(ch);
                }
                crate::proto::display::EV_ERROR => {
                    return Err(ChannelError::Protocol);
                }
                _ => continue,
            }
        }
    }

    /// 下一条消息的序号。
    pub fn next_seq(&self) -> u32 {
        self.next_seq
    }

    /// 本连接的 event port cap（`seat::GET_POINTER` / `GET_KEYBOARD` 要把它
    /// 交给服务端，让事件直接投到客户端自己的端口上）。
    pub fn events_cap(&self) -> i64 {
        self.events
    }

    /// 请求一次全局快照（`display::GET_GLOBALS`，§2.3）。返回
    /// `(atom, interface, version)` 列表；服务端不支持则回空并保留连接。
    pub fn get_globals(&mut self) -> Vec<(u32, u32, u32)> {
        let seq = match self.send(crate::proto::display::GET_GLOBALS, 0, flags::NEED_ACK, &[], &[]) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        loop {
            let msg = match self.recv() {
                Ok(m) => m,
                Err(_) => return Vec::new(),
            };
            match msg.hdr.op {
                crate::proto::display::EV_GLOBALS if msg.hdr.seq == seq => {
                    return crate::proto::display::parse_globals(&msg.payload).unwrap_or_default();
                }
                // 别的客户端事件可能在中间排队，跳过。
                _ => continue,
            }
        }
    }

    /// 分配一个客户端侧对象 id（0 保留给 display）。
    pub fn alloc_object(&mut self) -> u32 {
        let id = self.next_object;
        self.next_object += 1;
        id
    }

    /// 发一条请求。`caps` 里的 cap 由内核按 `capcnt` 搬运，客户端仍持有原 cap。
    pub fn send(
        &mut self,
        op: u16,
        object: u32,
        extra_flags: u16,
        payload: &[u8],
        caps: &[u32],
    ) -> Result<u32, ChannelError> {
        if payload.len() > MAX_PAYLOAD || caps.len() > MAX_CAPS {
            return Err(ChannelError::TooLarge);
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);

        let mut f = extra_flags | flags::FRAME_BOUNDARY;
        if !caps.is_empty() {
            f |= flags::HAS_CAP;
        }
        let hdr = WireHdr::new(op, object, seq, payload.len() as u32, caps.len() as u8)
            .with_flags(f);

        let mut buf = Vec::with_capacity(HDR_LEN + payload.len());
        buf.extend_from_slice(&hdr.encode());
        buf.extend_from_slice(payload);

        let rc = unsafe {
            api::port_send(
                self.server,
                buf.as_ptr(),
                buf.len(),
                if caps.is_empty() { core::ptr::null() } else { caps.as_ptr() },
                caps.len(),
            )
        };
        if rc < 0 {
            return Err(match -rc {
                32 => ChannelError::PeerGone,
                other => ChannelError::Port(other),
            });
        }
        Ok(seq)
    }

    /// 带超时收一条：超时返回 `Ok(None)`（事件循环用，避免阻塞住帧/定时器）。
    pub fn recv_timeout(&mut self, timeout_ms: u32) -> Result<Option<Message>, ChannelError> {
        let mut buf = [0u8; MSG_MAX];
        let mut capbuf = [0u32; MAX_CAPS];
        let rc = unsafe {
            api::port_recv_timeout(
                self.events,
                buf.as_mut_ptr(),
                buf.len(),
                capbuf.as_mut_ptr(),
                capbuf.len(),
                timeout_ms,
            )
        };
        if rc < 0 {
            let err = -rc;
            // EAGAIN = 超时（内核端口 recv_timeout 的语义）。
            if err == 11 {
                return Ok(None);
            }
            return Err(match err {
                32 => ChannelError::PeerGone,
                other => ChannelError::Port(other),
            });
        }
        let total = rc as usize;
        let hdr = WireHdr::decode(&buf[..total]).ok_or(ChannelError::Protocol)?;
        let body_end = HDR_LEN + hdr.len as usize;
        let mut payload = Vec::with_capacity(hdr.len as usize);
        payload.extend_from_slice(&buf[HDR_LEN..body_end]);
        let n = hdr.capcnt as usize;
        let mut caps = Vec::with_capacity(n);
        caps.extend_from_slice(&capbuf[..n]);
        Ok(Some(Message { hdr, payload, caps }))
    }

    /// 阻塞收一条；事件与回包同一条 port 上排队。
    pub fn recv(&mut self) -> Result<Message, ChannelError> {
        let mut buf = [0u8; MSG_MAX];
        let mut capbuf = [0u32; MAX_CAPS];
        let rc = unsafe {
            api::port_recv(
                self.events,
                buf.as_mut_ptr(),
                buf.len(),
                capbuf.as_mut_ptr(),
                capbuf.len(),
            )
        };
        if rc < 0 {
            return Err(match -rc {
                32 => ChannelError::PeerGone,
                other => ChannelError::Port(other),
            });
        }
        let total = rc as usize;
        let hdr = WireHdr::decode(&buf[..total]).ok_or(ChannelError::Protocol)?;
        let body_end = HDR_LEN + hdr.len as usize;
        let mut payload = Vec::with_capacity(hdr.len as usize);
        payload.extend_from_slice(&buf[HDR_LEN..body_end]);
        let n = hdr.capcnt as usize;
        let mut caps = Vec::with_capacity(n);
        caps.extend_from_slice(&capbuf[..n]);
        Ok(Message { hdr, payload, caps })
    }

    /// 发 `GOODBYE` 并关闭本端 cap（服务端随即回收该客户端对象表）。
    pub fn disconnect(mut self) {
        let _ = self.send(system::GOODBYE, 0, 0, &[], &[]);
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if self.events >= 0 {
            unsafe { api::cap_close(self.events) };
            self.events = -1;
        }
        if self.server >= 0 {
            unsafe { api::cap_close(self.server) };
            self.server = -1;
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.shutdown();
    }
}

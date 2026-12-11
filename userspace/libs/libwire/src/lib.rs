//! `wire` 协议的原生客户端库（Forma Wire）。
//!
//! 定位：**原生程序与 `compd` 之间唯一的总线**。传输是内核 port（`SYS_PORT_*`），
//! 不是 socket、不走 fd；缓冲区以 `ShmRegion` cap 传递，而不是 fd 句柄。
//!
//! 分层：
//!   · [`proto`]   —— 报文头、opcode 分区、编解码（无状态，可单独用）；
//!   · [`channel`] —— 一个客户端的连接：event port、`HELLO`/`WELCOME`、收发与背压；
//!   · 上层（`surface`/`window`）在后续提交里加，仍只走本库。

pub mod channel;
pub mod proto;

pub use channel::{Channel, ChannelError};
pub use proto::{WireHdr, MAX_PAYLOAD};

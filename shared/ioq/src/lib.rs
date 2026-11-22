//! ioq — V1 统一环布局（内核与用户态共用，no_std、无依赖）。
//!
//! * `ring`：记录环（net0-* 等，64B 头 + `[u32 len][payload]` 槽）；
//! * `byte_ring`：字节流环（kbdout/uartchan/console，16B 头 + 字节区）。
#![no_std]

pub mod byte_ring;
pub mod ring;

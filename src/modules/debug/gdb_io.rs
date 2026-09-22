// gdb_io.rs - GDB stub 串口 I/O（直接轮询 COM1，无中断依赖）
use crate::io::{inb, outb};

const COM1: u16 = 0x3F8;

/// 初始化 COM1 为轮询模式（与 crash dump 用同一端口）
pub fn init() {
    unsafe {
        outb(COM1 + 1, 0x00); // 关中断
        outb(COM1 + 3, 0x80); // DLAB
        outb(COM1 + 0, 0x03); // 38400 baud (low)
        outb(COM1 + 1, 0x00); // 38400 baud (high)
        outb(COM1 + 3, 0x03); // 8N1
        outb(COM1 + 2, 0xC7); // FIFO
        outb(COM1 + 4, 0x0B); // IRQ 使能（但我们轮询，不靠中断）
    }
}

/// 发送一个字节（阻塞直到 THR 空）
pub fn send_byte(b: u8) {
    unsafe {
        while inb(COM1 + 5) & 0x20 == 0 {}
        outb(COM1, b);
    }
}

/// 接收一个字节（阻塞直到有数据）
pub fn recv_byte() -> u8 {
    unsafe {
        while inb(COM1 + 5) & 0x01 == 0 {}
        inb(COM1)
    }
}

/// 非阻塞接收：有数据返回 Some，无返回 None
pub fn try_recv() -> Option<u8> {
    unsafe {
        if inb(COM1 + 5) & 0x01 != 0 {
            Some(inb(COM1))
        } else {
            None
        }
    }
}

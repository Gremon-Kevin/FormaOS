// trustroot 宿主侧单元测试（不经 QEMU）。
//
// 通过 #[path] 直接包含 dynlinker 的 trustroot.rs（与 Forma 目标 bin 同一套
// 被测代码）；其纯解析函数不触 I/O，这里仅提供编译面所需的 os 桩。
// trustroot.rs 内部的 #[cfg(test)] 用例在本测试构建中会自动编译运行。
#![no_std]

extern crate alloc;

#[path = "../../src/trustroot.rs"]
mod trustroot;

// trustroot 的 os 依赖桩：纯解析路径不调用，仅满足编译。
mod os {
    pub const O_RDONLY: u32 = 0;

    #[derive(Default)]
    pub struct FileStat {
        pub size: u64,
    }

    pub fn open(_path: &[u8], _flags: u32) -> i32 {
        -1
    }
    pub fn fstat(_fd: u32, _stat: &mut FileStat) -> i32 {
        -1
    }
    pub fn close(_fd: u32) -> i32 {
        0
    }
    pub fn read(_fd: u32, _buf: &mut [u8]) -> isize {
        -1
    }
}

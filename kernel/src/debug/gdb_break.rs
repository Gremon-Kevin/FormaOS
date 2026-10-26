// gdb_break.rs - 软件断点表（INT3）
use alloc::vec::Vec;

/// 一个软件断点：保存原字节，写入 0xCC
pub struct SwBreak {
    pub addr: u64,
    pub saved: u8,
}

pub struct BreakTable {
    pub breaks: Vec<SwBreak>,
}

impl BreakTable {
    pub const fn new() -> Self {
        BreakTable { breaks: Vec::new() }
    }

    /// 设断点：返回 false 表示已存在或无法写
    pub fn set(&mut self, addr: u64) -> bool {
        if self.breaks.iter().any(|b| b.addr == addr) {
            return true;
        }
        // 读原字节（直接读物理/虚拟内存）
        let ptr = addr as *const u8;
        let saved = unsafe { core::ptr::read_volatile(ptr) };
        if unsafe { core::ptr::read_volatile(ptr) } == 0xCC {
            // 已经是 int3，不重复
            self.breaks.push(SwBreak { addr, saved: 0xCC });
            return true;
        }
        unsafe { core::ptr::write_volatile(ptr as *mut u8, 0xCC) };
        self.breaks.push(SwBreak { addr, saved });
        true
    }

    /// 清断点：恢复原字节
    pub fn clear(&mut self, addr: u64) -> bool {
        if let Some(pos) = self.breaks.iter().position(|b| b.addr == addr) {
            let b = self.breaks.remove(pos);
            if b.saved != 0xCC {
                unsafe { core::ptr::write_volatile(b.addr as *mut u8, b.saved) };
            }
            true
        } else {
            false
        }
    }

    /// 命中断点时，临时恢复原字节（这样 continue 后能正确执行）
    pub fn restore_hit(&mut self, addr: u64) {
        if let Some(b) = self.breaks.iter_mut().find(|b| b.addr == addr) {
            if b.saved != 0xCC {
                unsafe { core::ptr::write_volatile(b.addr as *mut u8, b.saved) };
            }
        }
    }

    /// continue 前重新写入 int3
    pub fn reinsert(&mut self, addr: u64) {
        if let Some(b) = self.breaks.iter().find(|b| b.addr == addr) {
            unsafe { core::ptr::write_volatile(b.addr as *mut u8, 0xCC) };
        }
    }
}

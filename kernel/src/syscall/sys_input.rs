// kernel/src/syscall/sys_input.rs — M3 输入面（**只有一条**）。
//
// `SYS_INPUT_BYTE_POP`（761）：内核 `keyboard::decode` 解出的字节，与 tty 读
// 的 UTF-8 环是同一份结果。
//
// 曾经还有一条 `SYS_INPUT_SCAN_POP`（760，原始 Set-1 码）给桌面外壳自己
// 建行编辑用——那是第二套键盘逻辑（第二张键位表），也是 l/k 错位的温床。
// 桌面现在直接消费 761 的字节，760 在用户态已无任何调用者，整条删除，
// 内核 `kbdout` 也不再维护那条原始码环。

/// 761: 弹一个已解码键盘字节；空队列 -EAGAIN。
pub(super) fn sys_input_byte_pop() -> i32 {
    match crate::driver::kbdout::gui_pop() {
        Some(b) => b as i32,
        None => -11,
    }
}

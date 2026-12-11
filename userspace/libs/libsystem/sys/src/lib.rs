//! FormaOS 平台扩展绑定（libsystem.so 提供实现）。
//! 对标 macOS：libSystem 承载全部运行期符号，私有扩展接口由 libSystem
//! 自己的绑定层暴露，libc crate 保持官方纯净。
//!
//! libsystem-sys 首先是标准 Rust std crate：其符号是对 std 的补充
//! （对标 macOS libSystem 私有符号），供用户态 std 程序链接。
//!
//! Forma target 用 -Zbuild-std 从源码构建 std,该 crate 声明 no_std
//! 仅意味着不隐式链接 prebuilt std —— Forma 用户态 build graph
//! (build.js/x86_64-forma) 下 libsystem-sys 与 std 同图编译。
#![no_std]


// ---------------------------------------------------------------------------
// _start — 可执行程序入口（静态纳入每个 std 可执行文件）。
//
// lld 只把非共享输入里的符号当作入口候选：即使 libsystem.so 导出了
// global _start，可执行文件仍会报 "cannot find entry symbol _start"。
// 因此入口 stub 定义在本 rlib（静态链接进每个程序），立即跳转到
// libsystem.so 的 __std_trampoline（System-V 参数三元组）。
//
// `#[used]` 的 FORCE_START 确保链接器在无人引用的情况下仍拉入 `_start`
// （入口符号本身不被任何代码引用，默认会被 rlib 裁剪掉）。
// ---------------------------------------------------------------------------
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn _start() -> () {
    core::arch::naked_asm!(
        "mov rdi, [rsp]",        // rdi = argc
        "lea rsi, [rsp + 8]",    // rsi = &argv[0]
        "lea rdx, [rsp + 8]",    // rdx base, fixed below
        "lea rax, [rdi + 1]",
        "shl rax, 3",
        "add rdx, rax",          // rdx = &envp[0]
        "xor rbp, rbp",
        "and rsp, -16",
        "call __std_trampoline",
        "ud2",
    );
}

#[cfg(target_arch = "x86_64")]
#[used]
static FORCE_START: unsafe extern "C" fn() -> () = _start;


pub mod api {
    use libc::{c_char, c_int, c_long, c_uint, size_t, ssize_t};

    extern "C" {
        pub fn getenv_raw(name: *const c_char, out: *mut c_char, out_len: size_t) -> ssize_t;
        /// 终端列宽:1=半角,2=宽字符(唯一权威表在 libsystem::font::char_is_wide)。
        pub fn is_wide(cp: u32) -> c_int;
        pub fn system_write(enable: c_int) -> c_int;
        pub fn tty_col() -> c_int;
        /// 终端列数(TIOCGWINSZ);取不到返回 0。补全菜单布局用。
        pub fn tty_cols() -> c_int;
        pub fn poweroff() -> !;
        /// 系统复位(ACPI reset);与 POSIX reboot(4 参数)分开命名。
        pub fn system_reboot() -> !;
        pub fn devmgr_lookup(name: *const c_char) -> c_long;
        pub fn devmgr_attach(shm: u64) -> c_long;
        pub fn redoxfs_resize(new_size: u64) -> c_long;
        pub fn pty_alloc(path: *mut c_char, max_len: size_t, flags: c_uint) -> c_int;
        pub fn pty_query(buf: *mut c_char, max_len: size_t) -> c_int;
        /// 会话锁（SYS_SESSION_LOCK=763）：op 0 = 查询(0/1)，1 = 锁定，2 = 解锁(root)。
        pub fn session_lock(op: c_uint) -> c_int;
        pub fn console_write(buf: *const u8, len: usize) -> isize;
        /// SGR blink 心跳:500ms 翻转可见相位;返回 1=重绘过。
        pub fn console_blink() -> isize;
        /// 当前 UCR 网格尺寸(tty 同步 pty winsize)。
        pub fn console_size(cols: *mut u16, rows: *mut u16) -> isize;
        /// 取走 DSR/DA 回复字节;tty 写回 pty master。
        pub fn console_reply(out: *mut u8, len: usize) -> isize;
        /// 回滚当前屏视图(pages/lines 正数=更早)。
        pub fn console_scroll(pages: i32, lines: i32) -> isize;
        /// 鼠标事件;返回 1=上报序列已排队,2=选区完成需复制。
        pub fn console_mouse(x: u16, y: u16, btn: u8, dz: i8) -> isize;
        /// 显示/隐藏鼠标指针(鼠标开关)。
        pub fn console_pointer_visible(on: i32) -> isize;
        /// 指针上屏(本轮鼠标报表排空后调用一次)。
        pub fn console_pointer_sync() -> isize;
        /// 键盘选区(0 左 / 1 右 / 2 行首 / 3 行尾 / 4 取消 / 5 全选)。
        pub fn console_selection_key(op: u8) -> isize;
        /// 取选区文本。
        pub fn console_selection_copy(out: *mut u8, len: usize) -> isize;
        /// 剪切:清空选区格。
        pub fn console_selection_delete() -> isize;
        /// 内部剪贴板(当前 + 历史)。
        pub fn clipboard_set(data: *const u8, len: usize) -> c_int;
        pub fn clipboard_get(out: *mut u8, len: usize) -> ssize_t;
        pub fn clipboard_clear() -> c_int;
        pub fn clipboard_history_count() -> c_int;
        pub fn clipboard_history_get(idx: usize, out: *mut u8, len: usize) -> ssize_t;
        pub fn clipboard_history_clear() -> c_int;
        pub fn clipboard_history_enabled() -> c_int;
        pub fn clipboard_history_set(enable: c_int) -> c_int;
        /// 内核维护 console 直写（SYS_console_write）：fbconsole 渲染器
        /// 未激活（返回 0）且 fd1 镜像失败时的最后兜底。与 `console_write`
        /// （用户态 fbconsole）不同，它只做内核 VGA/串口渲染。
        pub fn console_write_kernel(buf: *const u8, len: usize) -> isize;
        pub fn console_activate() -> isize;
        pub fn fb_info(out: *mut u8, len: usize) -> c_int;
        /// 761: 弹一个**已解码**键盘字节（和 tty 的 UTF-8 环同一份解码结果）。
        /// GUI 会话用这条，不要在用户态再维护一张 scancode 表。
        pub fn input_byte_pop() -> c_int;
        pub fn fb_blit(x: u32, y: u32, w: u32, h: u32, pixels: *const u32) -> c_int;
        /// 把扫描输出的 DMA 后备缓冲映射进本进程（仅显示属主），返回用户 VA。
        pub fn fb_map() -> usize;
        /// 像素已经在 framebuffer 里，只把这块矩形推给 GPU。
        pub fn fb_flush(x: u32, y: u32, w: u32, h: u32) -> c_int;
        /// §6.23 真零拷贝：把客户端 shm（cap fd）直接挂成 scanout 0 的源。
        /// 返回 0 成功；-95 = 区域散页（调用方退回 memcpy 路径）。
        pub fn scanout_bind(shm_fd: i64, stride: u32) -> c_int;
        /// 只把这块矩形从绑定的客户端缓冲推到宿主纹理（不读 framebuffer）。
        pub fn scanout_flush(x: u32, y: u32, w: u32, h: u32) -> c_int;
        /// 解绑：scanout 0 还给 framebuffer（调用方随后整屏重画）。
        pub fn scanout_unbind() -> c_int;
        /// §6.28 独立 GPU 可见缓冲：`op=0` 把 shm 挂成独立纹理（`wh` =
        /// `w|h<<32`、`desc` = `stride|format<<32`），返回 rid（>0）；
        /// `op=1` 推矩形；`op=2` 销毁。负值见 `abi::SYS_GBUF`。
        pub fn gbuf(op: u32, a: u64, b: u64, c: u64) -> c_int;
        /// 显示时钟：24B 出参（seq / period_ns / next_ns），见 abi 注释。
        pub fn fb_vblank(out: *mut u8, len: usize, period_ns: u64) -> c_int;
        /// 硬件光标平面：换位图（64×64、0xAARRGGBB，len 必须 16384）。
        /// 0 = 已换到平面；-1 = 没有平面（调用方用软件 sprite）。
        pub fn fb_cursor_img(buf: *const u8, len: usize, hot_x: u32, hot_y: u32) -> c_int;
        /// 硬件光标平面：只搬位置（visible=0 收起）。
        pub fn fb_cursor_move(x: u32, y: u32, visible: u32) -> c_int;
        /// 统一 framebuffer 渲染模块：挂接像素目标并直接落笔（Workbench 等
        /// 非 console 消费者；字形/合成仍由 libsystem 唯一实现）。
        pub fn fb_target_attach(px: *mut u32, w: u32, h: u32, stride: u32) -> c_int;
        pub fn fb_target_clear(color: u32);
        pub fn fb_fill_rect(x: c_int, y: c_int, w: c_int, h: c_int, color: u32);
        pub fn fb_text_draw(
            x: c_int,
            baseline: c_int,
            s: *const u8,
            len: usize,
            fg: u32,
            bg: u32,
        ) -> c_int;
        pub fn fb_text_measure(s: *const u8, len: usize) -> c_int;
        /// 等距格排版：每字符固定推进 `cell_w` 像素（终端/编辑器/任何网格）。
        pub fn fb_text_draw_cell(
            x: c_int,
            baseline: c_int,
            s: *const u8,
            len: usize,
            fg: u32,
            bg: u32,
            cell_w: c_int,
        ) -> c_int;
        pub fn fb_font_px() -> c_int;
        pub fn fb_set_font_px(px: f32);
        pub fn fb_takeover() -> c_int;
        /// `force != 0` 抢占现存显示属主(会话合成器启动用)。
        pub fn fb_takeover_ex(force: c_int) -> c_int;
        pub fn fb_release() -> c_int;
        pub fn font_warm() -> c_int;
        pub fn driver_register(name: *const c_char, class: c_uint) -> c_int;
        pub fn driver_heartbeat(slot: c_uint) -> c_int;
        pub fn driver_set_state(slot: c_uint, state: c_uint) -> c_int;
        pub fn devlist(buf: *mut u8, max: usize) -> i64;
        pub fn kmod_status(buf: *mut u8, cap: usize) -> i64;
        pub fn kmod_load(name: *const c_char) -> c_int;
        pub fn kmod_unload(name: *const c_char) -> c_int;
        pub fn kmod_bind(device: *const c_char) -> c_int;
        pub fn kmod_unbind(device: *const c_char) -> c_int;
        pub fn kmod_reset(device: *const c_char) -> c_int;
        pub fn events(buf: *mut u8, max: usize) -> i64;
        pub fn hb_age(slot: c_uint) -> i64;
        pub fn shm_create(name: *const c_char, pages: u64) -> i64;
        pub fn svc_register(which: u64, shm: u64) -> i64;
        pub fn svc_query(which: u64) -> i64;
        pub fn getprocs(buf: *mut u8, len: usize) -> i64;
        pub fn schedstat(pid: c_int) -> u64;
        pub fn last_sched(pid: c_int) -> u64;
        pub fn boot_log_dump(buf: *mut u8, len: size_t) -> ssize_t;
        pub fn vol_mount(disk: c_uint) -> c_int;
        pub fn vol_umount(name: *const c_char) -> c_int;
        pub fn vol_scan() -> c_int;
        pub fn vol_name(disk: c_uint, buf: *mut c_char, max: usize) -> c_int;
        pub fn pointer_poll() -> c_int;
        pub fn udrv_hid_read(kind: *mut u32, buf: *mut u8) -> c_int;
        pub fn udrv_input_inject(kind: c_uint, ptr: *const u8, len: usize) -> c_int;
        pub fn udrv_dbg_print(buf: *const u8, len: c_uint) -> c_int;
        pub fn mkfs(disk: c_uint, kind: c_int) -> c_int;
        // 2026-10-21: forma_mmap(len) 便捷声明已删(≡ POSIX mmap 匿名形态)。
        pub fn swapout() -> i32;
        pub fn port_create(rt_class: c_uint) -> i64;
        pub fn port_send(cap: i64, msg: *const u8, msg_len: usize, caps: *const u32, caps_len: usize) -> i64;
        pub fn port_recv(cap: i64, buf: *mut u8, buf_len: usize, caps: *mut u32, caps_len: usize) -> i64;
        /// 最近一次出队消息的发送者 pid（写入 `out`）。0 = 成功，-ESRCH = 无消息。
        pub fn port_peer(cap: i64, out: *mut u32) -> c_int;
        pub fn port_tryrecv(cap: i64, buf: *mut u8, buf_len: usize) -> i64;
        pub fn port_setopt(cap: i64, opt: c_uint) -> i64;
        pub fn port_accept(cap: i64, out_ptr: u64) -> i64;
        pub fn port_poll(cap: i64) -> i64;
        pub fn ioq_submit(ops_ptr: u64, count: u32, cqe_port_fd: u32) -> i64;
        pub fn blk_flush() -> i64;
        pub fn snap_create() -> i64;
        pub fn snap_list(buf: *mut u8, max: usize) -> i64;
        pub fn snap_restore(id: u64) -> i64;
        pub fn snap_delete(id: u64) -> i64;
        pub fn sig_create(init: c_uint) -> i64;
        pub fn sig_post(cap: i64) -> i64;
        pub fn sig_trywait(cap: i64) -> i64;
        pub fn ipc_shm_create(size: usize) -> i64;
        pub fn ipc_shm_map(cap: i64) -> i64;
        pub fn ipc_shm_unmap(cap: i64) -> i64;
        pub fn ipc_shm_get_attrs(cap: i64, out: *mut u8) -> i64;
        pub fn ipc_shm_create_ex(size: usize, attrs: c_uint) -> i64;
        pub fn ipc_shm_attrs_ex(cap: i64, out: *mut u8) -> i64;
        pub fn ns_create(name: *const u8) -> i64;
        pub fn ns_register(ns: i64, port_cap: i64) -> i64;
        pub fn ns_lookup(name: *const u8, out_cap: *mut u32) -> i64;
        pub fn ns_list(buf: *mut u8, len: usize) -> i64;
        pub fn ns_unregister(ns_cap: i64) -> i64;
        pub fn ns_register_named(ns: i64, name: *const u8, port: i64) -> i64;
        pub fn ns_lookup_in(ns: i64, name: *const u8, out: *mut u32) -> i64;
        pub fn ns_watch(watch_cap: i64, ns_filter: u32) -> i32;
        pub fn ns_set_info(ns: i64, name: *const u8, kind: u32, meta: *const u8, meta_len: usize) -> i32;
        pub fn port_recv_timeout(cap: i64, buf: *mut u8, buf_len: usize, caps: *mut u32, caps_len: usize, timeout_ms: u32) -> i64;
        pub fn shm_resize(shm_cap: i64, new_size: u64) -> i32;
        pub fn kstat(out: *mut u8) -> i32;
        pub fn proc_info(pid: u32, out: *mut u8) -> i32;
        pub fn proc_env(pid: u32, out: *mut u8, out_len: usize) -> i32;
        pub fn rtc_read(buf: *mut u8, buf_len: usize) -> i32;
        pub fn ns_list_ex(buf: *mut u8, buf_len: usize) -> i32;
        pub fn port_create_ex(rt_class: u32, flags: u32) -> i64;
        pub fn port_send_ex(cap: i64, msg: *const u8, msg_len: usize, caps: *const u32, caps_len: usize, band: u32) -> i64;
        pub fn cap_close(cap: i64) -> i64;
        pub fn cap_clone(cap: i64) -> i64;
        pub fn cap_get_type(cap: i64) -> i64;
        pub fn cap_clone_rights(cap: i64, rights: c_uint) -> i64;
        pub fn ptrace(request: u64, pid: u64, addr: u64, data: u64) -> i64;
        pub fn sigrestorer(addr: u64) -> c_int;
        // 用户态 PCI/IOMMU 驱动原语（root only）
        pub fn udrv_pci_info(vendor: u32, device: u32, index: u32, out: *mut u8) -> i64;
        pub fn udrv_domain_create(bdf: u32) -> i64;
        pub fn udrv_domain_create_ex(bdf: u32, flags: u32) -> i64;
        /// 设备所有权：devmgr 写策略（root），驱动 claim，owner/root release。
        pub fn udrv_device_grant(bdf: u32, driver: *const core::ffi::c_char) -> i64;
        pub fn udrv_device_claim(bdf: u32) -> i64;
        pub fn udrv_device_release(bdf: u32) -> i64;
        /// 热插拔授权：按 PCI 基类给该类所有设备写策略（devmgr bind 用）。
        pub fn udrv_device_grant_class(pci_class: u32, driver: *const core::ffi::c_char) -> i64;
        /// DMA 生命周期：free 撤用户映射 + 域映射 + 还帧；sync 在 x86 上为空操作。
        pub fn udrv_dma_free(va: u64, pages: u64) -> i64;
        pub fn udrv_dma_sync(va: u64, pages: u64) -> i64;
        pub fn udrv_mmio_map(bdf: u32, bar: u32, len: u64) -> i64;
        pub fn udrv_dma_alloc(pages: u64, bdf: u32, va: *mut u64, iova: *mut u64) -> i64;
        pub fn udrv_irq_subscribe(bdf: u32, port_fd: i64) -> i64;
        pub fn udrv_pci_cfg_read(bdf: u32, off: u32, width: u32) -> i64;
        pub fn udrv_pci_cfg_write(bdf: u32, off: u32, width: u32, value: u32) -> i64;
        pub fn net_res_deliver(ptr: *const u8, len: usize) -> i64;
        pub fn sched_setscheduler(pid: c_int, policy: c_int, param: *const c_int) -> c_int;
        pub fn sched_getscheduler(pid: c_int) -> c_int;
        pub fn sched_getparam(pid: c_int, param: *mut c_int) -> c_int;
        // libc crate 移植身份探测(实现见 libsystem.so,当前 189)。
        // 2026-10-21 收编:此前 stdhello 手抄 extern,统一走本声明层。
        pub fn libc_version_patch() -> u32;
    }
}

// ---------------------------------------------------------------------------
// util — 用户态系统程序公共小工具(单一实现源)。
//
// 2026-10-21 统一精简:此前 put_str/put_u64/now_ms/sleep_ms 在
// init/devmgr/sysmgr/netstack/login/sh 各自手抄一份,实现漂移
// (基准时钟、sleep 语义各自为政);全部收编到此处。
// ---------------------------------------------------------------------------
pub mod util {
    /// 写 stdout(失败忽略——早期启动/串口受限场景的尽力输出)。
    pub fn put_str(s: &str) {
        unsafe {
            let _ = libc::write(1, s.as_ptr() as *const libc::c_void, s.len());
        }
    }

    /// 十进制输出 u64。
    pub fn put_u64(v: u64) {
        if v == 0 {
            put_str("0");
            return;
        }
        let mut buf = [0u8; 20];
        let mut n = v;
        let mut i = 19usize;
        while n > 0 {
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
            i -= 1;
        }
        put_str(core::str::from_utf8(&buf[i..]).unwrap_or("?"));
    }

    /// 单调时钟毫秒(CLOCK_MONOTONIC)。
    pub fn now_ms() -> u64 {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe {
            libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
        }
        ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
    }

    /// 睡 n ms(nanosleep;中断剩余不补睡)。
    pub fn sleep_ms(ms: u64) {
        let ts = libc::timespec {
            tv_sec: (ms / 1000) as i64,
            tv_nsec: ((ms % 1000) * 1_000_000) as i64,
        };
        unsafe {
            libc::nanosleep(&ts, core::ptr::null_mut());
        }
    }
}

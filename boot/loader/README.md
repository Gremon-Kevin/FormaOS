# forma-boot — FormaOS UEFI Bootloader

纯 Rust 编写的 UEFI 引导程序。支持 PIE 内核加载、F12 启动菜单、GOP 图形显示。

## 启动流程

```
GOP 初始化 → 绘制 FormaOS logo → F12 菜单（framebuffer 渲染）→ 状态显示 → 加载 PIE 内核 → [跳转]
```

所有界面显示在 framebuffer 上（8x16 像素字体），错误码和结果也打印在画面中。

## BootInfo 协议（传给内核）

```rust
#[repr(C)]
struct BootInfo {
    target: u8,      // 0=gui, 1=tty, 2=vga
    fb_base: u64,    // framebuffer 物理基址
    fb_size: u64,    // framebuffer 大小（字节）
    fb_width: u32,   // framebuffer 宽度（像素）
    fb_height: u32,  // framebuffer 高度（像素）
}
```

## 启动目标（F12 菜单，2 秒超时默认 GUI）

| 目标 | 用途 |
|------|------|
| **GUI**（默认） | winserver + Iced 桌面 |
| **维护模式 (TTY)** | ttyd 全屏终端 |
| **急救模式 (VGA)** | VGA 文本 shell |

## 内核加载

- 仅支持 **PIE (ET_DYN)** 内核
- 任意地址分配，应用 `R_X86_64_RELATIVE` 重定位
- 传 `BootInfo { target, fb_base, fb_size, fb_width, fb_height }`

## 构建

```bash
rustup target add x86_64-unknown-uefi
cargo build --target x86_64-unknown-uefi
```

产物：`target/x86_64-unknown-uefi/debug/forma-boot.efi`

## 测试

```bash
# 1. 创建 ESP 目录
mkdir -p esp/EFI/FormaOS esp/EFI/BOOT
cp target/x86_64-unknown-uefi/debug/forma-boot.efi esp/EFI/FormaOS/BOOTX64.EFI
cp esp/EFI/FormaOS/BOOTX64.EFI esp/EFI/BOOT/BOOTX64.EFI

# 2. 复制 PIE 内核（编译成 ET_DYN）
cp kernel.elf esp/EFI/FormaOS/kernel.elf

# 3. QEMU + OVMF 启动
qemu-system-x86_64 \
  -pflash ovmf/OVMF.fd \
  -drive file=fat:rw:esp,format=raw \
  -m 256M -display sdl -serial stdio
```

## 项目结构

```
src/
├── main.rs      — 入口，启动流程
├── display.rs   — GOP 图形（logo + framebuffer）
├── menu.rs      — F12 启动菜单
├── bootinfo.rs  — BootInfo 协议
└── loader.rs    — PIE 内核加载器
docs/
└── bootloader-design.md
ovmf/OVMF.fd     — UEFI 固件（测试用）
```

## 依赖

- `uefi` 0.30 — UEFI 协议
- `log` 0.4 — 日志

## 设计文档

详见 `docs/bootloader-design.md`。
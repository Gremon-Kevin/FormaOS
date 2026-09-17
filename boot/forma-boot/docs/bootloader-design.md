# FormaOS UEFI Bootloader 设计规范

> **版本**: 2.0
> **状态**: 设计规范
> **适用**: FormaOS `forma-boot` — 纯 Rust UEFI 引导程序
> **设计原则**: 能用 Rust 就用 Rust，完全抛弃 BIOS

---

## 目录

1. [概述](#1-概述)
2. [现状与动机](#2-现状与动机)
3. [总体架构](#3-总体架构)
4. [启动流程](#4-启动流程)
5. [BootInfo 协议](#5-bootinfo-协议)
6. [磁盘与文件布局](#6-磁盘与文件布局)
7. [关键组件](#7-关键组件)
8. [与 macOS 的对比](#8-与-macos-的对比)
9. [实施顺序](#9-实施顺序)

---

## 1. 概述

FormaOS 的 UEFI 引导程序，用 **Rust** 编写，完全替代现有的 BIOS 汇编引导。

- **语言**: 纯 Rust（`uefi` crate）
- **固件**: UEFI（仅，抛弃 BIOS）
- **文件系统**: 只读 ESP（FAT32），不依赖根文件系统
- **启动交互**: 默认进 GUI，按 F12 弹出选择菜单

---

## 2. 现状与动机

### 2.1 当前 bootloader 的限制

现有 `boot/` 下的引导程序存在结构性缺陷，故以新设计整体替代：

| 问题 | 现状 | 影响 |
|------|------|------|
| 汇编编写 | stage1 (MBR) + stage2 (7 扇区) | 难以维护，无法做复杂逻辑 |
| 固定 LBA | 内核在扇区 8-511 | 内核 ≤252 KiB，不读文件系统 |
| 无 UEFI | 纯 BIOS Int 13h | 真实硬件（现代 PC）基本无法启动 |
| 无模式选择 | 无菜单 / 无配置 | 无法选择 GUI/TTY/VGA |

### 2.2 动机

1. **Rust 化**：全栈统一
2. **现代化**：抛弃 BIOS，全面转向 UEFI + GPT
3. **解耦文件系统**：bootloader 只读 ESP（FAT32），不绑定根文件系统
4. **启动体验**：默认进 GUI，F12 选择 GUI/TTY/VGA

---

## 3. 总体架构

```
┌──────────────────────────────────────────────────────┐
│ ESP (FAT32, UEFI 原生直读)                           │
│ └── /EFI/FormaOS/                                    │
│     ├── BOOTX64.EFI     ← 纯 Rust UEFI Bootloader    │
│     └── kernel.elf      ← 内核                       │
├──────────────────────────────────────────────────────┤
│ Bootloader (纯 Rust, uefi crate)                     │
│  ├─ 初始化 UEFI 服务                                 │
│  ├─ 初始化 GOP（framebuffer）                        │
│  ├─ 检测 F12 → 菜单 (GUI/TTY/VGA)                   │
│  ├─ 读 kernel.elf                                    │
│  ├─ ExitBootServices                                 │
│  └─ 跳内核，传 BootInfo                              │
├──────────────────────────────────────────────────────┤
│ 内核 (读 BootInfo.target)                            │
│  ├─ gui → 启动 winserver (桌面)                      │
│  ├─ tty → 启动 ttyd (图形全屏终端)                   │
│  └─ vga → 启动 VGA 文本 shell                        │
└──────────────────────────────────────────────────────┘
```

---

## 4. 启动流程

```
启动
 │
 ├─ 初始化 UEFI 服务
 ├─ 初始化 GOP（最高分辨率）
 ├─ 填充背景色（logo 占位）
 │
 ├─ 检测键盘（2 秒超时）
 │   ├─ 无按键 → 默认 GUI
 │   └─ 按 F12 → 弹出菜单
 │        ├─ GUI（默认）
 │        ├─ 维护模式 (TTY)
 │        └─ 急救模式 (VGA)
 │
 ├─ 读 /EFI/FormaOS/kernel.elf
 ├─ ExitBootServices
 └─ 跳内核，传 BootInfo { target }
```

---

## 5. BootInfo 协议

Bootloader 通过一个结构体把启动信息传给内核：

```rust
#[repr(C)]
struct BootInfo {
    target: u8,      // 0=gui, 1=tty, 2=vga
    fb_base: u64,    // framebuffer 物理基址
    fb_size: u64,    // framebuffer 大小
    fb_width: u32,   // framebuffer 宽度
    fb_height: u32,  // framebuffer 高度
}
```

`target` 由 F12 菜单选择决定，默认 GUI。

---

## 6. 磁盘与文件布局

**只支持 GPT**，不再支持 MBR（UEFI 规范要求）。

```
磁盘 (GPT 唯一)
├─ 分区 1: ESP (FAT32)     ← Bootloader + 内核
└─ 分区 2: 根文件系统        ← RedoxFS / ext4 / Btrfs / 其他
```

### ESP 文件布局

```
ESP (FAT32)
└── /EFI/
    └── /FormaOS/
        ├── BOOTX64.EFI     ← Bootloader (纯 Rust)
        └── kernel.elf      ← 内核
```

---

## 7. 关键组件

### 7.1 UEFI 应用骨架

```rust
#[entry]
fn efi_main(image: Handle, mut system_table: SystemTable<Boot>) -> Status {
    uefi::helpers::init(&mut system_table).unwrap();
    // 启动逻辑
}
```

### 7.2 读 ESP 文件

利用 UEFI 原生 FAT32 支持，`uefi` crate 的 `FileSystem` 直接读文件。

### 7.3 加载内核 ELF

- 解析 ELF64 `PT_LOAD` 段
- 映射到内存（处理 PIE + 动态重定位）
- 清除 BSS
- 记录入口地址

### 7.4 显示层

GOP framebuffer 初始化，BGR 像素格式，深蓝色背景。

- 8x16 像素字体渲染 "FormaOS" logo（居中）
- F12 菜单直接渲染到 framebuffer（高亮选中项，↑↓选择，回车确认）
- 加载状态、错误信息、入口地址全部显示在画面上

---

## 8. 与 macOS 的对比

| 维度 | FormaOS | Intel Mac |
|------|---------|-----------|
| 默认启动 | 直接进 GUI | 直接进登录界面 |
| 启动管理器 | 按 F12 弹菜单 | 按 Option 弹 Startup Manager |
| 单用户 | 维护模式 (TTY) | Cmd+S |
| 安全模式 | 急救模式 (VGA) | Shift |

---

## 9. 实施顺序

### 阶段 1：最小 UEFI 引导 ✅

- [x] 搭建 `forma-boot` 项目（`uefi` crate 骨架）
- [x] 在 QEMU + OVMF 启动
- [x] 读 ESP 文件
- [x] GOP 初始化 + F12 菜单
- [x] 绘制 FormaOS logo
- [x] BootInfo 含 framebuffer 信息

### 阶段 2：内核加载 ✅（除跳转）

- [x] 读 `/EFI/FormaOS/kernel.elf`，解析 ELF
- [x] PIE (ET_DYN) 任意地址加载
- [x] 应用 `R_X86_64_RELATIVE` 重定位
- [ ] ExitBootServices → 跳内核（待实现）
- [x] BootInfo 传递结构定义

### 阶段 3：内核改造

- [ ] 内核入口改为接收 `BootInfo`（需内核侧配合，不属 bootloader）
- [ ] 内核编译为 PIE (ET_DYN)（需内核侧配合）
- [ ] 内核读 `BootInfo.target` 决定启动 winserver / ttyd / VGA shell

---

## 附录：QEMU 测试命令

```bash
qemu-system-x86_64 \
  -pflash ovmf/OVMF.fd \
  -drive file=fat:rw:esp,format=raw \
  -m 256M -display sdl -serial stdio
```
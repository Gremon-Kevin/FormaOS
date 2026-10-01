# Spec: 存储宗卷体系 + USB 主机栈 + HID 输入架构（2026-10）

> 状态：v1.0 已评审（用户拍板四项关键决策，见 §0）。分 Phase 实施，每 Phase 独立提交与验证。

## 0. 已拍板决策

| # | 决策 | 用户拍板 |
|---|---|---|
| D1 | USB 大容量存储盘（BBB/UAS）**属于本期**"新磁盘设备自动挂载 /Volumes"范围 | 是，同期做 |
| D2 | "硬件光标设备"= **鼠标（指点设备）**，devmgr 定位类似 Windows 设备管理器；屏幕呈现由内核 framebuffer 软件光标承担（GPU cursor plane 后议） | 是 |
| D3 | PS/2 代码删除时机 = **USB 键盘可用并验证后**；过渡期 PS/2 是测试主力 | 是 |
| D4 | 输入架构：键盘/鼠标是 **devmgr 管理的普通内核设备**——内核驱动解码并发布事件环（kbdout 等），无独立用户态输入进程（推翻早先"macOS 分层"提案，用户改主意） | 是 |
| D5 | 文件系统用 crates.io 现成实现：FAT32 用 `fatfs` crate（no_std+alloc，含 format）；exFAT 视 crate 成熟度，无够格 R/W 实现则推迟 | 补充确认 |
| D6 | 不自研 PS/2 键盘增强；鼠标呈现先软件光标 | 补充确认 |

## 1. 目标（用户原话转述）

1. mkfs / mount / unmount 工具；所有新磁盘设备经 devmgr 自动挂载到 `/Volumes`；用户可改名 `/Volumes` 中的宗卷。
2. 新支持 FAT32、exFAT 文件系统，可读可写。
3. 支持 USB 设备；键盘设备与鼠标（指点）设备全部迁移到 USB。
4. 彻底终结 keybdmgr；keyboard 是 devmgr 管理下的一个设备（从属关系）。

## 2. 架构

### 2.1 存储栈

```
用户态:  mkfs / mount / unmount / mv(卷改名)      POSIX 路径
──────────────────────────────────────────────────────────
内核 VFS: 挂载表 (mount path → Volume)  最长前缀分派
          Volume { kind: RedoxFS|FAT32|ExFAT, disk, start_lba, size, name }
          /Volumes/<name> 挂载点;卷名=FS label 或 diskN;改名持久化到盘上 label
──────────────────────────────────────────────────────────
块层:     每宗卷一个 BlockDevice 句柄 {disk_id, lba_off, blocks}
          (blkcache 从全局单盘单例 → per-Volume 实例化)
──────────────────────────────────────────────────────────
驱动:     AHCI(现有) + USB MSC(BBB 先行,UAS 后置)  ← devmgr 设备表
```

- **多盘**：AHCI 枚举 N 个 port；QEMU 测试加第二块盘。无分区表（整盘一个卷）——分区表（GPT/MBR）后议。
- **/Volumes 挂载**：boot 时枚举到的非根盘自动挂载（FAT 卷取 label，无 label `diskN`）；运行时 devmgr 热插拔事件触发挂/卸。
- **改名**：`mv /Volumes/old /Volumes/new` → `SYS_VOL_RENAME`（写回 FS label；FAT 写 BPB 卷标项）。仅 root。
- **工具**：`mkfs -t redoxfs|fat32 <disk>`、`mount <disk> [/name]`、`unmount <path>`；syscall 面 `SYS_FS_MKFS/MOUNT/UMOUNT/VOL_RENAME`（磁盘访问需 root，走能力位）。
- **崩塌面**：RedoxFS 根卷从全局单例 `REDOX` 重构为 per-Volume 实例（`redoxfs_fs.rs` 的最大重构点）；FAT32 经 `fatfs` crate 挂进同一 Volume 接口。

### 2.2 USB 主机栈（xHCI only）

```
PCI 枚举 xHCI controller(qemu-xhci) → 运行时寄存器/门铃/事件环
  → 设备枚举: SET_ADDRESS / GET_DESCRIPTOR / 配置
  → class 驱动: HID(boot keyboard / boot mouse) + MSC(BBB 先行)
  → 热插拔: 端口状态变更事件 → devmgr 设备表(attach/detach) → /Volumes 自动挂卸
寄存器/TRB/事件环结构定义用 xhci crate;调度逻辑自研。
```

- MSC 用 **Bulk-Only Transport (BBB)** 先行（简单、QEMU usb-storage 即此协议）；UAS 后置。
- 设备模型：每个 USB 设备在 devmgr 设备表占位（class、状态、心跳同现有模型）。

### 2.3 输入栈（键盘=devmgr 管理的普通设备，D4 修订版）

```
内核设备驱动(解码+事件环发布):
  ps2kbd(内核,现有)  /  usbkbd、usbmouse(P5,内核 xHCI HID 驱动)
  → 解码后的输入字节/事件写内核创建的 SHM 事件环
      键盘: "kbdout" 环(布局与现协议一致,head@0 tail@4 cap@8 data@16)
      鼠标: "mouseout" 环(按键/相对位移事件)
  → 设备在 devmgr 设备表占位(kernel=1),从属关系与其它设备一致
用户态:  tty 直读 kbdout(零改动);光标由内核 framebuffer 软件光标绘制
```

- **keybdmgr 删除**；解码表（US QWERTY）自 keybdmgr 迁入内核 keyboard 驱动。
- 无用户态输入事件层（早先 macOS 分层提案作废）。
- PS/2 过渡期保留现状形态，USB 键盘验证后整体删除（D3）。

### 2.4 删除清单（Phase 7，D3 触发时）

- PS/2: kbdchan、8042 端口路径、IRQ1/8259 键盘掩码、keyboard.rs 解码表（迁移后）
- keybdmgr 包、services.conf 条目、devmgr on-demand bind

## 3. Phase 划分（每 Phase = 一次提交 + QEMU 验证）

| Phase | 内容 | 验收 |
|---|---|---|
| P1 | 多盘块层重构 + 挂载表 + /Volumes 自动挂载 + mkfs/mount/unmount/改名（RedoxFS 宗卷） | 双盘启动：/Volumes/disk1 出现；mkfs 后挂载、读写、改名、卸载全通 |
| P2 | FAT32 R/W（fatfs crate）+ mkfs.fat32 + FAT 卷自动挂载/改名 | FAT 宗卷创建/读/写/重启后数据仍在 |
| P3 | 键盘=devmgr 普通内核设备：内核解码→kbdout 环；keybdmgr 删除 | 键盘输入全链路（shfeat）在内核解码路径下通过 |
| P4 | xHCI 骨架：PCI 枚举、事件环、设备枚举、SET_ADDRESS | 枚举出 qemu-xhci 与挂载的 USB 设备描述符（串口日志） |
| P5 | USB HID keyboard + mouse；PS/2→HID 事件适配器 | USB 键盘全链路打字（shfeat）；鼠标事件流可见 |
| P6 | USB MSC(BBB)；USB 盘热插拔 → devmgr → /Volumes 自动挂卸 | USB 盘 mkfs/挂载/读写/拔插 |
| P7 | exFAT（视 crate）；删 PS/2 + 删过渡适配器 | 全量回归绿 |

## 4. 风险与已知坑

- blkcache 单盘假设贯穿 redoxfs_disk/FormaDisk/快照日志——per-Volume 化是 P1 最大暗礁；快照功能先限定根卷。
- fatfs crate 的 no_std 特性面、时间源（需要注入 RTC）与分配器需求要 P2 首日验证。
- xHCI 在 TCG 下的中断/门铃时序与真机不同，事件环轮询兜底必备。
- 测试:QEMU 需加第二块盘(P1)与 usb-kbd/usb-mouse/usb-storage(P5/P6)——testlib 参数集中改。
- 长文件名 UTF-16↔UTF-8 在 FAT32 边界必须无损转换（含非法 UTF-16 代理对的容错）。

## 5. 兼容性不变量

- syscall ABI：新增 FS 管理 syscall 走 Forma 原生区段（不占用 BSD 号）。
- 现有 RedoxFS 根卷路径、盘布局、用户地址布局不变。
- tty 消费 kbdout 的协议不变（P3 之后仍兼容）。

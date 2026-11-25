# 安全模型（v1）

状态：2026-10-26 落地。本文是 `kernel/src/security.rs`、`kernel/src/security/sandbox.rs`、
`kernel/src/syscall/sys_security.rs` 的权威说明。修改安全语义前先读本文。

## 1. 分层

```
身份/DAC        Credentials (ruid/euid/suid + rgid/egid/sgid + groups)
                vfs::check_access → security::allows
能力            Process.caps: Vec<CapEntry>（fd = cap 索引）
                CapEntry { object, rights }
沙箱            Process.sandbox: SandboxPolicy（单调收紧）
                Process.privilege_locked: bool
审计            audit.rs 环形缓冲（按 AUDIT_* 过滤）
随机            security/entropy.rs ChaCha20（SYS_GETRANDOM）
硬件加固        CR4.SMEP + SMAP + KPTI（均已启用）
```

安全决策的单一口径：

- **文件持久对象**：Unix DAC（`security::allows`），root 绕过；`/System` 另有
  `system_write` 维护位。
- **fd/设备/IPC 对象**：`CapEntry.rights`。打开/创建时授予，`cap_restrict`
  只能删除，不能增加。
- **进程级限制**：`SandboxPolicy` 与 `privilege_locked`，fork/exec 继承，不可撤销。

## 2. 能力权限

`shared/abi/src/security.rs` 定义：

| 位 | 含义 |
|---|---|
| `CAP_READ` | 读/接收数据 |
| `CAP_WRITE` | 写/发送数据、修改对象状态 |
| `CAP_MAP` | 映射共享内存 |
| `CAP_TRANSFER` | 可复制到其他进程（port cap / cap_grant） |
| `CAP_DUP` | 本进程内 dup/fork 复制 |
| `CAP_NONBLOCK` | fd 标志（非权限） |
| `CAP_CLOEXEC` | fd 标志（非权限） |

授予规则：

- `open/openat`：按 `O_RDONLY/O_WRONLY/O_RDWR` 派生 READ/WRITE；
  始终授予 `DUP|TRANSFER`。
- `pipe`：读端 `READ|DUP`，写端 `WRITE|DUP`。
- `port_create`/`signal_create`/`shm_create`/`ns_create`：创建者获得对应
  读写/映射/传输/复制位。
- `socket`/`pty`/`timerfd`：创建者获得 READ|WRITE（timerfd 另加 DUP）。

强制点：

| 操作 | 需要的权限 |
|---|---|
| `read()`（File/Pty/Socket/PortRecv/TimerFd/Stdin） | `CAP_READ` |
| `write()`（File/Pty/Socket/PortSend/Stdout/Stderr） | `CAP_WRITE` |
| `send/recv`（socket） | `CAP_WRITE`/`CAP_READ` |
| `mmap` 文件映射 | `CAP_READ`/`CAP_WRITE`（按 prot） |
| `shm_map` | `CAP_MAP` |
| `port_send`/`port_recv` | `CAP_WRITE`/`CAP_READ` |
| `signal_post`/`signal_wait` | `CAP_WRITE`/`CAP_READ` |
| `ns_register`/`ns_lookup` | `CAP_WRITE`/`CAP_READ` |
| `timerfd_settime` | `CAP_WRITE` |
| `dup`/`dup2`/`F_DUPFD` | `CAP_DUP` |
| `ftruncate` | `CAP_WRITE` |
| `SYS_UDRV_*` 硬件原语（域/MMIO/DMA/IRQ/配置空间） | 该 BDF 的 claim owner（root 是调试例外） |
| `DEVICE_GRANT` / `DEVICE_GRANT_CLASS`（设备策略） | root（devmgr 是唯一匹配者） |
| HID 报表 / 输入注入 | HID 类能力 `0xFE0C` 的 claim owner |
| `NET_RES_DELIVER` | 拥有 PCI 基类 0x02（网络）设备的 claim owner |

缺失权限时，文件/管道/socket 返回 `EACCES`，IPC 对象返回 `EPERM`。

## 3. 能力管理 syscall

| 号 | 调用 | 语义 |
|---|---|---|
| 855 | `cap_query(fd, out)` | 写 16B `{type:u32, rights:u32, reserved:u64}` |
| 851 | `cap_restrict(fd, mask)` | 只保留 `mask` 中的权限；CLOEXEC/NONBLOCK 保留 |
| 854/852 | `cap_transfer/cap_grant(fd, pid, out_fd)` | 向目标进程安装副本；需 `CAP_TRANSFER`；非 root 仅同 euid；目标 privilege_locked 拒绝 |
| 853 | `cap_revoke(fd)` | 关闭本进程内所有指向同一对象的 cap（跨进程撤销未实现） |

类型码（`CAP_TYPE_*`）：0 none、1 PortSend、2 PortRecv、3 Signal、4 Shm、
5 Namespace、6 Sandbox、7 File、8 PtyMaster、9 PtySlave、10 TimerFd、
11 Socket、12 Stdin、13 Stdout、14 Stderr。

## 4. 沙箱

`SandboxPolicy { flags, max_fds, applied }`；`sandbox_create` 返回 token fd，
`sandbox_enter` 应用到调用进程。`tighten()` 只允许 OR flags / 取更小 max_fds。

| flag | 强制点 |
|---|---|
| `SB_PRIVILEGE_LOCKED` | setuid/setgid/setgroups、system_write、ptrace、cap_grant、exec 的 SUID/SGID |
| `SB_READONLY_FS` | 所有 FS 变更 syscall、`open/openat` 的写/创建/截断、snapshot/blk_flush |
| `SB_NO_EXEC` | `execve`、`mmap/mprotect` 的 PROT_EXEC、RTLD 映射/进入 |
| `SB_NO_NET` | socket/connect/bind/listen/accept/send/recv/... |
| `SB_NO_DEV` | 打开 `/dev`、`/sys`；openat 的 dirfd 位于 `/dev`/`/sys` |
| `SB_NO_RAWIO` | pty/fb/console/udrv/devmgr/vol/mkfs 等设备与原始 I/O |
| `max_fds` | `alloc_fd`/`alloc_cap` 的额外 fd 上限（不计 stdio 0/1/2） |

策略继承：`fork` 复制 `Process.sandbox` 与 `privilege_locked`；`exec` 保留。
策略不可撤销；`sandbox_query_policy(-1, out)` 查询当前进程。

## 5. 凭据与 privilege_locked

- `privilege_drop(flags)`：不可逆。euid/egid/suid/sgid ← ruid/rgid，
  `system_write=false`，`privilege_locked=true`；`PRIV_DROP_GROUPS` 清补充组。
- `cred_get(out)`：112B 快照（三组 id、groups、umask、system_write、
  privilege_locked、sandbox flags）。
- `privilege_locked` 下所有 set*id/setgroups 返回 `EPERM`；exec 的 SUID/SGID
  被抑制；`cap_grant` 被拒绝。
- `SYS_SYSTEM_WRITE` 在 privilege_locked 下返回 `EPERM`。

## 6. 审计

环形 512 条，`AUDIT_ALL` 默认开启；`audit_set_filter` 按 class 过滤：

`AUDIT_DAC`、`AUDIT_CRED`、`AUDIT_CAP`、`AUDIT_SANDBOX`、`AUDIT_EXEC`、
`AUDIT_NET`。

- `audit_open(flags)`：root；`AUDIT_OPEN_FROM_START` 从 seq 1 开始，否则从当前末尾。
- `audit_read(buf, len)`：root；返回 96B 记录数组（seq/pid/uid/class/granted/
  op/obj/errno）。
- `/State/security/dac` 仍导出文本视图；`audit` 记录包含所有 class。

## 7. 随机

`SYS_GETRANDOM(buf, len, flags)` → `security/entropy.rs` 的 ChaCha20。
libsystem `getrandom()` 直接走该 syscall；旧 userspace LCG 已删除。
`GRND_NONBLOCK/GRND_RANDOM/GRND_INSECURE` 仅做参数校验（内核流始终就绪）。

## 8. 硬件/内核加固现状

- **SMEP 已启用**（`vmm::enable_smep`，CR4 bit 20）。
- **SMAP 已启用**：`vmm::detect_smap` 在 BSP 上置 CR4.SMAP，AP 在 `ap_main`
  里各自调用 `enable_smap_this_cpu`。用户内存访问全部经 `phys_win` 高端别名
  （不直接解引用用户 VA），所以 supervisor 访问用户页会被硬件挡住——回归
  `hello/shell/netdrv/udrvprobe/fpm/pagestress` 通过。
- **KPTI 已启用**（2026-11-24）：用户 CR3 只含用户子树 + 一棵共享的
  supervisor 入口白名单子树（入口代码/IDT/每核入口栈/GDT+TSS+IST/PerCpu
  块）；内核高半区直映射、低 1 GiB 恒等映射、MMIO 窗口都不在用户 CR3 里。
  入口先切内核 CR3，出口把 iret 帧复制到每核入口栈后切回 `ucr3` 再 iretq。
  代价是每次进入/离开内核各一次 CR3 写（PCID 保留用户 TLB）。
- **驱动身份与设备能力**：netdrv/usbdrv 以专用 uid（21/22）运行；`SYS_UDRV_*`
  不再按 `uid==0` 授权，而是 devmgr 写策略 → 驱动 `DEVICE_CLAIM`（进程名 +
  exe basename 校验）→ 硬件原语只认 claim owner。HID 类能力（`0xFE0C`）单独
  授权；能力命名空间不是真实设备，域/MMIO/DMA/IRQ/配置空间一律拒绝。root
  保留调试/管理例外。
- **驱动登记表**（`SYS_DEVMGR_DRIVER_REGISTER/SET_STATE/HEARTBEAT`）只承载
  devmgr 展示与心跳，不授予硬件；槽位只能由注册者改状态/心跳/注销；名字与
  设备策略冲突时只有服务本体（name + exe）能登记。
- `.kmod` 为 **Ed25519 签名清单**（`/System/drivers/kernel/kmods.manifest.sig`，公钥
  编译期嵌入）：清单缺失/无效时拒绝装载所有模块；镜像按 ELF 段权限映射（W^X），
  卸载 fail-closed。主机控制器仍是 ring-0（按 macOS 定案，见 MODULE-TREE §2.4）。
- 无 MAC/LSM/seccomp；沙箱是进程级自愿限制，不是内核强制隔离。

## 9. 已知边界（v1 明确不做）

1. `cap_revoke` 只撤销本进程；跨进程撤销需要对象代际/全局扫描。
2. `cap_grant` 允许同 euid 进程间注入 fd；这是能力模型选择，不是 DAC 绕过。
3. `AUDIT_NET` 尚未产生事件（socket 数据面未埋点）。
4. `SB_NO_EXEC` 不是 JIT 沙箱：已映射的可执行页仍可执行；它阻止新的
   exec/RTLD/PROT_EXEC 映射。
5. 沙箱路径规则只覆盖 `/dev`、`/sys` 与 FS 写操作，没有 per-path allowlist。
6. MAC/LSM 是下一阶段工作；SMAP、KPTI、模块签名已启用。
7. 跨核 TLB shootdown 与 PCID 回绕冲刷已由 V11 补齐（`mm/tlb.rs`：0xF1 IPI +
   epoch + 回绕前整表冲刷）；剩余内存安全项是运行期内核页表写入的 `invlpg`
   审计（NOFLUSH 优化的前置，见 MODULE-TREE V16）。

# FormaOS GDB Stub 设计规划

## 1. 目标

为 FormaOS 提供远程 GDB 调试能力，覆盖：
- 内核态：断点、单步、读写内存/寄存器、崩溃现场检查
- 用户态：调试 ELF 程序（含 dynlinker 加载的 std 程序）
- 混合内核语义：#PF/#GP/#BP/#DB 异常自动停住并进入 GDB 会话

调试器侧用标准 `gdb`（x86_64），通过 `target remote` 连接，无需自制工具。

## 2. 传输层

| 通道 | 用途 | 实现 |
|------|------|------|
| 串口 COM1 | 内核早期调试、QEMU `-serial stdio` 重定向到 gdbserver | UART 轮询收发，无中断依赖 |
| UDP/TCP | 网络可用后远程调试 | 走 port/socket 子系统（P3 后接） |

第一阶段只做串口通道（QEMU `-gdb tcp::1234` 实际走串口重定向）。

## 3. RSP 协议子集

实现 GDB Remote Serial Protocol 的核心子集：

### 必须实现
| 包 | 方向 | 含义 |
|----|------|------|
| `g` | host→target | 读全部寄存器 |
| `G` | host→target | 写全部寄存器 |
| `m addr,len` | host→target | 读 len 字节内存 |
| `M addr,len:data` | host→target | 写 len 字节内存 |
| `?` | host→target | 当前停住原因 |
| `c [addr]` | host→target | continue |
| `s [addr]` | host→target | single step |
| `Z0,addr` | host→target | 设 INT3 软件断点 |
| `z0,addr` | host→target | 清 INT3 软件断点 |
| `Z1,addr` | host→target | 设硬件断点（DR0-DR3） |
| `k` | host→target | kill |

### 寄存器映射（x86_64）
GDB 标准帧：rax, rbx, rcx, rdx, rsi, rdi, rbp, rsp, r8-r15, rip, eflags, cs, ss, ds, es, fs, gs。

内核 trap frame 已有这些寄存器（IDT stub 保存），gdb stub 直接序列化。

## 4. 异常钩入点

现有 IDT 向量表（`idt.rs`）已注册：
- `#PF` (14)：page fault
- `#GP` (13)：general protection
- `#BP` (3)：INT3 断点
- `#DB` (1)：single-step / hardware breakpoint

钩入策略：
1. **编译期开关**：`CONFIG_GDB_STUB` feature，关时走原崩溃路径（crash dump + halt）
2. **开启时**：#BP/#DB/#PF/#GP handler 在打印 crash dump 后，不停机，而是进入 `gdb_enter(exception_frame)`
3. `gdb_enter` 初始化 RSP 状态机，等待 host 命令

## 5. 断点管理

### 软件断点（INT3）
- 内核维护一个断点表：`Vec<(u64 original_byte, u8 saved)>`
- 设断点：保存原字节 → 写 `0xCC`
- 清断点：恢复原字节
- 地址范围校验：不能断点内核只读区、用户态页表未映射区

### 硬件断点（DR0-DR3）
- x86_64 提供 4 个硬件断点寄存器
- 在 `gdb_enter` 时从 DR 读，写回 DR
- 不依赖 CR0.TS 等复杂状态

## 6. 用户态 vs 内核态隔离

混合内核关键约束：
- 内核断点（Z0/Z1）只在内核态 RIP 命中时停
- 用户态断点：走 pty/tty 子系统的 ptrace 接口（P3 后），不直接复用内核 stub
- 第一阶段：gdb stub 只调试内核；用户态调试等 ptrace 子系统

## 7. 集成步骤（里程碑）

### M1：最小串口 stub（本次规划）
- `gdbstub.rs` 模块：UART 收发 + RSP 解析状态机
- 实现 `g`/`G`/`m`/`M`/`?`/`c`/`s`/`Z0`/`z0`
- #BP/#DB handler 钩入
- QEMU `-gdb tcp::1234 -S` 启动验证

### M2：硬件断点 + 异常报告
- Z1/z1（DR0-DR3）
- `?` 包返回精确异常原因（SIGSEGV=11, SIGTRAP=5, SIGILL=4）

### M3：用户态 ptrace 接口
- ptrace(PTRACE_ATTACH) 走 pty 子系统
- 用户态断点不污染内核 stub

### M4：UDP 传输
- 走网络子系统，支持远程多机调试

## 8. 文件布局

```
src/modules/debug/
  gdbstub.rs      # RSP 状态机 + 包解析
  gdb_io.rs       # UART 读写抽象（串口/UDP 可替换）
  gdb_break.rs    # 断点表管理
```

## 9. 约束

- 不开 `CONFIG_GDB_STUB` 时零开销（`gdbstub` 模块编译为空）
- 不开时走原 crash dump + halt，行为不变
- 不阻塞调度：gdb stub 在异常上下文运行，期间调度器暂停（这是正常的，等于被调试状态）
- 不许改第三方源码：Rust std/redoxfs 不变
- 所有 I/O 走现有 UART driver，不直接操作端口

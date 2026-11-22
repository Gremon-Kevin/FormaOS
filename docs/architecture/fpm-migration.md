# FPM 迁出内核（D3 执行方案）

状态：2026-11-19。阶段 C1 已落地；C2/C3 需要 QEMU 回归，**在得到明确许可前不重建 rootfs 镜像**。
决策来源：`docs/architecture/MODULE-TREE.md` D3。

## 1. 目标边界

迁出完成后，内核里只剩两件事：

| 保留 | 理由 |
|---|---|
| `exec_gate(entry)`：入口签名 / manifest 哈希 / ABI 版本的**最终判定** | `exec` 是同步路径，不能等用户态服务；服务崩溃时也必须 fail-closed |
| 信任快照（boot 时由 fpmd 提供、内核只读缓存） | 避免每次 exec 做 Ed25519 验签，也避免内核持有注册表状态机 |

迁出到 `packages/fpm` 服务（`fpmd`）：

- registry 数据库、两阶段提交、事务日志
- manifest / JSON 解析
- 签名与文件 checksum 校验的**产生**（内核只消费结果）
- lease / reaper / dep_count / runtime binding
- `fpm` CLI 与 `SYS_BUNDLE_*` 的变更语义

## 2. 为什么不能一步搬（真实耦合点）

| 耦合 | 位置 | 处理方式 |
|---|---|---|
| 进程创建即登记 bundle 实例 | `process/process_table.rs:398` `lease::on_spawn` | 改为内核向 fpmd 端口投递 `SPAWN(pid, ppid, instance)`；内核维持一个有界队列，队列满则拒绝 exec（fail-closed） |
| 进程退出触发 detach + reaper | `process/process_table.rs:468-470` | 同上，投递 `EXIT(pid, instance)`；reaper 在 fpmd 内执行 |
| 每进程 `bundle_policy` | `process/process_types.rs:647` | 策略快照在 exec 时随 `exec_gate` 结果一起拷入内核（仍是值类型，不引用注册表） |
| exec 同步判定 | `syscall.rs` exec 路径 | 内核只查信任快照 + 文件哈希；快照由 fpmd 在 boot/安装后推送 |
| 启动顺序 | init → sysmgr → fpmd | init 先 exec 的 sysmgr 走"系统索引"静态白名单；fpmd 就绪后接管剩余条目 |
| 12 个 `SYS_BUNDLE_*` | `shared/abi/src/lib.rs:437-448` | 号段与记录编码不变；内核实现改为转发垫片，用户态消费同一 ABI |

## 3. 阶段

### C1（本次已做）

- `SYS_BUNDLE_*` 冻结为 12 个，新增即 CI 失败（`tools/arch_check.js` R7）。
- `FLAG_AUTOSTART` 的唯一声明归 `packages/fpm/core`；内核不再重复定义。
- 本文件落盘，作为迁移的唯一计划。

### C2（下一步，不改 ABI）

1. `packages/fpm` 增加 `fpmd` 可执行（现有 `fpm` CLI 复用 core）。

**C2a（2026-11-19 已完成）**：纯逻辑层已抽到 `shared/bundle`（`bundle-core`）：
`entry / json / manifest / codec / policy / record` 由内核与用户态共用；内核 `kernel/src/fpm/`
删除前 5 个文件，只保留 FS/进程耦合的 `integrity / trust / transaction / syscalls /
reaper / lease / mod`。CI 规则 R8 阻止同名实现回流。

**C2b（2026-11-19 已完成）**：`userspace/services/fpmd` 发布 `svc:fpm` 端口；
内核 `SYS_BUNDLE_QUERY/LIST` 在 `channel_ready(SVC_FPM)` 时经 `service_fs::rpc_native`
转发（RecordHeader + SvcNativeReq → RecordHeader + SvcBulkRsp + 分块数据），
fpmd 无状态地读 `/Config/fpm/registry.db` 并用 `bundle-core::record` 编码。
服务不在时回退内核注册表（boot 早期/最小镜像）。
验证：临时关闭回退后 `fpm` 测试仍 PASS，证明查询确实走 fpmd。

**C2c（2026-11-19）：写路径第一段已迁出**

- `fpmd` 持有 `TxState`，用 `StdFs` 实现 `Fs`；`PREPARE/COMMIT` 在 fpmd 内执行
  （`bundle_core::tx`），temp+rename 落盘。
- 内核 `SYS_BUNDLE_PREPARE/COMMIT` 优先转发（`rpc_payload`，路径上限 512），
  成功后 `reload()` 快照；服务不在时回退内核引擎。
- 临时关闭内核回退后 `fpm install/verify/tamper/list/remove` 仍 PASS，
  证明不可信 manifest 的解析/验签/提交确实在 fpmd。

仍在内核：`INSTALL_SYSTEM(_INDEX)`（boot 早期，fpmd 未起）、`UNINSTALL`、`VERIFY`、
`SET_FLAGS/SET_ACTIVE/SET_RUNTIME_BINDING`、`SYSTEM_LEASE`，以及进程生命周期
（lease/reaper）。C3 删除内核注册表前，需要把 reaper/lease 的事件模型定下来，
并让 init 的系统索引安装改走 fpmd（或保留 boot 引导例外）。
2. `fpmd` 持有 `BUNDLE_REGISTRY` 的权威副本，落盘格式不变。
3. 内核 `fpm` 模块降级为：
   - boot 时读注册表 → 构建只读快照（供 `exec_gate`）
   - `SYS_BUNDLE_QUERY/LIST` 直接读快照
   - `PREPARE/COMMIT/UNINSTALL/SET_FLAGS/...` 转发到 `fpmd` 端口，收到回复再返回
4. 校验点：`fpm selftest`、安装/卸载/回滚用例、`exec` 的门禁用例。

### C3（2026-11-20 完成）

1. **registry 预烘焙**：`boot/image/mk_redoxfs_disk.js` 在全部 system bundle
   stage 完成后生成 `/Config/fpm/registry.db`（14 条 system 条目，含 commands/
   files/manifest hash）。init 检测到非空 registry 后不再调用
   `INSTALL_SYSTEM_INDEX`。
2. **内核写引擎删除**：`transaction/integrity/trust/fs/reaper/lease` 全部删除；
   内核模块由 `fpm` 重命名为 `bundle`，只保留：
   - boot/reload 后的**只读 registry 快照**；
   - `exec_blocked` / `resolve_by_exe` / `attach_instance` / `detach_instance`；
   - 只读 `verify_bundle`（`bundle_core::tx::verify_installed` + 只读 `KernelFs`）；
   - `SYS_BUNDLE_*` 转发垫片。
3. **fpmd 承接全部写路径**：UNINSTALL / SET_FLAGS / SET_ACTIVE /
   SET_RUNTIME_BINDING / INSTALL_SYSTEM / INSTALL_SYSTEM_INDEX / LEASE；
   `shared/bundle` 仍是唯一引擎实现。
4. **进程生命周期**：refcount 在内核快照内维护（fork/exec/exit）；进程退出后
   归零的 PendingUninstall 由内核向 fpmd 发单向事件 `SVC_OP_BUNDLE_REAP`
   立即收尾（fpmd 在 prepare→commit 事务期间延后到事务关闭后）；事件发不出
   去时才回落到内核小队列，由下一次 FPM syscall 的 `reap_flush` 同步收尾。
5. **验收**：
   - `node build.js test fpm` PASS（doctor/install/run/verify/disable/tamper/
     list/remove/lease）；
   - `node build.js test hello` PASS；
   - `node tools/arch_check.js` R1–R11 OK（`kernel-modules.txt` 中 `fpm` 已改为
     `bundle`）。

已知：FPM 的端到端用例仍有既有的偶发时序 flake（失败阶段在
doctor/install/fpm -V 之间漂移），与 C3 迁移本身无关；重跑可通过。

## 4. 验收命令

```text
node tools/arch_check.js          # R7 保证 ABI 不增长；R4 保证自启动单 owner
node build.js check               # 内核/UEFI 编译
node build.js test fpm            # 需要重建镜像（rootfs 变更需明确许可）
```

## 5. 风险

- **fail-closed 位置**：exec 门禁必须在无 fpmd 时仍能判定系统索引；否则 sysmgr 起不来。
- **进程生命周期队列**：内核 → fpmd 的事件队列必须有界且可丢弃策略明确（丢弃会导致 dep_count 漂移）。
- **回滚**：C2 保留内核快照与用户态注册表双读，任何不一致以磁盘注册表为准；C3 前必须跑完安装/卸载/回滚三组用例。

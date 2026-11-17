# FPM Core

**FormaOS 系统管理工具** `fpm` 的核心 crate（即设计文档中的 `libfpm_core`）。它随 `fpm`
以 Forma 目标（`x86_64-forma`）编译并进入镜像；同一 crate 也能在 Windows 等开发主机上
`cargo test`（开发期验证，不是运行目标）。`fpm-publisher` 是独立的**发布期**工具，`fpm-simulator`
是开发期模拟器。

模块：

- `lib`：Manifest 校验、规范化 JSON、`manifest_hash`、Ed25519 验签原语、依赖范围语义
  （`version_satisfies` 实现 fpm-versioning.md 的「未显式写出更高 MAJOR 上界即限制在同一 MAJOR」）。
- `archive`：`.fap`/`.frp` 归档的打包/校验（文件哈希、`manifest_hash`、tree hash、package hash、签名）。
- `container`：`.set`/`.fup` 容器（fpm-containers.md）——外层 metadata/签名、成员 hash、
  嵌套包校验、`kind` 与扩展名/命令一致性、`.fup` 与 `update.desc` 一一对应、`revocations.json` 撤销校验。
- `delta`：OTA 文件级增量包（fpm-format.md「OTA 增量包」）——`delta.json` 操作表 +
  `payload/<sha256>`、base 绑定、签名、`materialize` 还原目标 package、失败回退 full。
- `plan`：`system-update.desc` 的强类型 `ExecutionPlan` AST（`ExecNode` 枚举）+ 资源预算校验 + 本地执行。
- `desc`：`system-update.desc` 校验；resolved-lock 完整字段（实例 ID、`system_libs`、
  runtime 绑定、delta 基线字段）。
- `deps`：依赖图拓扑排序、环检测、system_libs 冲突。
- `registry`：本地 `BundleRegistry`（实例 ID 单调不复用、active 映射、`dep_count`、flags）。
- `lifecycle`：本地安装/移除/更新/回退/GC/导出/delta 应用（验证 → 暂存 → journal → 原子 rename → 提交）。
- `audit`：`/Config/fpm/audit.log` 追加式哈希链（genesis 锚定、`verify` 校验）。
- `resolver`：`BundleResolver` 共享实现——active 回退解析（问题 A）与跨源 priority-first 选择（问题 B）。
- `selfcheck`：设备内自检（`fpm-selftest` 调用）——把上面各能力串成一遍完整 PASS/FAIL 验证。
- `probe`：KI-4 最小复现（`fpm-ki4` 调用）——构造 tar package → 立即读回校验，循环 N 次。
- `trust`：撤销/信任原语 + 本地 `/Config/fpm/trust/trust.json`（`TrustStore`：add/revoke/rotate）。
- `source`：`sources.conf` 解析与序列化；`transaction`：安装 journal。

设备端注册表由内核独占（`/Config/fpm/registry.db`，FPMR 帧）。`registry` 仍是宿主测试
使用的本地 JSON 实现；`kernel` 模块在 `target_os = "forma"` 下通过 `sys_bundle_*`
（924-932）完成 prepare/commit/query/list/verify/uninstall/set_flags，`lifecycle` 按
`cfg(target_os = "forma")` 分支切换。签名验证在设备端由内核 prepare 执行，用户态不再持有
package 验签信任；宿主 `cargo test` 仍用本地 `--key` 路径。

**FormaOS 适配注意**：目录创建一律走 `crate::ensure_dir`（逐级 `create_dir`），不使用
`std::fs::create_dir_all`——后者在 FormaOS 上对多级嵌套路径返回 ENOENT。原因与最小复现见
[docs/known-issues.md](docs/known-issues.md) KI-1。

```text
cargo test
```

## Windows test procedure

Run PowerShell from `D:\formasrc\fpm`:

```powershell
rustc --version
cargo --version
cargo test
```

The workspace builds with the pinned toolchain and does not require FormaOS, QEMU, a boot
image, or the kernel target for `cargo test` (development-time verification of the device tool).
To verify the Forma target build, run `node build.js fpm` from the repository root
(requires the userspace `libsystem` to be built first).

# FPM CLI

`fpm` 是 FormaOS 的**系统管理工具**（运行于设备）。设备端没有内核 bundle syscall 时，安装状态由
`fpm-core::lifecycle` 的**本地 registry** 维护。所有命令支持 `--root <dir>` 指定根（默认 `/`，
或环境变量 `FORMA_FPM_ROOT`）；在开发主机上跑时用临时目录隔离。

## pkg

```
fpm install <path>              # 安装本地 .fap/.frp 包或解包目录（无扩展名）
fpm install <name>              # 经 BundleResolver 从配置的本地源解析安装
fpm install <suite.set>         # 安装 .set 容器（先 runtime 后 app）
fpm remove <name> [--purge]
fpm list [--json]
fpm info <name> [--json]
fpm verify <path|name>          # 包、容器或已安装实例
fpm run <name> [args...]
fpm export <name> <path>
fpm search <index.json> <keyword>
fpm update <path> [--no-keep-old]
fpm update                      # 从配置的本地源更新所有 active bundle（BundleResolver）
fpm update --index <index.json> --from <dir> [--pin V] [--channel C] [--arch A] [--dry-run] [--no-keep-old]
fpm update --rollback <name>    # pkg 域：普通 bundle 回退一代
fpm gc [--dry-run] [--json]
fpm enable <name> | fpm disable <name>
fpm autostart <name> on|off
fpm migrate-runtimes <app|--all>
fpm sources [--json]
fpm add-source <name> <url|path> [--priority N] [--channel C]
fpm remove-source <name>
fpm source set <name> [--priority N] [--channel C] [--arch A] [--url U|--path P]
fpm refresh <source-dir> <cache-dir> [--key <hex>]   # 有 index.sig 时验索引签名
fpm delta build <base> <target> <out> --secret <hex32> --key-id <id> [--epoch N]
fpm delta apply <base-name> <delta-file>
```

## system

```
fpm system upgrade <system-update.desc>   # 经 ExecutionPlan AST 执行 app/runtime 组件 + config（resolved_lock.artifact=delta 时用已装 base 还原）
fpm system upgrade <update.fup>           # 应用离线更新容器（含 delta 成员 → 用已装 base 还原）
fpm system rollback                       # A/B 槽位回退（需 bootloader，当前不可用，退出码 8）
fpm system history [--json]
fpm system audit                          # 校验 audit.log 哈希链（含锚点）
fpm system boot status                    # 读取 /Config/fpm/boot.state
fpm system trust list [--json]
fpm system trust add <key-id> --key <hex> [--epoch N] [--role package|runtime]
fpm system trust revoke <key-id> [--epoch N]
fpm system trust rotate <new-root-hex> [--key-id ID] [--epoch N]
fpm system trust revoke-package <sha256>  # 追加到 revocation.snapshot
fpm system trust revocations [--json]
fpm system check-update [--index <index.json>] [--json]
```

## service（进程生命周期归属 sysmgr）

```
fpm service list [--json]
fpm service enable <name> | fpm service disable <name>   # 写 AUTOSTART 标志位
fpm service start|stop|restart|status|reset <name>        # sysmgr 不可达时返回退出码 8
```

## 工具动词（开发期验证）

```
fpm validate <manifest.json|desc>
fpm plan <desc> <current-version>
fpm pack <package-dir> <output>
fpm journal <show|recover> <path>
fpm index <sign|verify> <index.json> <key> [signature]
```

## 全局标志

| 标志 | 说明 |
|------|------|
| `--root DIR` | 本地模拟安装的根（默认 `/`） |
| `--json` | 只读查询输出规范化 JSON |
| `-y`/`--yes`、`--no-confirm`、`--force` | 交互/高风险确认（当前暂不交互） |
| `--dry-run` | `gc`/`update` 只列出不修改 |
| `--key HEX` `--key-id ID` `--key-epoch N` | 启用 Ed25519 签名校验；`--key-id` 单独给出时从 `/Config/fpm/trust/` 查公钥 |
| `--revocations FILE` | 撤销快照（配合 `--key`；缺省用 trust store 的撤销记录） |
| `--arch`/`--kernel-abi`/`--permission-schema` | 安装预检参数 |
| `--index`/`--from`/`--pin`/`--channel`/`--all` | 批量 `update`、`migrate-runtimes`、`check-update` |
| `--purge` | `remove` 一并删除实例目录 |
| `--no-keep-old` | `update` 后清理同 bundle 的旧实例（`dep_count=0` 且非 active） |
| `--interactive` | 显式启用交互确认（读 stdin）；默认非交互自动确认 |
| `--no-color` / `NO_COLOR=1` | 关闭颜色（默认开：成功绿、警告黄、错误红、摘要青） |

## 镜像集成

`node build.js build`（仓库根）会自动以 `x86_64-forma` 构建本 workspace，把
`fpm` 安装到 `/Apps/system/fpm/fpm`；`fpm-selftest`、`fpm-ki4` 作为测试程序
安装到 `/Apps/system/tests`（仅测试镜像）。镜像同时预置
`/Config/fpm`、`/Config/fpm/trust`、`/Config/fpm/indexes`、`/Apps/user`、
`/Apps/.staged`、`/Runtimes`。只构建 fpm 用 `node build.js fpm`。

## 设备内自检程序

`fpm-selftest` 是与 `fpm` 一同构建、随镜像进入 `/Apps/system/tests/fpm-selftest` 的**独立用户态测试程序**。
它在 FormaOS 内进程内跑一遍 fpm 的完整功能链并打印 PASS/FAIL：

```
fpm-selftest                 # 根默认 /State/temp/fpm-selftest
fpm-selftest --root DIR
```

覆盖 23 项：fs 原语、tar 往返循环、manifest 校验、归档验签、`.set` 容器、OTA 增量包、本地安装/列表/
详情/导出/回滚/迁移、批量更新、信任链、撤销快照、审计哈希链与锚定、`ExecutionPlan` AST 执行、
离线更新（delta 成员）、源解析安装、安全更新例外。

`fpm-ki4` 是**最小复现**程序（构造 tar → 立即读回校验，循环 N 次）：

```
fpm-ki4 [iterations]         # 默认 5000；打印首个不一致
```

## 退出码（fpm-cli.md）

`0` 成功 · `1` 通用错误 · `2` 参数/用法 · `3` 签名/哈希/权限 · `4` 依赖/ABI 冲突 · `6` 网络/源不可达 · `8` sysmgr/bootloader 不可达。

Run from `D:\formasrc\fpm`:

```powershell
cargo test
cargo run -p fpm-cli -- --help
cargo run -p fpm-cli -- --root .\examples\.fpm-root install .\examples\packages\editor.fap
cargo run -p fpm-cli -- --root .\examples\.fpm-root list
```

FormaOS zoneinfo（IANA tzdata）

来源：IANA Time Zone Database（tzdata），版本 2026b，取自本机 msys64 的
`/usr/share/zoneinfo`（由 zic 编译的 TZif v2/v3 文件）。

内容：

- 598 个规范区域名的 TZif 文件（跳过 `posix/`、`right/`、`SystemV/` 与
  符号链接别名），约 340 KiB。运行时由 libsystem 的 `tz.rs` 解析
  （transitions/types/abbreviations + POSIX footer）。
- `tzdata.zi`：tzdata 的文本源（libc++ 的 `std::chrono::tzdb` 直接解析它，
  包括 zone/link/rule 行）。
- `leap-seconds.list`：闰秒表（`std::chrono::utc_clock` 用；缺失时
  `tzdb::leap_seconds` 为空，utc_clock 退化为无闰秒）。

tzdata 由 IANA 以公有领域（public domain）发布，无版权限制。

安装位置：镜像的 `/System/share/zoneinfo`（FormaOS 的系统数据目录，与
`/System/share/terminfo` 同级；镜像没有 `/usr` 树）。由
`image_config.json` 的 `data_dirs` 目录级复制（`mk_redoxfs_disk.js`）。
内核 VFS 把 `/usr/share/zoneinfo` 具体映射到 `/System/share/zoneinfo`
（`kernel/src/vfs/vfs_path.rs` 的 SYMLINKS），因此 libc++ 的
`std::chrono::tzdb` 用标准路径也能读到；libsystem 的 `TZ` 解析直接读
`/System/share/zoneinfo`。

重新生成：用同版本 zic 编译 tzdata 后，替换本目录内容（保持目录结构），
再运行 `node build.js` 重打镜像。

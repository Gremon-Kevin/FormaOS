# Third-Party Notices — libc++ / libc++abi

`third_party/llvm/` 下的源码来自 `llvm/llvm-project`，版本见
`third_party/llvm/REVISION`（当前 `llvmorg-21.1.8`），逐文件哈希见
`third_party/llvm/MANIFEST.sha256`。

## 许可

Apache License v2.0 with LLVM Exceptions。

- 文本：`third_party/llvm/LICENSE.TXT`
- 每个源文件头部保留 `SPDX-License-Identifier: Apache-2.0 WITH LLVM-exception`

该许可允许闭源链接，不含 copyleft。本项目**不使用** GNU libstdc++
（GPLv3 + Runtime Library Exception）。

## 目录说明

- `libcxx/include/`：libc++ 公开头（P5b 起逐步启用）
- `libcxx/src/include/`：libc++abi 复用的内部头
- `libcxxabi/include/`、`libcxxabi/src/`：C++ ABI 运行时（白名单）
- `libcxxabi/src/demangle/`：Itanium demangler（P5c 接入 stdio 后启用）
- `libunwind/include/`：`unwind.h` 等 ABI 头（实现由 libsystem 的
  `unwinding` crate 提供）

`userspace/libs/libcxx/c/forma_abort_message.cpp` 与
`userspace/libs/libcxx/include/` 是 FormaOS 自写代码，不在此许可范围内。

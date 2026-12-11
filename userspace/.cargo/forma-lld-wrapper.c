#include <windows.h>
#include <wchar.h>
#include <stdlib.h>
#include <stdio.h>

// LLD wrapper for FormaOS userspace linking.
// Invokes rust-lld in GNU flavor, translating -Wl, arguments.
//
// rust-lld 解析顺序（历史教训：曾只走 `rustc --print sysroot` 的 PATH
// shim——uutils/shadow 源码树里的 rust-toolchain.toml(channel="stable")
// 把 shim 解析到 stable-x86_64-pc-windows-msvc，其 rustlib 下没有
// x86_64-pc-windows-gnu/bin/rust-lld.exe，CreateProcessW 静默失败，
// 表现为无任何 stderr 输出的退出码 127）：
//   1. RUSTC 环境变量：cargo→rustc→linker 全链继承，build.js 显式设置，
//      指向真正构建本次产物的工具链；不受 cwd 的 rust-toolchain.toml 影响。
//   2. PATH 上的 `rustc --print sysroot`（手动链接兜底）：shim 依次尊重
//      RUSTUP_TOOLCHAIN 环境变量（rustup-run 上下文正确）→ cwd 上的
//      rust-toolchain.toml → rustup 默认。
//   3. 解析 %RUSTUP_HOME%/~\.rustup\settings.toml 的 default_toolchain：
//      确定性兜底，不受 cwd / shim 任何解析顺序影响。
// 每个候选都必须实际存在 rust-lld.exe；全失败时把尝试过的路径打到
// stderr，绝不再静默 127。

static int try_lld(wchar_t *out, size_t cap, const wchar_t *sysroot) {
    if (swprintf(out, cap,
                 L"%ls\\lib\\rustlib\\x86_64-pc-windows-gnu\\bin\\rust-lld.exe",
                 sysroot) <= 0) {
        return 0;
    }
    DWORD attr = GetFileAttributesW(out);
    return attr != INVALID_FILE_ATTRIBUTES && !(attr & FILE_ATTRIBUTE_DIRECTORY);
}

// 从 rustc.exe 的完整路径推 sysroot（去掉文件名与末尾的 bin 一层）。
// 兼容 / 与 \ 两种分隔符；不是 .../<toolchain>/bin/rustc.exe 布局则拒绝。
static int sysroot_from_rustc(wchar_t *sysroot, size_t cap, const wchar_t *rustc) {
    if (wcslen(rustc) >= cap) return 0;
    wcscpy(sysroot, rustc);
    wchar_t *p1 = wcsrchr(sysroot, L'\\');
    wchar_t *p2 = wcsrchr(sysroot, L'/');
    wchar_t *p = (p2 > p1) ? p2 : p1;
    if (p == NULL) return 0;
    *p = 0; // 去掉 rustc.exe
    p1 = wcsrchr(sysroot, L'\\');
    p2 = wcsrchr(sysroot, L'/');
    p = (p2 > p1) ? p2 : p1;
    if (p == NULL) return 0;
    if (_wcsicmp(p + 1, L"bin") != 0) return 0;
    *p = 0; // 去掉 bin
    return 1;
}

// 3) rustup settings.toml 的 default_toolchain（确定性，不受 cwd/
//    shim 解析顺序影响）。
static int find_rust_lld_rustup_default(wchar_t *out, size_t cap) {
    const char *rup = getenv("RUSTUP_HOME");
    char settings[MAX_PATH * 2];
    char tcdir[MAX_PATH * 2];
    if (rup && *rup) {
        _snprintf(settings, sizeof(settings), "%s\\settings.toml", rup);
        _snprintf(tcdir, sizeof(tcdir), "%s\\toolchains", rup);
    } else {
        const char *home = getenv("USERPROFILE");
        if (home == NULL || *home == 0) return 0;
        _snprintf(settings, sizeof(settings), "%s\\.rustup\\settings.toml", home);
        _snprintf(tcdir, sizeof(tcdir), "%s\\.rustup\\toolchains", home);
    }
    FILE *f = fopen(settings, "r");
    if (f == NULL) return 0;
    char line[512];
    int found = 0;
    while (fgets(line, sizeof(line), f) != NULL) {
        const char *key = strstr(line, "default_toolchain");
        if (key == NULL) continue;
        const char *q1 = strchr(key, '"');
        const char *q2 = (q1 != NULL) ? strchr(q1 + 1, '"') : NULL;
        if (q1 == NULL || q2 == NULL || q2 <= q1 + 1) continue;
        size_t n = (size_t)(q2 - q1 - 1);
        if (n >= 256) n = 255;
        char name[256];
        memcpy(name, q1 + 1, n);
        name[n] = 0;
        char sysroot_a[MAX_PATH * 2];
        _snprintf(sysroot_a, sizeof(sysroot_a), "%s\\%s", tcdir, name);
        wchar_t wsysroot[MAX_PATH * 2];
        if (MultiByteToWideChar(CP_UTF8, 0, sysroot_a, -1, wsysroot,
                                (int)(sizeof(wsysroot) / sizeof(wsysroot[0]) - 1))
            && try_lld(out, cap, wsysroot)) {
            found = 1;
        }
        break; // 只看第一个 default_toolchain
    }
    fclose(f);
    return found;
}

static int find_rust_lld(wchar_t *out, size_t cap) {
    // 1) RUSTC 环境变量（cargo/rustc 链路里的首选）。
    const char *rustc_env = getenv("RUSTC");
    if (rustc_env && *rustc_env) {
        wchar_t wrustc[4096], sysroot[4096];
        if (MultiByteToWideChar(CP_UTF8, 0, rustc_env, -1, wrustc, 4095)
            && sysroot_from_rustc(sysroot, 4096, wrustc)
            && try_lld(out, cap, sysroot)) {
            return 1;
        }
    }

    // 2) PATH rustc 兜底（手动链接场景；shim 解析顺序：RUSTUP_TOOLCHAIN
    //    环境变量 → cwd 的 rust-toolchain.toml → rustup 默认）。
    FILE *pp = _popen("rustc --print sysroot 2>nul", "r");
    if (pp == NULL) {
        fwprintf(stderr, L"forma-lld-wrapper: _popen failed (GetLastError=%lu)\n",
                 GetLastError());
    } else {
        char sysroot_a[4096];
        size_t n = fread(sysroot_a, 1, sizeof(sysroot_a) - 1, pp);
        _pclose(pp);
        while (n > 0 && (sysroot_a[n - 1] == '\n' || sysroot_a[n - 1] == '\r'
                         || sysroot_a[n - 1] == ' ')) {
            sysroot_a[--n] = 0;
        }
        sysroot_a[n] = 0;
        if (n > 0) {
            wchar_t wsysroot[4096];
            if (MultiByteToWideChar(CP_UTF8, 0, sysroot_a, -1, wsysroot, 4095)
                && try_lld(out, cap, wsysroot)) {
                return 1;
            }
            fwprintf(stderr,
                     L"forma-lld-wrapper: sysroot '%hs' has no rust-lld.exe for "
                     L"x86_64-pc-windows-gnu\n", sysroot_a);
        } else {
            fwprintf(stderr,
                     L"forma-lld-wrapper: `rustc --print sysroot` produced no "
                     L"output\n");
        }
    }

    // 3) rustup 默认工具链（settings.toml；确定性兜底）。
    if (find_rust_lld_rustup_default(out, cap)) {
        return 1;
    }

    if (rustc_env && *rustc_env) {
        fwprintf(stderr,
                 L"forma-lld-wrapper: RUSTC='%hs' did not resolve a usable "
                 L"rust-lld either\n", rustc_env);
    }
    return 0;
}

// 带边界检查的追加，防超长命令行写爆 cmd 缓冲（CreateProcessW 上限
// 32767 字符；uu_* 多目标产物可能逼近）。
static int append_w(wchar_t *buf, size_t *len, size_t cap, const wchar_t *s) {
    size_t n = wcslen(s);
    if (*len + n + 2 >= cap) return 0;
    wmemcpy(buf + *len, s, n);
    *len += n;
    buf[*len] = 0;
    return 1;
}

// 把单个实参按 lld/GNU 的 response 文件规则写进缓冲区：整行加双引号，
// 内部的 '\' 与 '"' 各加一层反斜杠转义。一行一个实参。
static int append_arg_w(wchar_t *buf, size_t *len, size_t cap, const wchar_t *arg) {
    if (!append_w(buf, len, cap, L"\"")) return 0;
    for (const wchar_t *p = arg; *p != 0; ++p) {
        wchar_t pair[3] = { 0, 0, 0 };
        if (*p == L'\\' || *p == L'"') {
            pair[0] = L'\\';
            pair[1] = *p;
        } else {
            pair[0] = *p;
        }
        if (!append_w(buf, len, cap, pair)) return 0;
    }
    return append_w(buf, len, cap, L"\"\n");
}

// 读 rustc 的 @response 文件（一行一个实参，UTF-8，必要时整行加双引号），
// 展开成普通实参。rustc 在实参过多时一律走 response 文件，wrapper 如果只看
// argv 就永远看不到 -shared/-pie/-lc ——这是 cdylib 链接失败的根因。
static int load_response_file(const wchar_t *path, wchar_t ***out_lines, int *out_count) {
    FILE *f = _wfopen(path, L"rb");
    if (f == NULL) return 0;
    size_t cap = 1 << 16;
    char *buf = malloc(cap);
    if (buf == NULL) { fclose(f); return 0; }
    size_t n = 0;
    for (;;) {
        if (n + 4096 > cap) {
            cap *= 2;
            char *grown = realloc(buf, cap);
            if (grown == NULL) { free(buf); fclose(f); return 0; }
            buf = grown;
        }
        size_t got = fread(buf + n, 1, cap - n, f);
        n += got;
        if (got == 0) break;
    }
    fclose(f);

    wchar_t **lines = calloc(n / 2 + 2, sizeof(wchar_t *));
    if (lines == NULL) { free(buf); return 0; }
    int count = 0;
    size_t i = 0;
    while (i < n) {
        size_t start = i;
        while (i < n && buf[i] != '\n') ++i;
        size_t end = i;
        if (end > start && buf[end - 1] == '\r') --end;
        if (i < n) ++i;  // skip '\n'
        if (end == start) continue;
        // 整行两侧的引号去掉（rustc 对含空格的实参加引号）
        int quoted = (buf[start] == '"' && end - start >= 2 && buf[end - 1] == '"');
        if (quoted) { start += 1; end -= 1; }
        size_t byte_len = end - start;
        int wide_len = MultiByteToWideChar(CP_UTF8, 0, buf + start, (int)byte_len, NULL, 0);
        if (wide_len <= 0) continue;
        wchar_t *w = calloc((size_t)wide_len + 1, sizeof(wchar_t));
        if (w == NULL) break;
        MultiByteToWideChar(CP_UTF8, 0, buf + start, (int)byte_len, w, wide_len);
        lines[count++] = w;
    }
    free(buf);
    *out_lines = lines;
    *out_count = count;
    return 1;
}

int wmain(int argc, wchar_t **argv) {
    // 诊断用：设置 FORMA_LLD_LOG=<路径> 时把本次实参逐行追加进去。
    // 排链接器参数问题时，这里看到的是 wrapper 真正收到的 argv（rustc 打印
    // 的是它自己发出去的），两者不一致才是问题所在。
    const wchar_t *dbglog = _wgetenv(L"FORMA_LLD_LOG");
    if (dbglog != NULL && dbglog[0] != 0) {
        FILE *lf = _wfopen(dbglog, L"a");
        if (lf != NULL) {
            fwprintf(lf, L"--- wrapper argv (%d) ---\n", argc);
            for (int i = 0; i < argc; ++i) {
                fwprintf(lf, L"%ls\n", argv[i]);
            }
            fclose(lf);
        }
    }

    // 展开 @response 文件（见 load_response_file 的注释）：rustc 在实参过多
    // 时把真正的开关写进文件，wrapper 只扫 argv 会漏掉 -shared/-pie/-lc。
    wchar_t **args = argv;
    int nargs = argc;
    wchar_t **expanded = NULL;
    for (int i = 1; i < argc; ++i) {
        if (argv[i][0] != L'@') continue;
        wchar_t **lines = NULL;
        int line_count = 0;
        if (!load_response_file(argv[i] + 1, &lines, &line_count)) continue;
        int total = argc - 1 + line_count;
        wchar_t **list = calloc((size_t)total + 1, sizeof(wchar_t *));
        if (list == NULL) { free(lines); continue; }
        int n = 0;
        for (int j = 0; j < argc; ++j) {
            if (j == i) {
                for (int k = 0; k < line_count; ++k) list[n++] = lines[k];
            } else {
                list[n++] = argv[j];
            }
        }
        free(lines);
        expanded = list;
        args = list;
        nargs = n;
        break;
    }
    (void)expanded;

    wchar_t linker[8192];
    if (!find_rust_lld(linker, 8192)) {
        fwprintf(stderr, L"forma-lld-wrapper: cannot locate rust-lld.exe\n");
        return 127;
    }

    // 展开 response 文件后实参数量常常上百个（objectui 的 rlib 图就有几十个）。
    // Windows 的 CreateProcessW 命令行上限是 32767 字符，直接把全部实参拼成一条
    // 命令必定溢出（GetLastError=206）。所以实参一律写进自己的 response 文件，
    // 命令行只留「链接器 + flavor + @文件」。
    size_t cap = 1 << 22;
    wchar_t *cmd = calloc(cap, sizeof(wchar_t));
    wchar_t *body = calloc(cap, sizeof(wchar_t));
    if (cmd == NULL || body == NULL) {
        free(cmd);
        free(body);
        return 127;
    }
    size_t len = 0;
    size_t blen = 0;
    if (!append_w(cmd, &len, cap, L"\"") || !append_w(cmd, &len, cap, linker)
        || !append_w(cmd, &len, cap, L"\" -flavor gnu --unresolved-symbols=ignore-all")) {
        fwprintf(stderr, L"forma-lld-wrapper: linker command line too long\n");
        free(cmd);
        free(body);
        return 127;
    }

    // lld 禁止 -shared 与 -pie 同用：cdylib（-shared）继承全局
    // RUSTFLAGS 的 -pie 时需丢弃 -pie。
    int shared = 0;
    // 自链接检测：产出 libsystem.so 本身时（-o 后随输出路径），libc
    // build.rs 注入的 -l dylib=system 会要求 lld 找到它自己——deps 目录
    // 里未必有（clean 后必无）。自链接无需链接自身，全部丢弃。
    int self_link = 0;
    for (int i = 1; i < nargs; ++i) {
        if (wcscmp(args[i], L"-shared") == 0) {
            shared = 1;
        }
        if (wcscmp(args[i], L"-o") == 0 && i + 1 < nargs) {
            const wchar_t *out = args[i + 1];
            size_t len = wcslen(out);
            size_t pat = wcslen(L"libsystem.so");
            if (len >= pat && wcscmp(out + len - pat, L"libsystem.so") == 0) {
                self_link = 1;
            }
        }
    }

    // Forma 无独立 libc.so：rustc 对 gnu env 自动加的 -lc 与
    // forma-libc build.rs 的 -l dylib=system 都指向 libsystem.so。
    // 同一 .so 链接多次会产生 duplicate symbol，故只保留第一个。
    int libc_emitted = 0;

    for (int i = 1; i < nargs; ++i) {
        // rustc may already pass -flavor gnu when it detects "lld" in the linker name.
        if (wcscmp(args[i], L"-flavor") == 0) {
            ++i; // skip the flavor value
            continue;
        }
        if (shared && wcscmp(args[i], L"-pie") == 0) {
            continue;
        }
        if (wcscmp(args[i], L"-lc") == 0 || wcscmp(args[i], L"-lsystem") == 0
            // shadow-utils 的 crypt.rs FFI 发 -lcrypt；crypt(3) 实现在
            // libsystem.so（sha-crypt 后端），映射为同一符号来源。
            // sudo-rs 的 pam/mod.rs 发 -lpam；PAM 后端（sys_forma.rs）同样
            // 编译在 libsystem.so 内，映射为同一符号来源。
            || wcscmp(args[i], L"-lcrypt") == 0
            || wcscmp(args[i], L"-lpam") == 0) {
            if (self_link) {
                continue; // 产出 libsystem.so 自身：不链接自己
            }
            if (!libc_emitted) {
                if (!append_arg_w(body, &blen, cap, L"-lsystem")) goto too_long;
                libc_emitted = 1;
            }
            continue;
        }
        if (wcscmp(args[i], L"-Wl,-z,origin") == 0) {
            if (!append_arg_w(body, &blen, cap, L"-z")
                || !append_arg_w(body, &blen, cap, L"origin")) goto too_long;
            continue;
        }
        if (wcsncmp(args[i], L"-Wl,-rpath,", 11) == 0) {
            if (!append_arg_w(body, &blen, cap, L"-rpath")
                || !append_arg_w(body, &blen, cap, args[i] + 11)) goto too_long;
            continue;
        }
        if (!append_arg_w(body, &blen, cap, args[i])) {
            goto too_long;
        }
        continue;
    too_long:
        fwprintf(stderr, L"forma-lld-wrapper: linker command line too long\n");
        free(cmd);
        free(body);
        return 127;
    }

    // 把实参写到临时 response 文件，命令行只引用它。
    wchar_t rsp_path[MAX_PATH];
    if (GetTempPathW(MAX_PATH, rsp_path) == 0) {
        fwprintf(stderr, L"forma-lld-wrapper: GetTempPathW failed\n");
        free(cmd);
        free(body);
        return 127;
    }
    wchar_t rsp_name[64];
    swprintf(rsp_name, 64, L"forma-lld-%lu.rsp", GetCurrentProcessId());
    if (wcslen(rsp_path) + wcslen(rsp_name) + 1 >= MAX_PATH) {
        fwprintf(stderr, L"forma-lld-wrapper: temp path too long\n");
        free(cmd);
        free(body);
        return 127;
    }
    wcscat(rsp_path, rsp_name);
    {
        FILE *rf = _wfopen(rsp_path, L"wb");
        if (rf == NULL) {
            fwprintf(stderr, L"forma-lld-wrapper: cannot create response file\n");
            free(cmd);
            free(body);
            return 127;
        }
        int wide = (int)blen;
        int bytes = WideCharToMultiByte(CP_UTF8, 0, body, wide, NULL, 0, NULL, NULL);
        char *utf8 = bytes > 0 ? malloc((size_t)bytes) : NULL;
        if (utf8 != NULL) {
            WideCharToMultiByte(CP_UTF8, 0, body, wide, utf8, bytes, NULL, NULL);
            fwrite(utf8, 1, (size_t)bytes, rf);
            free(utf8);
        }
        fclose(rf);
    }
    free(body);
    if (!append_w(cmd, &len, cap, L" \"@") || !append_w(cmd, &len, cap, rsp_path)
        || !append_w(cmd, &len, cap, L"\"")) {
        fwprintf(stderr, L"forma-lld-wrapper: linker command line too long\n");
        free(cmd);
        return 127;
    }

    STARTUPINFOW si;
    ZeroMemory(&si, sizeof(si));
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi;
    ZeroMemory(&pi, sizeof(pi));

    BOOL ok = CreateProcessW(linker, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi);
    free(cmd);
    if (!ok) {
        fwprintf(stderr,
                 L"forma-lld-wrapper: CreateProcessW failed for '%ls' "
                 L"(GetLastError=%lu)\n", linker, GetLastError());
        return 127;
    }
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    return (int)code;
}

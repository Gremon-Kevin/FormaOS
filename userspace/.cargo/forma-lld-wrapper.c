#include <windows.h>
#include <wchar.h>
#include <stdlib.h>

// LLD wrapper for FormaOS userspace linking.
// Invokes rust-lld in GNU flavor, translating -Wl, arguments.
int wmain(int argc, wchar_t **argv) {
    static const wchar_t linker[] =
        L"C:\\Users\\Kevin Greenall\\.rustup\\toolchains\\stable-x86_64-pc-windows-gnu\\lib\\rustlib\\x86_64-pc-windows-gnu\\bin\\rust-lld.exe";

    size_t cap = 32768;
    wchar_t *cmd = calloc(cap, sizeof(wchar_t));
    if (cmd == NULL) {
        return 127;
    }

    wcscat(cmd, L"\"");
    wcscat(cmd, linker);
    wcscat(cmd, L"\" -flavor gnu --unresolved-symbols=ignore-all");

    // lld 禁止 -shared 与 -pie 同用：cdylib（-shared）继承全局
    // RUSTFLAGS 的 -pie 时需丢弃 -pie。
    int shared = 0;
    // 自链接检测：产出 libsystem.so 本身时（-o 后随输出路径），libc
    // build.rs 注入的 -l dylib=system 会要求 lld 找到它自己——deps 目录
    // 里未必有（clean 后必无）。自链接无需链接自身，全部丢弃。
    int self_link = 0;
    for (int i = 1; i < argc; ++i) {
        if (wcscmp(argv[i], L"-shared") == 0) {
            shared = 1;
        }
        if (wcscmp(argv[i], L"-o") == 0 && i + 1 < argc) {
            const wchar_t *out = argv[i + 1];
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

    for (int i = 1; i < argc; ++i) {
        // rustc may already pass -flavor gnu when it detects "lld" in the linker name.
        if (wcscmp(argv[i], L"-flavor") == 0) {
            ++i; // skip the flavor value
            continue;
        }
        if (shared && wcscmp(argv[i], L"-pie") == 0) {
            continue;
        }
        if (wcscmp(argv[i], L"-lc") == 0 || wcscmp(argv[i], L"-lsystem") == 0
            // shadow-utils 的 crypt.rs FFI 发 -lcrypt；crypt(3) 实现在
            // libsystem.so（sha-crypt 后端），映射为同一符号来源。
            // sudo-rs 的 pam/mod.rs 发 -lpam；PAM 后端（sys_forma.rs）同样
            // 编译在 libsystem.so 内，映射为同一符号来源。
            || wcscmp(argv[i], L"-lcrypt") == 0
            || wcscmp(argv[i], L"-lpam") == 0) {
            if (self_link) {
                continue; // 产出 libsystem.so 自身：不链接自己
            }
            if (!libc_emitted) {
                wcscat(cmd, L" \"-lsystem\"");
                libc_emitted = 1;
            }
            continue;
        }
        if (wcscmp(argv[i], L"-Wl,-z,origin") == 0) {
            wcscat(cmd, L" -z origin");
            continue;
        }
        if (wcsncmp(argv[i], L"-Wl,-rpath,", 11) == 0) {
            wcscat(cmd, L" -rpath ");
            wcscat(cmd, argv[i] + 11);
            continue;
        }
        wcscat(cmd, L" \"");
        wcscat(cmd, argv[i]);
        wcscat(cmd, L"\"");
    }

    STARTUPINFOW si;
    ZeroMemory(&si, sizeof(si));
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi;
    ZeroMemory(&pi, sizeof(pi));

    BOOL ok = CreateProcessW(linker, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi);
    free(cmd);
    if (!ok) {
        return 127;
    }
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    return (int)code;
}

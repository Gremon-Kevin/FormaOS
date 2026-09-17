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
    for (int i = 1; i < argc; ++i) {
        if (wcscmp(argv[i], L"-shared") == 0) {
            shared = 1;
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
        if (wcscmp(argv[i], L"-lc") == 0 || wcscmp(argv[i], L"-lsystem") == 0) {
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

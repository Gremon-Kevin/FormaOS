#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/wait.h>

int main(int argc, char **argv) {
    static const char linker[] =
        "/home/user/.super_doubao/super-doubao-runtime/workspace/tools/rustup/"
        "toolchains/stable-x86_64-unknown-linux-gnu/lib/rustlib/"
        "x86_64-unknown-linux-gnu/bin/rust-lld";
    static const char unwind_lib_dir[] =
        "/home/user/.super_doubao/super-doubao-runtime/workspace/.sessions/"
        "38440134135025154/attachments/extracted/duplicate/userspace/.cargo";
    char **args = calloc((size_t)argc * 3 + 3, sizeof(*args));
    int i;
    int out = 1;

    if (args == NULL) return 127;

    args[0] = (char *)linker;
    /* lld 禁止 -shared 与 -pie 同用：cdylib（-shared）继承全局
     * RUSTFLAGS 的 -pie 时需丢弃 -pie。 */
    int shared = 0;
    for (i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "-shared") == 0) shared = 1;
    }
    /* Forma 无独立 libc.so：rustc 对 gnu env 自动加的 -lc 与
     * forma-libc build.rs 的 -l dylib=system 都指向 libsystem.so。
     * 同一 .so 链接多次会产生 duplicate symbol，故只保留第一个。 */
    int libc_emitted = 0;
    for (i = 1; i < argc; ++i) {
        if (shared && strcmp(argv[i], "-pie") == 0) continue;
        if (strcmp(argv[i], "-lc") == 0 || strcmp(argv[i], "-lsystem") == 0) {
            if (!libc_emitted) {
                args[out++] = "-lsystem";
                libc_emitted = 1;
            }
            continue;
        }
        if (strcmp(argv[i], "-Wl,-z,origin") == 0) {
            args[out++] = "-z";
            args[out++] = "origin";
        } else if (strncmp(argv[i], "-Wl,-rpath,", 11) == 0) {
            args[out++] = "-rpath";
            args[out++] = argv[i] + 11;
        } else {
            args[out++] = argv[i];
        }
    }
    /* Forma has no system libunwind; satisfy std's #[link(name = "unwind")]
     * with the project-local stub archive (see forma-unwind-stub.c). */
    args[out++] = "-L";
    args[out++] = (char *)unwind_lib_dir;
    args[out++] = "-lunwind";
    args[out] = NULL;

    pid_t pid = fork();
    if (pid == 0) {
        execv(linker, args);
        _exit(127);
    }
    int st = 0;
    waitpid(pid, &st, 0);
    free(args);
    return WIFEXITED(st) ? WEXITSTATUS(st) : 127;
}

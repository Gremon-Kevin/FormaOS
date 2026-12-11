// libsystem 的 C 运行时层（见 docs/design-proposals/0010-c-runtime-bsd.md）。
//
// 把 third_party/freebsd/libc 的白名单源码与 c/src 下的自写层编译成
// 位置无关对象，直接作为链接参数并入 libsystem.so（唯一 cdylib）。
// 不生成中间 .a：避免额外的 ar 依赖，也让导出面完全由链接器决定。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn collect_c_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => panic!("cannot read {}: {err}", dir.display()),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map_or(false, |x| x == "c"))
        .collect();
    files.sort();
    out.extend(files);
}

fn collect_cpp_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => panic!("cannot read {}: {err}", dir.display()),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map_or(false, |x| x == "cpp"))
        .collect();
    files.sort();
    out.extend(files);
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    // userspace/libs/libsystem -> repo root
    let root = manifest_dir
        .ancestors()
        .nth(3)
        .expect("repo root")
        .to_path_buf();
    let c_dir = manifest_dir.join("c");
    let include_dir = c_dir.join("include");
    let compat_dir = c_dir.join("bsdcompat");
    let freebsd_dir = root.join("third_party").join("freebsd");
    // strtod/strtold 的正确舍入后端复用 llvm-libc 的 __support（C++ 头）。
    let libc_dir = root.join("third_party").join("llvm").join("libc");
    let libc_shim = root.join("userspace").join("libs").join("libcxx").join("libc-shim");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("c-obj");
    fs::create_dir_all(&out_dir).expect("create c-obj dir");

    for dir in [
        &include_dir,
        &compat_dir,
        &freebsd_dir,
        &c_dir.join("src"),
        &c_dir.join("exports.txt"),
        &libc_dir,
        &libc_shim,
    ] {
        println!("cargo:rerun-if-changed={}", dir.display());
    }
    println!("cargo:rerun-if-env-changed=FORMA_CLANG");

    let clang = env::var("FORMA_CLANG").unwrap_or_else(|_| "clang".to_string());
    let version = Command::new(&clang)
        .arg("--version")
        .output()
        .unwrap_or_else(|err| {
            panic!(
                "C 运行时层需要 clang（FORMA_CLANG 可指定路径）: {clang}: {err}"
            )
        });
    if !version.status.success() {
        panic!(
            "clang 不可用（FORMA_CLANG 可指定路径）: {}\n{}",
            clang,
            String::from_utf8_lossy(&version.stderr)
        );
    }

    let mut sources = Vec::new();
    // 第三方位白名单：P0 string、P3 gen/regex、P4 msun。
    // `regex/engine.c` 与 msun 的 `bsdsrc/b_exp.c`、`b_log.c` 不是独立编译
    // 单元（被 regexec.c / b_tgamma.c #include），必须排除。
    const SKIP_SOURCES: [&str; 3] = ["engine.c", "b_exp.c", "b_log.c"];
    for sub in ["libc/string", "libc/gen", "libc/regex", "msun/src", "msun/bsdsrc"] {
        let mut found = Vec::new();
        collect_c_sources(&freebsd_dir.join(sub), &mut found);
        found.retain(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| !SKIP_SOURCES.contains(&n))
                .unwrap_or(true)
        });
        sources.extend(found);
    }
    collect_c_sources(&c_dir.join("src"), &mut sources);
    assert!(
        !sources.is_empty(),
        "no C sources found under {} or {}",
        freebsd_dir.display(),
        c_dir.join("src").display()
    );

    let mut objects = Vec::new();
    for (index, src) in sources.iter().enumerate() {
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("source");
        let obj = out_dir.join(format!("{index:03}-{stem}.o"));
        let status = Command::new(&clang)
            .args([
                // 与 userspace 目标一致的 SysV x86_64 / ELF，不带宿主 OS 宏。
                "--target=x86_64-unknown-none",
                "-fPIC",
                "-ffreestanding",
                "-fno-stack-protector",
                "-fno-asynchronous-unwind-tables",
                "-fno-unwind-tables",
                "-fno-common",
                "-O2",
                "-std=gnu11",
                // 绝不使用宿主 libc 头：只认我们自己的 ABI 头与兼容头。
                "-nostdinc",
                "-isystem",
            ])
            .arg(&include_dir)
            .args(["-isystem"])
            .arg(&compat_dir)
            // Windows 下 clang 用相对路径 + 反斜杠时，"源文件同目录"的
            // quoted include 搜索会失效（utils.h/regex2.h 找不到），
            // 显式把三棵树的目录加进来。
            .args(["-isystem"])
            .arg(freebsd_dir.join("libc").join("gen"))
            .args(["-isystem"])
            .arg(freebsd_dir.join("libc").join("regex"))
            .args(["-isystem"])
            .arg(freebsd_dir.join("msun").join("src"))
            .args(["-isystem"])
            .arg(freebsd_dir.join("msun").join("bsdsrc"))
            // fpmath.h 的机器相关部分（_fpmath.h）在 lib/libc/<arch>，
            // 公共部分在 lib/libc/include。
            .args(["-isystem"])
            .arg(freebsd_dir.join("libc").join("include"))
            .args(["-isystem"])
            .arg(freebsd_dir.join("libc").join("amd64"))
            // c/src 里的生成头（forma_unicode_tables.h）也要能被 quoted include 找到。
            .args(["-isystem"])
            .arg(c_dir.join("src"))
            .args([
                "-D__FORMA__=1",
                // fmax/fmin 系列直接走编译器内建（语义与 C99 一致，且不用
                // fpmath.h 的位联合体路径）。
                "-DUSE_BUILTIN_FMAX",
                "-DUSE_BUILTIN_FMIN",
                "-DUSE_BUILTIN_FMAXF",
                "-DUSE_BUILTIN_FMINF",
                "-Wno-unused-function",
                "-Wno-unused-parameter",
                "-Wno-unused-variable",
                "-Wno-parentheses",
                "-c",
            ])
            .arg(src)
            .arg("-o")
            .arg(&obj)
            .status()
            .unwrap_or_else(|err| panic!("failed to run {clang}: {err}"));
        if !status.success() {
            panic!("C compile failed: {}", src.display());
        }
        objects.push(obj);
    }

    // C++ 源（目前只有 strtod 的正确舍入后端）：header-only，不链 libc++。
    let mut cpp_sources = Vec::new();
    collect_cpp_sources(&c_dir.join("src"), &mut cpp_sources);
    for (index, src) in cpp_sources.iter().enumerate() {
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("source");
        let obj = out_dir.join(format!("cxx-{index:03}-{stem}.o"));
        let status = Command::new(&clang)
            .args([
                "--target=x86_64-unknown-none",
                "-fPIC",
                "-ffreestanding",
                "-fno-stack-protector",
                "-fno-asynchronous-unwind-tables",
                "-fno-unwind-tables",
                "-fno-exceptions",
                "-fno-rtti",
                "-fno-threadsafe-statics",
                "-fno-common",
                "-O2",
                "-std=c++17",
                "-nostdinc",
                "-nostdinc++",
                "-isystem",
            ])
            .arg(&include_dir)
            .args(["-isystem"])
            .arg(&compat_dir)
            .args(["-isystem"])
            .arg(&libc_shim)
            .args(["-isystem"])
            .arg(&libc_dir)
            .args([
                "-D__FORMA__=1",
                "-DLIBC_NAMESPACE=__llvm_libc",
                "-Wno-unused-function",
                "-Wno-unused-parameter",
                "-Wno-unused-variable",
                "-c",
            ])
            .arg(src)
            .arg("-o")
            .arg(&obj)
            .status()
            .unwrap_or_else(|err| panic!("failed to run {clang}: {err}"));
        if !status.success() {
            panic!("C++ compile failed: {}", src.display());
        }
        objects.push(obj);
    }

    // 对象直接进最终链接：libsystem.so 是唯一 cdylib，不需要中间归档。
    for obj in &objects {
        println!("cargo:rustc-link-arg={}", obj.display());
    }

    // cdylib 的版本脚本（rustc 生成）含 `local: *`，会压制
    // --export-dynamic-symbol 并让 --gc-sections 丢掉所有 C 符号。
    // 追加第二个 version-script（lld 会合并）把它们提升为 global：
    // 既保留 --gc-sections 的裁剪，又只导出 exports.txt 列出的名字。
    let exports = c_dir.join("exports.txt");
    println!("cargo:rerun-if-changed={}", exports.display());
    let text = fs::read_to_string(&exports).expect("read c/exports.txt");
    let mut script = String::from("{\n  global:\n");
    for line in text.lines() {
        let name = line.trim();
        if name.is_empty() || name.starts_with('#') {
            continue;
        }
        script.push_str("    ");
        script.push_str(name);
        script.push_str(";\n");
    }
    script.push_str("};\n");
    let map = out_dir.join("c-exports.map");
    fs::write(&map, script).expect("write c-exports.map");
    println!("cargo:rustc-link-arg=--version-script={}", map.display());
}

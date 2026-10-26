// twolevel — dynlinker 两级命名查找专项测试(Forma 目标,QEMU 串口输出)。
//
// 覆盖(严格 dyld 语义,扁平回退已移除):
//   T1 消费方优先:消费方自身导出优先于依赖库同名导出
//   T2 DT_NEEDED 闭包:依赖库导出可见,provider 指向依赖库
//   T3 严格两级:闭包外成员的同名导出不可见(扁平查找已删)
//   T4/T5 版本门控:Verneed 要求与提供方 Verdef 不匹配则解析失败,匹配则成功
//   T6 运行时符号:loader 自身(<dynlinker>)的 __dynlinker_* 运行时 ABI
//      对任何消费方可见(无 DT_NEEDED 边指向 loader,查找以它为固定种子)
//   T7 根程序向上回调:libsystem 的 _start 蹦床 extern "C" main——主程序
//      (<main>)是每个库作用域的头(ELF 全局作用域语义)
//   T8 loader 内部符号不泄漏:loader 也导出自己的 main,但 lib 的 main
//      导入必须绑到根程序而非 loader(2026-10-08 启动死循环的回归锚)
//   T9 两级缓存:/State/cache/dynlinker.socache 存在且形制有效(打包期
//      writeSystemCache 生成;生产 std 程序的依赖解析靠它)
//
// 与宿主完全解耦:测试在 Forma 目标上以 no_std 二进制运行,
// 经 dynrt 的串口 write 输出 PASS/FAIL,退出码 0/1。
#![no_std]
#![no_main]

extern crate alloc;
extern crate dynrt;

use alloc::{vec, vec::Vec};

pub(crate) use dynrt as os;

// 共享 dynlinker 的被测模块(两级查找核心)
#[path = "../../../libs/dynlinker/src/types.rs"]
mod types;
#[path = "../../../libs/dynlinker/src/symbol.rs"]
mod symbol;

use types::{Image, Namespace, SymbolScope};

const SYM_SIZE: usize = 24;

/// strtab 构建器:偏移 0 保留 NUL,其后逐个追加名字。
struct Names {
    buf: Vec<u8>,
}

impl Names {
    fn new() -> Self {
        Names { buf: vec![0u8] }
    }
    fn push(&mut self, s: &[u8]) -> u32 {
        let off = self.buf.len() as u32;
        self.buf.extend_from_slice(s);
        self.buf.push(0);
        off
    }
    fn len(&self) -> usize {
        self.buf.len()
    }
}

/// 生成一个 Elf64_Sym 原始字节(name=strtab 偏移,info=binding<<4|2)。
fn sym_bytes(name_off: u32, value: u64, binding: u8, defined: bool) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&name_off.to_le_bytes());
    b.push((binding << 4) | 2);
    b.push(0);
    b.extend_from_slice(&(if defined { 1u16 } else { 0u16 }).to_le_bytes());
    b.extend_from_slice(&value.to_le_bytes());
    b.extend_from_slice(&0u64.to_le_bytes());
    b
}

struct Def {
    name: &'static [u8],
    value: u64,
    binding: u8, // 1=STB_GLOBAL 2=STB_WEAK
}

/// 构建测试镜像:泄漏一块缓冲(strtab+symtab+versym+verdef+verneed),
/// 绝对地址字段全部指入该缓冲(read_pod/str_at 按地址直读)。
///
/// symtab 布局:[0]=null;[1..]=imports(未定义,shndx=0);其后为 exports。
struct ImgBuilder {
    id: u32,
    soname: &'static [u8],
    needed: Vec<u32>,
    imports: Vec<u32>,
    exports: Vec<(u32, u64, u8)>,
    versym: Vec<u16>,
    verdef: Option<(u16, u32)>,
    verneed: Vec<(u16, u32)>,
    names: Names,
}

impl ImgBuilder {
    fn new(id: u32, soname: &'static [u8]) -> Self {
        let mut names = Names::new();
        let _so = names.push(soname);
        ImgBuilder {
            id,
            soname,
            needed: Vec::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            versym: Vec::new(),
            verdef: None,
            verneed: Vec::new(),
            names,
        }
    }
    fn need(&mut self, soname: &'static [u8]) {
        let off = self.names.push(soname);
        self.needed.push(off);
    }
    fn import(&mut self, name: &'static [u8], ver_idx: u16) {
        let off = self.names.push(name);
        let idx = 1 + self.imports.len() as u16;
        self.imports.push(off);
        if self.versym.len() < idx as usize + 1 {
            self.versym.resize(idx as usize + 1, 1);
        }
        self.versym[idx as usize] = ver_idx;
    }
    fn export(&mut self, name: &'static [u8], value: u64, binding: u8, ver_idx: u16) {
        let off = self.names.push(name);
        let idx = (1 + self.imports.len() + self.exports.len()) as u16;
        self.exports.push((off, value, binding));
        if self.versym.len() < idx as usize + 1 {
            self.versym.resize(idx as usize + 1, 1);
        }
        self.versym[idx as usize] = ver_idx;
    }
    fn set_verdef(&mut self, ver_idx: u16, name: &'static [u8]) {
        let off = self.names.push(name);
        self.verdef = Some((ver_idx, off));
    }
    fn add_verneed(&mut self, ver_idx: u16, name: &'static [u8]) {
        let off = self.names.push(name);
        self.verneed.push((ver_idx, off));
    }
}

/// 落成镜像:布局 [strtab|symtab|versym|verdef|verneed],绝对地址指入。
fn finish(b: &mut ImgBuilder) -> Image {
    let n_syms = (1 + b.imports.len() + b.exports.len()) as u64;
    let strtab_len = b.names.len();
    let symtab_off = strtab_len;
    let symtab_len = n_syms as usize * SYM_SIZE;
    let versym_off = symtab_off + symtab_len;
    let versym_len = n_syms as usize * 2;
    let verdef_off = versym_off + versym_len;
    let verdef_len = if b.verdef.is_some() { 28 } else { 0 };
    let verneed_off = verdef_off + verdef_len;
    let verneed_len = if !b.verneed.is_empty() {
        16 + b.verneed.len() * 16
    } else {
        0
    };
    let total = verneed_off + verneed_len;

    let mut mem = vec![0u8; total];
    mem[..strtab_len].copy_from_slice(&b.names.buf);

    let mut symtab: Vec<u8> = Vec::new();
    symtab.extend_from_slice(&[0u8; SYM_SIZE]); // [0] null
    for name_off in &b.imports {
        symtab.extend_from_slice(&sym_bytes(*name_off, 0, 1, false));
    }
    for (name_off, value, binding) in &b.exports {
        symtab.extend_from_slice(&sym_bytes(*name_off, *value, *binding, true));
    }
    mem[symtab_off..symtab_off + symtab_len].copy_from_slice(&symtab);

    for (i, v) in b.versym.iter().enumerate() {
        let p = versym_off + i * 2;
        mem[p..p + 2].copy_from_slice(&v.to_le_bytes());
    }

    if let Some((vi, vname_off)) = b.verdef {
        let off = verdef_off;
        mem[off..off + 2].copy_from_slice(&1u16.to_le_bytes()); // vd_version
        mem[off + 2..off + 4].copy_from_slice(&0u16.to_le_bytes()); // vd_flags
        mem[off + 4..off + 6].copy_from_slice(&vi.to_le_bytes()); // vd_idx
        mem[off + 6..off + 8].copy_from_slice(&1u16.to_le_bytes()); // vd_cnt
        mem[off + 8..off + 12].copy_from_slice(&0u32.to_le_bytes()); // vd_hash
        mem[off + 12..off + 16].copy_from_slice(&20u32.to_le_bytes()); // vd_aux
        mem[off + 16..off + 20].copy_from_slice(&0u32.to_le_bytes()); // vd_next
        let a = off + 20;
        mem[a..a + 4].copy_from_slice(&vname_off.to_le_bytes()); // vda_name
        mem[a + 4..a + 8].copy_from_slice(&0u32.to_le_bytes()); // vda_next
    }

    if !b.verneed.is_empty() {
        let off = verneed_off;
        mem[off..off + 2].copy_from_slice(&1u16.to_le_bytes()); // vn_version
        mem[off + 2..off + 4]
            .copy_from_slice(&(b.verneed.len() as u16).to_le_bytes()); // vn_cnt
        mem[off + 4..off + 8].copy_from_slice(&0u32.to_le_bytes()); // vn_file
        mem[off + 8..off + 12].copy_from_slice(&16u32.to_le_bytes()); // vn_aux
        mem[off + 12..off + 16].copy_from_slice(&0u32.to_le_bytes()); // vn_next
        for (i, (vi, vname_off)) in b.verneed.iter().enumerate() {
            let a = verneed_off + 16 + i * 16;
            mem[a..a + 4].copy_from_slice(&0u32.to_le_bytes()); // vna_hash
            mem[a + 4..a + 6].copy_from_slice(&0u16.to_le_bytes()); // vna_flags
            mem[a + 6..a + 8].copy_from_slice(&vi.to_le_bytes()); // vna_other
            mem[a + 8..a + 12].copy_from_slice(&vname_off.to_le_bytes()); // vna_name
            mem[a + 12..a + 16].copy_from_slice(&0u32.to_le_bytes()); // vna_next
        }
    }

    let start = alloc::boxed::Box::leak(mem.into_boxed_slice()).as_ptr() as u64;
    let end = start + total as u64;

    Image {
        id: types::ImageId(b.id),
        base: 0,
        start,
        end,
        strtab: start,
        symtab: start + symtab_off as u64,
        rela: 0,
        relasz: 0,
        relaent: 0,
        relr: 0,
        relrsz: 0,
        relrent: 0,
        jmprel: 0,
        jmprelsz: 0,
        pltgot: 0,
        hash: 0,
        gnu_hash: 0,
        needed: b.needed.iter().map(|o| *o as u64).collect(),
        elf_bytes: None,
        nsyms: n_syms as usize,
        digest: [0; 32],
        name: b.soname.to_vec(),
        soname: b.soname.to_vec(),
        tls_init: 0,
        tls_filesz: 0,
        tls_memsz: 0,
        tls_align: 0,
        tls_offset: 0,
        init: 0,
        fini: 0,
        init_array: 0,
        init_arraysz: 0,
        fini_array: 0,
        fini_arraysz: 0,
        rpath: Vec::new(),
        runpath: Vec::new(),
        flags: 0,
        flags_1: 0,
        relro: 0,
        relrosz: 0,
        versym: if b.versym.is_empty() {
            0
        } else {
            start + versym_off as u64
        },
        verdef: if b.verdef.is_some() {
            start + verdef_off as u64
        } else {
            0
        },
        verdefnum: if b.verdef.is_some() { 1 } else { 0 },
        verneed: if !b.verneed.is_empty() {
            start + verneed_off as u64
        } else {
            0
        },
        verneednum: if !b.verneed.is_empty() { 1 } else { 0 },
        eh_frame: 0,
        eh_frame_size: 0,
        eh_frame_hdr: 0,
        eh_frame_hdr_size: 0,
        segments: Vec::new(),
        state: types::LifecycleState::Loaded,
    }
}

fn check(what: &[u8], ok: bool, fails: &mut usize) {
    let _ = os::write(2, if ok { b"  [PASS] " } else {
        *fails += 1;
        b"  [FAIL] "
    });
    let _ = os::write(2, what);
    let _ = os::write(2, b"\n");
}

/// 两级查找入口:闭包 = 消费方 + DT_NEEDED 传递闭包,限根命名空间。
fn resolve_two_level(
    images: &[Image],
    namespaces: &[Namespace],
    source: &Image,
    index: usize,
    name: &[u8],
    scratch: &mut symbol::LookupScratch,
) -> Option<(u64, Option<types::ImageId>)> {
    symbol::lookup_version_in_namespace_scratch(
        images, namespaces, 0, source, index, name, scratch,
    )
}

// dynrt 的 __libos_trampoline 经 extern "C" main 调进来:no_main 之下必须是
// no_mangle 的 C ABI 符号,普通 fn main 不产出 "main" 符号——链接器会留一个
// call 0(运行时 = 镜像基址 = ELF 头 NX 页),首次运行即 #PF(实测教训)。
#[no_mangle]
pub extern "C" fn main() {
    let mut fails = 0usize;

    // 布局:consumer(id0) 需要 lib_a.so(id1);lib_b.so(id2) 为命名空间
    // 成员但不在闭包内。
    let mut c1 = ImgBuilder::new(0, b"test.exe");
    c1.need(b"lib_a.so");
    c1.import(b"foo", 1);
    c1.export(b"foo", 0x1000, 1, 1);
    let consumer = finish(&mut c1);

    let mut la1 = ImgBuilder::new(1, b"lib_a.so");
    la1.export(b"bar", 0x2000, 1, 1);
    let lib_a = finish(&mut la1);

    let mut lb1 = ImgBuilder::new(2, b"lib_b.so");
    lb1.export(b"baz", 0x3000, 1, 1);
    let lib_b = finish(&mut lb1);

    let images = [consumer, lib_a, lib_b];
    let namespaces = [Namespace {
        members: vec![types::ImageId(0), types::ImageId(1), types::ImageId(2)],
        parent: None,
    }];
    let mut scratch = symbol::LookupScratch::new();

    // T1 消费方优先
    match resolve_two_level(&images, &namespaces, &images[0], 1, b"foo", &mut scratch) {
        Some((addr, Some(provider)))
            if addr == 0x1000 && provider == types::ImageId(0) =>
        {
            check(b"T1 consumer priority", true, &mut fails)
        }
        _ => check(b"T1 consumer priority", false, &mut fails),
    }

    // T2 闭包解析:bar 仅 lib_a 导出
    match resolve_two_level(&images, &namespaces, &images[0], 1, b"bar", &mut scratch) {
        Some((addr, Some(provider)))
            if addr == 0x2000 && provider == types::ImageId(1) =>
        {
            check(b"T2 needed closure", true, &mut fails)
        }
        _ => check(b"T2 needed closure", false, &mut fails),
    }

    // T3 严格两级:baz 仅闭包外成员导出 → 解析失败
    match resolve_two_level(&images, &namespaces, &images[0], 1, b"baz", &mut scratch) {
        None => check(b"T3 strict: outside closure invisible", true, &mut fails),
        _ => check(b"T3 strict: outside closure invisible", false, &mut fails),
    }

    // T4 版本不匹配:提供方无版本导出不满足带版本请求
    let mut c2 = ImgBuilder::new(0, b"test.exe");
    c2.need(b"lib_a.so");
    c2.import(b"foo", 2); // 要求版本下标 2
    c2.add_verneed(2, b"V2");
    let consumer_v = finish(&mut c2);

    let mut la2 = ImgBuilder::new(1, b"lib_a.so");
    la2.export(b"foo", 0x2000, 1, 1); // 无版本
    let lib_a_v = finish(&mut la2);

    let images_v = [consumer_v, lib_a_v];
    match resolve_two_level(&images_v, &namespaces, &images_v[0], 1, b"foo", &mut scratch) {
        None => check(b"T4 version mismatch fails", true, &mut fails),
        _ => check(b"T4 version mismatch fails", false, &mut fails),
    }

    // T5 版本匹配:提供方 Verdef "V2" 与请求一致 → 成功
    let mut c3 = ImgBuilder::new(0, b"test.exe");
    c3.need(b"lib_a.so");
    c3.import(b"foo", 2);
    c3.add_verneed(2, b"V2");
    let consumer_v2 = finish(&mut c3);

    let mut la3 = ImgBuilder::new(1, b"lib_a.so");
    la3.export(b"foo", 0x2000, 1, 1);
    la3.set_verdef(2, b"V2");
    let lib_a_v2 = finish(&mut la3);

    let images_v2 = [consumer_v2, lib_a_v2];
    match resolve_two_level(&images_v2, &namespaces, &images_v2[0], 1, b"foo", &mut scratch) {
        Some((addr, _)) if addr == 0x2000 => check(b"T5 version match resolves", true, &mut fails),
        _ => check(b"T5 version match resolves", false, &mut fails),
    }

    // T6 运行时符号:loader 镜像(<dynlinker>)不在消费方 DT_NEEDED 闭包内,
    // 但其导出必须可见——libsystem 的 dlsym 蹦床依赖此语义。
    let mut c4 = ImgBuilder::new(0, b"test.exe");
    c4.import(b"__dynlinker_dlsym_with_caller", 1);
    let consumer_m = finish(&mut c4);
    let mut ld = ImgBuilder::new(1, b"<dynlinker>");
    ld.export(b"__dynlinker_dlsym_with_caller", 0x4000, 1, 1);
    let loader_img = finish(&mut ld);
    let images_m = [consumer_m, loader_img];
    let namespaces_m = [Namespace {
        members: vec![types::ImageId(0), types::ImageId(1)],
        parent: None,
    }];
    match resolve_two_level(&images_m, &namespaces_m, &images_m[0], 1, b"__dynlinker_dlsym_with_caller", &mut scratch)
    {
        Some((addr, Some(provider)))
            if addr == 0x4000 && provider == types::ImageId(1) =>
        {
            check(b"T6 runtime loader symbol visible", true, &mut fails)
        }
        _ => check(b"T6 runtime loader symbol visible", false, &mut fails),
    }

    // T7 根程序向上回调:lib(如 libsystem)导入 main,主程序导出 main。
    let mut lib = ImgBuilder::new(0, b"libsystem.so");
    lib.import(b"main", 1);
    let lib_img = finish(&mut lib);
    let mut exe = ImgBuilder::new(1, b"<main>");
    exe.export(b"main", 0x5000, 1, 1);
    let exe_img = finish(&mut exe);
    let images_u = [lib_img, exe_img];
    let namespaces_u = [Namespace {
        members: vec![types::ImageId(0), types::ImageId(1)],
        parent: None,
    }];
    match resolve_two_level(&images_u, &namespaces_u, &images_u[0], 1, b"main", &mut scratch) {
        Some((addr, Some(provider)))
            if addr == 0x5000 && provider == types::ImageId(1) =>
        {
            check(b"T7 root executable upward main", true, &mut fails)
        }
        _ => check(b"T7 root executable upward main", false, &mut fails),
    }

    // T8 loader 内部符号不泄漏:loader 导出自己的 main,lib 的 main 导入
    // 必须绑到根程序(0x5000),绝不能绑到 loader(0x9000)。
    let mut lib2 = ImgBuilder::new(0, b"libsystem.so");
    lib2.import(b"main", 1);
    let lib2_img = finish(&mut lib2);
    let mut exe2 = ImgBuilder::new(1, b"<main>");
    exe2.export(b"main", 0x5000, 1, 1);
    let exe2_img = finish(&mut exe2);
    let mut ld2 = ImgBuilder::new(2, b"<dynlinker>");
    ld2.export(b"main", 0x9000, 1, 1);
    let ld2_img = finish(&mut ld2);
    let images_l = [lib2_img, exe2_img, ld2_img];
    let namespaces_l = [Namespace {
        members: vec![types::ImageId(0), types::ImageId(1), types::ImageId(2)],
        parent: None,
    }];
    match resolve_two_level(&images_l, &namespaces_l, &images_l[0], 1, b"main", &mut scratch) {
        Some((addr, Some(provider)))
            if addr == 0x5000 && provider == types::ImageId(1) =>
        {
            check(b"T8 loader main never leaks", true, &mut fails)
        }
        _ => check(b"T8 loader main never leaks", false, &mut fails),
    }

    // T9 两级缓存(socache)成功确认:/State/cache/dynlinker.socache 存在、
    // 首行是 FORMAOS-SOCACHE 1、含 ≥1 条带路径条目。生产 std 程序的依赖
    // 解析靠它;缓存缺失/截断时 dynlinker 回退逐次 open 搜索(慢但不炸),
    // 本项失败说明打包未跑 writeSystemCache 或镜像挂载失败。
    {
        const SOCACHE: &[u8] = b"/State/cache/dynlinker.socache\0";
        let fd = os::open(SOCACHE, os::O_RDONLY);
        let mut ok = false;
        if fd >= 0 {
            let mut buf = [0u8; 512];
            let n = os::read(fd as u32, &mut buf);
            let _ = os::close(fd as u32);
            // 第 1 行 = 头(18 字节含 \n);第 2 行 = `<64hex> /path`,
            // 64hex 后是空格(第 83 字节),随后是 /System/lib/...。
            if n > 20 && &buf[..18] == b"FORMAOS-SOCACHE 1\n" {
                let line_start = 18usize;
                let space = buf[line_start..].iter()
                    .position(|b| *b == b' ')
                    .map(|p| p + line_start)
                    .unwrap_or(0);
                let slash = buf.get(space + 1).copied().unwrap_or(0);
                ok = space == line_start + 64 && slash == b'/';
            }
        }
        if ok {
            check(b"T9 socache present and valid", true, &mut fails)
        } else {
            check(b"T9 socache present and valid", false, &mut fails)
        }
    }

    if fails == 0 {
        let _ = os::write(2, b"twolevel: all green\n");
        os::exit(0);
    }
    let _ = os::write(2, b"twolevel: FAIL\n");
    os::exit(1);
}

// SymbolScope 引用标记(查找入口类型面保留;当前测试未直接用)。
#[allow(dead_code)]
fn _scope_marker(_s: SymbolScope) {}

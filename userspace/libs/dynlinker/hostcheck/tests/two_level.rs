// two_level_host.rs — 两级查找的宿主侧单元测试(不经 QEMU,快速迭代)。
//
// 复用 dynlinker 的 symbol.rs/types.rs(与 Forma 目标 bin 同一套被测代码);
// types.rs 仅在 aux() 里用 os::rt::auxv(),宿主测试桩返回空向量即可——
// 两级查找路径不读 auxv。
#![no_std]

extern crate alloc;

#[path = "../../src/types.rs"]
mod types;

// types.rs 的 os 依赖桩:auxv 为空(查找路径不消费 auxv)。
mod os {
    pub mod rt {
        pub fn auxv() -> *const u64 {
            core::ptr::null()
        }
    }
}

#[path = "../../src/symbol.rs"]
mod symbol;

use types::{Image, ImageId, Namespace};

const SYM_SIZE: usize = 24;

struct Names {
    buf: alloc::vec::Vec<u8>,
}

impl Names {
    fn new() -> Self {
        Names { buf: alloc::vec![0u8] }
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

fn sym_bytes(name_off: u32, value: u64, defined: bool) -> alloc::vec::Vec<u8> {
    let mut b = alloc::vec::Vec::new();
    b.extend_from_slice(&name_off.to_le_bytes());
    b.push(0x12); // STB_GLOBAL << 4 | STT_FUNC
    b.push(0);
    b.extend_from_slice(&(if defined { 1u16 } else { 0u16 }).to_le_bytes());
    b.extend_from_slice(&value.to_le_bytes());
    b.extend_from_slice(&0u64.to_le_bytes());
    b
}

/// 构建测试镜像:泄漏一块缓冲(与 Forma bin 的 ImgBuilder 同构)。
struct Builder {
    id: u32,
    soname: &'static [u8],
    needed: alloc::vec::Vec<u32>,
    imports: alloc::vec::Vec<u32>,
    exports: alloc::vec::Vec<(u32, u64)>,
    versym: alloc::vec::Vec<u16>,
    verdef: Option<(u16, u32)>,
    verneed: alloc::vec::Vec<(u16, u32)>,
    names: Names,
}

impl Builder {
    fn new(id: u32, soname: &'static [u8]) -> Self {
        let mut names = Names::new();
        let _ = names.push(soname);
        Builder {
            id,
            soname,
            needed: alloc::vec::Vec::new(),
            imports: alloc::vec::Vec::new(),
            exports: alloc::vec::Vec::new(),
            versym: alloc::vec::Vec::new(),
            verdef: None,
            verneed: alloc::vec::Vec::new(),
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
    fn export(&mut self, name: &'static [u8], value: u64, ver_idx: u16) {
        let off = self.names.push(name);
        let idx = (1 + self.imports.len() + self.exports.len()) as u16;
        self.exports.push((off, value));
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

    fn finish(self) -> Image {
        let mut b = self;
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

        let mut mem = alloc::vec![0u8; total];
        mem[..strtab_len].copy_from_slice(&b.names.buf);

        let mut symtab = alloc::vec::Vec::new();
        symtab.extend_from_slice(&[0u8; SYM_SIZE]);
        for name_off in &b.imports {
            symtab.extend_from_slice(&sym_bytes(*name_off, 0, false));
        }
        for (name_off, value) in &b.exports {
            symtab.extend_from_slice(&sym_bytes(*name_off, *value, true));
        }
        mem[symtab_off..symtab_off + symtab_len].copy_from_slice(&symtab);

        for (i, v) in b.versym.iter().enumerate() {
            let p = versym_off + i * 2;
            mem[p..p + 2].copy_from_slice(&v.to_le_bytes());
        }

        if let Some((vi, vname_off)) = b.verdef {
            let off = verdef_off;
            mem[off..off + 2].copy_from_slice(&1u16.to_le_bytes());
            mem[off + 2..off + 4].copy_from_slice(&0u16.to_le_bytes());
            mem[off + 4..off + 6].copy_from_slice(&vi.to_le_bytes());
            mem[off + 6..off + 8].copy_from_slice(&1u16.to_le_bytes());
            mem[off + 8..off + 12].copy_from_slice(&0u32.to_le_bytes());
            mem[off + 12..off + 16].copy_from_slice(&20u32.to_le_bytes());
            mem[off + 16..off + 20].copy_from_slice(&0u32.to_le_bytes());
            let a = off + 20;
            mem[a..a + 4].copy_from_slice(&vname_off.to_le_bytes());
            mem[a + 4..a + 8].copy_from_slice(&0u32.to_le_bytes());
        }

        if !b.verneed.is_empty() {
            let off = verneed_off;
            mem[off..off + 2].copy_from_slice(&1u16.to_le_bytes());
            mem[off + 2..off + 4]
                .copy_from_slice(&(b.verneed.len() as u16).to_le_bytes());
            mem[off + 4..off + 8].copy_from_slice(&0u32.to_le_bytes());
            mem[off + 8..off + 12].copy_from_slice(&16u32.to_le_bytes());
            mem[off + 12..off + 16].copy_from_slice(&0u32.to_le_bytes());
            for (i, (vi, vname_off)) in b.verneed.iter().enumerate() {
                let a = verneed_off + 16 + i * 16;
                mem[a..a + 4].copy_from_slice(&0u32.to_le_bytes());
                mem[a + 4..a + 6].copy_from_slice(&0u16.to_le_bytes());
                mem[a + 6..a + 8].copy_from_slice(&vi.to_le_bytes());
                mem[a + 8..a + 12].copy_from_slice(&vname_off.to_le_bytes());
                mem[a + 12..a + 16].copy_from_slice(&0u32.to_le_bytes());
            }
        }

        let start = alloc::boxed::Box::leak(mem.into_boxed_slice()).as_ptr() as u64;

        Image {
            id: ImageId(b.id),
            base: 0,
            start,
            end: start + total as u64,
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
            rpath: alloc::vec::Vec::new(),
            runpath: alloc::vec::Vec::new(),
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
            segments: alloc::vec::Vec::new(),
            state: types::LifecycleState::Loaded,
        }
    }
}

fn resolve(
    images: &[Image],
    namespaces: &[Namespace],
    source: &Image,
    index: usize,
    name: &[u8],
) -> Option<(u64, Option<ImageId>)> {
    let mut scratch = symbol::LookupScratch::new();
    symbol::lookup_version_in_namespace_scratch(
        images, namespaces, 0, source, index, name, &mut scratch,
    )
}

/// T2 对应:消费方经 DT_NEEDED 闭包解析依赖库导出。
#[test]
fn needed_closure_resolves_from_dependency() {
    let mut c = Builder::new(0, b"test.exe");
    c.need(b"lib_a.so");
    c.import(b"bar", 1);
    let consumer = c.finish();

    let mut a = Builder::new(1, b"lib_a.so");
    a.export(b"bar", 0x2000, 1);
    let lib_a = a.finish();

    let images = [consumer, lib_a];
    let namespaces = [Namespace {
        members: alloc::vec![ImageId(0), ImageId(1)],
        parent: None,
    }];
    let r = resolve(&images, &namespaces, &images[0], 1, b"bar");
    assert_eq!(r, Some((0x2000, Some(ImageId(1)))));
}

/// T5 对应:提供方 Verdef 与请求版本一致则解析成功。
#[test]
fn version_match_resolves() {
    let mut c = Builder::new(0, b"test.exe");
    c.need(b"lib_a.so");
    c.import(b"foo", 2);
    c.add_verneed(2, b"V2");
    let consumer = c.finish();

    let mut a = Builder::new(1, b"lib_a.so");
    a.export(b"foo", 0x2000, 1);
    a.set_verdef(2, b"V2");
    let lib_a = a.finish();

    let images = [consumer, lib_a];
    let namespaces = [Namespace {
        members: alloc::vec![ImageId(0), ImageId(1)],
        parent: None,
    }];
    let r = resolve(&images, &namespaces, &images[0], 1, b"foo");
    assert_eq!(r, Some((0x2000, Some(ImageId(1)))));
}

/// T4 对应:提供方根本不提供该版本(无 verdef)则版本化请求失败。
#[test]
fn version_absent_provider_fails() {
    let mut c = Builder::new(0, b"test.exe");
    c.need(b"lib_a.so");
    c.import(b"foo", 2);
    c.add_verneed(2, b"V2");
    let consumer = c.finish();

    let mut a = Builder::new(1, b"lib_a.so");
    a.export(b"foo", 0x2000, 1); // 无 verdef
    let lib_a = a.finish();

    let images = [consumer, lib_a];
    let namespaces = [Namespace {
        members: alloc::vec![ImageId(0), ImageId(1)],
        parent: None,
    }];
    assert_eq!(resolve(&images, &namespaces, &images[0], 1, b"foo"), None);
}

/// QEMU T1+T2 的完整复刻:三镜像(含闭包外 lib_b)、消费方自带同名导出、
/// 两级查找共用同一个 scratch(与 Forma bin 的驱动一致)。
#[test]
fn qemu_t1_t2_sequence_with_shared_scratch() {
    let mut c1 = Builder::new(0, b"test.exe");
    c1.need(b"lib_a.so");
    c1.import(b"foo", 1);
    c1.export(b"foo", 0x1000, 1);
    let consumer = c1.finish();

    let mut la1 = Builder::new(1, b"lib_a.so");
    la1.export(b"bar", 0x2000, 1);
    let lib_a = la1.finish();

    let mut lb1 = Builder::new(2, b"lib_b.so");
    lb1.export(b"baz", 0x3000, 1);
    let lib_b = lb1.finish();

    let images = [consumer, lib_a, lib_b];
    let namespaces = [Namespace {
        members: alloc::vec![ImageId(0), ImageId(1), ImageId(2)],
        parent: None,
    }];
    let mut scratch = symbol::LookupScratch::new();

    let r1 = symbol::lookup_version_in_namespace_scratch(
        &images,
        &namespaces,
        0,
        &images[0],
        1,
        b"foo",
        &mut scratch,
    );
    assert_eq!(r1, Some((0x1000, Some(ImageId(0)))));

    let r2 = symbol::lookup_version_in_namespace_scratch(
        &images,
        &namespaces,
        0,
        &images[0],
        1,
        b"bar",
        &mut scratch,
    );
    assert_eq!(r2, Some((0x2000, Some(ImageId(1)))));
}

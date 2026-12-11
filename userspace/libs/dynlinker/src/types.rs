use alloc::{boxed::Box, vec::Vec};
use core::{mem, ptr, slice};
use crate::os;

pub(crate) const PT_LOAD: u32 = 1;
pub(crate) const PT_DYNAMIC: u32 = 2;
pub(crate) const PT_TLS: u32 = 7;
pub(crate) const PT_PHDR: u32 = 6;
pub(crate) const ET_DYN: u16 = 3;
pub(crate) const EM_X86_64: u16 = 62;
pub(crate) const DT_NULL: i64 = 0;
pub(crate) const DT_NEEDED: i64 = 1;
pub(crate) const DT_PLTGOT: i64 = 3;
pub(crate) const DT_SONAME: i64 = 14;
pub(crate) const DT_STRTAB: i64 = 5;
pub(crate) const DT_SYMTAB: i64 = 6;
pub(crate) const DT_RELA: i64 = 7;
pub(crate) const DT_RELASZ: i64 = 8;
pub(crate) const DT_RELAENT: i64 = 9;
pub(crate) const DT_HASH: i64 = 4;
pub(crate) const DT_GNU_HASH: i64 = 0x6ffffef5;
pub(crate) const DT_JMPREL: i64 = 23;
pub(crate) const DT_PLTRELSZ: i64 = 2;
pub(crate) const DT_INIT: i64 = 12;
pub(crate) const DT_FINI: i64 = 13;
pub(crate) const DT_INIT_ARRAY: i64 = 25;
pub(crate) const DT_FINI_ARRAY: i64 = 26;
pub(crate) const DT_INIT_ARRAYSZ: i64 = 27;
pub(crate) const DT_FINI_ARRAYSZ: i64 = 28;
pub(crate) const DT_RPATH: i64 = 15;
pub(crate) const DT_RUNPATH: i64 = 29;
pub(crate) const DT_FLAGS: i64 = 30;
pub(crate) const DT_RELRSZ: i64 = 35;
pub(crate) const DT_RELR: i64 = 36;
pub(crate) const DT_RELRENT: i64 = 37;
pub(crate) const DT_FLAGS_1: i64 = 0x6fff_fffb;
pub(crate) const DT_RELRO: i64 = 0x6ffffdf8;
pub(crate) const DT_VERSYM: i64 = 0x6ffffff0;
pub(crate) const DT_VERDEF: i64 = 0x6ffffffc;
pub(crate) const DT_VERDEFNUM: i64 = 0x6ffffffd;
pub(crate) const DT_VERNEED: i64 = 0x6ffffffe;
pub(crate) const DT_VERNEEDNUM: i64 = 0x6fffffff;
pub(crate) const PT_GNU_EH_FRAME: u32 = 0x6474e550;
pub(crate) const PT_GNU_RELRO: u32 = 0x6474e552;
pub(crate) const PF_X: u32 = 1;
pub(crate) const PF_W: u32 = 2;

// dlopen flags (standard POSIX subset)
pub(crate) const RTLD_LAZY: u64 = 1;
pub(crate) const RTLD_NOW: u64 = 2;
pub(crate) const RTLD_LOCAL: u64 = 0;
pub(crate) const RTLD_GLOBAL: u64 = 0x100;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Phdr {
    pub typ: u32,
    pub flags: u32,
    pub off: u64,
    pub va: u64,
    pub pa: u64,
    pub filesz: u64,
    pub memsz: u64,
    pub align: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Dyn {
    pub tag: i64,
    pub val: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Sym {
    pub name: u32,
    pub info: u8,
    pub other: u8,
    pub shndx: u16,
    pub value: u64,
    pub size: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Rela {
    pub off: u64,
    pub info: u64,
    pub addend: i64,
}
#[derive(Clone, Copy)]
pub(crate) struct LoadSegment {
    pub start: u64,
    pub end: u64,
    pub flags: u32,
}
#[repr(C)]
pub(crate) struct Elf64Hdr {
    pub ident: [u8; 16],
    pub typ: u16,
    pub machine: u16,
    pub ver: u32,
    pub entry: u64,
    pub phoff: u64,
    pub shoff: u64,
    pub flags: u32,
    pub ehsize: u16,
    pub phentsize: u16,
    pub phnum: u16,
    pub shentsize: u16,
    pub shnum: u16,
    pub shstrndx: u16,
}

// -----------------------------------------------------------------------
// ImageId — stable per-image identifier
// -----------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct ImageId(pub u32);

impl ImageId {
    pub fn as_u64(self) -> u64 {
        self.0 as u64
    }
    pub fn as_usize(self) -> usize {
        self.0 as usize
    }
}

// -----------------------------------------------------------------------
// SymbolScope — per-image symbol visibility
// -----------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SymbolScope {
    Local,
    Global,
}

// -----------------------------------------------------------------------
// LinkMapNode — per-image object-graph node
// -----------------------------------------------------------------------
#[derive(Clone)]
pub(crate) struct LinkMapNode {
    pub refs: u32,
    pub deps: Vec<ImageId>,
    pub scope: SymbolScope,
}

/// A symbol-visibility domain.  Membership and parent links are explicit so
/// a failed lookup cannot accidentally widen into the manager's flat image
/// list.  The root namespace currently owns the process startup closure;
/// isolated dlopen domains can be added without changing symbol ABI.
#[derive(Clone)]
pub(crate) struct Namespace {
    pub members: Vec<ImageId>,
    pub parent: Option<usize>,
}

/// A resolved undefined symbol. Native two-level bindings retain their
/// provider identity; a `None` provider denotes a flat-namespace fallback.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SymbolBinding {
    pub consumer: ImageId,
    pub symbol_index: usize,
    pub provider: Option<ImageId>,
}

// -----------------------------------------------------------------------
// LifecycleState — per-image state machine
// -----------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LifecycleState {
    Mapped,
    Loaded,
    Relocated,
    Initialized,
    Active,
    Finalizing,
    Quarantined,
    Failed,
}

impl LifecycleState {
    /// Legal state-machine edges. Any assignment off these edges is a
    /// programming error (asserted in `Image::set_state`).
    pub(crate) fn transitions_to(&self, next: LifecycleState) -> bool {
        matches!(
            (*self, next),
            (LifecycleState::Mapped, LifecycleState::Loaded)
                | (LifecycleState::Loaded, LifecycleState::Relocated)
                | (LifecycleState::Relocated, LifecycleState::Initialized)
                | (LifecycleState::Initialized, LifecycleState::Active)
                | (LifecycleState::Active, LifecycleState::Finalizing)
                | (LifecycleState::Finalizing, LifecycleState::Quarantined)
                | (_, LifecycleState::Failed)
        )
    }
}

// -----------------------------------------------------------------------
// Image — unified ELF shared-object descriptor
// -----------------------------------------------------------------------
#[derive(Clone)]
pub(crate) struct Image {
    pub id: ImageId,
    pub base: u64,
    pub start: u64,
    pub end: u64,
    pub strtab: u64,
    pub symtab: u64,
    pub rela: u64,
    pub relasz: u64,
    pub relaent: u64,
    pub relr: u64,
    pub relrsz: u64,
    pub relrent: u64,
    pub jmprel: u64,
    pub jmprelsz: u64,
    pub pltgot: u64,
    pub hash: u64,
    pub gnu_hash: u64,
    pub needed: Vec<u64>,
    pub elf_bytes: Option<Vec<u8>>,
    /// Number of entries in the dynamic symbol table, computed once after
    /// the image metadata has been validated.
    pub nsyms: usize,
    /// SHA-256 of the source ELF when it was loaded from the filesystem.
    /// Main and interpreter images originate from the kernel and leave this
    /// zeroed because no loader-owned source bytes exist for them.
    pub digest: [u8; 32],
    pub name: Vec<u8>,
    pub soname: Vec<u8>,
    pub tls_init: u64,
    pub tls_filesz: u64,
    pub tls_memsz: u64,
    pub tls_align: u64,
    pub tls_offset: i64,
    pub init: u64,
    pub fini: u64,
    pub init_array: u64,
    pub init_arraysz: u64,
    pub fini_array: u64,
    pub fini_arraysz: u64,
    pub rpath: Vec<u8>,
    pub runpath: Vec<u8>,
    pub flags: u64,
    pub flags_1: u64,
    pub relro: u64,
    pub relrosz: u64,
    pub versym: u64,
    pub verdef: u64,
    pub verdefnum: u64,
    pub verneed: u64,
    pub verneednum: u64,
    pub eh_frame: u64,
    pub eh_frame_size: u64,
    pub eh_frame_hdr: u64,
    pub eh_frame_hdr_size: u64,
    pub segments: Vec<LoadSegment>,
    pub state: LifecycleState,
}

pub(crate) fn aux(kind: u64) -> u64 {
    let p = os::rt::auxv();
    if p.is_null() {
        return 0;
    }
    unsafe {
        let mut q = p;
        for _ in 0..64 {
            let k = *q;
            let v = *q.add(1);
            q = q.add(2);
            if k == 0 {
                break;
            }
            if k == kind {
                return v;
            }
        }
    }
    0
}
pub(crate) unsafe fn phdrs(addr: u64, count: usize, ent: usize) -> Vec<Phdr> {
    let mut out = Vec::new();
    for i in 0..count {
        out.push(ptr::read_unaligned(
            (addr as *const u8).add(i * ent) as *const Phdr
        ));
    }
    out
}

impl Image {
    pub(crate) unsafe fn from_loaded(base: u64) -> Option<Box<Self>> {
        let header = ptr::read_unaligned(base as *const Elf64Hdr);
        if header.ident[..4] != [0x7f, b'E', b'L', b'F']
            || header.ident[4] != 2
            || header.ident[5] != 1
            || header.typ != ET_DYN
            || header.machine != EM_X86_64
            || header.phentsize as usize != mem::size_of::<Phdr>()
            || header.phnum == 0
        {
            return None;
        }
        let phdr = base.checked_add(header.phoff)?;
        Some(Self::from_dynamic(
            base,
            &phdrs(phdr, header.phnum as usize, header.phentsize as usize),
        )?)
    }

    pub(crate) fn from_dynamic(base: u64, ph: &[Phdr]) -> Option<Box<Self>> {
        let dp = ph.iter().find(|p| p.typ == PT_DYNAMIC)?;
        let mut o = Self {
            id: ImageId(0),
            base,
            start: u64::MAX,
            end: 0,
            strtab: 0,
            symtab: 0,
            relaent: mem::size_of::<Rela>() as u64,
            rela: 0,
            relasz: 0,
            relr: 0,
            relrsz: 0,
            relrent: mem::size_of::<u64>() as u64,
            jmprel: 0,
            jmprelsz: 0,
            pltgot: 0,
            hash: 0,
            gnu_hash: 0,
            needed: Vec::new(),
            elf_bytes: None,
            nsyms: 0,
            digest: [0; 32],
            name: Vec::new(),
            soname: Vec::new(),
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
            versym: 0,
            verdef: 0,
            verdefnum: 0,
            verneed: 0,
            verneednum: 0,
            eh_frame: 0,
            eh_frame_size: 0,
            eh_frame_hdr: 0,
            eh_frame_hdr_size: 0,
            segments: Vec::new(),
            state: LifecycleState::Mapped,
        };
        for p in ph {
            if p.typ == PT_LOAD {
                let s = base.checked_add(p.va & !0xfff)? & !0xfff;
                let e = (base
                    .checked_add(p.va)?
                    .checked_add(p.memsz)?
                    .checked_add(0xfff)?)
                    & !0xfff;
                o.start = o.start.min(s);
                o.end = o.end.max(e);
                o.segments.push(LoadSegment {
                    start: s,
                    end: e,
                    flags: p.flags,
                });
            }
            if p.typ == PT_TLS {
                let tls_end = p.va.checked_add(p.memsz)?;
                let tls_align = p.align.max(1);
                let within_load = ph.iter().any(|load| {
                    if load.typ != PT_LOAD || p.va < load.va {
                        return false;
                    }
                    match load.va.checked_add(load.memsz) {
                        Some(load_end) => tls_end <= load_end,
                        None => false,
                    }
                });
                // 纯 .tbss（filesz == 0）没有文件镜像，加载器按线程单独分配，
                // p_vaddr 允许落在最后一个 PT_LOAD 之外（clang/lld 生成的
                // libc++.so 就是这样）。.tdata（filesz > 0）必须可映射。
                if p.filesz > p.memsz
                    || !tls_align.is_power_of_two()
                    || (p.filesz != 0 && !within_load)
                {
                    return None;
                }
                o.tls_init = base.checked_add(p.va)?;
                o.tls_filesz = p.filesz;
                o.tls_memsz = p.memsz;
                o.tls_align = tls_align;
            }
            if p.typ == PT_GNU_EH_FRAME {
                o.eh_frame_hdr = base.checked_add(p.va)?;
                o.eh_frame_hdr_size = p.filesz;
            }
            if p.typ == PT_GNU_RELRO {
                o.relro = base.checked_add(p.va)?;
                o.relrosz = p.memsz;
            }
        }
        let dynamic_start = base.checked_add(dp.va)?;
        if dp.memsz < mem::size_of::<Dyn>() as u64 || !o.contains(dynamic_start, dp.memsz) {
            return None;
        }
        let dynamic_count = (dp.memsz / mem::size_of::<Dyn>() as u64).min(4096);
        let mut soname_off = None;
        let mut rpath_off = None;
        let mut runpath_off = None;
        let mut at = dynamic_start;
        let mut terminated = false;
        unsafe {
            for _ in 0..dynamic_count {
                if !o.contains(at, mem::size_of::<Dyn>() as u64) {
                    return None;
                }
                let d = ptr::read_unaligned(at as *const Dyn);
                at = at.checked_add(mem::size_of::<Dyn>() as u64)?;
                match d.tag {
                    DT_NULL => {
                        terminated = true;
                        break;
                    }
                    DT_NEEDED => o.needed.push(d.val),
                    DT_SONAME => soname_off = Some(d.val),
                    DT_STRTAB => o.strtab = base.checked_add(d.val)?,
                    DT_SYMTAB => o.symtab = base.checked_add(d.val)?,
                    DT_RELA => o.rela = base.checked_add(d.val)?,
                    DT_RELASZ => o.relasz = d.val,
                    DT_RELAENT => o.relaent = d.val,
                    DT_RELR => o.relr = base.checked_add(d.val)?,
                    DT_RELRSZ => o.relrsz = d.val,
                    DT_RELRENT => o.relrent = d.val,
                    DT_JMPREL => o.jmprel = base.checked_add(d.val)?,
                    DT_PLTRELSZ => o.jmprelsz = d.val,
                    DT_PLTGOT => o.pltgot = base.checked_add(d.val)?,
                    DT_HASH => o.hash = base.checked_add(d.val)?,
                    DT_GNU_HASH => o.gnu_hash = base.checked_add(d.val)?,
                    DT_INIT => o.init = base.checked_add(d.val)?,
                    DT_FINI => o.fini = base.checked_add(d.val)?,
                    DT_INIT_ARRAY => o.init_array = base.checked_add(d.val)?,
                    DT_INIT_ARRAYSZ => o.init_arraysz = d.val,
                    DT_FINI_ARRAY => o.fini_array = base.checked_add(d.val)?,
                    DT_FINI_ARRAYSZ => o.fini_arraysz = d.val,
                    DT_RPATH => rpath_off = Some(d.val),
                    DT_RUNPATH => runpath_off = Some(d.val),
                    DT_FLAGS => o.flags = d.val,
                    DT_FLAGS_1 => o.flags_1 = d.val,
                    DT_RELRO => o.relro = base.checked_add(d.val)?,
                    DT_VERSYM => o.versym = base.checked_add(d.val)?,
                    DT_VERDEF => o.verdef = base.checked_add(d.val)?,
                    DT_VERDEFNUM => o.verdefnum = d.val,
                    DT_VERNEED => o.verneed = base.checked_add(d.val)?,
                    DT_VERNEEDNUM => o.verneednum = d.val,
                    _ => {}
                }
            }
        }
        if !terminated {
            return None;
        }
        if let Some(off) = soname_off {
            o.soname = o.dynamic_string(off)?;
        }
        if let Some(off) = rpath_off {
            o.rpath = o.dynamic_string(off)?;
        }
        if let Some(off) = runpath_off {
            o.runpath = o.dynamic_string(off)?;
        }
        o.set_state(LifecycleState::Loaded);
        // Defer GNU-hash symbol counting until the image has been moved into
        // its stable owner. This constructor returns a large Image by value;
        // running the bloom-filter walk while `o` is a caller-stack temporary
        // makes the loader's return-value stack layout unnecessarily fragile.
        o.nsyms = 0;
        Some(Box::new(o))
    }

    pub(crate) fn set_state(&mut self, next: LifecycleState) {
        assert!(
            self.state.transitions_to(next),
            "dynlinker: illegal lifecycle transition {:?} -> {:?}",
            self.state,
            next
        );
        self.state = next;
    }
    pub(crate) fn contains(&self, address: u64, bytes: u64) -> bool {
        address >= self.start
            && address
                .checked_add(bytes)
                .map_or(false, |end| end <= self.end)
    }
    pub(crate) fn contains_executable(&self, address: u64) -> bool {
        self.segments.iter().any(|segment| {
            segment.flags & PF_X != 0 && address >= segment.start && address < segment.end
        })
    }
    pub(crate) fn deactivate(&mut self) {
        self.start = 0;
        self.end = 0;
        self.strtab = 0;
        self.symtab = 0;
        self.rela = 0;
        self.relasz = 0;
        self.relr = 0;
        self.relrsz = 0;
        self.relrent = 0;
        self.jmprel = 0;
        self.jmprelsz = 0;
        self.pltgot = 0;
        self.hash = 0;
        self.gnu_hash = 0;
        self.versym = 0;
        self.verdef = 0;
        self.verdefnum = 0;
        self.verneed = 0;
        self.verneednum = 0;
        self.eh_frame = 0;
        self.eh_frame_size = 0;
        self.eh_frame_hdr = 0;
        self.eh_frame_hdr_size = 0;
        self.needed.clear();
        self.elf_bytes = None;
        self.name.clear();
        self.soname.clear();
        self.segments.clear();
        self.tls_memsz = 0;
        self.init = 0;
        self.fini = 0;
        self.init_array = 0;
        self.fini_array = 0;
        self.set_state(LifecycleState::Quarantined);
    }
    pub(crate) fn dynamic_string(&self, offset: u64) -> Option<Vec<u8>> {
        let start = self.strtab.checked_add(offset)?;
        let mut len = 0usize;
        unsafe {
            while len < 4096 {
                if !self.contains(start.checked_add(len as u64)?, 1) {
                    return None;
                }
                if *((start as *const u8).add(len)) == 0 {
                    break;
                }
                len += 1;
            }
            if len == 4096 {
                return None;
            }
            Some(slice::from_raw_parts(start as *const u8, len).to_vec())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_large_load_span_without_legacy_256m_cap() {
        let mut bytes = alloc::vec![0u8; mem::size_of::<Dyn>()];
        unsafe {
            ptr::write_unaligned(
                bytes.as_mut_ptr() as *mut Dyn,
                Dyn {
                    tag: DT_NULL,
                    val: 0,
                },
            );
        }
        let base = bytes.as_ptr() as u64;
        let phdrs = [
            Phdr {
                typ: PT_LOAD,
                flags: PF_X,
                off: 0,
                va: 0,
                pa: 0,
                filesz: mem::size_of::<Dyn>() as u64,
                memsz: 300 * 1024 * 1024,
                align: 4096,
            },
            Phdr {
                typ: PT_DYNAMIC,
                flags: 0,
                off: 0,
                va: 0,
                pa: 0,
                filesz: mem::size_of::<Dyn>() as u64,
                memsz: mem::size_of::<Dyn>() as u64,
                align: 8,
            },
        ];
        let image = Image::from_dynamic(base, &phdrs).expect("large image metadata");
        assert!(image.end - image.start > 256 * 1024 * 1024);
    }
}

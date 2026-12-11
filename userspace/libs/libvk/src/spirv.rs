// libvk::spirv —— V4b：真正的 SPIR-V 前端（解析 + 软件后端解释）。
//
// 应用把 SPIR-V 二进制交给 `ShaderModule::from_spirv`（对应 vkCreateShaderModule），
// 这一层解析模块头、入口点、装饰（Location / BuiltIn）、类型与常量，再把入口函数的
// 指令流交给内置解释器执行。上层调用形状（create module → create pipeline → bind →
// draw）与真机 Vulkan 一致：换成硬件 ICD 时，同一份二进制直接交给 GPU 编译器。

extern crate alloc;

use alloc::vec::Vec;

use crate::math::Mat4;
use crate::{Result, VkError};

/// SPIR-V 魔数（0x07230203）。
pub const SPIRV_MAGIC: u32 = 0x0723_0203;

// 这份软件后端会执行的 opcode（编号取自 SPIR-V 规范）。
const OP_CAPABILITY: u16 = 17;
const OP_MEMORY_MODEL: u16 = 14;
const OP_ENTRY_POINT: u16 = 15;
const OP_EXECUTION_MODE: u16 = 16;
const OP_DECORATE: u16 = 71;
const OP_TYPE_VOID: u16 = 19;
const OP_TYPE_BOOL: u16 = 20;
const OP_TYPE_INT: u16 = 21;
const OP_TYPE_FLOAT: u16 = 22;
const OP_TYPE_VECTOR: u16 = 23;
const OP_TYPE_MATRIX: u16 = 24;
const OP_TYPE_POINTER: u16 = 32;
const OP_TYPE_FUNCTION: u16 = 33;
const OP_CONSTANT_TRUE: u16 = 41;
const OP_CONSTANT_FALSE: u16 = 42;
const OP_CONSTANT: u16 = 43;
const OP_CONSTANT_COMPOSITE: u16 = 44;
const OP_FUNCTION: u16 = 54;
const OP_FUNCTION_PARAMETER: u16 = 55;
const OP_FUNCTION_END: u16 = 56;
const OP_VARIABLE: u16 = 59;
const OP_LOAD: u16 = 61;
const OP_STORE: u16 = 62;
const OP_ACCESS_CHAIN: u16 = 65;
const OP_COMPOSITE_CONSTRUCT: u16 = 80;
const OP_COMPOSITE_EXTRACT: u16 = 81;
const OP_FNEGATE: u16 = 127;
const OP_FADD: u16 = 129;
const OP_FSUB: u16 = 130;
const OP_FMUL: u16 = 133;
const OP_FDIV: u16 = 136;
const OP_VECTOR_TIMES_SCALAR: u16 = 142;
const OP_MATRIX_TIMES_VECTOR: u16 = 145;
const OP_DOT: u16 = 148;
const OP_LABEL: u16 = 248;
const OP_RETURN: u16 = 253;
const OP_RETURN_VALUE: u16 = 254;

const DEC_BUILTIN: u32 = 11;
const DEC_LOCATION: u32 = 30;
const BUILTIN_POSITION: u32 = 0;
const STORAGE_INPUT: u32 = 1;
const STORAGE_UNIFORM: u32 = 2;
const STORAGE_OUTPUT: u32 = 3;

/// 执行模型（两段式管线）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Vertex = 0,
    Fragment = 4,
}

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)] // 字段保留语义（宽度/分量/存储类），软件后端不一定逐项读
pub(crate) enum TypeKind {
    Void,
    Float,
    Int { width: u32 },
    Bool,
    Vector { elem: u32, n: u32 },
    Matrix { col: u32, n: u32 },
    Pointer { pointee: u32, storage: u32 },
}

/// 模块级 `OpVariable`（输入 / 输出 / 统一变量）。
#[derive(Clone, Copy, Debug)]
pub struct VarDecl {
    pub id: u32,
    pub ty: u32,
    pub storage: u32,
    pub location: Option<u32>,
    pub builtin: Option<u32>,
}

/// 解释器的值寄存器。矩阵按 Vulkan 的列主序（m[col][row] 展平）。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Val {
    None,
    F(f32),
    V2([f32; 2]),
    V3([f32; 3]),
    V4([f32; 4]),
    M4([f32; 16]),
    /// (base id, 下标)：OpAccessChain 得到的指针
    Ptr(u32, u32),
}

impl Val {
    fn dims(&self) -> usize {
        match self {
            Val::F(_) => 1,
            Val::V2(_) => 2,
            Val::V3(_) => 3,
            Val::V4(_) => 4,
            _ => 0,
        }
    }

    fn lanes(&self) -> Option<[f32; 4]> {
        match *self {
            Val::F(v) => Some([v, 0.0, 0.0, 0.0]),
            Val::V2(v) => Some([v[0], v[1], 0.0, 0.0]),
            Val::V3(v) => Some([v[0], v[1], v[2], 0.0]),
            Val::V4(v) => Some(v),
            _ => None,
        }
    }

    fn from_lanes(n: usize, l: [f32; 4]) -> Val {
        match n {
            1 => Val::F(l[0]),
            2 => Val::V2([l[0], l[1]]),
            3 => Val::V3([l[0], l[1], l[2]]),
            _ => Val::V4(l),
        }
    }
}

pub struct ShaderModule {
    pub stage: Stage,
    pub entry: u32,
    bound: u32,
    types: Vec<Option<TypeKind>>,
    pub vars: Vec<VarDecl>,
    vals: Vec<Val>,
    body: Vec<u32>,
    pending_decor: Vec<(u32, Option<u32>, Option<u32>)>,
    pub spirv_words: usize,
}

impl ShaderModule {
    /// vkCreateShaderModule：解析并校验一份 SPIR-V 二进制。
    pub fn from_spirv(words: &[u32]) -> Result<ShaderModule> {
        if words.len() < 5 || words[0] != SPIRV_MAGIC {
            return Err(VkError::ShaderInvalid);
        }
        let bound = words[3];
        if bound == 0 || bound > (1 << 20) || words[2] > (1 << 16) {
            return Err(VkError::ShaderInvalid);
        }
        let mut m = ShaderModule {
            stage: Stage::Vertex,
            entry: 0,
            bound,
            types: alloc::vec![None; bound as usize],
            vars: Vec::new(),
            vals: alloc::vec![Val::None; bound as usize],
            body: Vec::new(),
            pending_decor: Vec::new(),
            spirv_words: words.len(),
        };

        let mut i = 5usize;
        let mut entry: Option<(Stage, u32)> = None;
        let mut func_start: Option<usize> = None;
        while i < words.len() {
            let w0 = words[i];
            let op = (w0 & 0xffff) as u16;
            let wc = (w0 >> 16) as usize;
            if wc == 0 || i + wc > words.len() {
                return Err(VkError::ShaderInvalid);
            }
            let a = &words[i + 1..i + wc];
            match op {
                OP_CAPABILITY | OP_MEMORY_MODEL | OP_EXECUTION_MODE | OP_FUNCTION_PARAMETER => {}
                OP_ENTRY_POINT => {
                    if a.len() < 3 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let stage = match a[0] {
                        0 => Stage::Vertex,
                        4 => Stage::Fragment,
                        _ => return Err(VkError::ShaderInvalid),
                    };
                    entry = Some((stage, a[1]));
                }
                OP_DECORATE => {
                    if a.len() < 3 {
                        return Err(VkError::ShaderInvalid);
                    }
                    if a[1] == DEC_BUILTIN {
                        m.pending_decor.push((a[0], Some(a[2]), None));
                    } else if a[1] == DEC_LOCATION {
                        m.pending_decor.push((a[0], None, Some(a[2])));
                    }
                }
                OP_TYPE_VOID => m.set_type(a[0], TypeKind::Void),
                OP_TYPE_BOOL => m.set_type(a[0], TypeKind::Bool),
                OP_TYPE_INT => {
                    if a.len() >= 2 {
                        m.set_type(a[0], TypeKind::Int { width: a[1] });
                    }
                }
                OP_TYPE_FLOAT => m.set_type(a[0], TypeKind::Float),
                OP_TYPE_VECTOR => {
                    if a.len() >= 3 {
                        m.set_type(
                            a[0],
                            TypeKind::Vector {
                                elem: a[1],
                                n: a[2],
                            },
                        );
                    }
                }
                OP_TYPE_MATRIX => {
                    if a.len() >= 3 {
                        m.set_type(
                            a[0],
                            TypeKind::Matrix {
                                col: a[1],
                                n: a[2],
                            },
                        );
                    }
                }
                OP_TYPE_POINTER => {
                    if a.len() >= 3 {
                        m.set_type(
                            a[0],
                            TypeKind::Pointer {
                                storage: a[1],
                                pointee: a[2],
                            },
                        );
                    }
                }
                OP_TYPE_FUNCTION => m.set_type(a[0], TypeKind::Void),
                OP_CONSTANT => {
                    if a.len() >= 3 {
                        m.set_val(a[1], Val::F(f32::from_bits(a[2])));
                    }
                }
                OP_CONSTANT_TRUE => m.set_val(a[1], Val::F(1.0)),
                OP_CONSTANT_FALSE => m.set_val(a[1], Val::F(0.0)),
                OP_CONSTANT_COMPOSITE => {
                    if a.len() < 2 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let n = m.val_dims(a[0]).max(1);
                    let mut lanes = [0.0f32; 4];
                    let mut k = 0usize;
                    for c in a.iter().skip(2) {
                        let v = m.get_val(*c);
                        let dim = v.dims().max(1);
                        if let Some(l) = v.lanes() {
                            for j in 0..dim {
                                if k < 4 {
                                    lanes[k] = l[j];
                                }
                                k += 1;
                            }
                        }
                    }
                    m.set_val(a[1], Val::from_lanes(n.min(4), lanes));
                }
                OP_VARIABLE => {
                    if a.len() < 3 {
                        return Err(VkError::ShaderInvalid);
                    }
                    m.vars.push(VarDecl {
                        ty: a[0],
                        id: a[1],
                        storage: a[2],
                        location: None,
                        builtin: None,
                    });
                }
                OP_FUNCTION => {
                    if a.len() >= 2 && Some(a[1]) == entry.map(|e| e.1) {
                        func_start = Some(i);
                    }
                }
                OP_FUNCTION_END => {
                    if let Some(s) = func_start {
                        m.body = words[s..i + wc].to_vec();
                        func_start = None;
                    }
                }
                _ => {}
            }
            i += wc;
        }

        let (stage, entry_id) = entry.ok_or(VkError::ShaderInvalid)?;
        if m.body.is_empty() || entry_id as usize >= bound as usize {
            return Err(VkError::ShaderInvalid);
        }
        m.stage = stage;
        m.entry = entry_id;
        m.apply_decorations();
        Ok(m)
    }

    fn set_type(&mut self, id: u32, k: TypeKind) {
        if (id as usize) < self.types.len() {
            self.types[id as usize] = Some(k);
        }
    }

    fn set_val(&mut self, id: u32, v: Val) {
        if (id as usize) < self.vals.len() {
            self.vals[id as usize] = v;
        }
    }

    fn get_val(&self, id: u32) -> Val {
        self.vals.get(id as usize).copied().unwrap_or(Val::None)
    }

    fn apply_decorations(&mut self) {
        let decors = core::mem::take(&mut self.pending_decor);
        for (target, builtin, location) in decors {
            if let Some(v) = self.vars.iter_mut().find(|v| v.id == target) {
                if builtin.is_some() {
                    v.builtin = builtin;
                }
                if location.is_some() {
                    v.location = location;
                }
            }
        }
    }

    pub(crate) fn type_of(&self, id: u32) -> Option<TypeKind> {
        self.types.get(id as usize).copied().flatten()
    }

    /// 类型或指针指向类型的“值维数”：float→1、vecN→N、matN→N。
    pub(crate) fn val_dims(&self, ty: u32) -> usize {
        match self.type_of(ty) {
            Some(TypeKind::Float) | Some(TypeKind::Int { .. }) => 1,
            Some(TypeKind::Vector { n, .. }) => n as usize,
            Some(TypeKind::Matrix { n, .. }) => n as usize,
            _ => 0,
        }
    }

    fn pointee(&self, ptr_ty: u32) -> Option<u32> {
        match self.type_of(ptr_ty)? {
            TypeKind::Pointer { pointee, .. } => Some(pointee),
            _ => None,
        }
    }

    fn var_dims(&self, v: &VarDecl) -> usize {
        self.pointee(v.ty).map(|t| self.val_dims(t)).unwrap_or(0)
    }

    fn var_is_matrix(&self, v: &VarDecl) -> bool {
        let Some(t) = self.pointee(v.ty) else {
            return false;
        };
        matches!(self.type_of(t), Some(TypeKind::Matrix { .. }))
    }
}

/// 解释器：执行一遍入口函数，返回该阶段的输出。
pub struct Interp<'m> {
    m: &'m ShaderModule,
    regs: Vec<Val>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ShaderOut {
    pub position: [f32; 4],
    pub color: [f32; 4],
}

impl<'m> Interp<'m> {
    pub fn new(m: &'m ShaderModule) -> Self {
        Interp {
            m,
            regs: alloc::vec![Val::None; m.bound as usize],
        }
    }

    fn get(&self, id: u32) -> Val {
        if (id as usize) < self.regs.len() {
            let v = self.regs[id as usize];
            if v != Val::None {
                return v;
            }
        }
        self.m.get_val(id)
    }

    fn set(&mut self, id: u32, v: Val) {
        if (id as usize) < self.regs.len() {
            self.regs[id as usize] = v;
        }
    }

    /// `inputs` 按 Location 绑定（0..n），`mvp` 绑定唯一的统一矩阵变量。
    pub fn run(&mut self, inputs: &[[f32; 4]], mvp: Option<&Mat4>) -> Result<ShaderOut> {
        for v in self.regs.iter_mut() {
            *v = Val::None;
        }
        // 模块引用是 &'m（不借用 self），因此可以和 self.set 并存，
        // 也避免每像素重新克隆变量表 / 指令流（片元阶段是逐像素调用）。
        let m: &'m ShaderModule = self.m;
        for v in m.vars.iter() {
            match v.storage {
                STORAGE_INPUT => {
                    let loc = v.location.unwrap_or(0) as usize;
                    let src = inputs.get(loc).copied().unwrap_or([0.0; 4]);
                    let n = m.var_dims(v).max(1).min(4);
                    self.set(v.id, Val::from_lanes(n, src));
                }
                STORAGE_UNIFORM => {
                    if m.var_is_matrix(v) {
                        if let Some(mv) = mvp {
                            self.set(v.id, Val::M4(flatten(mv)));
                        }
                    }
                }
                _ => {}
            }
        }

        let body = m.body.as_slice();
        let mut i = 0usize;
        while i < body.len() {
            let w0 = body[i];
            let op = (w0 & 0xffff) as u16;
            let wc = (w0 >> 16) as usize;
            if wc == 0 || i + wc > body.len() {
                return Err(VkError::ShaderInvalid);
            }
            let a = &body[i + 1..i + wc];
            match op {
                OP_LABEL | OP_FUNCTION | OP_FUNCTION_PARAMETER | OP_FUNCTION_END => {}
                OP_RETURN | OP_RETURN_VALUE => break,
                OP_VARIABLE => {
                    if a.len() >= 2 {
                        self.set(a[1], Val::None);
                    }
                }
                OP_CONSTANT => {
                    if a.len() >= 3 {
                        self.set(a[1], Val::F(f32::from_bits(a[2])));
                    }
                }
                OP_CONSTANT_COMPOSITE => {
                    if a.len() < 2 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let n = self.m.val_dims(a[0]).max(1).min(4);
                    let mut lanes = [0.0f32; 4];
                    let mut k = 0usize;
                    for c in a.iter().skip(2) {
                        let v = self.get(*c);
                        let dim = v.dims().max(1);
                        if let Some(l) = v.lanes() {
                            for j in 0..dim {
                                if k < 4 {
                                    lanes[k] = l[j];
                                }
                                k += 1;
                            }
                        }
                    }
                    self.set(a[1], Val::from_lanes(n, lanes));
                }
                OP_LOAD => {
                    if a.len() < 3 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let v = match self.get(a[2]) {
                        Val::Ptr(base, idx) => {
                            let b = self.get(base);
                            let l = b.lanes().ok_or(VkError::ShaderInvalid)?;
                            let n = b.dims().max(1);
                            let want = self.m.val_dims(a[0]).max(1);
                            let i = idx as usize;
                            if want == 1 {
                                Val::F(l[i.min(n - 1).min(3)])
                            } else {
                                let mut out = l;
                                let _ = n;
                                if i > 0 {
                                    out = [l[i % 4], l[(i + 1) % 4], l[(i + 2) % 4], l[(i + 3) % 4]];
                                }
                                Val::from_lanes(want, out)
                            }
                        }
                        v => v,
                    };
                    // 声明的结果类型比实际值窄时截断（vec4 输入装进 vec3）。
                    let want = self.m.val_dims(a[0]);
                    let v = if want > 0 && v.dims() > want {
                        Val::from_lanes(want, v.lanes().ok_or(VkError::ShaderInvalid)?)
                    } else {
                        v
                    };
                    self.set(a[1], v);
                }
                OP_STORE => {
                    if a.len() < 2 {
                        return Err(VkError::ShaderInvalid);
                    }
                    self.set(a[0], self.get(a[1]));
                }
                OP_ACCESS_CHAIN => {
                    if a.len() < 4 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let idx = self.get(a[3]).lanes().map(|l| l[0] as u32).unwrap_or(0);
                    self.set(a[1], Val::Ptr(a[2], idx));
                }
                OP_COMPOSITE_CONSTRUCT => {
                    if a.len() < 2 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let n = self.m.val_dims(a[0]).max(1).min(4);
                    let mut lanes = [0.0f32; 4];
                    let mut k = 0usize;
                    for c in a.iter().skip(2) {
                        let v = self.get(*c);
                        let dim = v.dims().max(1);
                        if let Some(l) = v.lanes() {
                            for j in 0..dim {
                                if k < 4 {
                                    lanes[k] = l[j];
                                }
                                k += 1;
                            }
                        }
                    }
                    self.set(a[1], Val::from_lanes(n, lanes));
                }
                OP_COMPOSITE_EXTRACT => {
                    if a.len() < 4 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let v = self.get(a[2]);
                    let l = v.lanes().ok_or(VkError::ShaderInvalid)?;
                    let idx = a[3] as usize;
                    self.set(a[1], Val::F(l[idx.min(3)]));
                }
                OP_FNEGATE => {
                    if a.len() < 3 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let v = self.get(a[2]);
                    self.set(a[1], unary(v, |x| -x));
                }
                OP_FADD | OP_FSUB | OP_FMUL | OP_FDIV => {
                    if a.len() < 4 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let (x, y) = (self.get(a[2]), self.get(a[3]));
                    let r = match op {
                        OP_FADD => bin(x, y, |a, b| a + b),
                        OP_FSUB => bin(x, y, |a, b| a - b),
                        OP_FMUL => bin(x, y, |a, b| a * b),
                        _ => bin(x, y, |a, b| a / b),
                    };
                    self.set(a[1], r.ok_or(VkError::ShaderInvalid)?);
                }
                OP_DOT => {
                    if a.len() < 4 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let lx = self.get(a[2]).lanes().ok_or(VkError::ShaderInvalid)?;
                    let ly = self.get(a[3]).lanes().ok_or(VkError::ShaderInvalid)?;
                    let n = self.get(a[2]).dims().min(self.get(a[3]).dims());
                    let mut s = 0.0;
                    for k in 0..n.max(1) {
                        s += lx[k] * ly[k];
                    }
                    self.set(a[1], Val::F(s));
                }
                OP_VECTOR_TIMES_SCALAR => {
                    if a.len() < 4 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let v = self.get(a[2]);
                    let s = self.get(a[3]).lanes().ok_or(VkError::ShaderInvalid)?[0];
                    let l = v.lanes().ok_or(VkError::ShaderInvalid)?;
                    let n = v.dims().max(1);
                    self.set(
                        a[1],
                        Val::from_lanes(n, [l[0] * s, l[1] * s, l[2] * s, l[3] * s]),
                    );
                }
                OP_MATRIX_TIMES_VECTOR => {
                    if a.len() < 4 {
                        return Err(VkError::ShaderInvalid);
                    }
                    let cols = match self.get(a[2]) {
                        Val::M4(c) => c,
                        _ => return Err(VkError::ShaderInvalid),
                    };
                    let l = self.get(a[3]).lanes().ok_or(VkError::ShaderInvalid)?;
                    let n = self.get(a[3]).dims().max(1);
                    let mut out = [0.0f32; 4];
                    for row in 0..4 {
                        out[row] = cols[row] * l[0]
                            + cols[4 + row] * l[1]
                            + cols[8 + row] * l[2]
                            + cols[12 + row] * l[3];
                    }
                    self.set(a[1], Val::from_lanes(n, out));
                }
                _ => return Err(VkError::ShaderUnsupported),
            }
            i += wc;
        }

        let mut out = ShaderOut::default();
        for v in self.m.vars.iter() {
            if v.storage != STORAGE_OUTPUT {
                continue;
            }
            let val = self.get(v.id);
            if v.builtin == Some(BUILTIN_POSITION) {
                if let Some(l) = val.lanes() {
                    out.position = l;
                }
            } else if v.location == Some(0) {
                if let Some(l) = val.lanes() {
                    out.color = l;
                }
            }
        }
        Ok(out)
    }
}

fn unary(v: Val, f: impl Fn(f32) -> f32) -> Val {
    match v.lanes() {
        Some(l) => Val::from_lanes(v.dims().max(1), [f(l[0]), f(l[1]), f(l[2]), f(l[3])]),
        None => Val::None,
    }
}

fn bin(a: Val, b: Val, f: impl Fn(f32, f32) -> f32) -> Option<Val> {
    let la = a.lanes()?;
    let lb = b.lanes()?;
    let n = a.dims().max(b.dims()).max(1);
    Some(Val::from_lanes(
        n,
        [
            f(la[0], lb[0]),
            f(la[1], lb[1]),
            f(la[2], lb[2]),
            f(la[3], lb[3]),
        ],
    ))
}

fn flatten(m: &Mat4) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = m.m[col][row];
        }
    }
    out
}

/// 最小 SPIR-V 汇编器：测试程序与内置示例用它产出真实二进制，
/// 保证“前端解析的不是自己编的假格式”。
pub mod asm {
    use alloc::vec::Vec;

    use super::SPIRV_MAGIC;

    // opcode
    const OP_CAPABILITY: u32 = 17;
    const OP_MEMORY_MODEL: u32 = 14;
    const OP_ENTRY_POINT: u32 = 15;
    const OP_EXECUTION_MODE: u32 = 16;
    const OP_DECORATE: u32 = 71;
    const OP_TYPE_VOID: u32 = 19;
    const OP_TYPE_FLOAT: u32 = 22;
    const OP_TYPE_VECTOR: u32 = 23;
    const OP_TYPE_MATRIX: u32 = 24;
    const OP_TYPE_POINTER: u32 = 32;
    const OP_TYPE_FUNCTION: u32 = 33;
    const OP_CONSTANT: u32 = 43;
    const OP_CONSTANT_COMPOSITE: u32 = 44;
    const OP_FUNCTION: u32 = 54;
    const OP_FUNCTION_END: u32 = 56;
    const OP_VARIABLE: u32 = 59;
    const OP_LOAD: u32 = 61;
    const OP_STORE: u32 = 62;
    const OP_COMPOSITE_CONSTRUCT: u32 = 80;
    const OP_MATRIX_TIMES_VECTOR: u32 = 145;
    const OP_LABEL: u32 = 248;
    const OP_RETURN: u32 = 253;

    struct Builder {
        w: Vec<u32>,
        bound: u32,
    }

    impl Builder {
        fn new() -> Self {
            Builder {
                w: alloc::vec![SPIRV_MAGIC, 0x0001_0000, 0, 0, 0],
                bound: 1,
            }
        }

        fn id(&mut self) -> u32 {
            let i = self.bound;
            self.bound += 1;
            i
        }

        fn op(&mut self, opcode: u32, operands: &[u32]) {
            let wc = operands.len() as u32 + 1;
            self.w.push(opcode | (wc << 16));
            self.w.extend_from_slice(operands);
        }

        fn finish(mut self) -> Vec<u32> {
            self.w[3] = self.bound;
            self.w
        }
    }

    /// 把 `"main"` 这类名字打包成 SPIR-V 的字面量字（含结尾 NUL）。
    fn name_words(s: &str) -> Vec<u32> {
        let mut bytes = Vec::new();
        for c in s.bytes() {
            bytes.push(c);
        }
        bytes.push(0);
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let mut w = 0u32;
            for k in 0..4 {
                if i + k < bytes.len() {
                    w |= (bytes[i + k] as u32) << (8 * k);
                }
            }
            out.push(w);
            i += 4;
        }
        out
    }

    /// 顶点着色器：`gl_Position = uMVP * vec4(pos, 1)`，颜色直通。
    /// 输入 Location 0 = vec3 位置、Location 1 = vec4 颜色；
    /// 输出 BuiltIn Position + Location 0 颜色；统一变量是一整块 mat4。
    pub fn vs_mvp_color() -> Vec<u32> {
        let mut b = Builder::new();
        let main = b.id();
        let void = b.id();
        let f32t = b.id();
        let v3 = b.id();
        let v4 = b.id();
        let m4 = b.id();
        let p_in3 = b.id();
        let p_in4 = b.id();
        let p_out4 = b.id();
        let p_mat4 = b.id();
        let in_pos = b.id();
        let in_col = b.id();
        let out_pos = b.id();
        let out_col = b.id();
        let uni_mvp = b.id();
        let fnty = b.id();
        let label = b.id();
        let one = b.id();
        let t_pos = b.id();
        let t_p4 = b.id();
        let t_m = b.id();
        let t_clip = b.id();
        let t_col = b.id();

        // 模块头 + 能力/内存模型
        b.op(OP_CAPABILITY, &[1]); // Shader
        b.op(OP_MEMORY_MODEL, &[0, 1]); // Logical, GLSL450

        // OpEntryPoint Vertex %main "main" <interface...>
        let mut e = alloc::vec![0u32, main];
        e.extend_from_slice(&name_words("main"));
        e.extend_from_slice(&[in_pos, in_col, out_pos, out_col, uni_mvp]);
        b.op(OP_ENTRY_POINT, &e);

        // 装饰
        b.op(OP_DECORATE, &[in_pos, 30, 0]); // Location 0
        b.op(OP_DECORATE, &[in_col, 30, 1]); // Location 1
        b.op(OP_DECORATE, &[out_pos, 11, 0]); // BuiltIn Position
        b.op(OP_DECORATE, &[out_col, 30, 0]); // Location 0

        // 类型
        b.op(OP_TYPE_VOID, &[void]);
        b.op(OP_TYPE_FLOAT, &[f32t, 32]);
        b.op(OP_TYPE_VECTOR, &[v3, f32t, 3]);
        b.op(OP_TYPE_VECTOR, &[v4, f32t, 4]);
        b.op(OP_TYPE_MATRIX, &[m4, v4, 4]);
        b.op(OP_TYPE_POINTER, &[p_in3, 1, v3]);
        b.op(OP_TYPE_POINTER, &[p_in4, 1, v4]);
        b.op(OP_TYPE_POINTER, &[p_out4, 3, v4]);
        b.op(OP_TYPE_POINTER, &[p_mat4, 2, m4]);
        b.op(OP_TYPE_FUNCTION, &[fnty, void]);

        // 常量
        b.op(OP_CONSTANT, &[f32t, one, f32::to_bits(1.0)]);

        // 模块级变量
        b.op(OP_VARIABLE, &[p_in3, in_pos, 1]);
        b.op(OP_VARIABLE, &[p_in4, in_col, 1]);
        b.op(OP_VARIABLE, &[p_out4, out_pos, 3]);
        b.op(OP_VARIABLE, &[p_out4, out_col, 3]);
        b.op(OP_VARIABLE, &[p_mat4, uni_mvp, 2]);

        // 函数体
        b.op(OP_FUNCTION, &[void, main, 0, fnty]);
        b.op(OP_LABEL, &[label]);
        b.op(OP_LOAD, &[v3, t_pos, in_pos]);
        b.op(OP_COMPOSITE_CONSTRUCT, &[v4, t_p4, t_pos, one]);
        b.op(OP_LOAD, &[m4, t_m, uni_mvp]);
        b.op(OP_MATRIX_TIMES_VECTOR, &[v4, t_clip, t_m, t_p4]);
        b.op(OP_STORE, &[out_pos, t_clip]);
        b.op(OP_LOAD, &[v4, t_col, in_col]);
        b.op(OP_STORE, &[out_col, t_col]);
        b.op(OP_RETURN, &[]);
        b.op(OP_FUNCTION_END, &[]);

        b.finish()
    }

    /// 片元着色器：把插值后的颜色直通到输出（Location 0）。
    pub fn fs_passthrough() -> Vec<u32> {
        let mut b = Builder::new();
        let main = b.id();
        let void = b.id();
        let f32t = b.id();
        let v4 = b.id();
        let p_in4 = b.id();
        let p_out4 = b.id();
        let fnty = b.id();
        let label = b.id();
        let in_col = b.id();
        let out_col = b.id();
        let t_col = b.id();

        b.op(OP_CAPABILITY, &[1]);
        b.op(OP_MEMORY_MODEL, &[0, 1]);

        let mut e = alloc::vec![4u32, main];
        e.extend_from_slice(&name_words("main"));
        e.extend_from_slice(&[in_col, out_col]);
        b.op(OP_ENTRY_POINT, &e);
        b.op(OP_EXECUTION_MODE, &[main, 7]); // OriginUpperLeft

        b.op(OP_DECORATE, &[in_col, 30, 0]);
        b.op(OP_DECORATE, &[out_col, 30, 0]);

        b.op(OP_TYPE_VOID, &[void]);
        b.op(OP_TYPE_FLOAT, &[f32t, 32]);
        b.op(OP_TYPE_VECTOR, &[v4, f32t, 4]);
        b.op(OP_TYPE_POINTER, &[p_in4, 1, v4]);
        b.op(OP_TYPE_POINTER, &[p_out4, 3, v4]);
        b.op(OP_TYPE_FUNCTION, &[fnty, void]);

        b.op(OP_VARIABLE, &[p_in4, in_col, 1]);
        b.op(OP_VARIABLE, &[p_out4, out_col, 3]);

        b.op(OP_FUNCTION, &[void, main, 0, fnty]);
        b.op(OP_LABEL, &[label]);
        b.op(OP_LOAD, &[v4, t_col, in_col]);
        b.op(OP_STORE, &[out_col, t_col]);
        b.op(OP_RETURN, &[]);
        b.op(OP_FUNCTION_END, &[]);

        b.finish()
    }

    /// 片元着色器：常量颜色（`OpConstantComposite` 直接进输出）。
    /// 用来验证常量/复合值路径不依赖顶点插值。
    pub fn fs_solid(r: f32, g: f32, b_: f32, a: f32) -> Vec<u32> {
        let mut b = Builder::new();
        let main = b.id();
        let void = b.id();
        let f32t = b.id();
        let v4 = b.id();
        let p_out4 = b.id();
        let fnty = b.id();
        let label = b.id();
        let out_col = b.id();
        let c0 = b.id();
        let c1 = b.id();
        let c2 = b.id();
        let c3 = b.id();
        let col = b.id();

        b.op(OP_CAPABILITY, &[1]);
        b.op(OP_MEMORY_MODEL, &[0, 1]);

        let mut e = alloc::vec![4u32, main];
        e.extend_from_slice(&name_words("main"));
        e.push(out_col);
        b.op(OP_ENTRY_POINT, &e);
        b.op(OP_EXECUTION_MODE, &[main, 7]);
        b.op(OP_DECORATE, &[out_col, 30, 0]);

        b.op(OP_TYPE_VOID, &[void]);
        b.op(OP_TYPE_FLOAT, &[f32t, 32]);
        b.op(OP_TYPE_VECTOR, &[v4, f32t, 4]);
        b.op(OP_TYPE_POINTER, &[p_out4, 3, v4]);
        b.op(OP_TYPE_FUNCTION, &[fnty, void]);

        b.op(OP_CONSTANT, &[f32t, c0, f32::to_bits(r)]);
        b.op(OP_CONSTANT, &[f32t, c1, f32::to_bits(g)]);
        b.op(OP_CONSTANT, &[f32t, c2, f32::to_bits(b_)]);
        b.op(OP_CONSTANT, &[f32t, c3, f32::to_bits(a)]);
        b.op(OP_CONSTANT_COMPOSITE, &[v4, col, c0, c1, c2, c3]);

        b.op(OP_VARIABLE, &[p_out4, out_col, 3]);

        b.op(OP_FUNCTION, &[void, main, 0, fnty]);
        b.op(OP_LABEL, &[label]);
        b.op(OP_STORE, &[out_col, col]);
        b.op(OP_RETURN, &[]);
        b.op(OP_FUNCTION_END, &[]);

        b.finish()
    }
}

//! devmgr/VFS 服务通道线格式（内核 ↔ 用户态服务共享内存协议）。
//!
//! 唯一定义：内核 service_fs.rs 与用户态服务（devmgr/sysmgr 等）共享此模块。
//! 修改任何偏移/大小必须同步两端并通过 devfstest 回归。

/// 通道槽位：0=devmgr, 1=sysmgr, 2=ctl, 3=fpm。
pub const SVC_DEV: usize = 0;
pub const SVC_SYS: usize = 1;
pub const SVC_CTL: usize = 2;
pub const SVC_FPM: usize = 3;
pub const SVC_CHANNELS: usize = 4;

/// VFS 服务操作码。
pub const OP_EXISTS: u8 = 1;
pub const OP_STAT: u8 = 2;
pub const OP_READ: u8 = 3;
pub const OP_READDIR: u8 = 4;
pub const OP_IS_DIR: u8 = 5;
/// open 专用：一次 rpc 合并 exists+is_dir。
pub const OP_OPEN: u8 = 6;
/// 写服务节点(数据不经通道:语义由服务端决定,如 /dev/null 丢弃)。
/// 请求 offset 字段携带逻辑写入长度,响应 err=0 即确认。
pub const OP_WRITE: u8 = 7;

/// 共享内存环参数。
pub const HEADER: usize = 16;
pub const SLOT: usize = 256;
pub const RING_CAP: usize = (4096 - HEADER) / SLOT; // 15
pub const PATH_LEN: usize = 128;
pub const RSP_DATA_MAX: usize = 80;

/// 槽内偏移。
pub const REQ_OP: usize = 0;
pub const REQ_PATH: usize = 1;
pub const REQ_OFF: usize = 129;
pub const REQ_LEN: usize = 137;
pub const RSP_ERR: usize = 139;
pub const RSP_SIZE: usize = 143;
pub const RSP_ISDIR: usize = 151;
pub const RSP_MODE: usize = 155;
pub const RSP_CTIME: usize = 157;
pub const RSP_MTIME: usize = 165;
pub const RSP_DLEN: usize = 173;
pub const RSP_DATA: usize = 175;

/// 服务端 stat 返回结构（与 POSIX stat 字段子集对齐）。
/// 不加 derive：libc 经 #[path] 包含本文件时处于 #![no_core] 上下文，
/// derive 宏不可用；SvcStat 是纯 POD，内核按值返回无需 trait。
#[repr(C)]
pub struct SvcStat {
    pub size: u64,
    pub is_dir: bool,
    pub mode: u16,
    pub ctime: u64,
    pub mtime: u64,
}

// -----------------------------------------------------------------------
// Port 记录头（统一报文前缀，Phase B）
// -----------------------------------------------------------------------
// 内核不解析本头——它是 PortMessage 数据的前 N 字节用户态约定。
// 回复能力经消息 caps 数组携带（PortRecv 能力放 caps[0]）；reply_to 字段
// 只作端口 id 回显/诊断，不替代能力传递。
pub const REC_MAGIC: u32 = 0x464F_524D; // "FORM"
pub const REC_HDR_SIZE: usize = 40;
/// flags: bit0 = 期望回复（reply_to/caps[0] 有效）。
pub const REC_FLAG_REPLY: u32 = 1;

#[repr(C)]
pub struct RecordHeader {
    pub magic: u32,
    pub flags: u32,
    /// 命令码（服务自定义语义）。
    pub what: u32,
    pub _pad: u32,
    /// 关联 id：回复必须原样带回，供发送方匹配。
    pub correlation: u64,
    /// 回复目标端口 id（诊断/回显用；能力本体在 caps[0]）。
    pub reply_to: u64,
    pub reserved: u64,
}

// -----------------------------------------------------------------------
// Namespace watch 通知载荷（跟在 RecordHeader 后的数据区）
// -----------------------------------------------------------------------
pub const NS_EV_REGISTER: u32 = 1;
pub const NS_EV_UNREGISTER: u32 = 2;
pub const NS_EV_SET_INFO: u32 = 3;
pub const NS_EVENT_SIZE: usize = 96; // event u32 + ns_id u32 + kind u32 + name 64B + meta_len u32 + pad

/// watch 通知载荷布局（NS_EVENT_SIZE 字节）。
pub const NS_EV_EVENT: usize = 0;   // u32: NS_EV_*
pub const NS_EV_NS_ID: usize = 4;   // u32
pub const NS_EV_KIND: usize = 8;    // u32: 服务类别
pub const NS_EV_NAME: usize = 12;   // 64B 名字（NUL 补零）
pub const NS_EV_META_LEN: usize = 76; // u32

// -----------------------------------------------------------------------
// 服务 RPC 端口化（Phase D）：/dev、/sys 转发迁移到 port 记录
// -----------------------------------------------------------------------
// 请求端口由服务经 ns_create("svc:dev"/"svc:sys") + ns_register 发布；
// 内核 rpc() 经 ns_lookup 取裸 port id，port_enqueue 请求（caps[0] =
// PortSend(内核回复端口)），在回复端口上收响应。ctl（按需驱动启动）
// 为单向通知：devmgr 直接 port_send 到 "svc:ctl"，无回复。
pub const SVC_NS_DEV: &[u8] = b"svc:dev\0";
pub const SVC_NS_SYS: &[u8] = b"svc:sys\0";
pub const SVC_NS_CTL: &[u8] = b"svc:ctl\0";
/// fpmd 包管理控制面（QUERY/LIST）。
pub const SVC_NS_FPM: &[u8] = b"svc:fpm\0";
/// compd：wire 的总线端口（图形会话，display 对象 0）。
pub const SVC_NS_UI: &[u8] = b"svc:ui\0";
/// compd 在同一端口上发布的锁屏凭据入口（§6.2 `svc:session`）。
pub const SVC_NS_SESSION: &[u8] = b"svc:session\0";
/// sysmgr 结构化管理协议（request/reply 文本记录）。
pub const SVC_NS_MGMT: &[u8] = b"svc:mgmt\0";
/// 登录管理器控制面（0013）：外壳发「锁定 / 注销」，greetd 受理。
pub const SVC_NS_GREET: &[u8] = b"svc:greet\0";

/// 请求体（跟在 RecordHeader 后；what = OP_*，correlation 原样回带）。
#[repr(C)]
pub struct SvcReqBody {
    pub path: [u8; PATH_LEN],
    pub offset: u64,
    /// 响应 data 区容量上限（调用方 out.len()）。
    pub resp_max: u16,
    pub _pad: [u8; 6],
}

/// 响应体（跟在 RecordHeader 后）。
#[repr(C)]
pub struct SvcRspBody {
    pub err: i32,
    pub size: u64,
    pub is_dir: u8,
    pub mode: u16,
    pub ctime: u64,
    pub mtime: u64,
    pub dlen: u32,
    pub _pad: u32,
    pub data: [u8; RSP_DATA_MAX],
}

/// 服务请求完整帧容量（头 + 请求体）。
pub const SVC_REQ_FRAME: usize = REC_HDR_SIZE + 152;
/// 服务响应完整帧容量（头 + 响应体）。
pub const SVC_RSP_FRAME: usize = REC_HDR_SIZE + 120;

// -----------------------------------------------------------------------
// 原生设备通道（Phase Q，无状态解析器语义）
// -----------------------------------------------------------------------
// 原生动词族（what >= 16；兼容族 OP_* 为 1..7，内核 VFS shim 专用）。
// DIAL：客户端 ns_lookup("dev/<名>") 取解析端口后发送 DIAL(name)；
//   devmgr 解析该设备的通道——驱动/服务已发布 "devdrv/<名>" 端口则响应
//   caps 携带其 PortSend 能力（err=0，dlen=0），否则信息应答（body=data）。
//   devmgr 无会话状态；RELEASE 不存在（无会话可释放）。
pub const SVC_OP_DIAL: u32 = 16;

/// FPM 原生动词（what >= 32，避开 VFS 兼容族与 DIAL）。
pub const SVC_OP_BUNDLE_PING: u32 = 32;
pub const SVC_OP_BUNDLE_QUERY: u32 = 33;
pub const SVC_OP_BUNDLE_LIST: u32 = 34;
pub const SVC_OP_BUNDLE_PREPARE: u32 = 35;
pub const SVC_OP_BUNDLE_COMMIT: u32 = 36;
pub const SVC_OP_BUNDLE_UNINSTALL: u32 = 37;
pub const SVC_OP_BUNDLE_SET_FLAGS: u32 = 38;
pub const SVC_OP_BUNDLE_SET_ACTIVE: u32 = 39;
pub const SVC_OP_BUNDLE_SET_RUNTIME: u32 = 40;
pub const SVC_OP_BUNDLE_VERIFY: u32 = 41;
pub const SVC_OP_BUNDLE_INSTALL_SYSTEM: u32 = 42;
pub const SVC_OP_BUNDLE_INSTALL_INDEX: u32 = 43;
pub const SVC_OP_BUNDLE_LEASE: u32 = 44;
/// 内核 → fpmd 的单向收尾通知（arg0 = 实例 id）：refcount 已归零的
/// PendingUninstall 立即删除，不等下一次 FPM syscall。无回复。
pub const SVC_OP_BUNDLE_REAP: u32 = 45;

/// FPM 写请求体（path 可到 512 字节，避免 SvcNativeReq.name 的 64 字节上限）。
#[repr(C)]
pub struct SvcFpmReq {
    pub path_len: u32,
    pub _pad: u32,
    pub arg0: u64,
    pub arg1: u64,
    pub path: [u8; SVC_FPM_PATH_MAX],
}

pub const SVC_FPM_PATH_MAX: usize = 512;
pub const SVC_FPM_REQ_FRAME: usize = REC_HDR_SIZE + 16 + SVC_FPM_PATH_MAX;

/// FPM 分块响应体（跟在 RecordHeader 后）。
/// 请求：QUERY 用 name=key、arg0=id、arg1=offset；LIST 用 arg0=offset。
/// 响应：total = 完整字节数，offset = 本块起点，后跟 dlen 字节数据。
#[repr(C)]
pub struct SvcBulkRsp {
    pub err: i32,
    pub total: u32,
    pub offset: u32,
    pub _pad: u32,
}

/// 单条消息的数据上限（端口单消息 4096，留出头部余量）。
pub const SVC_BULK_DATA_MAX: usize = 3000;
pub const SVC_BULK_FRAME: usize = REC_HDR_SIZE + 16 + SVC_BULK_DATA_MAX;

/// NS_LIST_EX 条目布局（128B）。
pub const NS_LIST_EX_SIZE: usize = 128;
pub const NS_LEX_NAME: usize = 0;   // 64B 名字（NUL 补零）
pub const NS_LEX_KIND: usize = 64;  // u32
pub const NS_LEX_PORT: usize = 68;  // u32
pub const NS_LEX_META_LEN: usize = 72; // u32
pub const NS_LEX_META: usize = 76;  // 48B 元数据

/// 原生动词请求体（Phase Q 修正：原生访问不走路径形状，直达服务端口）。
/// what=SVC_OP_* 时 body 用本结构（区别于兼容族的 SvcReqBody/path）。
/// 帧 = RecordHeader + SvcNativeReq，客户端经 forma_send_with_reply 发送。
#[repr(C)]
pub struct SvcNativeReq {
    /// 目标对象名（设备名/服务名等，NUL 结尾；不是路径）。
    pub name: [u8; 64],
    /// 动词参数（语义随 what 定义）。
    pub arg0: u64,
    pub arg1: u64,
}
pub const SVC_NATIVE_FRAME: usize = REC_HDR_SIZE + 80;

//! `wire` 报文：28B 头 + ≤4068B 载荷，cap 走 port 的 caps 数组（≤8）。
//!
//! 头的最后 4B 是 `sender`：客户端发送时恒填 0，**内核**在端口开了
//! `PORT_OPT_WIRE_SENDER` 时把它盖成发送者 pid（见 abi::WIRE_HDR_SENDER_OFF）。
//! 接收方（compd）直接读 `hdr.sender`，不必每条消息再发一次 SYS_PORT_PEER。
//!
//! 硬约束（与 `docs/modules/gui-design.md` §2.1 一致）：
//!   1. 单条 ≤4096B；不拆消息（拆了就丢原子性）；
//!   2. `capcnt` 必须与 caps 数组等长，两端都校验；
//!   3. 队列满 `EAGAIN`（退避重试），对端不存在 `EPIPE`；
//!   4. 未知 op → 非致命 `ERROR(EPROTONOSUPPORT)`，**不断开**。

use core::convert::TryInto;

/// 一条 port 消息的上限（内核 `PORT_MSG_MAX`）。
pub const MSG_MAX: usize = 4096;
/// 头部固定 28B。
pub const HDR_LEN: usize = 28;
/// 载荷上限。
pub const MAX_PAYLOAD: usize = MSG_MAX - HDR_LEN;
/// 单条最多携带的 cap 数（内核 `PORT_CAP_MAX`）。
pub const MAX_CAPS: usize = 8;

/// 事件位：`op` 的最高位为 1 表示服务端 → 客户端。
pub const EVENT_BIT: u16 = 0x8000;

/// `flags` 位域。
pub mod flags {
    /// 本条带 cap。
    pub const HAS_CAP: u16 = 1 << 0;
    /// 需要 ACK（握手/冻结类请求用）。
    pub const NEED_ACK: u16 = 1 << 1;
    /// 帧边界：`COMMIT` 用它标记一次提交结束。
    pub const FRAME_BOUNDARY: u16 = 1 << 2;
}

/// 报文头（28B，`repr(C)`）。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireHdr {
    pub op: u16,
    pub flags: u16,
    /// 客户端对象 id；0 = display。
    pub object: u32,
    /// 单调序号，用于错误归属与丢帧检测。
    pub seq: u32,
    pub len: u32,
    pub capcnt: u8,
    pub rsv: [u8; 3],
    /// 服务端纪元；重连后旧 epoch 一律丢弃。
    pub epoch: u32,
    /// 发送者 pid：发送时恒 0，内核按端口选项盖章（见文件头）。
    pub sender: u32,
}

impl WireHdr {
    pub const fn new(op: u16, object: u32, seq: u32, len: u32, capcnt: u8) -> Self {
        WireHdr { op, flags: 0, object, seq, len, capcnt, rsv: [0; 3], epoch: 0, sender: 0 }
    }

    pub fn with_flags(mut self, f: u16) -> Self {
        self.flags |= f;
        self
    }

    /// 序列化到 24B 缓冲（小端，与内核/compd 约定一致）。
    pub fn encode(&self) -> [u8; HDR_LEN] {
        let mut out = [0u8; HDR_LEN];
        out[0..2].copy_from_slice(&self.op.to_le_bytes());
        out[2..4].copy_from_slice(&self.flags.to_le_bytes());
        out[4..8].copy_from_slice(&self.object.to_le_bytes());
        out[8..12].copy_from_slice(&self.seq.to_le_bytes());
        out[12..16].copy_from_slice(&self.len.to_le_bytes());
        out[16] = self.capcnt;
        out[17..20].copy_from_slice(&self.rsv);
        out[20..24].copy_from_slice(&self.epoch.to_le_bytes());
        out[24..28].copy_from_slice(&self.sender.to_le_bytes());
        out
    }

    /// 从缓冲解出头部；缓冲不足 28B 或长度字段超界则 `None`。
    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < HDR_LEN {
            return None;
        }
        let op = u16::from_le_bytes(buf[0..2].try_into().ok()?);
        let flags = u16::from_le_bytes(buf[2..4].try_into().ok()?);
        let object = u32::from_le_bytes(buf[4..8].try_into().ok()?);
        let seq = u32::from_le_bytes(buf[8..12].try_into().ok()?);
        let len = u32::from_le_bytes(buf[12..16].try_into().ok()?);
        let capcnt = buf[16];
        let mut rsv = [0u8; 3];
        rsv.copy_from_slice(&buf[17..20]);
        let epoch = u32::from_le_bytes(buf[20..24].try_into().ok()?);
        let sender = u32::from_le_bytes(buf[24..28].try_into().ok()?);
        if HDR_LEN + len as usize > buf.len() || capcnt as usize > MAX_CAPS {
            return None;
        }
        Some(WireHdr { op, flags, object, seq, len, capcnt, rsv, epoch, sender })
    }

    pub fn is_event(&self) -> bool {
        self.op & EVENT_BIT != 0
    }
}

/// `0x0_ display`
pub mod display {
    pub const GET_GLOBALS: u16 = 0x0001;
    pub const SYNC: u16 = 0x0002;
    pub const GET_VERSION: u16 = 0x0003;
    /// 事件：握手成功。
    pub const EV_WELCOME: u16 = 0x8000 | 0x00E2;
    /// 事件：错误（非致命，除非 `errno` 表明是硬错）。
    pub const EV_ERROR: u16 = 0x8000 | 0x00E1;
    /// 事件：`SYNC` 完成。
    pub const EV_SYNC_DONE: u16 = 0x8000 | 0x00E3;
    /// 事件：`GET_VERSION` 的应答。
    pub const EV_VERSION: u16 = 0x8000 | 0x00E4;
    /// 事件：`GET_GLOBALS` 的应答。载荷 = count(u32) + 每项
    /// `(atom, interface, version)` 三个 u32（≤64 项，§2.3）。
    pub const EV_GLOBALS: u16 = 0x8000 | 0x00E5;

    /// 全局名 atom（u32，不做字符串广播）。首版只发已实现的接口。
    pub mod atom {
        pub const DISPLAY: u32 = 1;
        pub const SURFACE: u32 = 2;
        pub const WINDOW: u32 = 3;
        pub const BUFFER: u32 = 4;
        pub const SEAT: u32 = 5;
    }

    /// 全局的最大条目数（§2.3：快照 ≤64 项）。
    pub const GLOBALS_MAX: usize = 64;

    /// 全局快照的载荷格式：count 在前，随后每项 3 个 u32。
    ///
    /// 首次握手时同一份格式直接跟在 `EV_WELCOME` 的
    /// `epoch/client_id/features` 之后（老客户端读前 12B 即可，多出的
    /// 尾巴按长度字段忽略）。
    pub fn globals_body(items: &[(u32, u32, u32)]) -> Vec<u8> {
        let n = items.len().min(GLOBALS_MAX);
        let mut out = Vec::with_capacity(4 + n * 12);
        out.extend_from_slice(&(n as u32).to_le_bytes());
        for &(atom, iface, ver) in &items[..n] {
            out.extend_from_slice(&atom.to_le_bytes());
            out.extend_from_slice(&iface.to_le_bytes());
            out.extend_from_slice(&ver.to_le_bytes());
        }
        out
    }

    /// 解析全局快照（`EV_GLOBALS` 或 `WELCOME` 尾巴）；截断/超界返回 `None`。
    pub fn parse_globals(payload: &[u8]) -> Option<Vec<(u32, u32, u32)>> {
        if payload.len() < 4 {
            return None;
        }
        let n = u32::from_le_bytes(payload[0..4].try_into().ok()?) as usize;
        if n > GLOBALS_MAX || 4 + n * 12 > payload.len() {
            return None;
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let b = &payload[4 + i * 12..4 + i * 12 + 12];
            out.push((
                u32::from_le_bytes(b[0..4].try_into().ok()?),
                u32::from_le_bytes(b[4..8].try_into().ok()?),
                u32::from_le_bytes(b[8..12].try_into().ok()?),
            ));
        }
        Some(out)
    }
}

/// `0x1_ surface`
pub mod surface {
    pub const CREATE: u16 = 0x0101;
    pub const ATTACH: u16 = 0x0102;
    pub const DAMAGE: u16 = 0x0103;
    pub const COMMIT: u16 = 0x0104;
    pub const SET_SCALE: u16 = 0x0105;
    pub const SET_TRANSFORM: u16 = 0x0106;
    pub const SET_COLOR: u16 = 0x0107;
    pub const FRAME: u16 = 0x0108;
    pub const DESTROY: u16 = 0x0109;
    /// 提交显示列表（gui-design.md 附三）：载荷 = `len:u32`，列表本体在
    /// buffer 的 shm 里从偏移 0 开始。客户端不写像素，compd 单点光栅。
    pub const SUBMIT_SCENE: u16 = 0x010A;
    /// SET_SCENE_BUF { cap }：客户端交一份**独立于像素缓冲**的列表 shm。
    /// 列表与像素共用一块会出现"compd 正在写像素、客户端正在写下一帧列表"
    /// 的竞争（实测表现为 decode 读到像素字节），故拆开。
    pub const SET_SCENE_BUF: u16 = 0x010B;
    /// 事件：帧完成（携带回调对象 id 与呈现时间）。
    pub const EV_FRAME_DONE: u16 = 0x8000 | 0x01E1;
}

/// `0x2_ window`
pub mod window {
    pub const CREATE: u16 = 0x0201;
    pub const SET_TITLE: u16 = 0x0202;
    pub const SET_STATE: u16 = 0x0203;
    pub const MOVE_REQUEST: u16 = 0x0204;
    pub const SET_DECORATION: u16 = 0x0205;
    pub const DESTROY: u16 = 0x0206;
    /// 请求把窗口抬到最高 z（同组一起抬）。
    pub const RAISE: u16 = 0x0207;
    /// 请求键盘焦点（compositor 可以拒绝，理由不解释）。
    pub const FOCUS: u16 = 0x0208;
    /// 把 surface 挂到窗口上（此后窗口平移/状态变化会带动它）。
    pub const ATTACH_SURFACE: u16 = 0x0209;
    /// 设置分组成员（同组窗口一起抬升/一起最小化）。
    pub const SET_GROUP: u16 = 0x020A;
    /// 指定输出（单输出系统恒为 0；多输出时是 display 分配的 id）。
    pub const SET_OUTPUT: u16 = 0x020B;
    /// 查询窗口列表（外壳画任务栏/程序坞用）。回复 `EV_WINDOW_LIST`。
    pub const QUERY: u16 = 0x020C;
    /// 外壳请求激活**别的客户端**的窗口（payload owner,id）；只有拥有
    /// `role=panel` 窗口的客户端（即会话外壳）可以调用，其余 EPERM。
    pub const ACTIVATE: u16 = 0x020D;
    /// 切换工作区（虚拟桌面）：payload `{index:u32}`。同 `ACTIVATE`，只有
    /// 拥有 `role=panel` 窗口的外壳可以调用；compositor 改完会向所有外壳回
    /// `EV_WORKSPACE`，并把键盘焦点交给新桌面上 z 最高的窗口。
    pub const SET_WORKSPACE: u16 = 0x020E;
    /// 设窗口图标（程序坞/任务栏上画的那一格）。载荷 = 图像字节（SVG 或
    /// PNG，上限 `ICON_MAX`），`object` = 目标窗口 id，无应答。
    ///
    /// 为什么发**图像字节**而不是"图标名"：合成器没有图标主题，也不知道某个
    /// 客户端把什么资源编进了二进制；客户端把自己那份图标发上来，外壳才画得
    /// 出来。合成器自己不解码（它不做通用图像），只是原样存下来、附加在
    /// `EV_WINDOW_LIST` 的图标块里转给外壳。
    ///
    /// 列表格式是**追加块**：老的解析器读完标题块就停，多出来的图标块不影响它。
    pub const SET_ICON: u16 = 0x020F;
    /// 单窗图标字节上限（够一张 64×64 的 SVG，挡脏客户端刷爆列表）。
    pub const ICON_MAX: usize = 16 * 1024;
    /// 把窗口挪到另一个虚拟桌面（§6.26）：载荷 `{index:u32}`，`object` = 窗口 id。
    /// 几何/状态/z 全不动，只改归属；移出当前桌面立刻擦掉那块，移进来立刻画上。
    /// 客户端把自己的窗口挪走时**不需要**面板权限（是它自己的东西），
    /// 挪别人的窗口才要——与 `ACTIVATE` 的权限规则一致。
    pub const MOVE_TO_WORKSPACE: u16 = 0x0210;
    /// 事件：服务端要求改尺寸/状态；客户端必须 `ack`。
    pub const EV_CONFIGURE: u16 = 0x8000 | 0x02E1;
    /// 事件：服务端请求关闭（客户端可拒绝）。
    pub const EV_CLOSE_REQUEST: u16 = 0x8000 | 0x02E2;
    /// 事件：`SET_DECORATION` 的裁决结果（客户端只能请求，不能强求）。
    pub const EV_DECORATION: u16 = 0x8000 | 0x02E3;
    /// 事件：窗口列表。payload = count，然后每个窗口 8 个字
    /// `(owner,id,x,y,w,h,state,role)`（toplevel/panel，按 z 升序）。
    pub const EV_WINDOW_LIST: u16 = 0x8000 | 0x02E4;
    /// 事件：当前工作区变了（`{index:u32}`）。发给拥有 panel 窗口的外壳，
    /// 用来点亮顶栏的桌面指示；热键切换也会广播。
    pub const EV_WORKSPACE: u16 = 0x8000 | 0x02E5;

    /// 窗口角色（§2.5）。role 不是第二个协议，只是 window 的一个字段。
    pub mod role {
        pub const TOPLEVEL: u32 = 0;
        pub const POPUP: u32 = 1;
        pub const PANEL: u32 = 2;
        pub const LOCK: u32 = 3;
        pub const MENU: u32 = 4;
        pub const TOOLTIP: u32 = 5;
        pub const NOTIFICATION: u32 = 6;
    }

    /// 装饰归属。`SET_DECORATION` 只是请求：compositor 可以降级并回
    /// `EV_DECORATION`（例如 role=popup 一律 NONE）。
    pub mod deco {
        pub const SSD: u32 = 0;
        pub const CSD: u32 = 1;
        pub const NONE: u32 = 2;
    }

    /// `EV_CONFIGURE` 载荷第 5 个字（`state`）的位。
    pub mod state {
        pub const FOCUSED: u32 = 1 << 0;
        pub const MAXIMIZED: u32 = 1 << 1;
        pub const FULLSCREEN: u32 = 1 << 2;
        pub const TILED: u32 = 1 << 3;
        pub const FLOATING: u32 = 1 << 4;
        /// 收进任务栏/程序坞。最小化的窗口**不参与合成、不参与命中、不参与
        /// 焦点轮转**，几何记在 `float_rect` 里等还原；`ACTIVATE` 命中一个
        /// 最小化窗口时由合成器自己还原（外壳不需要再发 `SET_STATE`）。
        pub const MINIMIZED: u32 = 1 << 5;
    }

    /// `CREATE` 载荷 `flags` 字的位。
    pub mod wflags {
        /// 不进任务栏（panel/notification 一般置位）。
        pub const SKIP_TASKBAR: u32 = 1 << 0;
        /// 抬升时同组一起抬（默认行为，置 0 表示该窗口单独抬）。
        pub const GROUP_RAISE: u32 = 1 << 1;
        /// 点它不抢键盘焦点、也不抬升（任务栏/坞站/Dock 语义：
        /// macOS Dock 与 Windows 任务栏都不会因为被点而夺走前台窗口的焦点）。
        pub const NO_FOCUS: u32 = 1 << 2;
    }
}

/// `0x3_ buffer`
pub mod buffer {
    /// `CREATE_SHM`：`{w, h, stride, format}` + 一个 shm cap，合成器把它映射
    /// 进自己的地址空间当像素源。
    pub const CREATE_SHM: u16 = 0x0301;
    /// `CREATE_GBUF`（§6.28）：载荷与 cap 与 `CREATE_SHM` **完全一致**，
    /// 区别是合成器额外请内核把这块 shm 挂成一张**独立纹理资源**（`SYS_GBUF`
    /// ATTACH），之后更新这块窗口只需推进变化矩形，不必每帧从客机内存
    /// memcpy 进 framebuffer。宿主没有纹理后端时静默降级为纯内存缓冲
    /// （行为与 `CREATE_SHM` 相同），客户端无需感知、也不该依赖它一定成功。
    pub const CREATE_GBUF: u16 = 0x0302;
    pub const DESTROY: u16 = 0x0303;
    /// 事件：compositor 已放开该 buffer（客户端可复用）。
    ///
    /// `object` 就是 buffer 对象 id，载荷为空。发送时机是**这一帧的像素已经
    /// 合成进扫描输出之后**——客户端收到它就表示"这块 shm 里的内容已经进了
    /// 屏幕，接下来再往里画不会撕掉已经上屏的那一帧"。空帧（没有 damage 的
    /// COMMIT）也会发，因为那种帧本来就什么都没采。
    ///
    /// 语义按 Wayland `wl_buffer.release`：**可以复用，也可以直接 DESTROY**。
    /// 换成新尺寸的缓冲时标准做法是 `ATTACH(新)` → `DESTROY(旧)`，旧的那块
    /// 此时已经在上屏完成后被放开，销毁是安全的。
    pub const EV_RELEASE: u16 = 0x8000 | 0x03E1;

    /// `CREATE_SHM` 载荷第 4 个字（`format`）的取值。
    ///
    /// - `FORMAT_XRGB8888`：alpha 位无意义，合成器按逐像素覆盖处理；
    /// - `FORMAT_ARGB8888`：alpha 有意义，合成器按 alpha 裁形/混合（圆角、
    ///   半透明窗口都靠这个声明）。
    ///
    /// 这两个值只是"打包位宽 + 语义"声明，不改变像素内存布局（都是
    /// 一个 u32，A 在最高字节）。
    pub const FORMAT_XRGB8888: u32 = 1;
    pub const FORMAT_ARGB8888: u32 = 2;
}

/// `0x4_ seat`
pub mod seat {
    pub const GET_CAPS: u16 = 0x0401;
    pub const GET_KEYBOARD: u16 = 0x0402;
    pub const GET_POINTER: u16 = 0x0403;
    pub const GET_TOUCH: u16 = 0x0404;
    /// 客户端声明"我的窗口上应该是哪种指针"（载荷 `{shape:u32}`，见
    /// `seat::cursor`）。作用域是**发送者**：compd 命中该 pid 的窗口时
    /// 用这个形态；没有声明的一律箭头。Wayland 的
    /// `wl_pointer.set_cursor` 是逐 surface 的，这里简化成逐进程——
    /// 一个进程的所有窗口用同一形态，够用且不用传 surface id。
    pub const SET_CURSOR: u16 = 0x0405;

    /// 指针 grab（§1.4）：载荷 `{flags:u32, surface:u32, x:u32, y:u32,
    /// w:u32, h:u32}`，矩形是**屏幕坐标**，`flags` bit0 = confine。
    ///
    /// 语义同 Win32 `SetCapture` + `ClipCursor` 的组合、Wayland 的
    /// `wl_pointer.set_cursor` 之外的 pointer grab：
    /// 从这条消息起，指针的 motion/button 一律投给**发送者**（不管指针在
    /// 哪个窗口上），confine 置位时合成器还把指针位置夹进矩形——拖动选区、
    /// 拖滚动条时指针就不会"掉出"窗口。按下抬起一次（所有键都松开）后
    /// 合成器**隐式**结束 grab，客户端也可以显式发 `UNGRAB`。
    ///
    /// `surface` = 0 表示用该进程名下最上层的 surface（坐标原点按它算）。
    pub const GRAB: u16 = 0x0406;
    /// 结束指针 grab（无载荷）。不是自己 grab 的会被忽略。
    pub const UNGRAB: u16 = 0x0407;
    /// 键盘 grab（§2.3）：载荷 `{flags:u32}`。从这条消息起，所有键盘字节都投给
    /// **发送者**，不看焦点；`flags` bit0 = exclusive，表示连系统快捷键
    /// （Alt+Tab、Alt+1..4 切桌面）也不许合成器拦截，全部原样交给客户端
    /// （Win32 `SetWindowsHookEx` / macOS 的 `CGEventTap` 的独占档）。
    /// 焦点变化**不**影响 grab：想拿到"全局输入"就得自己占着。
    pub const KEY_GRAB: u16 = 0x0408;
    /// 结束键盘 grab（无载荷）。不是自己 grab 的会被忽略。
    pub const KEY_UNGRAB: u16 = 0x0409;

    /// 指针形态（`SET_CURSOR` 载荷里的 u32）。
    pub mod cursor {
        /// 箭头（默认）。热点在纹理左上角。
        pub const ARROW: u32 = 0;
        /// 文本 I 形光标（竖线 + 上下两横）。热点在纹理正中心。
        pub const TEXT: u32 = 1;
        /// 十字准星（精确取点）。热点在正中心。
        pub const CROSSHAIR: u32 = 2;
        /// 手形（可点链接 / 可拖）。热点在指尖。
        pub const POINTING_HAND: u32 = 3;
        /// 张开的手（可抓取，拖动前面板）。热点在掌心偏上。
        pub const OPEN_HAND: u32 = 4;
        /// 握紧的手（正在拖）。热点同上。
        pub const GRABBING_HAND: u32 = 5;
        /// 禁止（投放不允许 / 不可交互）。热点在正中心。
        pub const NOT_ALLOWED: u32 = 6;
        /// 左右双向箭头（水平缩放）。热点在正中心。
        pub const RESIZE_H: u32 = 7;
        /// 上下双向箭头（竖直缩放）。热点在正中心。
        pub const RESIZE_V: u32 = 8;
        /// 左上↔右下 双向箭头（对角缩放，`\`）。热点在正中心。
        pub const RESIZE_NWSE: u32 = 9;
        /// 右上↔左下 双向箭头（对角缩放，`/`）。热点在正中心。
        pub const RESIZE_NESW: u32 = 10;
        /// 四向移动箭头（整块可拖）。热点在正中心。
        pub const MOVE: u32 = 11;
        /// 忙（沙漏；合成器把它当静态图，不做动画）。热点在正中心。
        pub const WAIT: u32 = 12;
        /// 帮助（箭头 + 问号）。热点在左上角（同箭头）。
        pub const HELP: u32 = 13;
        /// 复制（箭头 + 小「+」）。热点在左上角（同箭头）。
        pub const COPY: u32 = 14;
        /// 上下文菜单（箭头 + 小菜单块）。热点在左上角（同箭头）。
        pub const CONTEXT_MENU: u32 = 15;
        /// 垂直文本（竖排 I 形，横线在左右）。热点在正中心。
        pub const VERTICAL_TEXT: u32 = 16;
        /// 形态总数：`compd` 的素材表按这个长度建，越界值一律按箭头。
        pub const COUNT: u32 = 17;
    }
    pub const EV_POINTER_ENTER: u16 = 0x8000 | 0x04E1;
    pub const EV_POINTER_LEAVE: u16 = 0x8000 | 0x04E2;
    pub const EV_POINTER_MOTION: u16 = 0x8000 | 0x04E3;
    pub const EV_POINTER_BUTTON: u16 = 0x8000 | 0x04E4;
    pub const EV_POINTER_AXIS: u16 = 0x8000 | 0x04E5;
    pub const EV_KEYBOARD_ENTER: u16 = 0x8000 | 0x04E6;
    pub const EV_KEYBOARD_LEAVE: u16 = 0x8000 | 0x04E7;
    pub const EV_KEYBOARD_KEY: u16 = 0x8000 | 0x04E8;
    /// 触摸（单指流）：`DOWN/UP/MOTION` 载荷 `{slot:u32, x:i32, y:i32}`
    /// （窗口局部坐标）；`FRAME` 无载荷，标记一批事件结束。
    /// 当前没有真触摸设备，compd 用指针按下/抬起合成单指流，
    /// 只有注册了 `GET_TOUCH` 的客户端会收到。
    pub const EV_TOUCH_DOWN: u16 = 0x8000 | 0x04EB;
    pub const EV_TOUCH_UP: u16 = 0x8000 | 0x04EC;
    pub const EV_TOUCH_MOTION: u16 = 0x8000 | 0x04ED;
    pub const EV_TOUCH_FRAME: u16 = 0x8000 | 0x04EE;
    pub const EV_KEYBOARD_MODIFIERS: u16 = 0x8000 | 0x04E9;
    pub const EV_KEYBOARD_KEYMAP: u16 = 0x8000 | 0x04EA;
}

/// `0x5_ data`（剪贴板/拖放）
pub mod data {
    pub const OFFER: u16 = 0x0501;
    pub const ACCEPT: u16 = 0x0502;
    pub const RELEASE: u16 = 0x0503;
    pub const EV_SELECTION: u16 = 0x8000 | 0x05E1;

    /// 开始拖放：载荷 `{len:u32, utf8 bytes...}`。源在"按在已有选区上开始
    /// 拖"（或别的触发）时发；此后**指针仍归源**（源自己 grab），合成器只
    /// 负责命中落点、画落点高亮、松手时派发。同 Wayland DND 的 start_drag。
    pub const START_DRAG: u16 = 0x0504;
    /// 事件（发给源）：拖放结束 `{ok:u32}`，1 = 有目标接收了，0 = 丢弃/取消。
    pub const EV_DRAG_END: u16 = 0x8000 | 0x05E2;
    /// 事件（发给落点客户端）：`{x:i32, y:i32, len:u32, utf8 bytes...}`。
    /// x/y 是**窗口局部坐标**（含标题栏，和 `EV_POINTER_*` 同一坐标系）。
    pub const EV_DROP: u16 = 0x8000 | 0x05E3;
    /// 事件（发给落点客户端）：`{on:u32}`，1 = 指针现在悬在你身上，
    /// 0 = 离开/拖动结束。落点高亮**由客户端自己画**（ObjectUI 上色）——
    /// 合成器只负责命中与通知，不再往屏幕像素里插手绘装饰。
    pub const EV_DRAG_OVER: u16 = 0x8000 | 0x05E4;
}

/// `0x6_ ime`
pub mod ime {
    pub const ENABLE: u16 = 0x0601;
    pub const SET_CURSOR: u16 = 0x0602;
    pub const DELETE_SURROUNDING: u16 = 0x0603;
    pub const EV_PREEDIT: u16 = 0x8000 | 0x06E1;
    pub const EV_COMMIT: u16 = 0x8000 | 0x06E2;
}

/// `0x7_ output`
///
/// 客户端的"这台屏多大、按几倍画"这两个问题都问它。合成器是唯一知道
/// 物理输出的人（客户端只知道自己那扇窗），所以尺寸与 scale 必须由它报。
pub mod output {
    /// 请求输出信息（无载荷）。应答 = `EV_CHANGED`，载荷 `info_body()`。
    pub const INFO: u16 = 0x0701;
    /// 事件：`{w:u32, h:u32, scale_milli:u32}`。`INFO` 的应答与"输出变了"
    /// 的主动广播用同一个形状（客户端不需要区分：都是"照这个重排"）。
    pub const EV_CHANGED: u16 = 0x8000 | 0x07E1;

    pub fn info_body(w: u32, h: u32, scale_milli: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(12);
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
        out.extend_from_slice(&scale_milli.to_le_bytes());
        out
    }

    /// 解析 `EV_CHANGED`；老服务端只发 8 字节时 scale 按 1000 补。
    pub fn parse_info(payload: &[u8]) -> Option<(u32, u32, u32)> {
        if payload.len() < 8 {
            return None;
        }
        let w = u32::from_le_bytes(payload[0..4].try_into().ok()?);
        let h = u32::from_le_bytes(payload[4..8].try_into().ok()?);
        let s = if payload.len() >= 12 {
            u32::from_le_bytes(payload[8..12].try_into().ok()?)
        } else {
            1000
        };
        Some((w, h, s.clamp(250, 4000)))
    }
}

/// `0xA_ clip`（剪贴板）
///
/// 与 Windows 的 `CF_TEXT` / macOS 的 `NSPasteboard` 同一个语义：**系统级**
/// 剪贴板，谁复制谁写、谁粘贴谁读，跨应用共享。放在合成器里是因为它已经是
/// 所有客户端都连着的那个服务（同 WindowServer 持有 pboard 的分工）。
pub mod clip {
    /// 写入文本：载荷 = utf8 字节。object 字段无意义（剪贴板只有一份）。
    pub const SET: u16 = 0x0A01;
    /// 读文本：无载荷。服务端回 `EV_DATA`。
    pub const GET: u16 = 0x0A02;
    /// 事件：`{len:u32, bytes...}`（len = 0 表示剪贴板为空）。
    /// `object` 字段原样回传请求方的 object，便于请求方对号。
    pub const EV_DATA: u16 = 0x8000 | 0x0AE1;
}

/// `0x8_ system`
pub mod system {
    /// 建连第一步：带 event port cap；服务端回 `EV_WELCOME`。
    pub const HELLO: u16 = 0x0811;
    /// 正常断开。
    pub const GOODBYE: u16 = 0x0812;
    /// A0 自检：客户端带一个 ShmRegion cap（载荷首 u32 = magic），
    /// 服务端映射校验后回传一个新 ShmRegion cap。只用于 wire 主干验收，
    /// 不对普通客户端开放（compd 不实现它）。
    pub const CAP_ECHO: u16 = 0x0813;
    /// 保活探测：无载荷、无应答，只用于客户端检测 `EPIPE`（B7 重连）。
    /// 服务端收到直接忽略；客户端按发送返回值判断连接是否还在。
    pub const PING: u16 = 0x0814;
    /// 注册一条**全局快捷键**（§11.7）：按键先到合成器，合成器再决定吞掉
    /// 还是往下投。载荷 = `{mods:u8, code:u32}`：
    /// - `mods` 位掩码用下面的 `HK_ALT/HK_CTRL/HK_SHIFT/HK_SUPER`；
    /// - `code` 是**该键产生的那个字节**（不是 scancode）：GUI 收到的键流
    ///   就是内核解码后的字节，所以 `Alt+F` 注册 `code = b'f'`。
    ///
    /// 服务端回 `EV_HOTKEY_ACK{status:u32}`（0 = 成功，`EINVAL` = 不支持的
    /// 修饰键组合，`EEXIST` = 同一组合已被别人注册）。命中时服务端不再把这一
    /// 次按键投给焦点客户端，而是给注册者投 `EV_HOTKEY_FIRED`，`object` 原样
    /// 回传注册时的 `object`（一个进程注册多条时靠它区分）。
    ///
    /// 为什么只有 Alt 能真用：用户态拿到的是内核解码后的**字节**，Ctrl/Shift
    /// 与字母在同一条通路上不可分（`Ctrl+F` 与 `0x06` 无法区分）。Alt 是唯一
    /// 会被解码成前缀（`ESC` + 字节）的修饰键，所以 v1 只支持 Alt；请求里带
    /// 其它位返回 `EINVAL`，而不是假装注册成功。
    pub const HOTKEY_REGISTER: u16 = 0x0801;
    /// 注销：载荷同 `HOTKEY_REGISTER`，只删自己名下的那条。无应答。
    pub const HOTKEY_UNREGISTER: u16 = 0x0805;
    /// 修饰键位（`HOTKEY_REGISTER` 的 `mods`）。
    pub const HK_ALT: u8 = 1;
    pub const HK_CTRL: u8 = 2;
    pub const HK_SHIFT: u8 = 4;
    pub const HK_SUPER: u8 = 8;
    /// 应答：`{status:u32}`。
    pub const EV_HOTKEY_ACK: u16 = 0x8000 | 0x08E1;
    /// 命中：`{mods:u8, code:u32}`，`object` 原样回传。
    pub const EV_HOTKEY_FIRED: u16 = 0x8000 | 0x08E2;
    pub const CAPTURE_REQUEST: u16 = 0x0802;
    pub const PERF_DECLARE: u16 = 0x0803;
}

/// `0x9_ session`（锁屏凭据）
///
/// `svc:session` 是 compd 在同一总线端口上发布的第二个名字。连上它并
/// `ACQUIRE` 后，服务端把一张**票**（4KiB ShmRegion cap）投回客户端，
/// 并把票记在该 pid 名下：此后 `window::CREATE{role=LOCK}` 必须
/// (a) 带着这张票（`capcnt≥1`，类型 `CAP_TYPE_SHM`）、(b) 来自同一个 pid，
/// 否则 `EPERM`。票是内核不可伪造的对象，`peer_pid` 也是内核认证的，
/// 两者绑在一起才有"持 `svc:session` cap 才能画锁屏"的语义。
pub mod session {
    /// 申请票（无载荷、无 cap）。成功回 `EV_TICKET`（随附 1 个 ShmRegion cap），
    /// 已有票主且不是本 pid 回 `EV_TICKET_DENIED`（载荷 u32 = EBUSY）。
    pub const ACQUIRE: u16 = 0x0901;
    /// 交回票（解锁/退出前调用；服务端清票主）。
    pub const RELEASE: u16 = 0x0902;
    pub const EV_TICKET: u16 = 0x8000 | 0x09E1;
    pub const EV_TICKET_DENIED: u16 = 0x8000 | 0x09E2;
    /// 票的字节数（只做身份标记，不映射）。
    pub const TICKET_BYTES: usize = 4096;
}

/// `0xB_ greet`（登录管理器控制面：`/Apps/system/greetd` 提供的 `svc:greet`）
///
/// 外壳（dockd 控制中心的「锁定屏幕」「切换用户」「注销」）**不碰**
/// `SYS_SESSION_LOCK`：锁位与票只有 greetd 一个持有者，外壳只能发请求。
/// 三个 op 都无载荷、无 cap，服务端按 `peer_pid` 判权限：发送方必须属于
/// **当前会话的进程组**（`pgid == sessiond pid`）——会话外的进程既不能锁
/// 别人的屏，也不能把别人的会话注销掉。
pub mod greet {
    /// 立即锁定（幂等；已在锁屏时忽略）。
    pub const LOCK: u16 = 0x0B01;
    /// 注销当前会话：结束 sessiond 及其子进程，回登录页。
    pub const LOGOUT: u16 = 0x0B02;
    /// 查状态，回 `EV_STATE`。
    pub const QUERY: u16 = 0x0B03;

    /// 状态：`{locked:u32, phase:u32, user_len:u32}` + `user` 的 UTF-8 字节。
    /// `phase`：0 = 登录页、1 = 会话中、2 = 锁屏。
    pub const EV_STATE: u16 = 0x8000 | 0x0BE1;
    /// 请求已受理（无载荷）。
    pub const EV_OK: u16 = 0x8000 | 0x0BE2;
}

/// 窗口 role（与 §2.5 一致；`lock` 只有 sessiond 能建）。
pub mod role {
    pub const TOPLEVEL: u32 = 1;
    pub const POPUP: u32 = 2;
    pub const PANEL: u32 = 3;
    pub const LOCK: u32 = 4;
    pub const MENU: u32 = 5;
    pub const TOOLTIP: u32 = 6;
    pub const NOTIFICATION: u32 = 7;
}

/// 错误码（`EV_ERROR` 载荷里的 u32）。
pub mod err {
    pub const ENOENT: u32 = 2;
    pub const ENOMEM: u32 = 12;
    pub const EINVAL: u32 = 22;
    pub const EEXIST: u32 = 17;
    pub const EPROTONOSUPPORT: u32 = 93;
    pub const ENOTSUP: u32 = 95;
    pub const EPIPE: u32 = 32;
    pub const EAGAIN: u32 = 11;
    /// W-b：`ACTIVATE` 不是外壳（没有 `role=panel` 窗口）时拒绝。
    pub const EPERM: u32 = 1;
}

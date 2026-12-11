//! greetd 的色彩与排版 token（0013 §6.2）。
//!
//! 只放**数值**，不放逻辑：界面代码引用这里的常量，改配色只动这一个文件。
//! 取值与 Workbench / dockd 同一灰度家族（`workbench/src/main.rs:31-35`、
//! `dockd/src/main.rs:25-27`），并排截图看不出「另一个系统」。

/// 壁纸上的压暗层（`#0B0D12` @ 0.62）。
pub const SCRIM: u32 = 0x0B_0D_12_9E;
/// 底部 220px 渐变到 0.80，保证底部控件可读。
pub const SCRIM_BOTTOM: u32 = 0x0B_0D_12_CC;
/// 卡片底（`#14161C` @ 0.92）。
pub const CARD_BG: u32 = 0x14_16_1C_EB;
/// 卡片 / 输入框 1px 描边。
pub const LINE: u32 = 0x24_26_2E;
/// 主文字。
pub const TEXT: u32 = 0xD6_DA_E2;
/// 次要文字、日期、账户行。
pub const DIM: u32 = 0x8A_92_A2;
/// 输入框常态底。
pub const FIELD: u32 = 0x1A_1C_22;
/// 输入框聚焦描边（与 compd 吸附预览同色）。
pub const FOCUS: u32 = 0x5C_8F_D6;
/// 主按钮常态 / hover / pressed。
pub const BTN: u32 = 0x3A_5A_8A;
pub const BTN_HOVER: u32 = 0x4A_6A_9A;
pub const BTN_PRESSED: u32 = 0x2F_4A_72;
/// 主按钮文字。
pub const BTN_TEXT: u32 = 0xE8_EC_F4;
/// 错误行。
pub const ERROR: u32 = 0xFF_7A_7A;
/// 账户瓦片常态 / hover / pressed。
pub const TILE: u32 = 0x1A_1C_22;
pub const TILE_HOVER: u32 = 0x1E_21_29;
pub const TILE_PRESSED: u32 = 0x22_25_2E;
/// 头像底 / 字（瓦片 72、密码页 96 共用）。
pub const AVATAR_BG: u32 = 0x2A_32_45;
pub const AVATAR_FG: u32 = 0xD6_DA_E2;
/// 时钟。
pub const CLOCK: u32 = 0xE8_EC_F4;
/// 切换账户确认框背后的压暗（`#0B0D12` @ 0.55）。
pub const SCRIM_MODAL: u32 = 0x0B_0D_12_8C;

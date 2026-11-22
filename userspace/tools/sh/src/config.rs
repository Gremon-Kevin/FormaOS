pub(crate) const LINE_MAX: usize = 512;
pub(crate) const PATH_MAX: usize = 4096;
pub(crate) const CWD_MAX: usize = 256;
/// 历史容量:64 条 × 512 字节。持久化到 /State/.sh_history。
pub(crate) const HIST_MAX: usize = 64;
pub(crate) const HIST_LEN: usize = 512;
/// 补全菜单每页最多行数:超出后先显示一页并询问 y/n 是否全部显示。
pub(crate) const COMPLETION_MENU_ROWS: usize = 6;
/// 每页最多条目数(短命令多列时行数少,但仍要节流)。
pub(crate) const COMPLETION_MENU_MAX_ITEMS: usize = 40;

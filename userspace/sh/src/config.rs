pub(crate) const LINE_MAX: usize = 512;
pub(crate) const PATH_MAX: usize = 280;
pub(crate) const CWD_MAX: usize = 256;
/// 历史容量:64 条 × 512 字节。持久化到 /State/.sh_history。
pub(crate) const HIST_MAX: usize = 64;
pub(crate) const HIST_LEN: usize = 512;
/// 补全多匹配列举的显示上限(超出显示 "... and N more")。
pub(crate) const COMPLETION_SHOW_MAX: usize = 50;

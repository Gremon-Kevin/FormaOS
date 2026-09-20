const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/forma/posix_std_ext.rs';
let t = fs.readFileSync(p, 'utf8');

const extra = `
// -- CPU affinity（std 的 sys/pal/unix/thread 需要）--
#[repr(C)]
pub struct cpu_set_t {
    bits: [c_ulong; 16],
}
impl_cc!(cpu_set_t);

#[inline]
pub fn CPU_COUNT(cpuset: &cpu_set_t) -> c_int {
    let mut count: usize = 0;
    for w in cpuset.bits.iter() {
        count += w.count_ones() as usize;
    }
    count as c_int
}

// -- 常量（Linux ABI 值，与官方 libc 一致）--
pub const TCP_DEFER_ACCEPT: c_int = 9;
pub const SO_MARK: c_int = 36;
pub const SYS_statx: c_long = 332;
pub const SYS_copy_file_range: c_long = 326;

// -- 类型 --
pub type loff_t = c_longlong;

// -- extern 声明（实现由运行期 libsystem.so 提供）--
extern "C" {
    pub fn memcpy(dest: *mut c_void, src: *const c_void, n: size_t) -> *mut c_void;
    pub fn res_init() -> c_int;
    pub fn pthread_getattr_np(native: crate::pthread_t, attr: *mut crate::pthread_attr_t) -> c_int;
    pub fn pthread_attr_getstack(attr: *mut crate::pthread_attr_t, stackaddr: *mut *mut c_void, stacksize: *mut size_t) -> c_int;
    pub fn pthread_attr_getguardsize(attr: *mut crate::pthread_attr_t, guardsize: *mut size_t) -> c_int;
    pub fn posix_spawnp(pid: *mut pid_t, path: *const c_char, file_actions: *const posix_spawn_file_actions_t, attrp: *const posix_spawnattr_t, argv: *const *mut c_char, envp: *const *mut c_char) -> c_int;
    pub fn posix_spawn_file_actions_init(file_actions: *mut posix_spawn_file_actions_t) -> c_int;
    pub fn posix_spawn_file_actions_destroy(file_actions: *mut posix_spawn_file_actions_t) -> c_int;
    pub fn posix_spawn_file_actions_adddup2(file_actions: *mut posix_spawn_file_actions_t, fd: c_int, newfd: c_int) -> c_int;
    pub fn posix_spawnattr_init(attr: *mut posix_spawnattr_t) -> c_int;
    pub fn posix_spawnattr_destroy(attr: *mut posix_spawnattr_t) -> c_int;
    pub fn posix_spawnattr_setflags(attr: *mut posix_spawnattr_t, flags: c_short) -> c_int;
    pub fn posix_spawnattr_setpgroup(attr: *mut posix_spawnattr_t, pgroup: pid_t) -> c_int;
    pub fn posix_spawnattr_setsigdefault(attr: *mut posix_spawnattr_t, sigdefault: *const sigset_t) -> c_int;
}
`;

t = t.replace(/\s*$/, '') + '\n' + extra;
fs.writeFileSync(p, t, 'utf8');
console.log('appended; cpu_set_t:', t.includes('pub struct cpu_set_t'), 'CPU_COUNT:', t.includes('fn CPU_COUNT'), 'loff_t:', t.includes('pub type loff_t'));

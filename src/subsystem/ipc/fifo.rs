// src/subsystem/ipc/fifo.rs:POSIX 命名管道(FIFO)登记表。
//
// 语义(Linux 兼容子集):
//   - mknod(S_IFIFO)/mkfifo:VFS 上创建普通节点(perm 位),内核登记
//     ino → 流式端口;登记表非空时 open 才做 FIFO 查表,常态零开销。
//   - open(O_WRONLY) 铸造 PortSend cap;open(O_RDONLY) 铸造 PortRecv
//     cap(铸造逻辑在 syscall 层,fd 分配属于 syscall 职责)。
//   - 登记表持有 recv 主引用(端口存活到 unlink),不持有 send 主引用
//     ——mkfifo 后写端来去自由,send_refs==0 即读者 EOF(端口既有
//     EOF 协议,与 pipe 一致)。
//   - unlink:移除登记并释放 recv 主引用,端口随之销毁。
//
// 已知偏差(诚实记录,与 mkfifo 语义的取舍):
//   - open 不阻塞:O_RDONLY 无写者时 POSIX 要求 open 阻塞,这里立即
//     返回;首次 read 的阻塞语义不变。
//   - O_RDWR 单 fd 无法同时持两端能力 → EINVAL。
//   - 无读者时写不返 EPIPE(登记表 recv 主引用存续);写端在队列满时
//     阻塞而非得到 EPIPE。
//   - FIFO 身份是内核运行时态(VFS 节点无类型字段):重启后节点退化
//     为普通 0 字节文件,与 redoxfs 磁盘格式约束一致。
use alloc::collections::BTreeMap;
use crate::ipc_port;
use crate::sync::SpinLock;

static FIFOS: SpinLock<BTreeMap<u64, u32>> = SpinLock::new(BTreeMap::new());

/// mkfifo 落点:为节点 ino 建流式端口并登记。返回 false = 资源不足。
pub fn register(ino: u64) -> bool {
    let Some(port) = ipc_port::port_create_with_class(ipc_port::RtClass::Control) else {
        return false;
    };
    if ipc_port::port_setopt(port, ipc_port::PORT_OPT_STREAM).is_err() {
        ipc_port::port_close_recv(port);
        ipc_port::port_close_send(port);
        return false;
    }
    // 释放 send 主引用:此后写端由 open 时补铸,send_refs==0 即读者 EOF。
    ipc_port::port_close_send(port);
    // 已有登记 = 幂等 no-op：旧实现直接 insert 覆盖，旧 Port 的 recv 主引用
    // 永远不再释放（端口永久泄漏）。查重与插入在同一把锁内完成。
    let mut g = FIFOS.lock();
    if g.contains_key(&ino) {
        drop(g);
        ipc_port::port_close_recv(port);
        return true;
    }
    g.insert(ino, port);
    true
}

/// 该 ino 是否为登记在案的 FIFO(返回端口号)。
pub fn lookup(ino: u64) -> Option<u32> {
    FIFOS.lock().get(&ino).copied()
}

/// 登记表是否非空(open 拦截的快速判空)。
pub fn has_any() -> bool {
    !FIFOS.lock().is_empty()
}

/// unlink 落点:移除登记,recv 主引用释放,端口销毁。
pub fn remove(ino: u64) {
    if let Some(port) = FIFOS.lock().remove(&ino) {
        ipc_port::port_close_recv(port);
        ipc_port::port_close_send(port);
    }
}

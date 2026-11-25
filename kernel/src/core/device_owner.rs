//! 设备所有权：macOS IOKit「matching + IOService 独占」的内核半侧。
//!
//! 分层（对齐 macOS：kext 拥有主机控制器，DriverKit 只拿被授予的设备）：
//!   * **策略**由唯一匹配者写：devmgr 按 `bindclass`/绑定表决定"哪个服务
//!     驱动哪个 BDF"，经 `SYS_UDRV_DEVICE_GRANT` 写入（root）；
//!   * **认领**由驱动进程发起：`SYS_UDRV_DEVICE_CLAIM(bdf)`，内核核对
//!     **进程名**与策略一致才把 `owner_pid` 落账（同一 BDF 只能有一个 owner）；
//!   * **硬件原语**（`DOMAIN_CREATE`/`MMIO_MAP`/`DMA_ALLOC`/`IRQ_SUBSCRIBE`）
//!     一律要求 `owner == current_pid`，没认领就拿不到任何设备资源；
//!   * **撤销**：进程退出时自动清 owner（fail-closed），策略保留给下次 bind。
//!
//! 这不是 Linux 的"root 想干什么就干什么"：root 只能写策略，真正打开设备
//! 必须经过 claim，而且一个 BDF 同时只有一个进程能用。

use crate::sync::SpinLock;

pub const NAME_MAX: usize = 32;
const MAX_GRANTS: usize = 64;

// 能力命名空间与 HID 能力 ID 定义在 `shared/abi`（用户态与内核同源）。
pub use abi::udrv::{is_authority, AUTHORITY_BASE, AUTHORITY_HID};

pub const EPERM: i32 = -1;
pub const ENOMEM: i32 = -12;
pub const EBUSY: i32 = -16;

#[derive(Clone, Copy)]
struct Grant {
    used: bool,
    bdf: u16,
    /// 0 = 未认领。
    owner: u32,
    name_len: u8,
    name: [u8; NAME_MAX],
}

const EMPTY: Grant = Grant {
    used: false,
    bdf: 0,
    owner: 0,
    name_len: 0,
    name: [0; NAME_MAX],
};

static GRANTS: SpinLock<[Grant; MAX_GRANTS]> = SpinLock::new([EMPTY; MAX_GRANTS]);

fn find_bdf(g: &[Grant; MAX_GRANTS], bdf: u16) -> Option<usize> {
    g.iter().position(|x| x.used && x.bdf == bdf)
}

/// devmgr 写策略：BDF 只能由 `driver` 这个名字的进程认领。
/// 策略变更会清掉现有 owner（旧驱动必须重新 claim），这是 bind/unbind 的语义。
pub fn set_policy(bdf: u16, driver: &[u8]) -> Result<(), i32> {
    if driver.is_empty() || driver.len() > NAME_MAX {
        return Err(EPERM);
    }
    let mut name = [0u8; NAME_MAX];
    name[..driver.len()].copy_from_slice(driver);
    let mut g = GRANTS.lock();
    let idx = match find_bdf(&g, bdf) {
        Some(i) => i,
        None => match g.iter().position(|x| !x.used) {
            Some(i) => i,
            None => return Err(ENOMEM),
        },
    };
    g[idx] = Grant {
        used: true,
        bdf,
        owner: 0,
        name_len: driver.len() as u8,
        name,
    };
    Ok(())
}

/// devmgr 撤销策略（unbind）。若设备仍被占用，先清 owner 再删条目。
pub fn clear_policy(bdf: u16) -> bool {
    let mut g = GRANTS.lock();
    if let Some(i) = find_bdf(&g, bdf) {
        g[i] = EMPTY;
        true
    } else {
        false
    }
}

/// 驱动认领设备：名字必须与策略一致；同一 BDF 只能有一个 owner。
pub fn claim(bdf: u16, pid: u32, proc_name: &[u8]) -> Result<(), i32> {
    if pid == 0 {
        return Err(EPERM);
    }
    let mut g = GRANTS.lock();
    let Some(i) = find_bdf(&g, bdf) else {
        return Err(EPERM); // 没有策略 = 没有授权
    };
    if &g[i].name[..g[i].name_len as usize] != proc_name {
        return Err(EPERM);
    }
    match g[i].owner {
        0 => {
            g[i].owner = pid;
            Ok(())
        }
        p if p == pid => Ok(()),
        _ => Err(EBUSY),
    }
}

/// 硬件原语的前置检查：只有 owner 能操作该 BDF。
pub fn check(bdf: u16, pid: u32) -> Result<(), i32> {
    if pid == 0 {
        return Err(EPERM);
    }
    let g = GRANTS.lock();
    match find_bdf(&g, bdf) {
        Some(i) if g[i].owner == pid => Ok(()),
        _ => Err(EPERM),
    }
}

/// 主动释放（驱动正常退出/热拔）：owner 或匹配者（devmgr，root）可调用。
/// 保留策略，方便下次重新 claim。
pub fn release(bdf: u16, pid: u32) -> bool {
    let mut g = GRANTS.lock();
    match find_bdf(&g, bdf) {
        Some(i) if g[i].owner == pid => {
            g[i].owner = 0;
            true
        }
        _ => false,
    }
}

/// 该名字是否已被 devmgr 写策略（设备或类能力）——认领前的服务身份判定。
pub fn granted_to(name: &[u8]) -> bool {
    if name.is_empty() {
        return false;
    }
    let g = GRANTS.lock();
    g.iter()
        .any(|x| x.used && &x.name[..x.name_len as usize] == name)
}

/// 该进程是否是某个已授权服务本体（进程名 + exe basename 都等于策略名）。
/// 用于驱动登记/调试打印这类"认领前"的身份判定。
pub fn identity_granted(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let mut name = [0u8; NAME_MAX];
    match crate::process::with_process(pid, |p| {
        let n = (p.name_len as usize).min(name.len());
        name[..n].copy_from_slice(&p.name[..n]);
        let base = p.exe.rsplit('/').next().unwrap_or("");
        (n, base.as_bytes() == &name[..n])
    }) {
        Some((n, true)) => granted_to(&name[..n]),
        _ => false,
    }
}

/// 是否有任何已认领的设备/类能力（调试打印等管理面的最小门槛）。
pub fn any_claim(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let g = GRANTS.lock();
    g.iter().any(|x| x.used && x.owner == pid)
}

/// 该进程已认领的 BDF 列表（只返回真实设备，能力命名空间 `0xFE00..`
/// 由 `is_authority` 区分）。用于按设备类做能力判定（例如网络 demux）。
pub fn claimed_bdfs(pid: u32, out: &mut [u16]) -> usize {
    if pid == 0 {
        return 0;
    }
    let g = GRANTS.lock();
    let mut n = 0;
    for x in g.iter() {
        if n == out.len() {
            break;
        }
        if x.used && x.owner == pid && !is_authority(x.bdf) {
            out[n] = x.bdf;
            n += 1;
        }
    }
    n
}

/// 进程退出：撤销它名下所有设备（fail-closed）。
pub fn revoke_process(pid: u32) {
    if pid == 0 {
        return;
    }
    let mut g = GRANTS.lock();
    for x in g.iter_mut() {
        if x.used && x.owner == pid {
            x.owner = 0;
        }
    }
}

/// 查询（devmgr 展示/诊断）：(owner, driver_name)。
pub fn info(bdf: u16) -> Option<(u32, [u8; NAME_MAX], u8)> {
    let g = GRANTS.lock();
    find_bdf(&g, bdf).map(|i| (g[i].owner, g[i].name, g[i].name_len))
}

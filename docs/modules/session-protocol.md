# `svc:session` 协议规格（S0 契约）

> 版本：2026-12-02（v1，2026-12-03 随 `gui-design.md v4.2` 校正引用）。`gui-design.md v4.2` §6.2 的实施契约。
> 适用：`sessiond`（唯一写入者）↔ `compd`（执行者）↔ 内核锁位（唯一真相）。
> 本文只定义**控制面**；画面走 `wire`（`wlbridge` 自 2026-12-06 搁置，见 `gui-design.md` §17，
> 搁置期只有原生 `wire` 客户端），认证走认证服务，均不在本文范围。

---

## 0. 三条铁律（先读这个）

1. **唯一真相是内核锁位**（`SYS_SESSION_LOCK`，763）。`svc:session` 只是通知，
   不是状态存储。任何时刻两者冲突，以内核为准。
2. **先改内核，再发消息**。`LOCK` 必须先写内核锁位、再通知 compd；
   `UNLOCK` 必须先清内核锁位、再通知 compd。顺序反了就有可利用窗口。
3. **compd 不信消息，只信回读**。收到 `LOCK`/`UNLOCK` 后必须回读内核确认，
   确认失败则上报 `STATE` 并保持 fail-safe（锁屏不放）。

---

## 1. 传输

| 项 | 定义 |
|---|---|
| 端口名 | `svc:session`（Forma port，768 段，具体号由 SSM 服务表分配） |
| 方向 | 单连接、双向；sessiond 是唯一 client，compd 是 server |
| 语义 | 消息式记录（不做请求/响应配对，靠 `seq` + `ACK` 关联） |
| 字节序 | 小端，与 Forma ABI 一致 |
| 阻塞 | 非阻塞发送 + 有界队列（深度 8）；满则丢最旧并置 `OVERFLOW` 标志 |
| 大载荷 | 本协议**不允许**大载荷；>64 字节一律走独立共享页（首版不需要） |

```rust
#[repr(C)]
struct SessionMsg {
    op: u16,        // SESSION_OP_*
    flags: u16,     // ACK_REQ | URGENT | OVERFLOW
    seq: u64,       // 单调递增，发送方维护
    len: u32,       // payload 字节数，<= 64
    payload: [u8; 64],
}
```

`seq` 规则：每个方向独立计数，从 1 开始；接收方记录 `last_seq`，
收到 `seq <= last_seq` 视为重放，回 `E_STALE_SEQ` 并丢弃。

---

## 2. 操作集

| op | 名称 | 方向 | payload | 说明 |
|---|---|---|---|---|
| 0x01 | `LOCK` | sessiond → compd | `reason:u8` | 请求进入锁屏。sessiond 已先写内核锁位 |
| 0x02 | `UNLOCK` | sessiond → compd | `session_id:u32` | 请求撤锁屏。sessiond 已先清内核锁位 |
| 0x03 | `SWITCH` | sessiond → compd | `target:u32` | **首版返回 `E_NOTSUP`**，只占号 |
| 0x04 | `LOGOUT` | sessiond → compd | 无 | 销毁当前会话 surface，回登录界面 |
| 0x05 | `STATE` | compd → sessiond | `state:u8 + detail:u8` | 异步上报合成状态，不作权威 |
| 0x06 | `ACK` | 双向 | `acked_seq:u64 + code:u16` | 应答；`code=0` 成功 |
| 0x07 | `ERROR` | 双向 | `code:u16 + ref_seq:u64` | 拒绝或失败 |

`reason` 取值：`0=USER`（用户主动）、`1=IDLE`（超时）、`2=SWITCH`、`3=POLICY`。
首版只实现 `0/1`。

`state` 取值：`0=BOOTING`、`1=LOGIN`、`2=DESKTOP`、`3=LOCKSCREEN`、
`4=RECONNECTING`。

---

## 3. 权限矩阵

连接前由 port 层校验服务身份，不靠消息自报。

| 操作 | sessiond | compd | SSM(init) | 其他进程 | 校验点 |
|---|---|---|---|---|---|
| 连接 `svc:session` | ✅ 唯一 | ✅（server 侧） | ❌ | ❌ `EACCES` | port lookup + `CAP_SESSION_CTL` |
| `LOCK` | ✅ | ❌ `E_PERM` | ❌ | ❌ | compd 校验对端 = sessiond |
| `UNLOCK` | ✅ | ❌ `E_PERM` | ❌ | ❌ | 同上 + token 校验 |
| `SWITCH` | ✅（首版 `E_NOTSUP`） | ❌ | ❌ | ❌ | 同上 |
| `LOGOUT` | ✅ | ❌ | ❌ | ❌ | 同上 |
| `STATE` | 接收 | 发送 | ❌ | ❌ | 只允许 compd 发 |
| `SYS_SESSION_LOCK set` | ✅ | 只读 | ❌ | ❌ | 内核校验 cred（root 或 `CAP_SESSION_CTL`） |

`CAP_SESSION_CTL` 只授予 `sessiond` 的服务身份（SSM 服务表声明），
不授予交互式应用。root 例外：root 可写锁位，这是本地管理的既有能力，
不在本协议的防护范围内（防的是**非 root 的提权**）。

---

## 4. 认证令牌（首版形态）

`UNLOCK` 需携带 `session_id`，compd 校验它与内核锁位的 `owner_session` 一致。

- `session_id` 由 sessiond 在认证成功后生成：`(boot_nonce 低 16 位) | (uid 低 8 位) | 序号 8 位`。
- `boot_nonce`：compd 与 sessiond 启动时从内核读同一个随机数（开机生成），
  不落盘、不进环境变量。
- 有效期：会话存活期内；`LOGOUT` 即失效。
- **诚实标注**：这不是密码学令牌，只防「消息伪造/重放/误用」，
  不防能读内核内存的对手。真正的强度靠内核锁位 + 权限校验。
  需要更强时，S2 再引入 HMAC（届时才有密钥管理）。

---

## 5. 状态机

### 5.1 内核锁位

```
UNLOCKED ──LOCK(set)──► LOCKED ──UNLOCK(set)──► UNLOCKED
    ▲                                              │
    └────────────── LOGOUT(清 owner) ◄─────────────┘
```

### 5.2 compd 合成态

```
BOOTING ──读锁位=LOCKED──► LOCKSCREEN
   │                          ▲
   └──读锁位=UNLOCKED──► LOGIN ┘（认证中）
                            │
                        UNLOCK 消息 + 回读确认
                            ▼
                         DESKTOP ──LOCK──► LOCKSCREEN
                            │
                        compd 崩溃重启 ──► RECONNECTING ──► 读锁位
```

### 5.3 正常时序（带顺序要求）

```
用户锁屏：
  sessiond: SYS_SESSION_LOCK(set=1)   ← ① 先内核
  sessiond: LOCK(reason=USER)         ← ② 后消息
  compd:    回读锁位 == LOCKED ?
              否 → ERROR(E_INCONSISTENT)，保持当前态
              是 → 切 LOCKSCREEN，ACK

用户解锁：
  sessiond: 认证通过 → 生成 session_id
  sessiond: SYS_SESSION_LOCK(set=0)   ← ① 先内核
  sessiond: UNLOCK(session_id)        ← ② 后消息
  compd:    校验 token → 回读锁位 == UNLOCKED ?
              否 → ERROR(E_INCONSISTENT)，保持 LOCKSCREEN（fail-safe）
              是 → 撤锁屏，ACK
```

---

## 6. 兜底：compd 的锁位轮询

消息可能丢（队列溢出、sessiond 崩在两步之间），所以 compd 不能只靠消息：

- compd 在合成循环里每 **100ms** 回读一次内核锁位（一次 syscall，成本可忽略）。
- 读到 `LOCKED` 而当前是 `DESKTOP` → 立即切 `LOCKSCREEN`（不等人通知）。
- 读到 `UNLOCKED` 而当前是 `LOCKSCREEN` → **不自动撤**。
  理由：解锁必须有人认证，消息丢了就等于没人认证；保持锁屏是 fail-safe，
  等 sessiond 重连后重新发 `UNLOCK`。这会造成「极少数情况下用户要多解锁一次」，
  可接受；反过来（自动撤）就是安全漏洞。

---

## 7. 崩溃与异常矩阵

| 场景 | 内核锁位 | compd | 结果与处置 |
|---|---|---|---|
| sessiond 在 ① 后、② 前崩 | LOCKED | DESKTOP | 100ms 内轮询切 LOCKSCREEN；SSM 重启 sessiond 后补发 LOCK |
| sessiond 在 ① 后（UNLOCK 路径）、② 前崩 | UNLOCKED | LOCKSCREEN | 保持锁屏（fail-safe），sessiond 重启后重新走解锁 |
| compd 崩 | 不变 | —— | 重启后读锁位：LOCKED → 首帧锁屏；UNLOCKED → 登录界面（**仍要求一次登录**） |
| 消息队列溢出 | 不变 | 可能滞后 | 置 `OVERFLOW`，compd 依赖轮询纠正 |
| seq 重放 | 不变 | —— | `E_STALE_SEQ`，丢弃 |
| 非授权进程连接 | 不变 | —— | port 层 `EACCES`，记审计日志 |
| 锁位与 compd 态不一致 | 内核为准 | 纠正 | `E_INCONSISTENT` + 上报 `STATE` |

**注意最后一行的语义**：即使 compd 重启时锁位是 `UNLOCKED`，也**不直接进桌面**，
而是进登录界面。锁位只回答「是否锁屏」，不回答「谁登录过」——
会话身份丢了就必须重新认证。这条防止「重启即免登录」。

---

## 8. 错误码

| code | 名称 | 含义 |
|---|---|---|
| 0 | `OK` | |
| 1 | `E_PERM` | 发送方无权限 |
| 2 | `E_STATE` | 当前状态不允许该操作（如 LOGIN 态收到 LOCK） |
| 3 | `E_STALE_SEQ` | 重放/乱序 |
| 4 | `E_NOAUTH` | token 缺失或不匹配 |
| 5 | `E_NOTSUP` | 操作未实现（`SWITCH` 首版） |
| 6 | `E_INCONSISTENT` | 回读与消息冲突 |
| 7 | `E_OVERFLOW` | 队列溢出，消息可能丢 |

---

## 9. S0 验收清单

| 编号 | 用例 | 通过标准 |
|---|---|---|
| S0-1 | 正常 LOCK | 桌面 → 锁屏，≤1 帧（16.7ms）无中间态泄露 |
| S0-2 | 正常 UNLOCK | 锁屏 → 桌面，token 校验通过 |
| S0-3 | 错误 token | `E_NOAUTH`，保持锁屏 |
| S0-4 | kill sessiond（LOCK 后） | 锁屏不被绕过；100ms 内 compd 态与内核一致 |
| S0-5 | kill compd（锁定态） | 重启后首帧为锁屏，无桌面闪现 |
| S0-6 | kill compd（解锁态） | 重启后进**登录界面**，不直接进桌面 |
| S0-7 | 非授权进程 connect | `EACCES`，审计日志有记录 |
| S0-8 | seq 重放 | `E_STALE_SEQ`，状态不变 |
| S0-9 | 队列灌满 | `OVERFLOW`，轮询纠正，无死锁 |
| S0-10 | 连跑 1000 次 LOCK/UNLOCK | 无泄漏、无状态漂移、seq 不回绕 |

S0 全过 = `svc:session` 可冻结；此后只允许加 op，不改现有语义。

---

## 10. 未定（明确留给后续）

1. **`SWITCH` 的多会话语义**：多会话并存时 target 如何寻址、旧会话是否挂起。
2. **令牌强度**：是否引入 HMAC/密钥管理（依赖系统密钥服务）。
3. **审计日志格式**：与系统审计服务对接，本协议只要求「拒绝必留痕」。
4. **空闲锁定策略**：`IDLE` 的计时归属（sessiond 计时还是内核计时），
   建议内核计时（防用户态被冻结绕过）。

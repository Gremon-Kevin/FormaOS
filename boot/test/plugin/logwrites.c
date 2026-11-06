// logwrites.c — 记录"落在指定地址区间里的写"，用来指名内存破坏的写入者。
//
// 为什么要自己写插件：内核侧的探针只能在"已经坏了"之后报告；gdbstub 的
// 硬件观察点只有 4 个且需要事先知道受害者地址。TCG 插件能在**每一条写**
// 上回调，拿到 {写入指令 PC, 目标虚拟地址, 写入的值} —— 这是唯一能直接
// 指名写入者的手段。
//
// 刻意不依赖 glib：只用插件 API 里那些纯 C 类型的函数，头文件在下面自己
// 声明（与 qemu-plugin.h 的 ABI 一致）。这样在只有 gcc、没有 glib 开发包的
// 机器上也能编译。
//
// 用法：
//   -plugin logwrites.dll,lo=0xffff800000200000,hi=0xffff800000600000,kptr=1
//    lo/hi  监听的虚拟地址区间（半开）
//    kptr   1=只记录"写入值看起来像内核指针"的写（默认 0）
//    max    保留最后多少条（默认 4096）
//
// 退出时把环形缓冲按时间顺序打印到 stderr。

#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define EXPORT __declspec(dllexport)
#else
#define EXPORT __attribute__((visibility("default")))
#endif

typedef uint64_t qemu_plugin_id_t;
struct qemu_plugin_tb;
struct qemu_plugin_insn;

typedef void (*qemu_plugin_vcpu_tb_trans_cb_t)(qemu_plugin_id_t, struct qemu_plugin_tb *);
typedef void (*qemu_plugin_vcpu_mem_cb_t)(unsigned int, uint32_t, uint64_t, void *);
typedef void (*qemu_plugin_udata_cb_t)(qemu_plugin_id_t, void *);

enum { QEMU_PLUGIN_CB_NO_REGS = 0, QEMU_PLUGIN_CB_R_REGS = 1 };
enum { QEMU_PLUGIN_MEM_R = 1, QEMU_PLUGIN_MEM_W = 2, QEMU_PLUGIN_MEM_RW = 3 };

typedef struct {
    int type;
    union {
        uint8_t u8;
        uint16_t u16;
        uint32_t u32;
        uint64_t u64;
        struct { uint64_t low, high; } u128;
    } data;
} qemu_plugin_mem_value;

/* 用到的 API（与 qemu-plugin.h 同 ABI） */
extern void qemu_plugin_register_vcpu_tb_trans_cb(qemu_plugin_id_t, qemu_plugin_vcpu_tb_trans_cb_t);
extern size_t qemu_plugin_tb_n_insns(const struct qemu_plugin_tb *);
extern struct qemu_plugin_insn *qemu_plugin_tb_get_insn(const struct qemu_plugin_tb *, size_t);
extern uint64_t qemu_plugin_insn_vaddr(const struct qemu_plugin_insn *);
extern void qemu_plugin_register_vcpu_mem_cb(struct qemu_plugin_insn *, qemu_plugin_vcpu_mem_cb_t,
                                             int flags, int rw, void *userdata);
extern unsigned int qemu_plugin_mem_size_shift(uint32_t);
extern qemu_plugin_mem_value qemu_plugin_mem_get_value(uint32_t);
extern void qemu_plugin_register_atexit_cb(qemu_plugin_id_t, qemu_plugin_udata_cb_t, void *);

EXPORT int qemu_plugin_version = 4;

typedef struct {
    uint64_t pc;
    uint64_t va;
    uint64_t val;
    uint32_t vcpu;
    uint32_t size;
} Rec;

static uint64_t g_lo = 0xffff800000200000ull;
static uint64_t g_hi = 0xffff800000600000ull;
static int g_kptr = 0;
static uint64_t g_val = 0; /* 非 0 时只记录"值恰好等于它"的访问（见 g_rw） */
static uint64_t g_vmax = 0; /* 非 0 时只记录 val < g_vmax（抓"小整数写进栈"） */
static int g_rw = 2;       /* 2=只写(默认) 1=只读 3=读写；读时 val 是装进寄存器的值 */
static Rec *g_ring;
static size_t g_cap = 2048;
static size_t g_n;      /* 已写入条数（含覆盖） */
static size_t g_flush = 20000; /* 每这么多条把环形缓冲整体刷一次文件 */
static int g_dumped;
static FILE *g_out;

/* 把环形缓冲按时间顺序整体写进文件（覆盖写，只保留最近 g_cap 条）。 */
static void dump_ring(void) {
    if (!g_out) return;
    size_t total = g_n < g_cap ? g_n : g_cap;
    fseek(g_out, 0, SEEK_SET);
    fprintf(g_out, "[LOGGER] writes=%zu kept=%zu range=%llx..%llx kptr=%d\n",
            g_n, total, (unsigned long long)g_lo, (unsigned long long)g_hi, g_kptr);
    size_t start = g_n > g_cap ? g_n % g_cap : 0;
    for (size_t k = 0; k < total; k++) {
        Rec *r = &g_ring[(start + k) % g_cap];
        fprintf(g_out, "[LOGGER] vcpu=%u pc=%llx va=%llx val=%llx sz=%u\n",
                r->vcpu, (unsigned long long)r->pc, (unsigned long long)r->va,
                (unsigned long long)r->val, r->size);
    }
    fflush(g_out);
}

static void record(unsigned vcpu, uint64_t pc, uint64_t va, uint64_t val, unsigned size) {
    if (g_kptr && !(val >= 0xffff800000000000ull)) return;
    if (g_val != 0 && val != g_val) return;
    // vmax：只留"非零的小值"（0x93/0x97/0x800a 这类被当成返回地址的整数）。
    // 必须排除 0——否则栈上清零的 store 会把环冲爆。
    if (g_vmax && (val == 0 || val >= g_vmax)) return;
    if (!g_ring) return;
    size_t idx = g_n % g_cap;
    g_ring[idx].pc = pc;
    g_ring[idx].va = va;
    g_ring[idx].val = val;
    g_ring[idx].vcpu = vcpu;
    g_ring[idx].size = size;
    g_n++;
    // 周期性把环形缓冲整体刷到文件：崩溃时文件里总是"最近的 g_cap 条"，
    // 而不是最早的 6 万条。开销约 g_cap/g_flush（默认 ~10%）。
    if (g_out && (g_n % g_flush) == 0) {
        dump_ring();
    }
}

static void mem_cb(unsigned vcpu, uint32_t info, uint64_t vaddr, void *ud) {
    uint64_t pc = (uint64_t)(uintptr_t)ud;
    if (vaddr < g_lo || vaddr >= g_hi) return;
    qemu_plugin_mem_value v = qemu_plugin_mem_get_value(info);
    unsigned sh = qemu_plugin_mem_size_shift(info);
    uint64_t val = 0;
    switch (v.type) {
    case 0: val = v.data.u8; break;
    case 1: val = v.data.u16; break;
    case 2: val = v.data.u32; break;
    default: val = v.data.u64; break;
    }
    record(vcpu, pc, vaddr, val, 1u << sh);
}

static void tb_trans(qemu_plugin_id_t id, struct qemu_plugin_tb *tb) {
    (void)id;
    static int once;
    size_t n = qemu_plugin_tb_n_insns(tb);
    if (!once) {
        once = 1;
        FILE *f = g_out ? g_out : stderr;
        fprintf(f, "[LOGGER] first tb: insns=%zu\n", n);
        fflush(f);
    }
    for (size_t i = 0; i < n; i++) {
        struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
        uint64_t va = qemu_plugin_insn_vaddr(insn);
        qemu_plugin_register_vcpu_mem_cb(insn, mem_cb, QEMU_PLUGIN_CB_NO_REGS,
                                         g_rw, (void *)(uintptr_t)va);
    }
}

static void at_exit(qemu_plugin_id_t id, void *ud) {
    (void)id; (void)ud;
    if (g_dumped) return;
    g_dumped = 1;
    size_t total = g_n < g_cap ? g_n : g_cap;
    FILE *f = g_out ? g_out : stderr;
    fprintf(f, "[LOGGER] writes=%zu (kept last %zu) range=%llx..%llx kptr=%d\n",
            g_n, total, (unsigned long long)g_lo, (unsigned long long)g_hi, g_kptr);
    size_t start = g_n > g_cap ? g_n % g_cap : 0;
    for (size_t k = 0; k < total; k++) {
        Rec *r = &g_ring[(start + k) % g_cap];
        fprintf(f, "[LOGGER] vcpu=%u pc=%llx va=%llx val=%llx sz=%u\n",
                r->vcpu, (unsigned long long)r->pc, (unsigned long long)r->va,
                (unsigned long long)r->val, r->size);
    }
    fflush(f);
    if (g_out) fclose(g_out);
}
EXPORT int qemu_plugin_install(qemu_plugin_id_t id, const void *info, int argc, char **argv) {
    (void)info;
    for (int i = 0; i < argc; i++) {
        const char *a = argv[i];
        if (!strncmp(a, "lo=", 3)) g_lo = strtoull(a + 3, NULL, 0);
        else if (!strncmp(a, "hi=", 3)) g_hi = strtoull(a + 3, NULL, 0);
        else if (!strncmp(a, "kptr=", 5)) g_kptr = atoi(a + 5);
        else if (!strncmp(a, "max=", 4)) { size_t m = (size_t)atoi(a + 4); if (m > 16) g_cap = m; }
        else if (!strncmp(a, "out=", 4)) g_out = fopen(a + 4, "w");
        else if (!strncmp(a, "val=", 4)) g_val = strtoull(a + 4, NULL, 0);
        else if (!strncmp(a, "vmax=", 5)) g_vmax = strtoull(a + 5, NULL, 0);
        else if (!strncmp(a, "rw=", 3))
            g_rw = (!strncmp(a + 3, "R", 1) && a[4] == 'W') ? 3
                 : (!strncmp(a + 3, "R", 1)) ? 1 : 2;
        else if (!strncmp(a, "flush=", 6)) { size_t m = (size_t)atoi(a + 6); if (m > 1024) g_flush = m; }
    }
    g_ring = calloc(g_cap, sizeof(Rec));
    qemu_plugin_register_vcpu_tb_trans_cb(id, tb_trans);
    qemu_plugin_register_atexit_cb(id, at_exit, NULL);
    fprintf(stderr, "[LOGGER] installed lo=%llx hi=%llx kptr=%d cap=%zu\n",
            (unsigned long long)g_lo, (unsigned long long)g_hi, g_kptr, g_cap);
    fflush(stderr);
    return 0;
}

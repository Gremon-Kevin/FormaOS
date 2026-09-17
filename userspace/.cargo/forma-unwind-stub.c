/*
 * FormaOS libunwind stub.
 *
 * Forma is a freestanding kernel with panic=abort: there is no system
 * libunwind and std's backtrace symbolization is a no-op here.  rust-src's
 * `unwind` crate only emits `#[link(name = "unwind")]` for unix-family
 * targets, so we provide a tiny static libunwind.a whose _Unwind_* entry
 * points make std link cleanly.  _Unwind_Backtrace reports end-of-stack
 * immediately; the rest return neutral values.
 *
 * This is project build tooling, not a third-party dependency.
 */
#include <stdint.h>

typedef enum {
    _URC_NO_REASON = 0,
    _URC_FOREIGN_EXCEPTION_CAUGHT = 1,
    _URC_FATAL_PHASE2_ERROR = 2,
    _URC_FATAL_PHASE1_ERROR = 3,
    _URC_NORMAL_STOP = 4,
    _URC_END_OF_STACK = 5,
    _URC_HANDLER_FOUND = 6,
    _URC_INSTALL_CONTEXT = 7,
    _URC_CONTINUE_UNWIND = 8,
    _URC_FAILURE = 9,
} _Unwind_Reason_Code;

typedef void *_Unwind_Context;
typedef uint64_t _Unwind_Word;
typedef uint64_t _Unwind_Ptr;

typedef _Unwind_Reason_Code (*_Unwind_Trace_Fn)(_Unwind_Context *, void *);
typedef _Unwind_Reason_Code (*_Unwind_Stop_Fn)(int, int, unsigned long long, void *, _Unwind_Context *, void *);

_Unwind_Reason_Code _Unwind_Backtrace(_Unwind_Trace_Fn trace, void *arg) {
    (void)trace;
    (void)arg;
    return _URC_END_OF_STACK;
}

uintptr_t _Unwind_GetIP(_Unwind_Context *ctx) { (void)ctx; return 0; }
uintptr_t _Unwind_GetIPInfo(_Unwind_Context *ctx, int *ip_before_insn) {
    (void)ctx;
    if (ip_before_insn) *ip_before_insn = 0;
    return 0;
}
uintptr_t _Unwind_GetCFA(_Unwind_Context *ctx) { (void)ctx; return 0; }
uintptr_t _Unwind_GetGR(_Unwind_Context *ctx, int index) { (void)ctx; (void)index; return 0; }
void _Unwind_SetGR(_Unwind_Context *ctx, int index, uintptr_t val) {
    (void)ctx; (void)index; (void)val;
}
void _Unwind_SetIP(_Unwind_Context *ctx, uintptr_t val) { (void)ctx; (void)val; }
uintptr_t _Unwind_GetRegionStart(_Unwind_Context *ctx) { (void)ctx; return 0; }
uintptr_t _Unwind_GetLanguageSpecificData(_Unwind_Context *ctx) { (void)ctx; return 0; }
uintptr_t _Unwind_GetDataRelBase(_Unwind_Context *ctx) { (void)ctx; return 0; }
uintptr_t _Unwind_GetTextRelBase(_Unwind_Context *ctx) { (void)ctx; return 0; }
void *_Unwind_FindEnclosingFunction(void *pc) { (void)pc; return 0; }

/* 兼容 _Unwind 家族其它常见入口，避免后续链接再缺符号 */
_Unwind_Reason_Code _Unwind_RaiseException(void *e) { (void)e; return _URC_FATAL_PHASE1_ERROR; }
_Unwind_Reason_Code _Unwind_Resume(void *e) { (void)e; return _URC_FATAL_PHASE1_ERROR; }
void _Unwind_DeleteException(void *e) { (void)e; }
_Unwind_Reason_Code _Unwind_ForcedUnwind(void *e, _Unwind_Stop_Fn stop, void *stop_arg) {
    (void)e; (void)stop; (void)stop_arg; return _URC_FATAL_PHASE1_ERROR;
}
_Unwind_Ptr _Unwind_GetBSP(_Unwind_Context *ctx) { (void)ctx; return 0; }
void _Unwind_SetSignalFrame(_Unwind_Context *ctx, int flag) { (void)ctx; (void)flag; }

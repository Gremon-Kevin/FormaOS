//! Architecture-specific PLT entry glue.
//!
//! The resolver state and symbol policy remain in Rust.  Only the ABI glue
//! that must preserve an arbitrary call frame is architecture-specific.

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    r#"
        .att_syntax prefix
        .section .text
        .p2align 4
        .global __forma_x86_64_lazy_plt
        .type __forma_x86_64_lazy_plt,@function
__forma_x86_64_lazy_plt:
        # Preserve the original integer arguments and the variadic AL value.
        pushq %rax
        pushq %rcx
        pushq %rdx
        pushq %rsi
        pushq %rdi
        pushq %r8
        pushq %r9
        subq $256, %rsp
        movdqu %xmm0,   0(%rsp)
        movdqu %xmm1,  16(%rsp)
        movdqu %xmm2,  32(%rsp)
        movdqu %xmm3,  48(%rsp)
        movdqu %xmm4,  64(%rsp)
        movdqu %xmm5,  80(%rsp)
        movdqu %xmm6,  96(%rsp)
        movdqu %xmm7, 112(%rsp)
        movdqu %xmm8, 128(%rsp)
        movdqu %xmm9, 144(%rsp)
        movdqu %xmm10, 160(%rsp)
        movdqu %xmm11, 176(%rsp)
        movdqu %xmm12, 192(%rsp)
        movdqu %xmm13, 208(%rsp)
        movdqu %xmm14, 224(%rsp)
        movdqu %xmm15, 240(%rsp)

        # The SysV PLT enters with [link-map, relocation offset, return
        # address] at the current stack pointer. Seven saved GPRs and the
        # The FormaOS PLT ABI places the link map and DT_JMPREL byte offset
        # at these validated slots for this seven-register save frame.
        movq 312(%rsp), %rdi
        movq 320(%rsp), %rsi
        call __dynlinker_lazy_resolve
        testq %rax, %rax
        je .Lforma_lazy_failure
        movdqu   0(%rsp), %xmm0
        movdqu  16(%rsp), %xmm1
        movdqu  32(%rsp), %xmm2
        movdqu  48(%rsp), %xmm3
        movdqu  64(%rsp), %xmm4
        movdqu  80(%rsp), %xmm5
        movdqu  96(%rsp), %xmm6
        movdqu 112(%rsp), %xmm7
        movdqu 128(%rsp), %xmm8
        movdqu 144(%rsp), %xmm9
        movdqu 160(%rsp), %xmm10
        movdqu 176(%rsp), %xmm11
        movdqu 192(%rsp), %xmm12
        movdqu 208(%rsp), %xmm13
        movdqu 224(%rsp), %xmm14
        movdqu 240(%rsp), %xmm15
        # Keep the resolved target in the temporary frame after xmm15 has
        # been restored; 248(%rsp) is part of the xmm15 spill slot.
        movq %rax, 248(%rsp)
        addq $256, %rsp
        popq %r9
        popq %r8
        popq %rdi
        popq %rsi
        popq %rdx
        popq %rcx
        popq %rax
        # After the seven pops, the temporary frame is 64 bytes below rsp.
        movq -64(%rsp), %r11
        # PLT0 supplied link_map and relocation offset below the real return
        # address.  They belong to the resolver ABI, not to the target call.
        addq $16, %rsp
        jmp *%r11
    .Lforma_lazy_failure:
        call __dynlinker_lazy_failure
        ud2
        .size __forma_x86_64_lazy_plt, .-__forma_x86_64_lazy_plt
        .intel_syntax noprefix
    "#
);

#[cfg(target_arch = "x86_64")]
extern "C" {
    fn __forma_x86_64_lazy_plt();
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn lazy_resolver_address() -> u64 {
    __forma_x86_64_lazy_plt as usize as u64
}

#[cfg(not(target_arch = "x86_64"))]
pub(crate) fn lazy_resolver_address() -> u64 {
    0
}

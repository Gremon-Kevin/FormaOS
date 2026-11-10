/* Position-independent x86_64 kernel linker script. */
ENTRY(_start)

SECTIONS {
    /* ET_DYN addresses are image-relative offsets, never physical addresses. */
    . = 0;

    .text ALIGN(4096) : {
        /* 代码段边界：崩溃回溯只保留落在这里面的 qword，避免把
           .rodata/.data 里的数据指针当成返回地址（诊断用，不改变布局）。 */
        __text_start = .;
        *(.text .text.*)
        __text_end = .;
    }

    .rodata ALIGN(4096) : {
        *(.rodata .rodata.*)
    }

    .data ALIGN(4096) : {
        *(.data .data.*)
    }

    .bss ALIGN(4096) : {
        _bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        _bss_end = .;
    }

    /DISCARD/ : {
        *(.eh_frame)
        *(.note.GNU-stack)
    }
}

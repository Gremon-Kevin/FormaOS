/* kmods/virtio_net — 固定基址链接脚本（slot 4，PML4[300]）。
 * .kmod 契约：ET_EXEC、零重定位、全部段落在 [slot_base, +64MB)。
 * 装载器校验 e_entry 落在槽位区间内。
 */
ENTRY(kmod_main)

SECTIONS
{
    . = 0xFFFF961000000000;

    .text : {
        KEEP(*(.text.kmod_entry))
        *(.text .text.*)
    }

    .rodata : ALIGN(0x1000) {
        *(.rodata .rodata.*)
        *(.srodata .srodata.*)
    }

    .data : ALIGN(0x1000) {
        *(.data .data.*)
        *(.sdata .sdata.*)
    }

    .bss : ALIGN(0x1000) {
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        __bss_end = .;
    }

    /DISCARD/ : {
        *(.eh_frame .eh_frame_hdr)
        *(.comment)
        *(.note .note.*)
    }
}

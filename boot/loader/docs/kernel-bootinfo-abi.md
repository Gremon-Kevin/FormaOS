# Kernel BootInfo ABI

The bootloader calls the kernel entry with a pointer to `BootInfo` in `RDI`
using the SysV x86_64 calling convention after `ExitBootServices`.

The startup mode is carried in `loader_flags` bits 4..5
(`BOOT_TARGET_SHIFT = 4`), **not** in a dedicated `target` field — `BootTarget`
is a loader-private enum and is flattened into `loader_flags` before the
kernel entry.

| Bits 4..5 | Mode | Required kernel action |
| --- | --- | --- |
| `0` | GUI | Hand the framebuffer to the compositor; the text console must not take it over. |
| `1` | TTY | Text console owns the framebuffer; the compositor refuses `COMMIT`. |
| `2` | VGA | Kernel console owns the framebuffer. |

The framebuffer is BGRA8888. The kernel must address pixel `(x, y)` at:

```text
fb_base + ((y * fb_stride) + x) * 4
```

`fb_stride` is pixels per scanline and can be larger than `fb_width`. The
kernel must not assume contiguous `fb_width * 4` rows. `fb_size` is the total
byte size of the framebuffer mapping. Memory-map entries are serialized at
`mem_map_base` using `mem_map_entry_size` bytes per entry.

`cmdline_base` and `cmdline_len` identify the UTF-8 command line selected from
`[boot].cmdline`. A zero length means no arguments. The kernel should copy the
bytes before reclaiming loader memory and use them for mode-specific startup
options.

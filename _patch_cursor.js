const fs = require('fs');
const f = 'D:/formasrc/src/modules/driver/virtio_gpu.rs';
let c = fs.readFileSync(f, 'utf8');
const old = "ctrl.cursor_hw_ok = true;\n    ctrl.cursor_software = false;\n    crate::idt::serial_line(\"[virtio-gpu] cursor hw OK\");";
const neu = `// Transfer cursor pixels from guest backing to host pixman image.
    clear_cmd_resp(ctrl);
    unsafe {
        let cmd = &mut *(ctrl.cmd_va as *mut TransferToHost2D);
        cmd.hdr = hdr(CMD_TRANSFER_TO_HOST_2D, 0);
        cmd.r = Rect { x: 0, y: 0, width: CURSOR_MAX as u32, height: CURSOR_MAX as u32 };
        cmd.offset = 0;
        cmd.resource_id = ctrl.cursor_rid;
        cmd.padding = 0;
    }
    let _ = submit_and_wait(ctrl, core::mem::size_of::<TransferToHost2D>(), core::mem::size_of::<CtrlHdr>());
    ctrl.cursor_hw_ok = true;
    ctrl.cursor_software = false;
    crate::idt::serial_line("[virtio-gpu] cursor hw OK");`;
if (!c.includes(old)) { console.error('NOT FOUND'); process.exit(1); }
c = c.replace(old, neu);
fs.writeFileSync(f, c, 'utf8');
console.log('OK');

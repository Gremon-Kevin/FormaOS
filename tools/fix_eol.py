import io

for p in ['boot/_fbdump.js', 'boot/_serial_run.js', 'src/core/klog.rs', 'src/core/arch/ioapic.rs']:
    data = open(p, 'rb').read()
    data = data.replace(b'\r\n', b'\n')
    open(p, 'wb').write(data)
    print('LF:', p)

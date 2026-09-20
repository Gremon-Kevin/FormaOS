const fs = require('fs');

// 1. libtty.rs: add RawByte variant + raw mode delivery
let p = 'D:/formasrc/userspace/tty/src/libtty.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';

// Add RawByte variant after Ignore
s = s.replace(
    '    /// 吞掉（控制字符 / ECHO 关闭时的回显抑制）' + NL + '    Ignore,',
    '    /// 吞掉（控制字符 / ECHO 关闭时的回显抑制）' + NL + '    Ignore,' + NL + '    /// raw 模式：逐字符交付给 master' + NL + '    RawByte(u8),'
);

// Fix raw mode branch: deliver byte to master
s = s.replace(
    '    if !st.icanon {' + NL +
    '        // raw 模式：原样交付，不回显编辑' + NL +
    '        return if st.echo {' + NL +
    '            LineEvent::Echo(EchoOp::Char(ch))' + NL +
    '        } else {' + NL +
    '            LineEvent::Ignore' + NL +
    '        };' + NL +
    '    }',
    '    if !st.icanon {' + NL +
    '        // raw 模式：逐字符交付给 master，回显由应用自己做' + NL +
    '        return LineEvent::RawByte(ch);' + NL +
    '    }'
);

fs.writeFileSync(p, s, 'utf8');
console.log('libtty.rs: RawByte added');

// 2. tty main.rs: handle RawByte
p = 'D:/formasrc/userspace/tty/src/main.rs';
s = fs.readFileSync(p, 'utf8');

// Add RawByte handler after Ignore match
s = s.replace(
    '                        libtty::LineEvent::Ignore => {}',
    '                        libtty::LineEvent::RawByte(b) => {' + NL +
    '                            let bb = [b];' + NL +
    '                            let _ = unsafe { libc::write(mfd as i32, bb.as_ptr() as *const libc::c_void, 1) };' + NL +
    '                        }' + NL +
    '                        libtty::LineEvent::Ignore => {}'
);

fs.writeFileSync(p, s, 'utf8');
console.log('tty main.rs: RawByte handler added');

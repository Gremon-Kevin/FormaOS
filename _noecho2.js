const fs = require('fs');
const p = 'D:/formasrc/userspace/tty/src/libtty.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';
// 彻底关 echo：canonical 普通字符分支
const old = '            if st.echo {' + NL +
'                LineEvent::Echo(EchoOp::Char(c))' + NL +
'            } else {' + NL +
'                LineEvent::Ignore' + NL +
'            }';
const nw = '            if false {' + NL +
'                LineEvent::Echo(EchoOp::Char(c))' + NL +
'            } else {' + NL +
'                LineEvent::Ignore' + NL +
'            }';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('echo fully disabled');
} else {
    console.log('NOT FOUND');
}

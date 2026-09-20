const fs = require('fs');
const p = 'D:/formasrc/userspace/tty/src/libtty.rs';
let s = fs.readFileSync(p, 'utf8');
const NL = s.includes('\r\n') ? '\r\n' : '\n';
const old = '            if false { // TEMP: force no echo' + NL +
'                LineEvent::Echo(EchoOp::Char(c))' + NL +
'            } else {' + NL +
'                LineEvent::Ignore' + NL +
'            }';
const nw = '            if st.echo {' + NL +
'                LineEvent::Echo(EchoOp::Char(c))' + NL +
'            } else {' + NL +
'                LineEvent::Ignore' + NL +
'            }';
if (s.includes(old)) {
    s = s.replace(old, nw);
    fs.writeFileSync(p, s, 'utf8');
    console.log('echo restored');
} else {
    console.log('NOT FOUND');
}

const fs = require('fs');
const p = 'D:/formasrc/userspace/libc/src/forma/mod.rs';
let t = fs.readFileSync(p, 'utf8');
const CRLF = '\r\n';
const anchor = '    pub unsafe fn si_pid(&self) -> c_int {' + CRLF + '        self._pad' + CRLF + '    }' + CRLF + '}';
const add = '    pub unsafe fn si_pid(&self) -> c_int {' + CRLF +
  '        self._pad' + CRLF +
  '    }' + CRLF +
  '    pub unsafe fn si_addr(&self) -> *mut c_void {' + CRLF +
  '        #[repr(C)]' + CRLF +
  '        struct siginfo_sigfault {' + CRLF +
  '            _si_signo: c_int,' + CRLF +
  '            _si_errno: c_int,' + CRLF +
  '            _si_code: c_int,' + CRLF +
  '            si_addr: *mut c_void,' + CRLF +
  '        }' + CRLF +
  '        (*(self as *const siginfo_t).cast::<siginfo_sigfault>()).si_addr' + CRLF +
  '    }' + CRLF +
  '}';
if (t.includes(anchor)) {
  t = t.replace(anchor, add);
  fs.writeFileSync(p, t, 'utf8');
  console.log('OK si_addr added (CRLF)');
} else {
  console.log('MISS');
}

// Auto-login over TCP serial, run a program, measure boot-to-prompt time.
// Usage: node _serlogin.js <port> [program] [timeoutMs]
const net = require('net');
const PORT = parseInt(process.argv[2] || '4558', 10);
const PROG = process.argv[3] || 'stdhello';
const TIMEOUT = parseInt(process.argv[4] || '120000', 10);

const s = net.connect(PORT, '127.0.0.1');
let out = '';
let t0 = Date.now();

function waitFor(needle, ms, label) {
  return new Promise((res, rej) => {
    const dl = Date.now() + ms;
    const iv = setInterval(() => {
      if (out.includes(needle)) { clearInterval(iv); res(); }
      else if (Date.now() > dl) { clearInterval(iv); rej(new Error('timeout waiting ' + label + ' [' + needle + '] last=' + JSON.stringify(out.slice(-160)))); }
    }, 200);
  });
}

(async () => {
  s.setNoDelay(true);
  s.on('data', d => { out += d.toString('latin1'); });
  await waitFor('FormaOS login:', 150000, 'login prompt');
  const bootMs = Date.now() - t0;
  s.write('root\r');
  await waitFor('Password:', 30000, 'password prompt');
  s.write('root\r');
  await waitFor('$', 120000, 'shell prompt');
  const loginMs = Date.now() - t0;
  out = '';
  console.log('=== LOGGED IN (boot->prompt ' + loginMs + 'ms; login prompt @ ' + bootMs + 'ms) ===');
  s.write(PROG + '\r');
  const tRun = Date.now();
  await waitFor('$', TIMEOUT, 'program prompt return');
  const runMs = Date.now() - tRun;
  console.log('=== PROMPT RETURNED after ' + runMs + 'ms ===');
  console.log(out);
  process.exit(0);
})().catch(e => { console.error('FAIL: ' + e.message); console.log(out.slice(-400)); process.exit(1); });

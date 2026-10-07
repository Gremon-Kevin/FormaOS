// M3b TCP 验收:宿主 TCP echo(9004)+ 连接发起者(19005→guest 9003,hostfwd)
// 登录 → nettcp(出站 connect + 入站 accept)→ 串口判读 all green。
const { Vm, sleep } = require('../testlib');
const net = require('net');
process.on('uncaughtException', e => console.log('UNCAUGHT:', e.message));
process.on('unhandledRejection', e => console.log('UNHANDLED:', e && e.message ? e.message : e));

(async () => {
  // T1 宿主 TCP 响应器:9004,echo "echo:"+payload
  const echo = net.createServer(sock => {
    sock.on('data', d => sock.write(Buffer.concat([Buffer.from('echo:'), d])));
    sock.on('error', () => {}); // guest close/RESET:忽略
  });
  await new Promise((res, rej) => { echo.on('error', rej); echo.listen(9004, '127.0.0.1', res); });
  console.log('HOST echo on 127.0.0.1:9004');

  vm = new Vm({
    authenticate: false,
    extra: [
      '-netdev', 'user,id=net0,hostfwd=tcp::19005-:9003',
      '-device', 'virtio-net-pci,netdev=net0',
    ],
  });
  await vm.start();
  const t0 = Date.now();
  const waitSerial = async (re, tries, stepMs) => {
    for (let j = 0; j < tries; j++) {
      if (re.test(vm.serial())) return true;
      await sleep(stepMs);
    }
    return false;
  };
  if (!(await waitSerial(/FormaOS login:/, 90, 2000))) throw new Error('no login prompt');
  console.log('LOGIN PROMPT at', ((Date.now() - t0) / 1000) | 0, 's');
  await vm.type('root'); await vm.key('ret');
  if (!(await waitSerial(/Password/, 30, 2000))) throw new Error('no password prompt');
  await vm.type('root'); await vm.key('ret');
  if (!(await waitSerial(/root@formaos/, 40, 2000))) throw new Error('no shell');
  console.log('SHELL at', ((Date.now() - t0) / 1000) | 0, 's');

  // 宿主连接发起(T2):看到 guest listener bind 后经 hostfwd 连入
  // (连接必须延迟到 bind 之后发起——Promise executor 会立即执行)
  const hostConnect = (async () => {
    if (!(await waitSerial(/TcpListener::bind/, 90, 2000))) throw new Error('guest listener not bound');
    await sleep(1000); // 等 listen announce 送达 netstack
    await new Promise((res, rej) => {
      const t = setTimeout(() => rej(new Error('host connect to guest timeout')), 90000);
      const sock = net.connect(19005, '127.0.0.1', () => {
        clearTimeout(t);
        sock.write('ping');
        sock.on('data', d => {
          console.log('HOST got from guest:', JSON.stringify(d.toString()));
          res();
          sock.end();
        });
      });
      sock.on('close', () => { clearTimeout(t); rej(new Error('host socket closed w/o pong')); });
      sock.on('error', e => { clearTimeout(t); rej(e); });
    }).catch(e => console.log('HOST connect error:', e.message));
  })();

  let done = false;
  for (let attempt = 0; attempt < 2 && !done; attempt++) {
    await vm.type('nettcp'); await vm.key('ret');
    done = await waitSerial(/nettcp: all green|\[FAIL\]/, 90, 2000);
  }
  if (!done) throw new Error('nettcp output not seen');
  await sleep(3000);
  const s = vm.serial();
  const passes = (s.match(/\[PASS\]/g) || []).length;
  const fails = (s.match(/\[FAIL\]/g) || []).length;
  console.log('NETTCP passes=', passes, 'fails=', fails);
  await hostConnect;
  try { await vm.stop(); } catch {}
  echo.close();
  for (const line of s.split('\n')) {
    if (/nettcp|netstack|virtio-net|PASS|FAIL/i.test(line)) console.log('SER> ' + line.trim());
  }
  if (fails > 0 || passes < 7) {
    require('fs').writeFileSync(__dirname + '/_dbgtcp.serial.log', s);
    console.error('TCP FAILED');
    process.exit(1);
  }
  console.log('M3b TCP DONE');
  process.exit(0);
})().catch(e => {
  console.error('FATAL:', e.message);
  try { require('fs').writeFileSync(__dirname + '/_dbgtcp.serial.log', vm ? vm.serial() : ''); } catch {}
  process.exit(1);
});

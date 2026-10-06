// M3 egress 验收:宿主 UDP 响应器(9001)+ virtio-net/slirp + 登录 → netstd
// T5(guest 10.0.2.15:7785 → 10.0.2.2:9001 → 宿主 127.0.0.1:9001 → pong 回程)。
// slirp 把 10.0.2.2 映射到宿主回环:guest 发往网关的 UDP 直达宿主端口。
const { Vm, sleep } = require('../testlib');
const dgram = require('dgram');

(async () => {
  // 宿主响应器:收到 datagram 回 "pong:"+payload
  const srv = dgram.createSocket('udp4');
  const seen = [];
  await new Promise((res, rej) => {
    srv.on('error', rej);
    srv.on('message', (msg, rinfo) => {
      seen.push(msg.toString());
      const reply = Buffer.from('pong:' + msg.toString());
      srv.send(reply, rinfo.port, rinfo.address);
    });
    srv.bind(9001, '127.0.0.1', res);
  });
  console.log('HOST responder on 127.0.0.1:9001');

  const vm = new Vm({
    authenticate: false,
    extra: [
      '-netdev', 'user,id=net0', '-device', 'virtio-net-pci,netdev=net0',
      // slirp 侧抓包(判定帧是否真出 guest)
      '-object', 'filter-dump,id=f0,netdev=net0,file=boot/.egress.pcap',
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

  let done = false;
  for (let attempt = 0; attempt < 2 && !done; attempt++) {
    await vm.type('netstd'); await vm.key('ret');
    done = await waitSerial(/netstd: all green|\[FAIL\]/, 45, 2000);
  }
  if (!done) throw new Error('netstd output not seen');
  await sleep(3000); // 等回包与串口落稳
  const s = vm.serial();
  // 诊断取证:netstack/devmgr/sysmgr 相关行 + 全串口落盘
  for (const line of s.split('\n')) {
    if (/netstack|virtio-net|on-demand|unknown service/i.test(line)) console.log('SER> ' + line.trim());
  }
  require('fs').writeFileSync(__dirname + '/_dbgegress.serial.log', s);
  const passes = (s.match(/\[PASS\]/g) || []).length;
  const fails = (s.match(/\[FAIL\]/g) || []).length;
  console.log('NETSTD passes=', passes, 'fails=', fails);
  console.log('HOST responder saw:', JSON.stringify(seen));
  try {
    const cap = require('fs').readFileSync(__dirname + '/../.egress.pcap');
    console.log('PCAP bytes:', cap.length);
    // pcap: 24B 全局头,每包 16B 记录头(ts_sec,ts_usec,incl_len,orig_len)
    let off = 24, pkts = 0;
    while (off + 16 <= cap.length && pkts < 8) {
      const incl = cap.readUInt32LE(off + 8);
      const pkt = cap.slice(off + 16, off + 16 + incl);
      console.log('PKT', pkts, 'len=' + incl, pkt.slice(0, 60).toString('hex'));
      off += 16 + incl;
      pkts++;
    }
  } catch (e) { console.log('PCAP read failed:', e.message); }
  try { await vm.stop(); } catch {}
  srv.close();
  if (fails > 0) { console.error('EGRESS FAILED'); process.exit(1); }
  if (!seen.some(m => m.includes('egress test'))) { console.error('EGRESS: host saw nothing'); process.exit(1); }
  console.log('M3 EGRESS DONE');
  process.exit(0);
})().catch(e => { console.error('FATAL:', e.message); process.exit(1); });

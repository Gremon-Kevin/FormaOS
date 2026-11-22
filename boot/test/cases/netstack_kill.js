// boot/test/cases/netstack_kill.js — netstack 崩溃隔离：SIGTERM 后 sysmgr 重启，hello 不受影响。
const { runKillCase } = require('../svc_kill');

module.exports = {
  name: 'netstack_kill',
  desc: 'kill netstack：sysmgr 重启，非网络功能不受影响',
  async run() {
    await runKillCase({ service: 'netstack', readyText: '[netstack] rings attached' });
  },
};

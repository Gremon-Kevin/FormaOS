// boot/test/cases/fpmd_kill.js — fpmd 崩溃隔离：SIGTERM 后 sysmgr 重启，hello 不受影响。
const { runKillCase } = require('../svc_kill');

module.exports = {
  name: 'fpmd_kill',
  desc: 'kill fpmd：sysmgr 重启，包管理外的基础功能不受影响',
  async run() {
    await runKillCase({ service: 'fpmd', readyText: '[fpmd] ready' });
  },
};

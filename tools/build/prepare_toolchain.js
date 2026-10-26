'use strict';
const { spawnSync } = require('child_process');
const path = require('path');
const fs = require('fs');

module.exports = function prepareToolchain() {
    const rustc = process.env.FORMA_RUSTC || 'rustc';
    const result = spawnSync(rustc, ['--print', 'sysroot'], { encoding: 'utf8' });
    if (result.status !== 0 || !result.stdout.trim()) {
        throw new Error(`unable to query Rust sysroot with ${rustc}`);
    }
    const sysroot = result.stdout.trim();
    const source = path.join(sysroot, 'lib', 'rustlib', 'src', 'rust', 'library');
    if (!fs.existsSync(source)) {
        throw new Error('rust-src component missing: install rust-src for the selected toolchain');
    }
    // cargo 必须与 rustc 同一 sysroot:std 源(library/)由该工具链的源码
    // 编译,内置宏与编译器版本严格配对——PATH 上的 cargo 可能解析到另一
    // 工具链(nightly),重编 std 时报 "cannot find a built-in macro"。
    const cargoInSysroot = path.join(sysroot, 'bin', process.platform === 'win32' ? 'cargo.exe' : 'cargo');
    const cargo = process.env.FORMA_CARGO || (fs.existsSync(cargoInSysroot) ? cargoInSysroot : 'cargo');
    return { source, cargo, rustc };
};

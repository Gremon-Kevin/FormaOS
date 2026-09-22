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
    const source = path.join(result.stdout.trim(), 'lib', 'rustlib', 'src', 'rust', 'library');
    if (!fs.existsSync(source)) {
        throw new Error('rust-src component missing: install rust-src for the selected toolchain');
    }
    return { source, cargo: process.env.FORMA_CARGO || 'cargo', rustc };
};

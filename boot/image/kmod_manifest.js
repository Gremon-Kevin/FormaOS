'use strict';

// Single source of truth for the .kmod manifest.
//
// boot/image/image_config.json lists every kernel driver module; this helper
// derives the text manifest that both forma-boot (ESP) and the kernel
// (/System/drivers/kernel) consume. Keeping the list in one place avoids the
// historical drift where the loader, kernel and image config each had their
// own hard-coded set.

const crypto = require('crypto');
const fs = require('fs');
const path = require('path');

function sha256File(file) {
    return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function moduleName(entry) {
    return String(entry.name || '').replace(/\.kmod$/, '');
}

function moduleVersion(root, name) {
    const manifest = path.join(root, 'drivers', 'kernel', name, 'Cargo.toml');
    if (!fs.existsSync(manifest)) return '0.0.0';
    const text = fs.readFileSync(manifest, 'utf8');
    const match = text.match(/^version\s*=\s*"([^"]+)"/m);
    return match ? match[1] : '0.0.0';
}

function sourcePath(root, entry) {
    if (entry.source_path) return path.resolve(root, entry.source_path);
    return null;
}

/// Returns [{ name, slot, boot, phase, version, hash, source }].
function entries(root, config) {
    const list = (config && config.kmods && config.kmods.list) || [];
    const seen = new Set();
    const out = [];
    for (const entry of list) {
        const name = moduleName(entry);
        if (!name) throw new Error('kmod entry without a name');
        if (seen.has(name)) throw new Error(`duplicate kmod manifest entry: ${name}`);
        seen.add(name);
        if (!Number.isInteger(entry.slot) || entry.slot < 0 || entry.slot >= 6) {
            throw new Error(`kmod ${name}: slot must be 0..5`);
        }
        const source = sourcePath(root, entry);
        if (!source || !fs.existsSync(source)) {
            throw new Error(`kmod ${name}: missing build output ${source}`);
        }
        const phase = Number.isInteger(entry.phase) ? entry.phase : 0;
        const version = entry.version || moduleVersion(root, name);
        out.push({
            name,
            slot: entry.slot,
            boot: entry.boot_critical ? 1 : 0,
            phase,
            version,
            hash: sha256File(source),
            source,
        });
    }
    out.sort((a, b) => a.slot - b.slot);
    return out;
}

/// Text manifest shared by the UEFI loader and the kernel.
function text(root, config) {
    const lines = [
        '# forma kmod manifest v1',
        '# name slot boot phase version sha256',
    ];
    for (const entry of entries(root, config)) {
        lines.push(
            `${entry.name} ${entry.slot} ${entry.boot} ${entry.phase} ${entry.version} ${entry.hash}`,
        );
    }
    return lines.join('\n') + '\n';
}

/// Detached Ed25519 signature over the exact manifest bytes (hex + newline).
function sign(text, privateKey) {
    return crypto.sign(null, Buffer.from(text, 'utf8'), privateKey).toString('hex') + '\n';
}

module.exports = { entries, text, sign };

# FPM Examples

Run all commands from `D:\formasrc\fpm`.

## Valid flows

```powershell
cargo run -p fpm-cli -- --help
cargo run -p fpm-cli -- --version
cargo run -p fpm-cli -- validate .\examples\system-update.desc
cargo run -p fpm-cli -- plan .\examples\system-update.desc 1.0.0
cargo run -p fpm-cli -- refresh .\examples .\examples\.cache
cargo run -p fpm-cli -- search .\examples\index.json editor
cargo run -p fpm-publisher -- pack .\examples\packages\editor .\examples\editor.fap
cargo run -p fpm-cli -- verify .\examples\editor.fap
cargo run -p fpm-cli -- install .\examples\packages\editor
cargo run -p fpm-cli -- journal show .\examples\journal.json
cargo run -p fpm-cli -- journal recover .\examples\journal.json
```

`examples/packages/{editor,runtime,uutils}` are **unpacked bundle trees without an
extension** — the bundle type lives in `manifest.json` (`type: "app"|"runtime"`),
which is how an installed bundle is laid out. `fpm pack` turns a bundle directory
into a distribution archive (`.fap`/`.frp`); `fpm install`/`fpm delta`/`fpm verify`
accept either form. No private keys or generated cache files are stored here.
`examples/system-update.desc` names distribution archives (`packages/editor.fap`),
which the executor resolves to the unpacked directory when the archive is absent.

`examples/index.json` is a static fixture: `refresh` validates `issued_at`
(within `max_stale`) and `expires_at` against the current time, so the fixture
carries a validity window. If `fpm refresh` reports a stale/expired index,
regenerate the fixture dates. `refresh` also refuses to overwrite a cache whose
recorded generation is >= the fixture generation, so point it at a fresh cache
directory when re-running.

## Local install (device-side, before kernel bundle syscalls land)

`fpm` keeps a local `BundleRegistry` under `--root` (default `/` on the device).
On a development host use a temp root to avoid touching real paths:

```powershell
$root = "$env:TEMP\fpm-root"
cargo run -p fpm-cli -- --root $root install .\examples\packages\editor
cargo run -p fpm-cli -- --root $root install .\examples\packages\runtime
cargo run -p fpm-cli -- --root $root list
cargo run -p fpm-cli -- --root $root info "Forma Editor"
cargo run -p fpm-cli -- --root $root export "Forma Editor" "$root\editor.fap"
cargo run -p fpm-cli -- --root $root verify "Forma Editor"
cargo run -p fpm-cli -- --root $root remove "Forma Editor"
cargo run -p fpm-cli -- --root $root gc --dry-run
cargo run -p fpm-cli -- --root $root system upgrade .\examples\system-update.desc
cargo run -p fpm-cli -- --root $root add-source local .\examples
cargo run -p fpm-cli -- --root $root sources
```

Layout under `$root` mirrors the device: `Apps/local`, `Apps/system`,
`Runtimes`, `Apps/.staged`, `Config/fpm/registry.db`, `Config/fpm/sources.conf`.

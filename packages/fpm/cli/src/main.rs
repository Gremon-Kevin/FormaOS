//! fpm CLI —— Forma Package Manager 统一入口。
//!
//! `pkg` 命名空间（扁平动词）+ `system` 子命名空间。设备端无内核 bundle syscall 时，
//! 安装状态由 `fpm-core::lifecycle` 的本地 registry 模拟（`--root` 指定根，默认 `/`）。

use fpm_core::{archive, audit, container, delta, desc, lifecycle, plan, refresh_local_index, source as sources, trust::{Revocations, TrustedKey}};
use std::{collections::{HashMap, HashSet}, env, io, path::{Path, PathBuf}, process::{Command, ExitCode}};

struct CliError { code: u8, message: String }
impl CliError {
    fn new(code: u8, message: impl Into<String>) -> Self { Self { code, message: message.into() } }
    fn usage(message: impl Into<String>) -> Self { Self::new(2, message) }
}
impl From<io::Error> for CliError {
    fn from(error: io::Error) -> Self {
        let code = match error.kind() {
            io::ErrorKind::InvalidInput => 2,
            io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied => 3,
            io::ErrorKind::Unsupported => 4,
            io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset | io::ErrorKind::TimedOut | io::ErrorKind::NotConnected => 6,
            _ => 1,
        };
        Self { code, message: error.to_string() }
    }
}

type Result<T> = std::result::Result<T, CliError>;

const BOOLEAN_FLAGS: &[&str] = &["yes", "no-confirm", "force", "purge", "dry-run", "json", "no-color", "insecure", "no-keep-old", "no-reboot", "apply-hot-only", "all", "security-updates", "interactive"];
const VALUE_FLAGS: &[&str] = &["root", "key", "key-id", "key-epoch", "secret", "epoch", "arch", "kernel-abi", "permission-schema", "index", "cache", "priority", "channel", "role", "url", "path", "revocations", "from", "rollback"];

struct Args { flags: HashMap<String, String>, bools: HashSet<String>, positionals: Vec<String> }

impl Args {
    fn parse(raw: Vec<String>) -> Result<Self> {
        let mut flags = HashMap::new();
        let mut bools = HashSet::new();
        let mut positionals = Vec::new();
        let mut index = 0;
        while index < raw.len() {
            let token = &raw[index];
            if let Some(name) = token.strip_prefix("--") {
                if BOOLEAN_FLAGS.contains(&name) { bools.insert(name.to_string()); index += 1; continue; }
                if VALUE_FLAGS.contains(&name) {
                    let value = raw.get(index + 1).ok_or_else(|| CliError::usage(format!("--{name} requires a value")))?;
                    flags.insert(name.to_string(), value.clone());
                    index += 2;
                    continue;
                }
                return Err(CliError::usage(format!("unknown flag --{name}")));
            } else if token == "-y" { bools.insert("yes".into()); index += 1; continue; }
            else if token == "-h" || token == "-V" { positionals.push(token.clone()); index += 1; continue; }
            positionals.push(token.clone());
            index += 1;
        }
        Ok(Self { flags, bools, positionals })
    }
    fn flag(&self, name: &str) -> Option<&str> { self.flags.get(name).map(String::as_str) }
    fn boolean(&self, name: &str) -> bool { self.bools.contains(name) }
    fn root(&self) -> PathBuf { self.flag("root").map(PathBuf::from).or_else(|| env::var("FORMA_FPM_ROOT").ok().map(PathBuf::from)).unwrap_or_else(|| PathBuf::from("/")) }
    fn json(&self) -> bool { self.boolean("json") }
}

fn install_options(args: &Args) -> Result<lifecycle::InstallOptions> {
    let store = fpm_core::trust::TrustStore::load(&args.root()).map_err(CliError::from)?;
    let key = match (args.flag("key"), args.flag("key-id")) {
        (Some(hex_key), Some(key_id)) => {
            let bytes = hex::decode(hex_key).map_err(|error| CliError::usage(format!("--key must be hex: {error}")))?;
            let public_key: [u8; 32] = bytes.try_into().map_err(|_| CliError::usage("--key must be 32 bytes"))?;
            let epoch = args.flag("key-epoch").map(|value| value.parse().unwrap_or(1)).unwrap_or(1);
            Some(TrustedKey { key_id: key_id.to_string(), public_key, epoch })
        }
        (None, Some(key_id)) => store.key(key_id).or_else(|| { eprintln!("fpm: warning: key '{key_id}' not in trust store; installing unsigned"); None }),
        (None, None) => None,
        _ => return Err(CliError::usage("--key and --key-id must be given together")),
    };
    let revocations = match args.flag("revocations") {
        Some(path) => Some(serde_json::from_slice::<Revocations>(&std::fs::read(path).map_err(CliError::from)?).map_err(|error| CliError::usage(format!("invalid revocations file: {error}")))?),
        None if key.is_some() => {
            // 合并本地 revocation.snapshot（包撤销）与 trust store 的 key 撤销。
            let mut merged = fpm_core::trust::load_revocations(&args.root()).unwrap_or_default();
            for revoked in &store.revoked {
                if !merged.keys.iter().any(|entry| entry.key_id == revoked.key_id && entry.revoked_epoch == revoked.revoked_epoch) { merged.keys.push(revoked.clone()); }
            }
            Some(merged)
        }
        None => None,
    };
    Ok(lifecycle::InstallOptions {
        arch: args.flag("arch").unwrap_or("x86_64").into(),
        kernel_abi: args.flag("kernel-abi").map(|value| value.parse().unwrap_or(1)).unwrap_or(1),
        permission_schema: args.flag("permission-schema").map(|value| value.parse().unwrap_or(1)).unwrap_or(1),
        key,
        revocations,
    })
}

fn sources_path(root: &Path) -> PathBuf { root.join("Config/fpm/sources.conf") }

// ===== UX：颜色、事务确认、阶段标签 =====

fn colors_enabled(args: &Args) -> bool { !args.boolean("no-color") && env::var_os("NO_COLOR").is_none() && !args.boolean("json") }
fn paint(enabled: bool, code: &str, text: &str) -> String { if enabled { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_string() } }
fn green(args: &Args, text: &str) -> String { paint(colors_enabled(args), "32", text) }
fn yellow(args: &Args, text: &str) -> String { paint(colors_enabled(args), "33", text) }
fn cyan(args: &Args, text: &str) -> String { paint(colors_enabled(args), "36", text) }

/// 事务摘要 + 确认。`--yes`/`--no-confirm` 直接接受；`--interactive` 才读 stdin；
/// 否则（非交互默认，便于目标/脚本）打印摘要并自动确认。
fn confirm_transaction(args: &Args, lines: &[String]) -> Result<()> {
    println!("{}", cyan(args, "将执行以下操作："));
    for line in lines { println!("  {line}"); }
    if args.boolean("yes") || args.boolean("no-confirm") { return Ok(()); }
    if args.boolean("interactive") {
        print!("Proceed? [y/N] ");
        let mut answer = String::new();
        io::stdin().read_line(&mut answer).map_err(CliError::from)?;
        let answer = answer.trim().to_ascii_lowercase();
        if answer.is_empty() || answer == "y" || answer == "yes" { Ok(()) } else { Err(CliError::new(7, "cancelled by user")) }
    } else {
        println!("{}", cyan(args, "(非交互：自动确认；如需提示请加 --interactive)"));
        Ok(())
    }
}
fn phase(args: &Args, label: &str) { if !args.json() { println!("[phase] {label}"); } }

fn load_sources(root: &Path) -> Result<Vec<sources::SourceConfig>> {
    match std::fs::read_to_string(sources_path(root)) {
        Ok(text) => sources::parse_sources_conf(&text).map_err(CliError::from),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

fn write_sources(root: &Path, list: &[sources::SourceConfig]) -> Result<()> {
    let text = sources::render_sources_conf(list);
    sources::parse_sources_conf(&text).map_err(CliError::from)?;
    let path = sources_path(root);
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(CliError::from)?; }
    std::fs::write(path, text).map_err(CliError::from)
}

fn usage() {
    eprintln!("usage: fpm [--root DIR] [--json] <command> ...\n\
        pkg:    install <path|name> | remove <name> | list | info <name> | verify <path|name> | run <name> [args] | export <name> <path> |\n\
        \x20       search <index> <keyword> | update [<path>|--index <i> --from <dir>] | update --rollback <name> | gc [--dry-run] |\n\
        \x20       enable <name> | disable <name> | autostart <name> on|off | migrate-runtimes <app|--all> |\n\
        \x20       sources | add-source <name> <url|path> | remove-source <name> | source set <name> [--priority N] | refresh <dir> <cache> [--key <hex>]\n\
        system: system upgrade <desc|fup> | system rollback (A/B; unavailable) | system history | system audit | system boot status |\n\
        \x20       system trust <list|add|revoke|rotate|revoke-package|revocations> ... | system check-update [--index <path>]\n\
        service: service <list|start|stop|restart|status|reset|enable|disable> [name]\n\
        driver: driver <list [name]|install <file> <version>|remove <name> [version]|activate <name> <version>|rollback <name>|deactivate <name>|verify <name> [version]>\n\
        tools:  validate <path> | plan <desc> <version> | pack <dir> <out> | journal <show|recover> <path> | index <sign|verify> <path> <key> [sig]\n\
        ota:    delta build <base> <target> <out> --secret <hex32> --key-id <id> [--epoch N] | delta apply <base-name> <delta-file>");
}

fn main() -> ExitCode {
    let all = env::args().collect::<Vec<_>>();
    let invoked = all
        .first()
        .and_then(|path| std::path::Path::new(path).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("fpm")
        .to_string();
    let mut raw = all.into_iter().skip(1).collect::<Vec<_>>();
    // BusyBox 式多调用：/Apps/system/service 是 fpm 的硬链接，
    // argv[0]=="service" 时前缀默认就是 service 子命令。
    if invoked == "service" || invoked == "system" {
        raw.insert(0, invoked.clone());
    }
    if raw.first().map(String::as_str) == Some("--help") || raw.first().map(String::as_str) == Some("-h") { usage(); return ExitCode::SUCCESS; }
    if raw.first().map(String::as_str) == Some("--version") || raw.first().map(String::as_str) == Some("-V") { println!("fpm {}", env!("CARGO_PKG_VERSION")); return ExitCode::SUCCESS; }
    let args = match Args::parse(raw) { Ok(args) => args, Err(error) => { eprintln!("fpm: {}", error.message); return ExitCode::from(error.code); } };
    match dispatch(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let message = if colors_enabled(&args) { format!("\x1b[31mfpm: {}\x1b[0m", error.message) } else { format!("fpm: {}", error.message) };
            eprintln!("{message}");
            ExitCode::from(error.code)
        }
    }
}

fn dispatch(args: &Args) -> Result<()> {
    // 设备端注册表是系统级内核状态，不支持指向别处的 --root。
    #[cfg(target_os = "forma")]
    if args.flag("root").is_some() && args.root() != std::path::Path::new("/") {
        return Err(CliError::usage(
            "--root is host-test only; the device registry is system-wide",
        ));
    }
    let mut command = args.positionals.iter();
    let Some(name) = command.next() else { usage(); return Err(CliError::usage("missing command")); };
    let rest: Vec<String> = command.cloned().collect();
    match name.as_str() {
        "validate" => cmd_validate(&rest),
        "plan" => cmd_plan(&rest),
        "pack" => cmd_pack(&rest),
        "journal" => cmd_journal(&rest),
        "index" => cmd_index(&rest),
        "install" => cmd_install(args, &rest),
        "remove" => cmd_remove(args, &rest),
        "list" => cmd_list(args),
        "info" => cmd_info(args, &rest),
        "verify" => cmd_verify(args, &rest),
        "run" => cmd_run(args, &rest),
        "export" => cmd_export(args, &rest),
        "search" => cmd_search(&rest),
        "update" => cmd_update(args, &rest),
        "gc" => cmd_gc(args),
        "doctor" => cmd_doctor(args),
        "enable" => cmd_toggle(args, &rest, true),
        "disable" => cmd_toggle(args, &rest, false),
        "autostart" => cmd_autostart(args, &rest),
        "sources" => cmd_sources(args),
        "add-source" => cmd_add_source(args, &rest),
        "remove-source" => cmd_remove_source(args, &rest),
        "source" => cmd_source(args, &rest),
        "migrate-runtimes" => cmd_migrate_runtimes(args, &rest),
        "lease-probe" => cmd_lease_probe(&rest),
        "service" => cmd_service(args, &rest),
        "driver" => cmd_driver(args, &rest),
        "refresh" => cmd_refresh(args, &rest),
        "delta" => cmd_delta(args, &rest),
        "system" => cmd_system(args, &rest),
        other => Err(CliError::usage(format!("unknown command: {other}"))),
    }
}

fn need(values: &[String], count: usize, usage_text: &str) -> Result<()> {
    if values.len() < count { Err(CliError::usage(usage_text)) } else { Ok(()) }
}

fn cmd_validate(values: &[String]) -> Result<()> {
    need(values, 1, "usage: fpm validate <manifest.json|desc>")?;
    let path = Path::new(&values[0]);
    if path.file_name().and_then(|name| name.to_str()) == Some("manifest.json") {
        let text = std::fs::read_to_string(path).map_err(CliError::from)?;
        fpm_core::parse_manifest(&text).map(|_| ()).map_err(|errors| CliError::new(3, errors.join("; ")))?;
        println!("manifest valid");
        Ok(())
    } else {
        desc::validate_desc(path).map_err(CliError::from)?;
        println!("desc valid");
        Ok(())
    }
}

fn cmd_plan(values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm plan <desc> <current-version>")?;
    let update: desc::UpdateDesc = serde_json::from_slice(&std::fs::read(&values[0]).map_err(CliError::from)?).map_err(|error| CliError::new(2, format!("invalid system-update.desc: {error}")))?;
    let plan = plan::compile(&update, &values[1]).map_err(CliError::from)?;
    println!("update {}: {} -> {}{}", plan.update_id, plan.from, plan.to, if plan.reboot_required { " (reboot required)" } else { "" });
    for node in &plan.nodes { println!("{}", plan::node_summary(node)); }
    Ok(())
}

fn cmd_pack(values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm pack <package-dir> <output>")?;
    archive::pack_directory(Path::new(&values[0]), Path::new(&values[1])).map_err(CliError::from)?;
    println!("packed {}", values[1]);
    Ok(())
}

fn cmd_journal(values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm journal <show|recover> <path>")?;
    let journal = if values[0] == "recover" { fpm_core::transaction::recover_safely(Path::new(&values[1])) } else { fpm_core::transaction::recover(Path::new(&values[1])) }.map_err(CliError::from)?;
    println!("state={:?} staged={} target={}", journal.state, journal.staged.display(), journal.target.display());
    Ok(())
}

fn cmd_index(values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm index <sign|verify> <index.json> <key> [signature]")?;
    let raw = std::fs::read_to_string(&values[1]).map_err(CliError::from)?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| CliError::usage(error.to_string()))?;
    let bytes = fpm_core::canonical_json(&value);
    match values[0].as_str() {
        "sign" => {
            let secret = hex::decode(&values[2]).map_err(|error| CliError::usage(error.to_string()))?;
            let secret: [u8; 32] = secret.try_into().map_err(|_| CliError::usage("secret key must be 32 bytes"))?;
            use ed25519_dalek::Signer;
            println!("{}", hex::encode(ed25519_dalek::SigningKey::from_bytes(&secret).sign(&bytes).to_bytes()));
            Ok(())
        }
        "verify" => {
            need(values, 3, "usage: fpm index verify <index.json> <public-key> <signature>")?;
            let public = hex::decode(&values[2]).map_err(|error| CliError::usage(error.to_string()))?;
            let signature = hex::decode(&values[3]).map_err(|error| CliError::usage(error.to_string()))?;
            let public: [u8; 32] = public.try_into().map_err(|_| CliError::usage("public key must be 32 bytes"))?;
            let signature: [u8; 64] = signature.try_into().map_err(|_| CliError::usage("signature must be 64 bytes"))?;
            if fpm_core::verify_ed25519(&public, &bytes, &signature) { println!("signature valid"); Ok(()) } else { Err(CliError::new(3, "signature invalid")) }
        }
        other => Err(CliError::usage(format!("unknown index action: {other}"))),
    }
}

fn cmd_install(args: &Args, values: &[String]) -> Result<()> {
    need(values, 1, "usage: fpm install <path|name>")?;
    let root = args.root();
    let options = install_options(args)?;
    let path = Path::new(&values[0]);
    confirm_transaction(args, &[format!("安装 {}", values[0])])?;
    // 不存在 → 按名称经 BundleResolver 从配置源解析安装。
    if !path.exists() {
        phase(args, "resolve source → verify → stage → commit");
        let outcome = lifecycle::install_by_name(&root, &values[0], &options, args.boolean("security-updates")).map_err(CliError::from)?;
        println!("{}", green(args, &format!("installed {} {} -> {}", outcome.name, outcome.version, outcome.path.display())));
        return Ok(());
    }
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default();
    if extension == "set" {
        phase(args, "verify container → install members (runtime then app)");
        let outcomes = lifecycle::install_set(&root, path, &options).map_err(CliError::from)?;
        for outcome in outcomes { println!("{}", green(args, &format!("installed {} {} ({})", outcome.name, outcome.version, outcome.path.display()))); }
        return Ok(());
    }
    if extension == "fup" { return Err(CliError::new(2, "offline-update containers must be applied with 'fpm system upgrade'")); }
    if extension == "fsp" { return Err(CliError::new(2, "system payloads require 'fpm system upgrade'")); }
    phase(args, "verify → stage → journal → rename → commit");
    let outcome = lifecycle::install(&root, path, &options).map_err(CliError::from)?;
    println!("{}", green(args, &format!("installed {} {} -> {}", outcome.name, outcome.version, outcome.path.display())));
    Ok(())
}

fn cmd_remove(args: &Args, values: &[String]) -> Result<()> {
    need(values, 1, "usage: fpm remove <name> [--purge]")?;
    confirm_transaction(args, &[format!("移除 {}", values[0])])?;
    let outcome = lifecycle::remove(&args.root(), &values[0], args.boolean("purge")).map_err(CliError::from)?;
    println!("{}", green(args, &format!("removed {}", outcome.name)));
    if outcome.pending {
        println!(
            "{}",
            yellow(
                args,
                &format!(
                    "pending: {} still has running processes; reaper will finish on exit",
                    outcome.name
                )
            )
        );
    }
    for orphan in outcome.orphans { println!("{}", yellow(args, &format!("runtime '{orphan}' is no longer used; run 'fpm gc' to reclaim"))); }
    Ok(())
}

fn cmd_list(args: &Args) -> Result<()> {
    let entries = lifecycle::list(&args.root()).map_err(CliError::from)?;
    let active = lifecycle::active_map(&args.root()).map_err(CliError::from)?;
    if args.json() {
        println!("{}", serde_json::to_string_pretty(&entries).map_err(|error| CliError::new(1, error.to_string()))?);
        return Ok(());
    }
    println!("{:<4} {:<9} {:<16} {:<10} {}", "ID", "TYPE", "NAME", "VERSION", "PATH");
    for entry in entries {
        let kind = if entry.system { format!("{}(sys)", entry.bundle_type) } else { entry.bundle_type.clone() };
        let marker = if active.get(&entry.bundle_id) == Some(&entry.id) { "*" } else { " " };
        println!("{:<4} {:<9} {:<16} {:<10} {}{}", entry.id, kind, entry.name, entry.version, marker, entry.path);
    }
    Ok(())
}

fn cmd_info(args: &Args, values: &[String]) -> Result<()> {
    need(values, 1, "usage: fpm info <name>")?;
    let (entry, manifest) = lifecycle::info(&args.root(), &values[0]).map_err(CliError::from)?;
    if args.json() {
        let value = serde_json::json!({ "entry": entry, "manifest": manifest });
        println!("{}", serde_json::to_string_pretty(&value).map_err(|error| CliError::new(1, error.to_string()))?);
        return Ok(());
    }
    println!("Name:        {}", entry.name);
    println!("ID:          {}", entry.bundle_id);
    println!("Version:     {}", entry.version);
    println!("Type:        {}", entry.bundle_type);
    println!("Path:        {}", entry.path);
    println!("Entry:       {}", manifest.entry.unwrap_or_else(|| "-".into()));
    println!("Permissions: {}", manifest.permissions.join(", "));
    println!("Source:      {}", entry.source_type);
    Ok(())
}

fn cmd_verify(args: &Args, values: &[String]) -> Result<()> {
    need(values, 1, "usage: fpm verify <path|name>")?;
    let path = Path::new(&values[0]);
    if path.exists() {
        let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default();
        if extension == "set" || extension == "fup" {
            let options = install_options(args)?;
            let key = options.key.ok_or_else(|| CliError::usage("verifying a container requires --key/--key-id"))?;
            let report = container::verify_container(path, &key, options.revocations.as_ref().unwrap_or(&Revocations::default())).map_err(CliError::from)?;
            println!("container {} ok: kind={} metadata_hash={}", values[0], report.kind, report.metadata_hash);
            for package in report.packages { println!("member {} {} {}", package.path, package.id, package.version); }
            return Ok(());
        }
        let report = archive::verify_package(path).map_err(CliError::from)?;
        println!("manifest_hash={} tree_hash={} package_hash={}", report.manifest_hash, report.tree_hash, report.package_hash);
        return Ok(());
    }
    let (valid, reason, manifest_hash) =
        lifecycle::verify_installed_status(&args.root(), &values[0]).map_err(CliError::from)?;
    if !valid {
        return Err(CliError::new(
            1,
            format!("installed bundle {} invalid: {}", values[0], reason),
        ));
    }
    println!(
        "installed bundle {} ok: manifest_hash={}",
        values[0], manifest_hash
    );
    Ok(())
}

fn cmd_run(args: &Args, values: &[String]) -> Result<()> {
    need(values, 1, "usage: fpm run <name> [args...]")?;
    let (executable, entry, _) = lifecycle::resolve_run(&args.root(), &values[0]).map_err(CliError::from)?;
    if !executable.exists() { return Err(CliError::new(1, format!("entry not found: {}", executable.display()))); }
    println!("running {} ({})", entry.name, executable.display());
    let _ = lifecycle::set_process_refcount(&args.root(), &values[0], 1);
    let status = Command::new(&executable).args(&values[1..]).status().map_err(|error| CliError::new(1, format!("failed to exec {}: {error}", executable.display())));
    let _ = lifecycle::set_process_refcount(&args.root(), &values[0], 0);
    let status = status?;
    if status.success() { Ok(()) } else { Err(CliError::new(1, format!("bundle exited with {status}"))) }
}

fn cmd_export(args: &Args, values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm export <name> <output>")?;
    lifecycle::export(&args.root(), &values[0], Path::new(&values[1])).map_err(CliError::from)?;
    println!("exported {} -> {}", values[0], values[1]);
    Ok(())
}

fn cmd_search(values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm search <index.json> <keyword>")?;
    let mut index: fpm_core::SourceIndex = serde_json::from_str(&std::fs::read_to_string(&values[0]).map_err(CliError::from)?).map_err(|error| CliError::usage(error.to_string()))?;
    fpm_core::validate_source_index(&index).map_err(CliError::from)?;
    let keyword = &values[1];
    index.packages.retain(|package| package.bundle_id.contains(keyword) || package.version.contains(keyword) || package.channel.as_deref().is_some_and(|channel| channel.contains(keyword)));
    index.packages.sort_by(|left, right| right.version.cmp(&left.version).then_with(|| left.bundle_id.cmp(&right.bundle_id)));
    for package in index.packages { println!("{} {} {:?} {}", package.bundle_id, package.version, package.bundle_type, package.arch); }
    Ok(())
}

fn cmd_update(args: &Args, values: &[String]) -> Result<()> {
    let root = args.root();
    if let Some(name) = args.flag("rollback") {
        let entry = lifecycle::rollback(&root, name).map_err(CliError::from)?;
        println!("rolled back {name} to {}", entry.version);
        return Ok(());
    }
    let options = install_options(args)?;
    if let Some(path) = values.first() {
        if args.boolean("dry-run") {
            let report = archive::verify_package(Path::new(path)).map_err(CliError::from)?;
            println!("dry-run: would install {} (manifest_hash={})", path, report.manifest_hash);
            return Ok(());
        }
        confirm_transaction(args, &[format!("更新 {}", path)])?;
        phase(args, "verify → stage → commit");
        let outcome = lifecycle::install(&root, Path::new(path), &options).map_err(CliError::from)?;
        if args.boolean("no-keep-old") {
            let removed = lifecycle::prune_old(&root, &outcome.bundle_id, outcome.id).map_err(CliError::from)?;
            if !removed.is_empty() { println!("{}", yellow(args, &format!("pruned {} old instance(s)", removed.len()))); }
        }
        println!("{}", green(args, &format!("updated {} to {}", outcome.name, outcome.version)));
        return Ok(());
    }
    // 批量更新：`--index --from` 或配置的本地源（BundleResolver）
    let report = if let Some(index_path) = args.flag("index") {
        let from = args.flag("from").ok_or_else(|| CliError::usage("fpm update --index requires --from <dir>"))?;
        let index: fpm_core::SourceIndex = serde_json::from_str(&std::fs::read_to_string(index_path).map_err(CliError::from)?).map_err(|error| CliError::usage(error.to_string()))?;
        fpm_core::validate_source_index(&index).map_err(CliError::from)?;
        lifecycle::update_all(&root, &index, Path::new(from), args.flag("arch").unwrap_or("x86_64"), args.flag("channel"), args.flag("pin"), args.boolean("dry-run"), &options).map_err(CliError::from)?
    } else {
        lifecycle::update_all_from_sources(&root, args.flag("channel"), args.flag("pin"), args.boolean("security-updates"), args.boolean("dry-run"), &options).map_err(CliError::from)?
    };
    for line in &report.updated { println!("updated {line}"); }
    for line in &report.skipped { println!("skipped {line}"); }
    for line in &report.failed { eprintln!("failed {line}"); }
    if args.boolean("no-keep-old") && !args.boolean("dry-run") {
        let removed = lifecycle::prune_all_old(&root).map_err(CliError::from)?;
        if !removed.is_empty() { println!("pruned {} old instance(s)", removed.len()); }
    }
    if report.failed.is_empty() { Ok(()) } else { Err(CliError::new(1, format!("{} bundle(s) failed to update", report.failed.len()))) }
}

fn cmd_migrate_runtimes(args: &Args, values: &[String]) -> Result<()> {
    let target = if args.boolean("all") { None } else { Some(values.first().ok_or_else(|| CliError::usage("usage: fpm migrate-runtimes <app|--all>"))?.as_str()) };
    let changes = lifecycle::migrate_runtimes(&args.root(), target).map_err(CliError::from)?;
    for change in &changes {
        println!("{}: {} {} -> #{}", change.app, change.runtime, change.from.map(|id| format!("#{id}")).unwrap_or_else(|| "-".into()), change.to);
    }
    println!("{} rebinding(s)", changes.len());
    Ok(())
}

fn cmd_gc(args: &Args) -> Result<()> {
    let eligible = lifecycle::gc(&args.root(), args.boolean("dry-run")).map_err(CliError::from)?;
    if args.json() {
        println!("{}", serde_json::to_string_pretty(&eligible).map_err(|error| CliError::new(1, error.to_string()))?);
        return Ok(());
    }
    for entry in &eligible { println!("{} {} {} {}", if args.boolean("dry-run") { "would collect" } else { "collected" }, entry.id, entry.name, entry.version); }
    println!("{} orphaned runtime instance(s)", eligible.len());
    Ok(())
}

fn cmd_doctor(args: &Args) -> Result<()> {
    let report = lifecycle::doctor(&args.root()).map_err(CliError::from)?;
    if args.json() {
        println!("{}", serde_json::to_string_pretty(&report).map_err(|error| CliError::new(1, error.to_string()))?);
        return Ok(());
    }
    for check in &report.checks {
        if check.healthy {
            println!("{} {}", green(args, "ok  "), check.name);
        } else {
            println!("{} {}", yellow(args, "bad "), check.name);
            for issue in &check.issues { println!("      - {issue}"); }
        }
    }
    println!("doctor: {}/{} healthy", report.healthy, report.total);
    Ok(())
}

fn cmd_toggle(args: &Args, values: &[String], enabled: bool) -> Result<()> {
    need(values, 1, "usage: fpm enable|disable <name>")?;
    let entry = lifecycle::set_enabled(&args.root(), &values[0], enabled).map_err(CliError::from)?;
    println!("{} {} -> {}", if enabled { "enabled" } else { "disabled" }, entry.name, if enabled { "ENABLED" } else { "DISABLED" });
    Ok(())
}

fn cmd_autostart(args: &Args, values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm autostart <name> on|off")?;
    let on = match values[1].as_str() { "on" => true, "off" => false, other => return Err(CliError::usage(format!("expected on|off, got {other}"))) };
    let entry = lifecycle::set_autostart(&args.root(), &values[0], on).map_err(CliError::from)?;
    println!("autostart {} -> {}", entry.name, if on { "on" } else { "off" });
    Ok(())
}

fn cmd_sources(args: &Args) -> Result<()> {
    let list = load_sources(&args.root())?;
    if args.json() {
        println!("{}", serde_json::to_string_pretty(&list).map_err(|error| CliError::new(1, error.to_string()))?);
        return Ok(());
    }
    for source in list { println!("{:<16} {:<11} {:<8} {:<10} {:<7} {}", source.name, source.source_type, source.priority, source.channel, source.enabled, source.location); }
    Ok(())
}

fn cmd_add_source(args: &Args, values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm add-source <name> <url|path>")?;
    let root = args.root();
    let mut list = load_sources(&root)?;
    if list.iter().any(|source| source.name == values[0]) { return Err(CliError::new(1, format!("source already exists: {}", values[0]))); }
    let remote = values[1].starts_with("https://");
    let priority = args.flag("priority").map(|value| value.parse().unwrap_or(100)).unwrap_or(100);
    list.push(sources::SourceConfig {
        name: values[0].clone(),
        source_type: if remote { "remote".into() } else { "local".into() },
        location: values[1].clone(),
        priority,
        channel: args.flag("channel").unwrap_or("stable").into(),
        arch: args.flag("arch").unwrap_or("x86_64").into(),
        enabled: true,
    });
    write_sources(&root, &list)?;
    println!("added source {}", values[0]);
    Ok(())
}

fn cmd_remove_source(args: &Args, values: &[String]) -> Result<()> {
    need(values, 1, "usage: fpm remove-source <name>")?;
    let root = args.root();
    let mut list = load_sources(&root)?;
    let before = list.len();
    list.retain(|source| source.name != values[0]);
    if list.len() == before { return Err(CliError::new(1, format!("source not found: {}", values[0]))); }
    write_sources(&root, &list)?;
    println!("removed source {}", values[0]);
    Ok(())
}

fn cmd_source(args: &Args, values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm source set <name> [--priority N] [--channel C] [--arch A] [--url U|--path P]")?;
    if values[0] != "set" { return Err(CliError::usage("usage: fpm source set <name> ...")); }
    let root = args.root();
    let mut list = load_sources(&root)?;
    {
        let source = list.iter_mut().find(|source| source.name == values[1]).ok_or_else(|| CliError::new(1, format!("source not found: {}", values[1])))?;
        if let Some(value) = args.flag("priority") { source.priority = value.parse().map_err(|_| CliError::usage("invalid --priority"))?; }
        if let Some(value) = args.flag("channel") { source.channel = value.into(); }
        if let Some(value) = args.flag("arch") { source.arch = value.into(); }
        if let Some(value) = args.flag("url").or_else(|| args.flag("path")) { source.location = value.into(); }
    }
    write_sources(&root, &list)?;
    println!("updated source {}", values[1]);
    Ok(())
}

/// 诊断：验证 init 租约协议与 install_system 授权边界。
fn cmd_lease_probe(values: &[String]) -> Result<()> {
    need(values, 1, "usage: fpm lease-probe <update-id>")?;
    let probe = Path::new("/Config/manifests/__lease_probe__.json");
    let before = fpm_core::kernel::install_system(probe);
    if !matches!(&before, Err(error) if error.kind() == io::ErrorKind::PermissionDenied) {
        // 已有租约（或宿主构建）时直接报告授权是否生效。
    }
    lifecycle::request_system_lease(&values[0]).map_err(CliError::from)?;
    match fpm_core::kernel::install_system(probe) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            Err(CliError::new(1, "lease: failed (kernel still denies install_system)"))
        }
        _ => {
            println!("lease: granted");
            Ok(())
        }
    }
}

#[cfg(target_os = "forma")]
fn sysmgr_ctl(action: &str, name: &str) -> std::result::Result<(), String> {
    extern "C" {
        fn ns_lookup(name: *const u8, cap: *mut u32) -> i64;
        fn port_send(cap: i64, ptr: *const u8, len: u32, caps: *const u32, count: u32) -> i64;
    }
    let mut cap: u32 = 0;
    let rc = unsafe { ns_lookup(b"svc:ctl\0".as_ptr(), &mut cap) };
    if rc < 0 {
        return Err("sysmgr control port unavailable".to_string());
    }
    let payload = format!("{action} {name}");
    let rc = unsafe {
        port_send(
            cap as i64,
            payload.as_ptr(),
            payload.len() as u32,
            core::ptr::null(),
            0,
        )
    };
    if rc < 0 {
        Err(format!("sysmgr rejected '{payload}' ({rc})"))
    } else {
        Ok(())
    }
}

#[cfg(not(target_os = "forma"))]
fn sysmgr_ctl(_action: &str, _name: &str) -> std::result::Result<(), String> {
    Err("sysmgr control is only available on FormaOS".to_string())
}

fn service_pid(name: &str) -> u32 {
    let Ok(text) = std::fs::read_to_string(format!("/sys/{name}")) else {
        return 0;
    };
    let Some(rest) = text.trim().strip_prefix("pid=") else {
        return 0;
    };
    rest.chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

fn system_service<'a>(
    snapshot: &'a libconfig::Snapshot,
    name: &str,
) -> Option<&'a libconfig::ServiceEntry> {
    snapshot.service(name)
}

fn cmd_service(args: &Args, values: &[String]) -> Result<()> {
    let Some(action) = values.first() else {
        return Err(CliError::usage(
            "usage: fpm service <list|start|stop|restart|status|reset|enable|disable> [name]",
        ));
    };
    let root = args.root();
    let snapshot = libconfig::Snapshot::load();
    let has_system = snapshot.services.exists && !snapshot.services.entries.is_empty();

    if has_system && action == "list" {
        if args.json() {
            let services: Vec<_> = snapshot
                .services
                .entries
                .iter()
                .map(|service| {
                    serde_json::json!({
                        "name": service.name,
                        "enabled": service.enabled,
                        "pid": service_pid(&service.name),
                        "path": service.path,
                    })
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&services)
                    .map_err(|error| CliError::new(1, error.to_string()))?
            );
        } else {
            println!("{:<12} {:<8} {:<8} {}", "NAME", "ENABLED", "PID", "PATH");
            for service in &snapshot.services.entries {
                println!(
                    "{:<12} {:<8} {:<8} {}",
                    service.name,
                    if service.enabled { "yes" } else { "no" },
                    service_pid(&service.name),
                    service.path
                );
            }
        }
        return Ok(());
    }

    if has_system {
        let Some(name) = values.get(1) else {
            return Err(CliError::usage(format!(
                "usage: fpm service {action} <name>"
            )));
        };
        if system_service(&snapshot, name).is_none() {
            return Err(CliError::new(
                1,
                format!("service '{name}' is not declared in /Config/system/service.conf"),
            ));
        }
        match action.as_str() {
            "enable" | "disable" => {
                let enabled = action == "enable";
                libconfig::write_service(
                    libconfig::SERVICE_CONF,
                    name,
                    "enabled",
                    Some(if enabled { "true" } else { "false" }),
                    false,
                )
                .map_err(|error| CliError::new(1, error))?;
                sysmgr_ctl(if enabled { "enable" } else { "disable" }, name)
                    .map_err(|error| CliError::new(1, error))?;
                if args.json() {
                    println!(
                        "{}",
                        serde_json::json!({ "name": name, "enabled": enabled, "ok": true })
                    );
                } else {
                    println!("service {name}: enabled={enabled}");
                }
                Ok(())
            }
            "status" => {
                let service = system_service(&snapshot, name).unwrap();
                let pid = service_pid(name);
                if args.json() {
                    println!(
                        "{}",
                        serde_json::json!({
                            "name": service.name,
                            "enabled": service.enabled,
                            "pid": pid,
                            "running": pid != 0,
                            "path": service.path,
                        })
                    );
                } else {
                    println!("name    {}", service.name);
                    println!("path    {}", service.path);
                    println!("enabled {}", if service.enabled { "yes" } else { "no" });
                    println!("state   {}", if pid != 0 { "running" } else { "stopped" });
                    println!("pid     {pid}");
                }
                Ok(())
            }
            "start" | "stop" | "restart" | "reset" => {
                if action == "reset" {
                    sysmgr_ctl("stop", name).map_err(|error| CliError::new(1, error))?;
                    sysmgr_ctl("start", name).map_err(|error| CliError::new(1, error))?;
                } else {
                    sysmgr_ctl(&action, name).map_err(|error| CliError::new(1, error))?;
                }
                println!("service {name}: {action}");
                Ok(())
            }
            other => Err(CliError::usage(format!("unknown service action: {other}"))),
        }
    } else {
        // 宿主/无 service.conf 时保留旧的 bundle autostart 视图。
        match action.as_str() {
            "list" => {
                let entries = lifecycle::list(&root).map_err(CliError::from)?;
                if args.json() {
                    let mut services = Vec::new();
                    for entry in &entries {
                        if let Ok((_, manifest)) = lifecycle::info(&root, &entry.name) {
                            if manifest.service.is_some() {
                                services.push(serde_json::json!({
                                    "name": entry.name,
                                    "bundle_id": entry.bundle_id,
                                    "state": "unknown",
                                }));
                            }
                        }
                    }
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&services)
                            .map_err(|error| CliError::new(1, error.to_string()))?
                    );
                } else {
                    println!("{:<20} {:<10} {}", "NAME", "STATE", "BUNDLE");
                    for entry in &entries {
                        if let Ok((_, manifest)) = lifecycle::info(&root, &entry.name) {
                            if manifest.service.is_some() {
                                println!("{:<20} {:<10} {}", entry.name, "unknown", entry.bundle_id);
                            }
                        }
                    }
                }
                Ok(())
            }
            "enable" => {
                need(values, 2, "usage: fpm service enable <name>")?;
                let entry =
                    lifecycle::set_autostart(&root, &values[1], true).map_err(CliError::from)?;
                println!("service {} autostart on", entry.name);
                Ok(())
            }
            "disable" => {
                need(values, 2, "usage: fpm service disable <name>")?;
                let entry =
                    lifecycle::set_autostart(&root, &values[1], false).map_err(CliError::from)?;
                println!("service {} autostart off", entry.name);
                Ok(())
            }
            "start" | "stop" | "restart" | "status" | "reset" => Err(CliError::new(
                8,
                "sysmgr unreachable: service lifecycle is owned by sysmgr",
            )),
            other => Err(CliError::usage(format!("unknown service action: {other}"))),
        }
    }
}

fn cmd_system_trust(args: &Args, values: &[String]) -> Result<()> {
    let Some(action) = values.get(1).map(String::as_str) else { return Err(CliError::usage("usage: fpm system trust <list|add|revoke|rotate> ...")); };
    let root = args.root();
    let mut store = fpm_core::trust::TrustStore::load(&root).map_err(CliError::from)?;
    match action {
        "list" => {
            if args.json() {
                println!("{}", serde_json::to_string_pretty(&store).map_err(|error| CliError::new(1, error.to_string()))?);
                return Ok(());
            }
            if let Some(root_key) = &store.root { println!("root: {} epoch={} {}...", root_key.key_id, root_key.epoch, &root_key.public_key[..root_key.public_key.len().min(16)]); }
            for key in &store.keys { println!("key:  {} epoch={} role={} {}...", key.key_id, key.epoch, key.role, &key.public_key[..key.public_key.len().min(16)]); }
            for revoked in &store.revoked { println!("revoked: {} epoch<={}", revoked.key_id, revoked.revoked_epoch); }
            Ok(())
        }
        "add" => {
            need(values, 3, "usage: fpm system trust add <key-id> --key <hex> [--epoch N] [--role package|runtime]")?;
            let public_key = args.flag("key").ok_or_else(|| CliError::usage("--key <hex> is required"))?.to_string();
            let epoch = args.flag("epoch").map(|value| value.parse().unwrap_or(1)).unwrap_or(1);
            let role = args.flag("role").unwrap_or("package").to_string();
            store.upsert(fpm_core::trust::TrustKey { key_id: values[2].clone(), public_key, epoch, role });
            store.save(&root).map_err(CliError::from)?;
            println!("added trust key {}", values[2]);
            Ok(())
        }
        "revoke" => {
            need(values, 3, "usage: fpm system trust revoke <key-id> [--epoch N]")?;
            let epoch = args.flag("epoch").map(|value| value.parse().unwrap_or(0)).unwrap_or(0);
            store.revoke(&values[2], epoch);
            store.save(&root).map_err(CliError::from)?;
            println!("revoked {} (epoch <= {})", values[2], epoch);
            Ok(())
        }
        "rotate" => {
            need(values, 3, "usage: fpm system trust rotate <new-root-public-hex> [--key-id ID] [--epoch N]")?;
            let key_id = args.flag("key-id").unwrap_or("root").to_string();
            let epoch = args.flag("epoch").map(|value| value.parse().unwrap_or(1)).unwrap_or(1);
            store.rotate_root(fpm_core::trust::TrustKey { key_id: key_id.clone(), public_key: values[2].clone(), epoch, role: "root".into() });
            store.save(&root).map_err(CliError::from)?;
            println!("rotated root to {key_id} epoch={epoch}");
            Ok(())
        }
        "revoke-package" => {
            need(values, 3, "usage: fpm system trust revoke-package <sha256>")?;
            let mut revocations = fpm_core::trust::load_revocations(&root).map_err(CliError::from)?;
            let hash = values[2].trim_start_matches("sha256-").to_lowercase();
            if !revocations.packages.iter().any(|package| package.sha256.trim_start_matches("sha256-").eq_ignore_ascii_case(&hash)) { revocations.packages.push(fpm_core::trust::RevokedPackage { sha256: hash, tree_hash: String::new(), manifest_hash: String::new() }); }
            revocations.generation += 1;
            fpm_core::trust::save_revocations(&root, &revocations).map_err(CliError::from)?;
            println!("revoked package {} (generation {})", values[2], revocations.generation);
            Ok(())
        }
        "revocations" => {
            let revocations = fpm_core::trust::load_revocations(&root).map_err(CliError::from)?;
            if args.json() { println!("{}", serde_json::to_string_pretty(&revocations).map_err(|error| CliError::new(1, error.to_string()))?); }
            else {
                println!("generation {} expires {}", revocations.generation, revocations.expires_at);
                for package in &revocations.packages { println!("revoked package {}", package.sha256); }
            }
            Ok(())
        }
        other => Err(CliError::usage(format!("unknown trust action: {other}"))),
    }
}

fn driver_root(args: &Args) -> PathBuf {
    args.root().join("State/drivers/kernel")
}

fn valid_driver_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 16
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn valid_driver_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() < 24
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

fn read_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(tmp, path)
}

fn driver_versions(dir: &Path) -> Vec<String> {
    let mut versions = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.path().is_dir())
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| valid_driver_version(name))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    versions.sort_by(|left, right| {
        match (semver::Version::parse(left), semver::Version::parse(right)) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            _ => left.cmp(right),
        }
    });
    versions
}

fn cmd_driver(args: &Args, values: &[String]) -> Result<()> {
    let root = driver_root(args);
    let Some(action) = values.first().map(String::as_str) else {
        return Err(CliError::usage("usage: fpm driver <list|install|remove|activate|rollback|deactivate|verify>"));
    };
    match action {
        "list" => {
            let filter = values.get(1).map(String::as_str);
            let mut names: Vec<String> = std::fs::read_dir(&root)
                .map(|entries| {
                    entries
                        .filter_map(|entry| entry.ok())
                        .filter(|entry| entry.path().is_dir())
                        .filter_map(|entry| entry.file_name().into_string().ok())
                        .filter(|name| valid_driver_name(name))
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            if names.is_empty() {
                println!("no driver versions installed under {}", root.display());
                return Ok(());
            }
            for name in names {
                if filter.is_some_and(|wanted| wanted != name) {
                    continue;
                }
                let dir = root.join(&name);
                let current = read_text(&dir.join("current")).unwrap_or_default();
                let versions = driver_versions(&dir);
                if args.json() {
                    println!(
                        "{}",
                        serde_json::json!({
                            "name": name,
                            "current": if current.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(current.clone()) },
                            "versions": versions,
                        })
                    );
                } else {
                    println!(
                        "{:<12} current={:<10} versions={}",
                        name,
                        if current.is_empty() { "-" } else { current.as_str() },
                        if versions.is_empty() { "-".into() } else { versions.join(",") }
                    );
                }
            }
            Ok(())
        }
        "install" => {
            need(values, 3, "usage: fpm driver install <file.kmod> <version>")?;
            let source = Path::new(&values[1]);
            let version = values[2].as_str();
            if !valid_driver_version(version) {
                return Err(CliError::usage("invalid driver version"));
            }
            let stem = source.file_stem().and_then(|stem| stem.to_str()).unwrap_or("");
            let name = stem.strip_suffix("_kmod").unwrap_or(stem).trim_end_matches(".kmod").to_string();
            if !valid_driver_name(&name) {
                return Err(CliError::usage("driver file name must be <name>.kmod"));
            }
            let bytes = std::fs::read(source).map_err(CliError::from)?;
            // 与内核装载器同源的最小 ELF 契约：ET_EXEC / x86-64 / ELF64。
            if bytes.len() < 64
                || bytes[0..4] != [0x7f, b'E', b'L', b'F']
                || bytes[4] != 2
                || u16::from_le_bytes([bytes[16], bytes[17]]) != 2
                || u16::from_le_bytes([bytes[18], bytes[19]]) != 62
            {
                return Err(CliError::new(3, "driver is not a static x86-64 ET_EXEC ELF"));
            }
            let dir = root.join(&name).join(version);
            let target = dir.join(format!("{name}.kmod"));
            if target.exists() && !args.boolean("force") {
                return Err(CliError::new(3, format!("{name} {version} already installed (use --force)")));
            }
            std::fs::create_dir_all(&dir).map_err(CliError::from)?;
            std::fs::write(&target, &bytes).map_err(CliError::from)?;
            let hash = fpm_core::sha256_file(&target).map_err(CliError::from)?;
            let meta = format!("version={version}\nsha256={}\n", hex::encode(hash));
            write_atomic(&dir.join("meta"), meta.as_bytes()).map_err(CliError::from)?;
            driver_activate(&root, &name, version)?;
            println!("installed {name} {version} sha256={}", hex::encode(hash));
            Ok(())
        }
        "remove" => {
            need(values, 2, "usage: fpm driver remove <name> [version]")?;
            let name = values[1].as_str();
            if !valid_driver_name(name) {
                return Err(CliError::usage("invalid driver name"));
            }
            let dir = root.join(name);
            let current = read_text(&dir.join("current")).unwrap_or_default();
            match values.get(2) {
                Some(version) => {
                    if !valid_driver_version(version) {
                        return Err(CliError::usage("invalid driver version"));
                    }
                    if current == *version && !args.boolean("force") {
                        return Err(CliError::new(3, format!("{name} {version} is current (activate another version or use --force)")));
                    }
                    std::fs::remove_dir_all(dir.join(version)).map_err(CliError::from)?;
                    if current == *version {
                        let _ = std::fs::remove_file(dir.join("current"));
                        let _ = std::fs::remove_file(dir.join("previous"));
                    }
                    println!("removed {name} {version}");
                }
                None => {
                    if !current.is_empty() && !args.boolean("force") {
                        return Err(CliError::new(3, format!("{name} has current={current} (remove the version or use --force)")));
                    }
                    std::fs::remove_dir_all(&dir).map_err(CliError::from)?;
                    println!("removed {name}");
                }
            }
            Ok(())
        }
        "activate" => {
            need(values, 3, "usage: fpm driver activate <name> <version>")?;
            driver_activate(&root, &values[1], &values[2])?;
            println!("activated {} {}", values[1], values[2]);
            Ok(())
        }
        "deactivate" => {
            need(values, 2, "usage: fpm driver deactivate <name>")?;
            let dir = root.join(&values[1]);
            if !dir.is_dir() {
                return Err(CliError::new(1, format!("driver {} is not installed", values[1])));
            }
            let _ = std::fs::remove_file(dir.join("current"));
            let _ = std::fs::remove_file(dir.join("previous"));
            println!("deactivated {} (kernel falls back to the system image on next boot)", values[1]);
            Ok(())
        }
        "rollback" => {
            need(values, 2, "usage: fpm driver rollback <name>")?;
            let name = values[1].as_str();
            let dir = root.join(name);
            let current = read_text(&dir.join("current")).unwrap_or_default();
            let previous = read_text(&dir.join("previous"))
                .filter(|version| !version.is_empty() && dir.join(version).is_dir());
            let target = previous.or_else(|| {
                driver_versions(&dir)
                    .into_iter()
                    .rev()
                    .find(|version| *version != current)
            });
            let Some(target) = target else {
                return Err(CliError::new(1, format!("no previous version for {name}")));
            };
            driver_activate(&root, name, &target)?;
            println!("rolled back {name}: {current} -> {target}");
            Ok(())
        }
        "verify" => {
            need(values, 2, "usage: fpm driver verify <name> [version]")?;
            let name = values[1].as_str();
            let dir = root.join(name);
            let version = values
                .get(2)
                .cloned()
                .or_else(|| read_text(&dir.join("current")))
                .ok_or_else(|| CliError::new(1, format!("{name} has no current version")))?;
            let file = dir.join(&version).join(format!("{name}.kmod"));
            let expected = read_text(&dir.join(&version).join("meta"))
                .and_then(|meta| {
                    meta.lines()
                        .find_map(|line| line.trim().strip_prefix("sha256=").map(str::to_string))
                })
                .ok_or_else(|| CliError::new(3, format!("{name} {version} has no sha256 metadata")))?;
            let actual = hex::encode(fpm_core::sha256_file(&file).map_err(CliError::from)?);
            if actual != expected {
                return Err(CliError::new(3, format!("{name} {version} checksum mismatch")));
            }
            println!("{name} {version} ok sha256={actual}");
            Ok(())
        }
        other => Err(CliError::usage(format!("unknown driver action: {other}"))),
    }
}

fn driver_activate(root: &Path, name: &str, version: &str) -> Result<()> {
    if !valid_driver_name(name) || !valid_driver_version(version) {
        return Err(CliError::usage("invalid driver name or version"));
    }
    let dir = root.join(name);
    let target = dir.join(version).join(format!("{name}.kmod"));
    if !target.is_file() {
        return Err(CliError::new(1, format!("{name} {version} is not installed")));
    }
    let current = read_text(&dir.join("current")).unwrap_or_default();
    if !current.is_empty() && current != version {
        write_atomic(&dir.join("previous"), current.as_bytes()).map_err(CliError::from)?;
    }
    write_atomic(&dir.join("current"), version.as_bytes()).map_err(CliError::from)?;
    Ok(())
}

fn cmd_refresh(args: &Args, values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm refresh <source-dir> <cache-dir> [--key <hex>]")?;
    let index = refresh_local_index(Path::new(&values[0]), Path::new(&values[1]), 0).map_err(CliError::from)?;
    // 提供 --key 且源内存在 index.sig 时，验证索引签名（repository key）。
    if let Some(hex_key) = args.flag("key") {
        let signature_path = Path::new(&values[0]).join("index.sig");
        if signature_path.is_file() {
            let public = hex::decode(hex_key).map_err(|error| CliError::usage(error.to_string()))?;
            let public: [u8; 32] = public.try_into().map_err(|_| CliError::usage("--key must be 32 bytes"))?;
            let signature = hex::decode(std::fs::read_to_string(&signature_path).map_err(CliError::from)?.trim()).map_err(|_| CliError::new(3, "invalid index.sig hex"))?;
            let signature: [u8; 64] = signature.try_into().map_err(|_| CliError::new(3, "index.sig must be 64 bytes"))?;
            let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(Path::new(&values[0]).join("index.json")).map_err(CliError::from)?).map_err(|error| CliError::usage(error.to_string()))?;
            if !fpm_core::verify_ed25519(&public, &fpm_core::canonical_json(&value), &signature) { return Err(CliError::new(3, "index signature invalid")); }
        }
    }
    println!("refreshed generation {}", index.generation);
    Ok(())
}

fn cmd_delta(args: &Args, values: &[String]) -> Result<()> {
    let Some(action) = values.first() else { return Err(CliError::usage("usage: fpm delta <build|apply> ...")); };
    match action.as_str() {
        "build" => {
            need(values, 4, "usage: fpm delta build <base> <target> <out> --secret <hex32> --key-id <id> [--epoch N]")?;
            let secret = hex::decode(args.flag("secret").ok_or_else(|| CliError::usage("--secret <hex32> is required to sign a delta"))?).map_err(|error| CliError::usage(error.to_string()))?;
            let secret: [u8; 32] = secret.try_into().map_err(|_| CliError::usage("--secret must be 32 bytes"))?;
            use ed25519_dalek::SigningKey;
            let epoch = args.flag("epoch").map(|value| value.parse().unwrap_or(1)).unwrap_or(1);
            let key_id = args.flag("key-id").unwrap_or("local");
            let bytes = delta::build_files(Path::new(&values[1]), Path::new(&values[2]), key_id, epoch, &SigningKey::from_bytes(&secret)).map_err(CliError::from)?;
            std::fs::write(&values[3], bytes).map_err(CliError::from)?;
            println!("delta {} -> {} written to {}", values[1], values[2], values[3]);
            Ok(())
        }
        "apply" => {
            need(values, 3, "usage: fpm delta apply <base-name> <delta-file>")?;
            let outcome = lifecycle::install_delta(&args.root(), &values[1], Path::new(&values[2]), &install_options(args)?).map_err(CliError::from)?;
            println!("applied delta: {} -> {} ({})", values[1], outcome.version, outcome.path.display());
            Ok(())
        }
        other => Err(CliError::usage(format!("unknown delta action: {other}"))),
    }
}

fn cmd_system(args: &Args, values: &[String]) -> Result<()> {
    let Some(action) = values.first() else { return Err(CliError::usage("usage: fpm system <upgrade|rollback|history|check-update> ...")); };
    match action.as_str() {
        "upgrade" => cmd_system_upgrade(args, values),
        "rollback" => Err(CliError::new(8, "system rollback requires A/B slots + bootloader (unavailable); use 'fpm update --rollback <name>' for bundle rollback")),
        "history" => cmd_system_history(args),
        "check-update" => cmd_check_update(args),
        "audit" => cmd_system_audit(args),
        "boot" => cmd_system_boot(args, values),
        "trust" => cmd_system_trust(args, values),
        other => Err(CliError::usage(format!("unknown system action: {other}"))),
    }
}

fn cmd_system_upgrade(args: &Args, values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm system upgrade <desc|fup>")?;
    let root = args.root();
    let path = Path::new(&values[1]);
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default();
    let options = install_options(args)?;
    confirm_transaction(args, &[format!("系统升级 {}", values[1])])?;
    phase(args, "compile ExecutionPlan → verify → execute");
    let count = if extension == "fup" {
        let outcomes = lifecycle::apply_offline_update(&root, path, &options).map_err(CliError::from)?;
        for outcome in &outcomes { println!("upgraded {} to {}", outcome.name, outcome.version); }
        outcomes.len()
    } else {
        let bytes = std::fs::read(path).map_err(CliError::from)?;
        let update: desc::UpdateDesc = serde_json::from_slice(&bytes).map_err(|error| CliError::new(2, format!("invalid system-update.desc: {error}")))?;
        let current = env::var("FORMA_OS_VERSION").unwrap_or_else(|_| update.from.clone());
        let plan = plan::compile(&update, &current).map_err(CliError::from)?;
        let parent = path.parent().unwrap_or(Path::new("."));
        let outcome = plan::execute(&root, &plan, parent, &options).map_err(CliError::from)?;
        for name in &outcome.installed { println!("upgraded {name}"); }
        outcome.installed.len()
    };
    println!("system upgrade {} applied ({} component(s))", values[1], count);
    Ok(())
}

fn cmd_system_history(args: &Args) -> Result<()> {
    let path = args.root().join("Config/fpm/history.log");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            if args.json() {
                let items: Vec<serde_json::Value> = text.lines().filter(|line| !line.trim().is_empty()).filter_map(|line| serde_json::from_str(line).ok()).collect();
                println!("{}", serde_json::to_string_pretty(&items).map_err(|error| CliError::new(1, error.to_string()))?);
            } else {
                for line in text.lines() { println!("{line}"); }
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => { if args.json() { println!("[]"); } else { println!("(no upgrade history)"); } Ok(()) }
        Err(error) => Err(error.into()),
    }
}

fn cmd_system_audit(args: &Args) -> Result<()> {
    let report = audit::verify(&args.root()).map_err(CliError::from)?;
    println!("audit chain ok: {} record(s), head={}", report.records, report.head);
    Ok(())
}

fn cmd_system_boot(args: &Args, values: &[String]) -> Result<()> {
    need(values, 2, "usage: fpm system boot status")?;
    if values[1] != "status" { return Err(CliError::usage("usage: fpm system boot status")); }
    let path = args.root().join("Config/fpm/boot.state");
    let state: serde_json::Value = std::fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| serde_json::json!({ "active": "A", "pending": serde_json::Value::Null, "previous": "B", "attempts": 0, "max_attempts": 3 }));
    println!("{}", serde_json::to_string_pretty(&state).map_err(|error| CliError::new(1, error.to_string()))?);
    Ok(())
}

fn cmd_check_update(args: &Args) -> Result<()> {
    let arch = args.flag("arch").unwrap_or("x86_64");
    let installed = lifecycle::list(&args.root()).map_err(CliError::from)?;
    let mut updates: Vec<serde_json::Value> = Vec::new();
    if let Some(index_path) = args.flag("index") {
        let index: fpm_core::SourceIndex = serde_json::from_str(&std::fs::read_to_string(index_path).map_err(CliError::from)?).map_err(|error| CliError::usage(error.to_string()))?;
        fpm_core::validate_source_index(&index).map_err(CliError::from)?;
        for entry in &installed {
            let candidate = index.packages.iter().filter(|package| package.bundle_id == entry.bundle_id && package.arch == arch).max_by(|left, right| left.version.cmp(&right.version));
            if let Some(package) = candidate { if package.version.as_str() > entry.version.as_str() { updates.push(serde_json::json!({ "name": entry.name, "from": entry.version, "to": package.version })); } }
        }
    } else {
        let sources = lifecycle::load_source_indexes(&args.root()).map_err(CliError::from)?;
        let refs: Vec<(u32, &fpm_core::SourceIndex)> = sources.iter().map(|entry| (entry.priority, &entry.index)).collect();
        for entry in &installed {
            if let Some(selected) = fpm_core::resolver::select_source_package(&refs, &entry.bundle_id, arch, "*", args.boolean("security-updates")) {
                if selected.package.version.as_str() > entry.version.as_str() { updates.push(serde_json::json!({ "name": entry.name, "from": entry.version, "to": selected.package.version })); }
            }
        }
    }
    if args.json() { println!("{}", serde_json::to_string_pretty(&updates).map_err(|error| CliError::new(1, error.to_string()))?); }
    else { for update in &updates { println!("{} {} -> {}", update["name"], update["from"], update["to"]); } }
    Ok(())
}

// 便捷：给 registry::Entry 补一个 arch 访问（registry 不含 arch，占位为 x86_64）。

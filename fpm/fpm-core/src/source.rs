use std::{io, path::PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SourceConfig { pub name: String, pub source_type: String, pub location: String, pub priority: u32, pub channel: String, pub arch: String, pub enabled: bool }

pub fn parse_sources_conf(text: &str) -> io::Result<Vec<SourceConfig>> {    let mut result = Vec::new();
    let mut current: Option<SourceConfig> = None;
    for (line_no, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        if let Some(name) = line.strip_prefix("[source \"").and_then(|v| v.strip_suffix("\"]")) {
            if let Some(source) = current.take() { result.push(source); }
            current = Some(SourceConfig { name: name.into(), source_type: String::new(), location: String::new(), priority: u32::MAX, channel: "stable".into(), arch: String::new(), enabled: true });
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("invalid sources.conf line {}", line_no + 1)))?;
        let source = current.as_mut().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "source property before stanza"))?;
        let value = value.trim().trim_matches('"');
        match key.trim() {
            "type" => source.source_type = value.into(),
            "path" | "url" => source.location = value.into(),
            "priority" => source.priority = value.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid priority"))?,
            "channel" => source.channel = value.into(),
            "arch" => source.arch = value.into(),
            "enabled" => source.enabled = value.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid enabled"))?,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown source field {key}"))),
        }
    }
    if let Some(source) = current { result.push(source); }
    let mut names = std::collections::HashSet::new();
    for source in &result {
        if !names.insert(source.name.clone()) { return Err(io::Error::new(io::ErrorKind::InvalidData, "duplicate source name")); }
        if source.name.is_empty() || source.name.len() > 63 || !source.name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')) || !matches!(source.source_type.as_str(), "local" | "remote" | "preinstalled") || source.location.is_empty() || source.priority == u32::MAX || source.channel.is_empty() || source.arch.is_empty() { return Err(io::Error::new(io::ErrorKind::InvalidData, format!("incomplete source {}", source.name))); }
        if source.source_type == "remote" && !source.location.starts_with("https://") { return Err(io::Error::new(io::ErrorKind::InvalidData, "remote source must use HTTPS")); }
        if source.source_type == "local" && PathBuf::from(&source.location).as_os_str().is_empty() { return Err(io::Error::new(io::ErrorKind::InvalidData, "empty local path")); }
    }
    Ok(result)
}

/// 序列化 `sources.conf`（`fpm add-source`/`remove-source`/`source set` 写回用）。
pub fn render_sources_conf(sources: &[SourceConfig]) -> String {
    let mut out = String::new();
    for source in sources {
        out.push_str(&format!("[source \"{}\"]\n", source.name));
        out.push_str(&format!("type = {}\n", source.source_type));
        let location_key = if source.source_type == "remote" { "url" } else { "path" };
        out.push_str(&format!("{} = {}\n", location_key, source.location));
        out.push_str(&format!("priority = {}\n", source.priority));
        out.push_str(&format!("channel = {}\n", source.channel));
        out.push_str(&format!("arch = {}\n", source.arch));
        out.push_str(&format!("enabled = {}\n\n", source.enabled));
    }
    out
}

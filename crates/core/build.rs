use std::path::Path;

fn clean_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("canary-v")
        .or_else(|| trimmed.strip_prefix('v'))
        .unwrap_or(trimmed)
        .trim();
    if stripped.is_empty() || stripped.contains('\n') || stripped.contains('\r') {
        None
    } else {
        Some(stripped.to_string())
    }
}

fn read_tauri_version(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escape = false;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            if depth == 1 && text[i..].starts_with("\"version\"") {
                let after_key = &text[i + "\"version\"".len()..];
                let trimmed = after_key.trim_start();
                if let Some(after_colon) = trimmed.strip_prefix(':') {
                    let after_colon = after_colon.trim_start();
                    if let Some(rest) = after_colon.strip_prefix('"')
                        && let Some(end) = rest.find('"')
                    {
                        return clean_version(&rest[..end]);
                    }
                }
            }
            in_str = true;
        } else if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
        }
        i += 1;
    }
    None
}

fn main() {
    println!("cargo:rerun-if-env-changed=P2PCLI_APP_VERSION");
    println!("cargo:rerun-if-env-changed=CANARY_VERSION_OVERRIDE");
    let tauri_conf = Path::new("../../app/src-tauri/tauri.conf.json");
    println!("cargo:rerun-if-changed={}", tauri_conf.display());

    let resolved = std::env::var("P2PCLI_APP_VERSION")
        .ok()
        .and_then(|v| clean_version(&v))
        .or_else(|| {
            std::env::var("CANARY_VERSION_OVERRIDE")
                .ok()
                .and_then(|v| clean_version(&v))
        })
        .or_else(|| read_tauri_version(tauri_conf))
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

    println!("cargo:rustc-env=P2PCLI_BUILD_VERSION={resolved}");
}

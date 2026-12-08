//! 解析命令行、剪贴板与配对邀请文本里的各种连接目标和配对密码：
//! - 9 位设备码（`353327342`、`353-327-342`、`353 327 342`）
//! - `p2pcli://pair?code=...&pw=...&id=...&name=...` 配对链接
//! - `p2pcli://connect?id=...&hints=...&relay=...&pw=...` 自包含连接票据
//! - 「复制双码」或「一键复制口令」生成的中文/英文文本（如 `设备ID：353327342    设备验证码：UDG24B`）
//! - 紧凑单行配对格式（如 `353-327-342/UDG24B`、`353327342 UDG24B`）
//! - 64 位十六进制设备公钥（局域网/直连）或 `<公钥>@<ip:端口>[,...]`

use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use iroh::{EndpointAddr, EndpointId};
use url::Url;

use crate::rendezvous::{normalize_code, parse_server};
use crate::ticket::{is_connect_ticket, parse_connect_ticket};

const MAX_PASSCODE_INPUT_LEN: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectTarget {
    Code(String),
    Ticket(String),
    Endpoint(EndpointId),
    Addr(EndpointAddr),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedConnectTarget {
    pub target: ConnectTarget,
    pub password: Option<String>,
    pub label: Option<String>,
}

/// 判断目标字符串是否带有内嵌票据、配对口令或直连地址，需要直接建立连接而非查历史别名
pub fn looks_like_direct_connect_input(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_connect_ticket(trimmed) || extract_pair_link(trimmed).is_some() {
        return true;
    }
    if trimmed.contains('@') && parse_server(trimmed).is_ok() {
        return true;
    }
    parse_labeled_or_inline(trimmed).is_some()
}

/// 构造 `p2pcli://pair?...` 配对链接（与桌面端 `pairLink.ts` 对齐）
pub fn build_pair_link(code: Option<&str>, password: &str, endpoint_id: &str, name: &str) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    if let Some(c) = code.and_then(normalize_code) {
        ser.append_pair("code", &c);
    }
    ser.append_pair("pw", password.trim());
    ser.append_pair("id", endpoint_id.trim());
    ser.append_pair("name", name.trim());
    format!("p2pcli://pair?{}", ser.finish())
}

/// 格式化 9 位设备码为 `123-456-789`
pub fn format_code_dashes(code: &str) -> String {
    let digits: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 9 {
        format!("{}-{}-{}", &digits[0..3], &digits[3..6], &digits[6..9])
    } else {
        code.trim().to_string()
    }
}

/// 解析用户或 AI 传入的连接目标与可选内嵌配对密码
pub fn parse_connect_target(raw: &str) -> Result<ParsedConnectTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("请填写设备码、连接票据、配对口令或设备公钥");
    }

    if is_connect_ticket(trimmed) {
        let ticket = parse_connect_ticket(trimmed)?;
        return Ok(ParsedConnectTarget {
            target: ConnectTarget::Ticket(trimmed.to_string()),
            password: ticket.password,
            label: ticket.name,
        });
    }

    if let Some(pair_url) = extract_pair_link(trimmed) {
        return parse_pair_link(pair_url);
    }

    if let Some(parsed) = parse_labeled_or_inline(trimmed) {
        return Ok(parsed);
    }

    if let Some(code) = normalize_code(trimmed) {
        return Ok(ParsedConnectTarget {
            target: ConnectTarget::Code(code.clone()),
            password: None,
            label: Some(format_code_dashes(&code)),
        });
    }

    if trimmed.len() == 64
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(id) = EndpointId::from_str(trimmed)
    {
        return Ok(ParsedConnectTarget {
            target: ConnectTarget::Endpoint(id),
            password: None,
            label: Some(trimmed[..8].to_string()),
        });
    }

    if trimmed.contains('@')
        && let Ok(addr) = parse_server(trimmed)
    {
        let short = addr.id.to_string();
        return Ok(ParsedConnectTarget {
            target: ConnectTarget::Addr(addr),
            password: None,
            label: Some(short[..8.min(short.len())].to_string()),
        });
    }

    bail!("无法识别的连接目标：{trimmed}（支持 9 位设备码、p2pcli://pair、p2pcli://connect、双码口令文本、64 位公钥或 公钥@IP:端口）")
}

fn is_link_boundary(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\''
                | '`'
                | '<'
                | '>'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '，'
                | '。'
                | '；'
                | '、'
                | '：'
                | '！'
                | '？'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '“'
                | '”'
                | '‘'
                | '’'
        )
}

fn extract_pair_link(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("p2pcli://pair")?;
    let rest = &text[idx..];
    let after = &rest["p2pcli://pair".len()..];
    if !after.starts_with('?') && !after.starts_with('/') {
        return None;
    }
    let end = rest.find(is_link_boundary).unwrap_or(rest.len());
    Some(&rest[..end])
}

fn parse_pair_link(raw_url: &str) -> Result<ParsedConnectTarget> {
    let url = Url::parse(raw_url).context("配对链接格式不对")?;
    if !url.scheme().eq_ignore_ascii_case("p2pcli") {
        bail!("不是 P2PCLI 配对链接");
    }
    let host = url.host_str().unwrap_or("");
    let path = url.path().trim_matches('/');
    if !host.eq_ignore_ascii_case("pair") && !(host.is_empty() && path.eq_ignore_ascii_case("pair")) {
        bail!("不是 P2PCLI 配对链接");
    }
    let mut code: Option<String> = None;
    let mut id: Option<EndpointId> = None;
    let mut pw: Option<String> = None;
    let mut name: Option<String> = None;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "code" => {
                let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
                if digits.len() == 9 {
                    code = Some(digits);
                }
            }
            "id" => {
                let t = v.trim();
                if let Ok(parsed_id) = EndpointId::from_str(t) {
                    id = Some(parsed_id);
                }
            }
            "pw" => {
                let t = v.trim();
                if !t.is_empty() {
                    pw = Some(t.to_string());
                }
            }
            "name" => {
                let t = v.trim();
                if !t.is_empty() {
                    name = Some(t.to_string());
                }
            }
            _ => {}
        }
    }
    if let Some(c) = code {
        let label = name.or_else(|| Some(format_code_dashes(&c)));
        return Ok(ParsedConnectTarget {
            target: ConnectTarget::Code(c),
            password: pw,
            label,
        });
    }
    if let Some(ep) = id {
        let ep_str = ep.to_string();
        let label = name.or_else(|| Some(ep_str[..8.min(ep_str.len())].to_string()));
        return Ok(ParsedConnectTarget {
            target: ConnectTarget::Endpoint(ep),
            password: pw,
            label,
        });
    }
    Err(anyhow!("配对链接里缺少有效的 9 位设备码或设备公钥"))
}

fn parse_labeled_or_inline(trimmed: &str) -> Option<ParsedConnectTarget> {
    if trimmed.is_empty() || trimmed.len() > MAX_PASSCODE_INPUT_LEN {
        return None;
    }
    let lower_preview = trimmed.to_ascii_lowercase();
    if lower_preview.contains("p2pcli://relay") || lower_preview.contains("p2pcli://connect") {
        return None;
    }

    if let Some(code) = scan_labeled_code(trimmed) {
        let pw = scan_labeled_password(trimmed);
        return Some(ParsedConnectTarget {
            label: Some(format_code_dashes(&code)),
            target: ConnectTarget::Code(code),
            password: pw,
        });
    }

    if !trimmed.contains(['\r', '\n']) && !lower_preview.contains("http://") && !lower_preview.contains("https://") {
        return parse_inline_pair(trimmed);
    }

    None
}

fn match_label_at<'a>(text: &'a str, idx: usize, labels: &[&str]) -> Option<&'a str> {
    if idx > 0
        && let Some(prev) = text[..idx].chars().next_back()
        && (prev.is_ascii_alphanumeric() || prev == '_')
    {
        return None;
    }
    let slice = &text[idx..];
    for &label in labels {
        if let Some(after) = strip_prefix_ignore_ascii_case(slice, label) {
            let after_ws = after.trim_start_matches([' ', '\t']);
            if let Some(rest) = after_ws.strip_prefix(':').or_else(|| after_ws.strip_prefix('：')) {
                return Some(rest);
            }
        }
    }
    None
}

fn strip_prefix_ignore_ascii_case<'a>(haystack: &'a str, prefix: &str) -> Option<&'a str> {
    if haystack.len() < prefix.len() {
        return None;
    }
    let head = haystack.get(..prefix.len())?;
    let matches = head.chars().zip(prefix.chars()).all(|(a, b)| {
        if a.is_ascii() && b.is_ascii() {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    });
    matches.then_some(&haystack[prefix.len()..])
}

fn scan_labeled_code(text: &str) -> Option<String> {
    const LABELS: &[&str] = &[
        "device code",
        "device id",
        "设备 id",
        "设备id",
        "设备码",
        "连接码",
        "code",
    ];
    for (idx, _) in text.char_indices() {
        let Some(after_colon) = match_label_at(text, idx, LABELS) else {
            continue;
        };
        let rest = after_colon.trim_start_matches([' ', '\t']);
        let mut digits = String::new();
        let mut consumed_bytes = 0usize;
        let mut too_many = false;
        for (i, ch) in rest.char_indices() {
            if ch.is_ascii_digit() {
                if digits.len() == 9 {
                    too_many = true;
                    break;
                }
                digits.push(ch);
                consumed_bytes = i + ch.len_utf8();
            } else if matches!(ch, ' ' | '\t' | '-') && !digits.is_empty() && digits.len() < 9 {
                consumed_bytes = i + ch.len_utf8();
            } else {
                break;
            }
        }
        if too_many || digits.len() != 9 {
            continue;
        }
        let trailing = &rest[consumed_bytes..];
        if trailing.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            continue;
        }
        return Some(digits);
    }
    None
}

fn scan_labeled_password(text: &str) -> Option<String> {
    const LABELS: &[&str] = &[
        "verification code",
        "pairing password",
        "设备验证码",
        "配对密码",
        "连接密码",
        "passcode",
        "password",
        "验证码",
        "密码",
        "pw",
    ];
    for (idx, _) in text.char_indices() {
        let Some(after_colon) = match_label_at(text, idx, LABELS) else {
            continue;
        };
        let rest = after_colon.trim_start_matches([' ', '\t']);
        let pw: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .collect();
        if (4..=32).contains(&pw.len()) && !pw.chars().all(|c| matches!(c, '.' | '_' | '-')) {
            return Some(pw);
        }
    }
    None
}

fn parse_inline_pair(trimmed: &str) -> Option<ParsedConnectTarget> {
    let mut digits = String::new();
    let mut idx_after_code = 0usize;
    for (i, ch) in trimmed.char_indices() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            idx_after_code = i + ch.len_utf8();
            if digits.len() == 9 {
                break;
            }
        } else if matches!(ch, '-' | ' ') && matches!(digits.len(), 3 | 6) {
            continue;
        } else {
            return None;
        }
    }
    if digits.len() != 9 {
        return None;
    }
    let rest = &trimmed[idx_after_code..];
    // 第 9 位数字后面紧跟数字则不是 9 位设备码
    if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let after_sep = if let Some(r) = rest.strip_prefix(|c: char| matches!(c, '/' | ',' | ':' | '：' | '|')) {
        r.trim_start_matches([' ', '\t'])
    } else if rest.starts_with([' ', '\t']) {
        let ws_trimmed = rest.trim_start_matches([' ', '\t']);
        if let Some(r) = ws_trimmed.strip_prefix(|c: char| matches!(c, '/' | ',' | ':' | '：' | '|')) {
            r.trim_start_matches([' ', '\t'])
        } else {
            ws_trimmed
        }
    } else {
        return None;
    };
    if after_sep.is_empty()
        || !(4..=32).contains(&after_sep.len())
        || !after_sep.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        || after_sep.chars().all(|c| matches!(c, '.' | '_' | '-'))
    {
        return None;
    }
    Some(ParsedConnectTarget {
        label: Some(format_code_dashes(&digits)),
        target: ConnectTarget::Code(digits),
        password: Some(after_sep.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ame1857_invite_and_passcode_formats() {
        let ame = parse_connect_target("设备ID：353327342    设备验证码：UDG24B").unwrap();
        assert_eq!(ame.target, ConnectTarget::Code("353327342".into()));
        assert_eq!(ame.password.as_deref(), Some("UDG24B"));

        let multiline = parse_connect_target("P2PCLI 连接口令\n设备码: 123-456-789\n密码: ankab7").unwrap();
        assert_eq!(multiline.target, ConnectTarget::Code("123456789".into()));
        assert_eq!(multiline.password.as_deref(), Some("ankab7"));

        let en = parse_connect_target("Device ID: 123 456 789\nVerification code: XyZ789").unwrap();
        assert_eq!(en.target, ConnectTarget::Code("123456789".into()));
        assert_eq!(en.password.as_deref(), Some("XyZ789"));

        let inline_slash = parse_connect_target("353-327-342/UDG24B").unwrap();
        assert_eq!(inline_slash.target, ConnectTarget::Code("353327342".into()));
        assert_eq!(inline_slash.password.as_deref(), Some("UDG24B"));

        let inline_space = parse_connect_target("353327342 UDG24B").unwrap();
        assert_eq!(inline_space.target, ConnectTarget::Code("353327342".into()));
        assert_eq!(inline_space.password.as_deref(), Some("UDG24B"));

        let bare = parse_connect_target("353 327 342").unwrap();
        assert_eq!(bare.target, ConnectTarget::Code("353327342".into()));
        assert_eq!(bare.password, None);
    }

    #[test]
    fn parses_pair_link_ticket_endpoint_and_addr() {
        let id = iroh::SecretKey::generate().public();
        let pair = build_pair_link(Some("353327342"), "UDG24B", &id.to_string(), "Win10");
        let parsed = parse_connect_target(&format!("点这里连 {pair} 即可")).unwrap();
        assert_eq!(parsed.target, ConnectTarget::Code("353327342".into()));
        assert_eq!(parsed.password.as_deref(), Some("UDG24B"));
        assert_eq!(parsed.label.as_deref(), Some("Win10"));

        let ticket = format!("p2pcli://connect?id={id}&hints=127.0.0.1:7000&pw=secret1&name=Dev&v=1");
        let parsed_ticket = parse_connect_target(&ticket).unwrap();
        assert_eq!(parsed_ticket.target, ConnectTarget::Ticket(ticket));
        assert_eq!(parsed_ticket.password.as_deref(), Some("secret1"));
        assert_eq!(parsed_ticket.label.as_deref(), Some("Dev"));

        let parsed_ep = parse_connect_target(&id.to_string()).unwrap();
        assert_eq!(parsed_ep.target, ConnectTarget::Endpoint(id));
        assert_eq!(parsed_ep.password, None);

        let parsed_addr = parse_connect_target(&format!("{id}@127.0.0.1:7000")).unwrap();
        assert!(matches!(parsed_addr.target, ConnectTarget::Addr(_)));
    }

    #[test]
    fn rejects_invalid_and_oversized_codes() {
        assert!(parse_connect_target("").is_err());
        assert!(parse_connect_target("设备ID：1234567890 设备验证码：abcd12").is_err());
        assert!(parse_connect_target("353-327-342 bad$pw").is_err());
        assert!(parse_connect_target("353-327-342 one two").is_err());
        assert!(parse_connect_target("35332734").is_err());
        assert!(parse_connect_target("not a device").is_err());
    }
}

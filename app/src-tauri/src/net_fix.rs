//! 操作系统层面 IPv6 诊断与「真一键修复」：严格桌面隔离，保证 Android ARM64 编译零警告。

use p2pcli_core::diag::OsIpv6Status;
use p2pcli_core::net_env::InterfaceDiag;
use serde::Serialize;

/// 系统一键修复 IPv6 执行结果
#[derive(Debug, Clone, Serialize)]
pub struct OsFixResult {
    pub ok: bool,
    pub needs_reboot: bool,
    pub applied_steps: Vec<String>,
    pub message: String,
    pub manual_command: Option<String>,
}

/// 精确检查当前操作系统 IPv6 配置状态（补充 core 的基础网卡判断）
pub async fn inspect_os_ipv6(interfaces: &[InterfaceDiag]) -> OsIpv6Status {
    #[cfg(mobile)]
    {
        let _ = interfaces;
        OsIpv6Status {
            os: if cfg!(target_os = "android") {
                "android"
            } else {
                "ios"
            },
            state: "unsupported",
            can_auto_fix: false,
            issues: Vec::new(),
            detail: "移动端由系统统一管理网络协议栈，无需本机修复".to_string(),
        }
    }
    #[cfg(desktop)]
    {
        let fallback = p2pcli_core::diag::baseline_os_ipv6(interfaces);
        let ifaces = interfaces.to_vec();
        tokio::task::spawn_blocking(move || inspect_os_ipv6_sync(&ifaces, fallback))
            .await
            .unwrap_or_else(|_| p2pcli_core::diag::baseline_os_ipv6(interfaces))
    }
}

/// 执行系统级 IPv6 一键修复
pub async fn repair_os_ipv6() -> Result<OsFixResult, String> {
    #[cfg(mobile)]
    {
        Err(crate::MOBILE_UNSUPPORTED.into())
    }
    #[cfg(desktop)]
    {
        tokio::task::spawn_blocking(repair_os_ipv6_sync)
            .await
            .map_err(|e| format!("执行修复任务失败：{e}"))?
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn pick_primary_physical_iface(interfaces: &[InterfaceDiag]) -> Option<&InterfaceDiag> {
    interfaces
        .iter()
        .find(|i| i.is_default && !i.is_tun && i.overlay_kind.is_none())
        .or_else(|| {
            interfaces
                .iter()
                .find(|i| !i.is_tun && i.overlay_kind.is_none() && (i.gateway_v4.is_some() || i.gateway_v6.is_some()))
        })
        .or_else(|| interfaces.iter().find(|i| !i.is_tun && i.overlay_kind.is_none()))
}

#[cfg(any(target_os = "macos", test))]
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacIpv6Mode {
    Automatic,
    LinkLocalOnly,
    Off,
    Manual,
    Unknown,
}

#[cfg(any(target_os = "macos", test))]
#[allow(dead_code)]
fn parse_macos_networksetup_info(output: &str) -> MacIpv6Mode {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("IPv6:") {
            let lower = val.trim().to_ascii_lowercase();
            return if lower.contains("automatic") {
                MacIpv6Mode::Automatic
            } else if lower.contains("link-local") {
                MacIpv6Mode::LinkLocalOnly
            } else if lower == "off" {
                MacIpv6Mode::Off
            } else if lower.contains("manual") {
                MacIpv6Mode::Manual
            } else {
                MacIpv6Mode::Unknown
            };
        }
    }
    MacIpv6Mode::Unknown
}

#[cfg(any(target_os = "macos", test))]
#[allow(dead_code)]
fn parse_macos_service_for_device(service_order_output: &str, device: &str) -> Option<String> {
    let mut current_service: Option<String> = None;
    let needle = format!("Device: {device}");
    for line in service_order_output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('(')
            && let Some(idx) = trimmed.find(')')
        {
            let rest = trimmed[idx + 1..].trim();
            if !rest.starts_with("Hardware Port:") && !rest.is_empty() {
                current_service = Some(rest.to_string());
            }
        }
        if trimmed.contains(&needle) && trimmed.contains("Hardware Port:") {
            return current_service;
        }
    }
    None
}

#[cfg(any(target_os = "macos", test))]
#[allow(dead_code)]
fn is_safe_service_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '/' | '.' | '(' | ')'))
}

#[cfg(any(target_os = "windows", test))]
#[allow(dead_code)]
fn parse_disabled_components_reg(output: &str) -> Option<u32> {
    for line in output.lines() {
        if !line.contains("DisabledComponents") {
            continue;
        }
        let token = line.split_whitespace().last()?;
        if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
            return u32::from_str_radix(hex, 16).ok();
        }
        if let Ok(dec) = token.parse::<u32>() {
            return Some(dec);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn inspect_os_ipv6_sync(interfaces: &[InterfaceDiag], fallback: OsIpv6Status) -> OsIpv6Status {
    let Ok(order_out) = std::process::Command::new("networksetup")
        .arg("-listnetworkserviceorder")
        .output()
    else {
        return fallback;
    };
    let order_text = String::from_utf8_lossy(&order_out.stdout);
    let device = pick_primary_physical_iface(interfaces)
        .map(|i| i.system_name.as_str())
        .unwrap_or("en0");
    let Some(service) = parse_macos_service_for_device(&order_text, device) else {
        return fallback;
    };
    let Ok(info_out) = std::process::Command::new("networksetup")
        .args(["-getinfo", &service])
        .output()
    else {
        return fallback;
    };
    let info_text = String::from_utf8_lossy(&info_out.stdout);
    match parse_macos_networksetup_info(&info_text) {
        MacIpv6Mode::Off => OsIpv6Status {
            os: "macos",
            state: "disabled",
            can_auto_fix: is_safe_service_name(&service),
            issues: vec![format!("网络服务「{service}」（{device}）当前 IPv6 为关闭（Off）")],
            detail: format!("macOS 服务 {service} 的 IPv6 模式为 Off，需要切换为 Automatic"),
        },
        MacIpv6Mode::LinkLocalOnly => OsIpv6Status {
            os: "macos",
            state: "link_local_only",
            can_auto_fix: is_safe_service_name(&service),
            issues: vec![format!("网络服务「{service}」（{device}）当前 IPv6 设为「仅本地链接（Link-local only）」")],
            detail: format!("macOS 服务 {service} 当前仅启用本地链接 IPv6，不会获取路由器下发的公网地址"),
        },
        MacIpv6Mode::Automatic => OsIpv6Status {
            os: "macos",
            state: "ok",
            can_auto_fix: false,
            issues: Vec::new(),
            detail: format!("macOS 网络服务「{service}」IPv6 已设置为自动（Automatic）"),
        },
        MacIpv6Mode::Manual => OsIpv6Status {
            os: "macos",
            state: "ok",
            can_auto_fix: false,
            issues: Vec::new(),
            detail: format!("macOS 网络服务「{service}」IPv6 当前为手动配置（Manual）"),
        },
        MacIpv6Mode::Unknown => fallback,
    }
}

#[cfg(target_os = "macos")]
fn repair_os_ipv6_sync() -> Result<OsFixResult, String> {
    let order_out = std::process::Command::new("networksetup")
        .arg("-listnetworkserviceorder")
        .output()
        .map_err(|e| format!("读取 macOS 网络服务列表失败：{e}"))?;
    let order_text = String::from_utf8_lossy(&order_out.stdout);
    let diags = p2pcli_core::net_env::snapshot_current_interfaces();
    let device = pick_primary_physical_iface(&diags)
        .map(|i| i.system_name.as_str())
        .unwrap_or("en0");
    let service = parse_macos_service_for_device(&order_text, device)
        .or_else(|| parse_macos_service_for_device(&order_text, "en0"))
        .ok_or_else(|| format!("未找到物理网卡 {device} 对应的 macOS 网络服务"))?;
    if !is_safe_service_name(&service) {
        return Err("网络服务名包含非法字符，请到系统设置手动切换 IPv6 为「自动」".into());
    }

    let direct = std::process::Command::new("networksetup")
        .args(["-setv6automatic", &service])
        .output();
    let mut used_admin = false;
    let direct_ok = direct.as_ref().is_ok_and(|o| o.status.success());
    if !direct_ok {
        let cmd = format!("networksetup -setv6automatic '{service}'");
        let osa = format!(
            "do shell script \"{}\" with administrator privileges",
            cmd.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let out = std::process::Command::new("osascript")
            .args(["-e", &osa])
            .output()
            .map_err(|e| format!("拉起管理员授权失败：{e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Ok(OsFixResult {
                ok: false,
                needs_reboot: false,
                applied_steps: Vec::new(),
                message: if err.is_empty() {
                    "已取消管理员授权，未能修改系统 IPv6 配置".to_string()
                } else {
                    format!("修改 macOS IPv6 失败：{err}")
                },
                manual_command: Some(format!("sudo networksetup -setv6automatic \"{service}\"")),
            });
        }
        used_admin = true;
    }

    let verify = std::process::Command::new("networksetup")
        .args(["-getinfo", &service])
        .output();
    let confirmed = verify
        .as_ref()
        .is_ok_and(|o| parse_macos_networksetup_info(&String::from_utf8_lossy(&o.stdout)) == MacIpv6Mode::Automatic);

    Ok(OsFixResult {
        ok: confirmed,
        needs_reboot: false,
        applied_steps: vec![format!(
            "已将「{service}」的 IPv6 配置切换为自动（Automatic）{}",
            if used_admin { "（经管理员授权）" } else { "" }
        )],
        message: if confirmed {
            format!("已修复：macOS「{service}」已开启 IPv6 自动获取，正在重新体检验证")
        } else {
            format!("已执行切换命令，若仍未生效请到 系统设置 → 网络 → {service} 确认 IPv6 为「自动」")
        },
        manual_command: Some(format!("sudo networksetup -setv6automatic \"{service}\"")),
    })
}

#[cfg(target_os = "windows")]
fn hidden_cmd(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(target_os = "windows")]
fn inspect_os_ipv6_sync(_interfaces: &[InterfaceDiag], fallback: OsIpv6Status) -> OsIpv6Status {
    let mut issues = Vec::new();
    let mut disabled = false;

    if let Ok(out) = hidden_cmd("reg")
        .args([
            "query",
            r"HKLM\SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters",
            "/v",
            "DisabledComponents",
        ])
        .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(val) = parse_disabled_components_reg(&text)
            && val != 0
        {
            if (val & 0xFF) == 0xFF || (val & 0x10) != 0 {
                disabled = true;
                issues.push(format!(
                    "注册表 Tcpip6\\Parameters\\DisabledComponents = 0x{val:x}（禁用了系统或非隧道网卡 IPv6）"
                ));
            } else if (val & 0x20) != 0 {
                issues.push(format!(
                    "注册表 DisabledComponents = 0x{val:x}（系统被设为 IPv4 优先于 IPv6）"
                ));
            }
        }
    }

    if let Ok(out) = hidden_cmd("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and -not $_.Virtual } | ForEach-Object { $b = Get-NetAdapterBinding -Name $_.Name -ComponentID ms_tcpip6 -ErrorAction SilentlyContinue; if ($b -and -not $b.Enabled) { $_.Name } }",
        ])
        .output()
        && out.status.success()
    {
        let names: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        if !names.is_empty() {
            disabled = true;
            issues.push(format!("物理网卡未勾选 IPv6（ms_tcpip6）：{}", names.join("、")));
        }
    }

    if let Ok(out) = hidden_cmd("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-NetFirewallRule -Direction Inbound -Enabled True -Action Block -ErrorAction SilentlyContinue | Get-NetFirewallPortFilter -ErrorAction SilentlyContinue | Where-Object { $_.Protocol -eq 'ICMPv6' -and ($_.IcmpType -eq '134' -or $_.IcmpType -eq 'Any') } | Measure-Object | Select-Object -ExpandProperty Count",
        ])
        .output()
        && out.status.success()
        && String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().unwrap_or(0) > 0
    {
        issues.push("Windows 防火墙存在拦截入站 ICMPv6 路由通告（RA 134）的规则，可能无法自动分配 IPv6".to_string());
    }

    if !issues.is_empty() {
        return OsIpv6Status {
            os: "windows",
            state: if disabled { "disabled" } else { "ok" },
            can_auto_fix: true,
            detail: issues.join("；"),
            issues,
        };
    }

    if fallback.state == "disabled" {
        return fallback;
    }

    OsIpv6Status {
        os: "windows",
        state: "ok",
        can_auto_fix: false,
        issues: Vec::new(),
        detail: "Windows IPv6 注册表、网卡绑定与 ICMPv6 RA 均正常".to_string(),
    }
}

#[cfg(target_os = "windows")]
fn repair_os_ipv6_sync() -> Result<OsFixResult, String> {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let script_path = dir.join(format!("p2pcli-ipv6-fix-{pid}.ps1"));
    let report_path = dir.join(format!("p2pcli-ipv6-fix-{pid}.txt"));
    let _ = std::fs::remove_file(&report_path);

    let script = format!(
        r#"$ErrorActionPreference = 'Continue'
$steps = New-Object System.Collections.Generic.List[string]
$reboot = '0'
$regPath = 'HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters'
if (Test-Path $regPath) {{
  $cur = (Get-ItemProperty -Path $regPath -Name DisabledComponents -ErrorAction SilentlyContinue).DisabledComponents
  if ($null -ne $cur -and $cur -ne 0) {{
    Set-ItemProperty -Path $regPath -Name DisabledComponents -Type DWord -Value 0
    $steps.Add("已重置 DisabledComponents=0（原值 0x$($cur.ToString('x'))）")
    $reboot = '1'
  }}
}}
$adapters = Get-NetAdapter | Where-Object {{ $_.Status -eq 'Up' -and -not $_.Virtual }}
foreach ($a in $adapters) {{
  $b = Get-NetAdapterBinding -Name $a.Name -ComponentID ms_tcpip6 -ErrorAction SilentlyContinue
  if ($b -and -not $b.Enabled) {{
    Enable-NetAdapterBinding -Name $a.Name -ComponentID ms_tcpip6 -ErrorAction SilentlyContinue
    $steps.Add("已启用网卡 $($a.Name) 的 IPv6（ms_tcpip6）绑定")
  }}
}}
$ruleCheck = netsh advfirewall firewall show rule name="P2PCLI-Allow-ICMPv6-RA" 2>$null
if ($LASTEXITCODE -ne 0) {{
  netsh advfirewall firewall add rule name="P2PCLI-Allow-ICMPv6-RA" dir=in action=allow protocol=icmpv6:134,any enable=yes | Out-Null
  $steps.Add("已放行入站 ICMPv6 路由通告（RA Type 134）")
}}
ipconfig /renew6 | Out-Null
$steps.Add("已执行 ipconfig /renew6 刷新 IPv6 地址")
@("OK=1", "REBOOT=$reboot") + $steps | Set-Content -Path '{}' -Encoding UTF8
"#,
        report_path.display().to_string().replace('\'', "''")
    );

    std::fs::write(&script_path, script).map_err(|e| format!("写出临时修复脚本失败：{e}"))?;
    let launch_arg = format!(
        "Start-Process powershell -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{}' -Verb RunAs -Wait -WindowStyle Hidden",
        script_path.display().to_string().replace('\'', "''")
    );
    let out = hidden_cmd("powershell")
        .args(["-NoProfile", "-Command", &launch_arg])
        .output();
    let _ = std::fs::remove_file(&script_path);

    let report_text = std::fs::read_to_string(&report_path).ok();
    let _ = std::fs::remove_file(&report_path);

    let Some(text) = report_text else {
        let err = out
            .as_ref()
            .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
            .unwrap_or_default();
        return Ok(OsFixResult {
            ok: false,
            needs_reboot: false,
            applied_steps: Vec::new(),
            message: if err.is_empty() {
                "已取消 UAC 管理员授权，未能自动修复 Windows IPv6".to_string()
            } else {
                format!("执行管理员修复失败：{err}")
            },
            manual_command: Some("reg add HKLM\\SYSTEM\\CurrentControlSet\\Services\\Tcpip6\\Parameters /v DisabledComponents /t REG_DWORD /d 0 /f && ipconfig /renew6".to_string()),
        });
    };

    let mut needs_reboot = false;
    let mut applied_steps = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line == "REBOOT=1" {
            needs_reboot = true;
        } else if !line.starts_with("OK=") && !line.starts_with("REBOOT=") && !line.is_empty() {
            applied_steps.push(line.to_string());
        }
    }

    Ok(OsFixResult {
        ok: true,
        needs_reboot,
        applied_steps,
        message: if needs_reboot {
            "已完成 Windows IPv6 修复；因修改了注册表 DisabledComponents，建议重启电脑使其完全生效".to_string()
        } else {
            "已完成 Windows 网卡 IPv6 绑定与 ICMPv6 RA 放行修复".to_string()
        },
        manual_command: None,
    })
}

#[cfg(target_os = "linux")]
fn read_proc_flag(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

#[cfg(target_os = "linux")]
fn inspect_os_ipv6_sync(interfaces: &[InterfaceDiag], fallback: OsIpv6Status) -> OsIpv6Status {
    let mut issues = Vec::new();
    if read_proc_flag("/proc/sys/net/ipv6/conf/all/disable_ipv6").as_deref() == Some("1") {
        issues.push("内核参数 net.ipv6.conf.all.disable_ipv6 = 1".to_string());
    }
    if read_proc_flag("/proc/sys/net/ipv6/conf/default/disable_ipv6").as_deref() == Some("1") {
        issues.push("内核参数 net.ipv6.conf.default.disable_ipv6 = 1".to_string());
    }
    if let Some(iface) = pick_primary_physical_iface(interfaces) {
        let sys = &iface.system_name;
        if read_proc_flag(&format!("/proc/sys/net/ipv6/conf/{sys}/disable_ipv6")).as_deref() == Some("1") {
            issues.push(format!("网卡 {sys} 的 disable_ipv6 = 1"));
        }
        if read_proc_flag(&format!("/proc/sys/net/ipv6/conf/{sys}/accept_ra")).as_deref() == Some("0") {
            issues.push(format!("网卡 {sys} 未开启接收路由通告（accept_ra = 0）"));
        }
    }
    if !issues.is_empty() {
        return OsIpv6Status {
            os: "linux",
            state: "disabled",
            can_auto_fix: true,
            detail: issues.join("；"),
            issues,
        };
    }
    fallback
}

#[cfg(target_os = "linux")]
fn repair_os_ipv6_sync() -> Result<OsFixResult, String> {
    let manual = "sudo sysctl -w net.ipv6.conf.all.disable_ipv6=0 net.ipv6.conf.default.disable_ipv6=0".to_string();
    let out = std::process::Command::new("pkexec")
        .args([
            "sysctl",
            "-w",
            "net.ipv6.conf.all.disable_ipv6=0",
            "net.ipv6.conf.default.disable_ipv6=0",
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => Ok(OsFixResult {
            ok: true,
            needs_reboot: false,
            applied_steps: vec!["已通过 sysctl 开启系统 IPv6（disable_ipv6=0）".to_string()],
            message: "已修复系统 IPv6 内核开关，正在重新检测".to_string(),
            manual_command: Some(manual),
        }),
        _ => Ok(OsFixResult {
            ok: false,
            needs_reboot: false,
            applied_steps: Vec::new(),
            message: "未能自动获取提权，请在终端执行下方 sysctl 命令开启 IPv6".to_string(),
            manual_command: Some(manual),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_macos_networksetup_ipv6_modes_and_service_mapping() {
        assert_eq!(
            parse_macos_networksetup_info("IPv6: Automatic\nIPv6 IP address: none\n"),
            MacIpv6Mode::Automatic
        );
        assert_eq!(
            parse_macos_networksetup_info("IPv6: Link-local only\n"),
            MacIpv6Mode::LinkLocalOnly
        );
        assert_eq!(
            parse_macos_networksetup_info("IPv6: Off\n"),
            MacIpv6Mode::Off
        );

        let order = "(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n\n(2) Thunderbolt Bridge\n(Hardware Port: Thunderbolt Bridge, Device: bridge0)\n";
        assert_eq!(parse_macos_service_for_device(order, "en0").as_deref(), Some("Wi-Fi"));
        assert_eq!(parse_macos_service_for_device(order, "bridge0").as_deref(), Some("Thunderbolt Bridge"));
        assert!(is_safe_service_name("Wi-Fi"));
        assert!(is_safe_service_name("USB 10/100/1000 LAN"));
        assert!(!is_safe_service_name("Wi-Fi'; rm -rf /"));
    }

    #[test]
    fn parses_windows_disabled_components_registry_values() {
        let hex_ff = "HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\Tcpip6\\Parameters\n    DisabledComponents    REG_DWORD    0xff\n";
        assert_eq!(parse_disabled_components_reg(hex_ff), Some(0xff));

        let hex_pref4 = "    DisabledComponents    REG_DWORD    0x20\n";
        assert_eq!(parse_disabled_components_reg(hex_pref4), Some(0x20));

        let dec_zero = "    DisabledComponents    REG_DWORD    0\n";
        assert_eq!(parse_disabled_components_reg(dec_zero), Some(0));
    }
}

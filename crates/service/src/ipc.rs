//! Named-pipe IPC protocols shared between the Windows service controller,
//! elevated desktop helper worker, and P2PCLI GUI/capture backend.

#![cfg_attr(not(windows), allow(dead_code))]

use serde::{Deserialize, Serialize};

#[cfg_attr(not(windows), allow(dead_code))]
pub const SERVICE_CTL_PIPE: &str = r"\\.\pipe\p2pcli-service-ctl";
#[cfg_attr(not(windows), allow(dead_code))]
pub const ELEVATED_HELPER_PIPE: &str = r"\\.\pipe\p2pcli-elevated-helper";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ServiceCtlReq {
    Ping,
    Status,
    GuiStarted {
        pid: u32,
        #[serde(default)]
        data_dir: Option<String>,
    },
    GuiExiting {
        pid: u32,
    },
    QueryAutostart,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceStatusSnapshot {
    pub running: bool,
    pub standby_active: bool,
    pub helper_alive: bool,
    pub helper_session_id: Option<u32>,
    pub gui_attached: Option<u32>,
    pub desktop_name: String,
    pub data_dir: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServiceCtlResp {
    Pong {
        version: String,
        standby_active: bool,
        helper_alive: bool,
    },
    Status(ServiceStatusSnapshot),
    Ok,
    Autostart {
        managed_by_service: bool,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum HelperReq {
    Ping,
    DesktopInfo,
    InjectInput {
        display: String,
        event: p2pcli_core::screen::InputEvent,
    },
    SendSas,
    VddApplyXmlAndReload {
        xml_content: String,
        #[serde(default)]
        display_count: Option<u32>,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HelperResp {
    Pong {
        pid: u32,
        session_id: u32,
        desktop: String,
        elevated: bool,
    },
    DesktopInfo {
        session_id: u32,
        desktop: String,
        is_secure_desktop: bool,
        elevated: bool,
    },
    Ok,
    Error {
        message: String,
    },
}

pub fn encode_json_line<T: Serialize>(value: &T) -> anyhow::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn decode_json_line<T: for<'de> Deserialize<'de>>(line: &[u8]) -> anyhow::Result<T> {
    let trimmed = std::str::from_utf8(line)?.trim();
    Ok(serde_json::from_str(trimmed)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use p2pcli_core::screen::{InputEvent, MouseButton};

    #[test]
    fn service_ctl_round_trip() {
        let req = ServiceCtlReq::GuiStarted {
            pid: 4242,
            data_dir: Some(r"C:\Users\Alice\AppData\Roaming\cn.p2pcli.app".into()),
        };
        let encoded = encode_json_line(&req).unwrap();
        assert!(encoded.ends_with(b"\n"));
        assert_eq!(decode_json_line::<ServiceCtlReq>(&encoded).unwrap(), req);

        let resp = ServiceCtlResp::Status(ServiceStatusSnapshot {
            running: true,
            standby_active: false,
            helper_alive: true,
            helper_session_id: Some(1),
            gui_attached: Some(4242),
            desktop_name: "Default".into(),
            data_dir: Some(r"C:\data".into()),
            last_error: None,
        });
        let encoded_resp = encode_json_line(&resp).unwrap();
        assert_eq!(decode_json_line::<ServiceCtlResp>(&encoded_resp).unwrap(), resp);
    }

    #[test]
    fn elevated_helper_round_trip() {
        let reqs = [
            HelperReq::Ping,
            HelperReq::DesktopInfo,
            HelperReq::SendSas,
            HelperReq::InjectInput {
                display: r"\\.\DISPLAY1".into(),
                event: InputEvent::Button {
                    button: MouseButton::Left,
                    down: true,
                    x: 0.5,
                    y: 0.25,
                },
            },
            HelperReq::VddApplyXmlAndReload {
                xml_content: "<vdd_settings/>".into(),
                display_count: Some(1),
            },
            HelperReq::Shutdown,
        ];
        for req in reqs {
            let wire = encode_json_line(&req).unwrap();
            assert_eq!(decode_json_line::<HelperReq>(&wire).unwrap(), req);
        }

        let resp = HelperResp::DesktopInfo {
            session_id: 2,
            desktop: "Winlogon".into(),
            is_secure_desktop: true,
            elevated: true,
        };
        let wire = encode_json_line(&resp).unwrap();
        assert_eq!(decode_json_line::<HelperResp>(&wire).unwrap(), resp);
    }
}

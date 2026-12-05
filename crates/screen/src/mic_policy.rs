//! Virtual microphone driver detection & selection policy.
//! On the host side, viewer microphone audio must route into a virtual cable render endpoint
//! (such as VB-Audio Virtual Cable, VirtualDrivers Virtual Audio Driver, or VoiceMeeter Input),
//! rather than blasting out of physical speakers unless explicitly selected.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualMicDriverKind {
    VirtualDriversAudio,
    VbCable,
    VoiceMeeter,
    OtherVirtual,
    Physical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicDeviceCandidate {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual: bool,
    pub driver_kind: VirtualMicDriverKind,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MicEndpointView {
    pub supported: bool,
    pub driver_ready: bool,
    pub selected_device: Option<String>,
    pub active_device: Option<String>,
    pub devices: Vec<MicDeviceCandidate>,
    pub install_hint: Option<String>,
}

pub fn classify_virtual_mic_driver(name: &str) -> VirtualMicDriverKind {
    let lower = name.to_ascii_lowercase();
    if lower.contains("virtual audio driver")
        || lower.contains("virtualdrivers")
        || lower.contains("mttvad")
    {
        return VirtualMicDriverKind::VirtualDriversAudio;
    }
    if lower.contains("voicemeeter") {
        return VirtualMicDriverKind::VoiceMeeter;
    }
    if lower.contains("vb-audio")
        || lower.contains("cable input")
        || lower.contains("vb-cable")
        || lower.contains("hi-fi cable")
    {
        return VirtualMicDriverKind::VbCable;
    }
    if lower.contains("virtual")
        || lower.contains("blackhole")
        || lower.contains("soundflower")
        || lower.contains("loopback")
    {
        return VirtualMicDriverKind::OtherVirtual;
    }
    VirtualMicDriverKind::Physical
}

pub fn is_virtual_mic_name(name: &str) -> bool {
    classify_virtual_mic_driver(name) != VirtualMicDriverKind::Physical
}

pub fn pick_preferred_mic_device<'a>(
    devices: &'a [MicDeviceCandidate],
    preferred_name: Option<&str>,
) -> Option<&'a MicDeviceCandidate> {
    if let Some(pref) = preferred_name.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = pref.to_ascii_lowercase();
        if let Some(d) = devices
            .iter()
            .find(|d| d.id.eq_ignore_ascii_case(pref) || d.name.eq_ignore_ascii_case(pref))
        {
            return Some(d);
        }
        if let Some(d) = devices
            .iter()
            .find(|d| d.name.to_ascii_lowercase().contains(&lower))
        {
            return Some(d);
        }
    }

    let priority = [
        VirtualMicDriverKind::VirtualDriversAudio,
        VirtualMicDriverKind::VbCable,
        VirtualMicDriverKind::VoiceMeeter,
        VirtualMicDriverKind::OtherVirtual,
    ];
    for kind in priority {
        if let Some(d) = devices.iter().find(|d| d.is_virtual && d.driver_kind == kind) {
            return Some(d);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, name: &str) -> MicDeviceCandidate {
        let driver_kind = classify_virtual_mic_driver(name);
        MicDeviceCandidate {
            id: id.into(),
            name: name.into(),
            is_default: false,
            is_virtual: driver_kind != VirtualMicDriverKind::Physical,
            driver_kind,
        }
    }

    #[test]
    fn classifies_virtual_cables_accurately() {
        assert_eq!(
            classify_virtual_mic_driver("CABLE Input (VB-Audio Virtual Cable)"),
            VirtualMicDriverKind::VbCable
        );
        assert_eq!(
            classify_virtual_mic_driver("Virtual Audio Driver (VirtualDrivers)"),
            VirtualMicDriverKind::VirtualDriversAudio
        );
        assert_eq!(
            classify_virtual_mic_driver("VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)"),
            VirtualMicDriverKind::VoiceMeeter
        );
        assert_eq!(
            classify_virtual_mic_driver("Speakers (Realtek High Definition Audio)"),
            VirtualMicDriverKind::Physical
        );
        assert!(!is_virtual_mic_name("Headphones (USB Audio Device)"));
        assert!(is_virtual_mic_name("CABLE Input (VB-Audio Virtual Cable)"));
    }

    #[test]
    fn never_falls_back_to_physical_speaker_without_explicit_preference() {
        let list = vec![dev("1", "Speakers (Realtek Audio)")];
        assert!(pick_preferred_mic_device(&list, None).is_none());
        assert_eq!(
            pick_preferred_mic_device(&list, Some("Speakers (Realtek Audio)"))
                .map(|d| d.id.as_str()),
            Some("1")
        );
    }

    #[test]
    fn prefers_virtual_drivers_over_vb_cable_and_honors_user_choice() {
        let list = vec![
            dev("phys", "Speakers (Realtek Audio)"),
            dev("vb", "CABLE Input (VB-Audio Virtual Cable)"),
            dev("vd", "Virtual Audio Driver (WDM)"),
        ];
        assert_eq!(pick_preferred_mic_device(&list, None).unwrap().id, "vd");
        assert_eq!(
            pick_preferred_mic_device(&list, Some("CABLE Input")).unwrap().id,
            "vb"
        );
    }
}

//! What the native engine detects about a Drive (ADR 0019, #815): its
//! accurate stream, its C2 pointers, its audio cache, and whether it reads
//! into the lead-in and lead-out.
//!
//! - The Agent sends [`DriveFeatures`] for a Drive once it has detected them
//!   (`AgentMessage::DriveFeatures`), and the server keeps the latest.
//! - The server sends them back with every `start_rip`, in
//!   [`Reading::features`](crate::Reading), with the two overrides a User
//!   may set ([`CacheSetting`], [`C2Setting`]). So the Agent detects only
//!   when there is nothing stored, or the drive's model, firmware or serial
//!   has changed (#816).
//! - `Command::DetectDrive` asks the Agent to detect again now. It answers
//!   as it answers `eject`: succeeded, or failed with a message, such as
//!   that the Drive rips or has no disc.
//!
//! Every field is optional, so an Agent or server older than any of them
//! still works with a newer one.

use serde::{Deserialize, Serialize};

use crate::DriveTarget;

/// What the native engine detected about a Drive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveFeatures {
    /// The Drive, as in the Agent's latest report.
    pub drive: DriveTarget,
    /// The engine that detected them, and its version: `native` and
    /// `discurator-drive`'s.
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub engine_version: String,
    /// The drive as it said when it was detected: INQUIRY's vendor, model
    /// and firmware, and its serial number. A detection made on another
    /// model, firmware or serial is detected again.
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub firmware: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// The capabilities page's "CD-DA stream is accurate" bit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accurate_stream: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c2: Option<C2Features>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheFeatures>,
    /// Whether it reads into the lead-in and lead-out (#821).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overread: Option<Overread>,
}

/// A Drive's C2 error pointers.
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct C2Features {
    /// It returns them.
    pub supported: bool,
    /// Where it puts them beside the subchannel in READ CD's answer, if
    /// known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<C2Layout>,
}

/// Where a drive puts the C2 pointers when it returns the subchannel too.
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum C2Layout {
    /// Before the subchannel, as MMC has it.
    C2First,
    /// After the subchannel, as many LG, ASUS and MediaTek drives do.
    SubchannelFirst,
    /// A layout this side doesn't know, from a newer peer.
    #[serde(other)]
    Unknown,
}

/// A Drive's audio cache, as timing detected it.
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheFeatures {
    /// It keeps audio it read, and answers rereads from it.
    pub caches: bool,
    /// About how much, in KiB.
    #[serde(default)]
    pub kib: u32,
    /// READ (12) with FUA empties it.
    #[serde(default)]
    pub fua_empties: bool,
    /// The timings were clear. When they weren't, the Agent takes it for a
    /// 4 MiB cache that FUA doesn't empty.
    #[serde(default)]
    pub sure: bool,
}

/// Whether a Drive reads outside the program area.
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overread {
    pub lead_in: bool,
    pub lead_out: bool,
}

/// How the Agent treats a Drive's cache: as detected (the default), as none,
/// or as this many KiB, defeated by reading elsewhere. Tagged with its
/// `mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CacheSetting {
    #[default]
    Detect,
    /// It doesn't cache: nothing to defeat.
    None,
    /// It caches this many KiB.
    Size { kib: u32 },
    /// A mode this side doesn't know, from a newer peer: as `detect`.
    #[serde(other)]
    Unknown,
}

/// Whether the Agent uses a Drive's C2 pointers: as detected (the default),
/// or never.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum C2Setting {
    #[default]
    Detect,
    Off,
    /// A setting this side doesn't know, from a newer peer: as `detect`.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn features_round_trip_and_an_older_peer_s_are_empty() {
        let features = DriveFeatures {
            drive: DriveTarget::new("/dev/sr0"),
            engine: "native".to_owned(),
            engine_version: "1.6.0".to_owned(),
            vendor: "ASUS".to_owned(),
            model: "BC-12D2HT".to_owned(),
            firmware: "3.00".to_owned(),
            serial: Some("K9".to_owned()),
            accurate_stream: Some(true),
            c2: Some(C2Features {
                supported: true,
                layout: Some(C2Layout::SubchannelFirst),
            }),
            cache: Some(CacheFeatures {
                caches: true,
                kib: 4096,
                fua_empties: false,
                sure: true,
            }),
            overread: None,
        };
        let wire = json!({
            "drive": {"device": "/dev/sr0"},
            "engine": "native",
            "engine_version": "1.6.0",
            "vendor": "ASUS",
            "model": "BC-12D2HT",
            "firmware": "3.00",
            "serial": "K9",
            "accurate_stream": true,
            "c2": {"supported": true, "layout": "subchannel_first"},
            "cache": {"caches": true, "kib": 4096, "fua_empties": false, "sure": true},
        });
        assert_eq!(serde_json::to_value(&features).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<DriveFeatures>(wire).unwrap(),
            features
        );
        let bare: DriveFeatures =
            serde_json::from_value(json!({"drive": {"device": "/dev/sr0"}})).unwrap();
        assert_eq!(bare.cache, None);
        let newer: C2Features =
            serde_json::from_value(json!({"supported": true, "layout": "sideways"})).unwrap();
        assert_eq!(newer.layout, Some(C2Layout::Unknown));
    }

    #[test]
    fn settings_have_their_wire_forms() {
        for (setting, wire) in [
            (CacheSetting::Detect, json!({"mode": "detect"})),
            (CacheSetting::None, json!({"mode": "none"})),
            (
                CacheSetting::Size { kib: 1024 },
                json!({"mode": "size", "kib": 1024}),
            ),
        ] {
            assert_eq!(serde_json::to_value(setting).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<CacheSetting>(wire).unwrap(),
                setting
            );
        }
        assert_eq!(
            serde_json::from_value::<CacheSetting>(json!({"mode": "guess"})).unwrap(),
            CacheSetting::Unknown
        );
        assert_eq!(serde_json::to_value(C2Setting::Off).unwrap(), json!("off"));
        assert_eq!(
            serde_json::from_value::<C2Setting>(json!("maybe")).unwrap(),
            C2Setting::Unknown
        );
    }
}

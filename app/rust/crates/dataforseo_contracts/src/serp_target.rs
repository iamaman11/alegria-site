//! Exact device/OS identity for Google Organic SERP.
//!
//! The four supported combinations are valid by construction. The wire
//! values are shared by the provider request and receipt verification.
//! No default is implemented: a future versioned query must select a target.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DesktopOs {
    Windows,
    Macos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MobileOs {
    Android,
    Ios,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "device",
    content = "os",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SerpTarget {
    Desktop(DesktopOs),
    Mobile(MobileOs),
}

impl SerpTarget {
    pub const fn device(self) -> &'static str {
        match self {
            Self::Desktop(_) => "desktop",
            Self::Mobile(_) => "mobile",
        }
    }

    pub const fn os(self) -> &'static str {
        match self {
            Self::Desktop(DesktopOs::Windows) => "windows",
            Self::Desktop(DesktopOs::Macos) => "macos",
            Self::Mobile(MobileOs::Android) => "android",
            Self::Mobile(MobileOs::Ios) => "ios",
        }
    }

    pub fn matches_echo(self, device: Option<&str>, os: Option<&str>) -> bool {
        device == Some(self.device()) && os == Some(self.os())
    }

    pub const fn from_provider_values(device: &str, os: &str) -> Option<Self> {
        match (device, os) {
            ("desktop", "windows") => Some(Self::Desktop(DesktopOs::Windows)),
            ("desktop", "macos") => Some(Self::Desktop(DesktopOs::Macos)),
            ("mobile", "android") => Some(Self::Mobile(MobileOs::Android)),
            ("mobile", "ios") => Some(Self::Mobile(MobileOs::Ios)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn supported_targets_round_trip_exact_provider_values() {
        for target in [
            SerpTarget::Desktop(DesktopOs::Windows),
            SerpTarget::Desktop(DesktopOs::Macos),
            SerpTarget::Mobile(MobileOs::Android),
            SerpTarget::Mobile(MobileOs::Ios),
        ] {
            let wire = json!({"device": target.device(), "os": target.os()});
            assert_eq!(serde_json::to_value(target).unwrap(), wire);
            assert_eq!(serde_json::from_value::<SerpTarget>(wire).unwrap(), target);
            assert!(target.matches_echo(Some(target.device()), Some(target.os())));
            assert!(!target.matches_echo(None, Some(target.os())));
            assert!(!target.matches_echo(Some(target.device()), None));
        }
    }

    #[test]
    fn target_has_no_implicit_default_or_invalid_pair() {
        for wire in [
            json!({}),
            json!({"device":"desktop"}),
            json!({"device":"mobile","os":"windows"}),
            json!({"device":"desktop","os":"ios"}),
            json!({"device":"tablet","os":"android"}),
            json!({"device":"mobile","os":"Android"}),
            json!({"device":"mobile","os":"android","extra":true}),
        ] {
            assert!(serde_json::from_value::<SerpTarget>(wire).is_err());
        }
    }
}

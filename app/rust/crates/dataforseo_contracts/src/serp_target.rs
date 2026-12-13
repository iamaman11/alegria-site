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

    pub fn from_provider_values(device: &str, os: &str) -> Option<Self> {
        match (device, os) {
            ("desktop", "windows") => Some(Self::Desktop(DesktopOs::Windows)),
            ("desktop", "macos") => Some(Self::Desktop(DesktopOs::Macos)),
            ("mobile", "android") => Some(Self::Mobile(MobileOs::Android)),
            ("mobile", "ios") => Some(Self::Mobile(MobileOs::Ios)),
            _ => None,
        }
    }
}

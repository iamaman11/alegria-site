//! Independent validation of an authored design specification, not a browser audit.
use std::collections::BTreeSet;
use std::fmt;

use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::owner_pure_operations::pure_contract;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RgbV1 {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl RgbV1 {
    fn luminance(self) -> f64 {
        fn linear(channel: u8) -> f64 {
            let value = f64::from(channel) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(self.red) + 0.7152 * linear(self.green) + 0.0722 * linear(self.blue)
    }

    pub(crate) fn contrast(self, other: Self) -> f64 {
        let a = self.luminance();
        let b = other.luminance();
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignBreakpointV1 {
    pub key: String,
    pub min_width_px: u32,
    pub columns: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignTextStyleV1 {
    pub key: String,
    pub font_family: String,
    pub font_size_px: u32,
    pub font_weight: u16,
    pub foreground: RgbV1,
    pub background: RgbV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignTemplateV1 {
    pub key: String,
    pub text_style_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignSiteSpecV1 {
    pub site_key: String,
    pub revision: String,
    pub breakpoints: Vec<DesignBreakpointV1>,
    pub text_styles: Vec<DesignTextStyleV1>,
    pub templates: Vec<DesignTemplateV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignSpecIssueV1 {
    MissingBaseBreakpoint,
    BreakpointsNotIncreasing {
        key: String,
    },
    ZeroColumns {
        key: String,
    },
    DuplicateBreakpointKey {
        key: String,
    },
    MissingTextStyles,
    DuplicateTextStyleKey {
        key: String,
    },
    InvalidFont {
        key: String,
    },
    InsufficientTextContrast {
        key: String,
        actual_milli: u32,
        required_milli: u32,
    },
    MissingTemplates,
    DuplicateTemplateKey {
        key: String,
    },
    MissingTemplateTextStyles {
        key: String,
    },
    UnknownTemplateTextStyle {
        key: String,
        style_key: String,
    },
    DuplicateTemplateTextStyle {
        key: String,
        style_key: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DesignSpecStatusV1 {
    Consistent,
    NeedsRevision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignContrastV1 {
    pub style_key: String,
    pub actual_milli: u32,
    pub required_milli: u32,
    pub passes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignSpecAssessmentV1 {
    pub site_key: String,
    pub revision: String,
    pub status: DesignSpecStatusV1,
    pub contrast: Vec<DesignContrastV1>,
    pub issues: Vec<DesignSpecIssueV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignSpecFailureV1 {
    InvalidIdentity,
}

impl fmt::Display for DesignSpecFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("design specification requires canonical nonempty identities")
    }
}

impl std::error::Error for DesignSpecFailureV1 {}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.trim() == key && !key.chars().any(char::is_control)
}

pub struct ValidateDesignSiteSpec;

impl Operation for ValidateDesignSiteSpec {
    type Input = DesignSiteSpecV1;
    type Output = DesignSpecAssessmentV1;
    type Failure = DesignSpecFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "design.site_spec.validate",
            "design.site_spec",
            "design.site_spec.assessment",
        )
    }
}

impl OwnerPureOperation for ValidateDesignSiteSpec {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use DesignSpecIssueV1 as Issue;

        if !valid_key(&input.site_key)
            || !valid_key(&input.revision)
            || input.breakpoints.iter().any(|item| !valid_key(&item.key))
            || input.text_styles.iter().any(|item| !valid_key(&item.key))
            || input.templates.iter().any(|item| {
                !valid_key(&item.key) || item.text_style_keys.iter().any(|key| !valid_key(key))
            })
        {
            return Err(DesignSpecFailureV1::InvalidIdentity);
        }

        let mut issues = Vec::new();
        let mut contrast = Vec::new();
        if input.breakpoints.first().map(|item| item.min_width_px) != Some(0) {
            issues.push(Issue::MissingBaseBreakpoint);
        }
        let mut breakpoint_keys = BTreeSet::new();
        let mut previous_width = None;
        for item in &input.breakpoints {
            if !breakpoint_keys.insert(item.key.as_str()) {
                issues.push(Issue::DuplicateBreakpointKey {
                    key: item.key.clone(),
                });
            }
            if previous_width.is_some_and(|width| width >= item.min_width_px) {
                issues.push(Issue::BreakpointsNotIncreasing {
                    key: item.key.clone(),
                });
            }
            previous_width = Some(item.min_width_px);
            if item.columns == 0 {
                issues.push(Issue::ZeroColumns {
                    key: item.key.clone(),
                });
            }
        }
        if input.text_styles.is_empty() {
            issues.push(Issue::MissingTextStyles);
        }
        let mut style_keys = BTreeSet::new();
        for item in &input.text_styles {
            if !style_keys.insert(item.key.as_str()) {
                issues.push(Issue::DuplicateTextStyleKey {
                    key: item.key.clone(),
                });
            }
            if item.font_family.trim().is_empty()
                || item.font_size_px == 0
                || !(1..=1000).contains(&item.font_weight)
            {
                issues.push(Issue::InvalidFont {
                    key: item.key.clone(),
                });
                continue;
            }
            // Opaque sRGB text contrast only, not rendered accessibility.
            let large =
                item.font_size_px >= 24 || (item.font_size_px >= 19 && item.font_weight >= 700);
            let required_milli = if large { 3000 } else { 4500 };
            let ratio = item.foreground.contrast(item.background);
            let actual_milli = (ratio * 1000.0).floor() as u32;
            let passes = actual_milli >= required_milli;
            contrast.push(DesignContrastV1 {
                style_key: item.key.clone(),
                actual_milli,
                required_milli,
                passes,
            });
            if !passes {
                issues.push(Issue::InsufficientTextContrast {
                    key: item.key.clone(),
                    actual_milli,
                    required_milli,
                });
            }
        }
        if input.templates.is_empty() {
            issues.push(Issue::MissingTemplates);
        }
        let mut template_keys = BTreeSet::new();
        for item in &input.templates {
            if !template_keys.insert(item.key.as_str()) {
                issues.push(Issue::DuplicateTemplateKey {
                    key: item.key.clone(),
                });
            }
            if item.text_style_keys.is_empty() {
                issues.push(Issue::MissingTemplateTextStyles {
                    key: item.key.clone(),
                });
            }
            let mut used = BTreeSet::new();
            for key in &item.text_style_keys {
                if !used.insert(key.as_str()) {
                    issues.push(Issue::DuplicateTemplateTextStyle {
                        key: item.key.clone(),
                        style_key: key.clone(),
                    });
                }
                if !style_keys.contains(key.as_str()) {
                    issues.push(Issue::UnknownTemplateTextStyle {
                        key: item.key.clone(),
                        style_key: key.clone(),
                    });
                }
            }
        }
        Ok(DesignSpecAssessmentV1 {
            site_key: input.site_key.clone(),
            revision: input.revision.clone(),
            status: if issues.is_empty() {
                DesignSpecStatusV1::Consistent
            } else {
                DesignSpecStatusV1::NeedsRevision
            },
            contrast,
            issues,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> DesignSiteSpecV1 {
        DesignSiteSpecV1 {
            site_key: "site".into(),
            revision: "design-1".into(),
            breakpoints: vec![
                DesignBreakpointV1 {
                    key: "base".into(),
                    min_width_px: 0,
                    columns: 1,
                },
                DesignBreakpointV1 {
                    key: "wide".into(),
                    min_width_px: 960,
                    columns: 3,
                },
            ],
            text_styles: vec![DesignTextStyleV1 {
                key: "body".into(),
                font_family: "system-ui".into(),
                font_size_px: 16,
                font_weight: 400,
                foreground: RgbV1 {
                    red: 0,
                    green: 0,
                    blue: 0,
                },
                background: RgbV1 {
                    red: 255,
                    green: 255,
                    blue: 255,
                },
            }],
            templates: vec![DesignTemplateV1 {
                key: "article".into(),
                text_style_keys: vec!["body".into()],
            }],
        }
    }

    #[test]
    fn checks_contrast_and_references_without_rendering_or_mutation() {
        let mut input = spec();
        let output = ValidateDesignSiteSpec::evaluate(&input).unwrap();
        assert_eq!(output.status, DesignSpecStatusV1::Consistent);
        assert!(output.contrast[0].actual_milli >= 20999);
        assert_eq!(output.contrast[0].required_milli, 4500);
        input.text_styles[0].foreground = input.text_styles[0].background;
        input.breakpoints[1].min_width_px = 0;
        input.templates[0].text_style_keys.push("unknown".into());
        let output = ValidateDesignSiteSpec::evaluate(&input).unwrap();
        assert_eq!(output.status, DesignSpecStatusV1::NeedsRevision);
        assert_eq!(output.contrast[0].actual_milli, 1000);
        assert_eq!(output.issues.len(), 3);
    }

    #[test]
    fn malformed_identity_is_a_typed_failure() {
        let mut input = spec();
        input.site_key = " ".into();
        assert_eq!(
            ValidateDesignSiteSpec::evaluate(&input),
            Err(DesignSpecFailureV1::InvalidIdentity)
        );
    }
}

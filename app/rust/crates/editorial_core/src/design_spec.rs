//! Independent validation of the same authored snapshot saved by the PG owner.
use std::convert::Infallible;

use operation_protocol::{
    ArtifactSchema, Operation, OperationContract, OperationRef, OwnerPureOperation,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::site_design::{DesignIssueV2, SiteDesignV2};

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
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignSpecAssessmentV2 {
    Consistent,
    NeedsRevision { issue: DesignIssueV2 },
}

pub struct ValidateDesignSiteSpec;

impl Operation for ValidateDesignSiteSpec {
    type Input = SiteDesignV2;
    type Output = DesignSpecAssessmentV2;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        OperationContract::pure_single_port(
            OperationRef {
                id: "design.site_spec.validate".into(),
                revision: 2,
            },
            "seo_steps".into(),
            ArtifactSchema {
                id: "design.site_spec.authored_snapshot".into(),
                revision: 2,
            },
            ArtifactSchema {
                id: "design.site_spec.assessment".into(),
                revision: 2,
            },
        )
    }
}

impl OwnerPureOperation for ValidateDesignSiteSpec {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        Ok(match input.validate() {
            Ok(()) => DesignSpecAssessmentV2::Consistent,
            Err(issue) => DesignSpecAssessmentV2::NeedsRevision { issue },
        })
    }
}

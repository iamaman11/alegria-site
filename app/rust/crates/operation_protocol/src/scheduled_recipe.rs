//! Caller-authored timing for any installed recipe, not a monitoring timer.
//! This is an unadmitted definition, not an installed Schedule or a Start
//! grant. The native runtime must create/read the Temporal Schedule, attest
//! each firing and use the normal installed policy before starting effects.

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use thiserror::Error;

use crate::{
    compile_unadmitted_inline_recipe, InlinePureRecipe, InlinePureRecipeError, OperationDagRunV6,
    SiteArchitectExpectedStartV1, TrustedRouteCatalog,
};

// Temporal timestamps are bounded by protobuf Timestamp's year 9999.
const MAX_UTC_SECONDS: i64 = 253_402_300_799;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledRecipeV1 {
    pub timing: ScheduleTimingV1,
    pub recipe: InlinePureRecipe,
}

/// All times and intervals originate in the caller's definition. No
/// implicit cadence, timezone, start time, or recurring-monitoring default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleTimingV1 {
    Once {
        at_utc_seconds: i64,
    },
    Interval {
        first_at_utc_seconds: i64,
        every_seconds: i64,
        last_at_utc_seconds: Option<i64>,
    },
    Calendar {
        cron: String,
        time_zone: String,
        not_before_utc_seconds: i64,
        not_after_utc_seconds: Option<i64>,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ScheduleRecipeErrorV1 {
    #[error("schedule timing is absent or invalid")]
    InvalidTiming,
    #[error("firing is outside the caller's schedule")]
    OutsideSchedule,
    #[error(transparent)]
    Recipe(#[from] InlinePureRecipeError),
}

fn valid_time(value: i64) -> bool {
    (1..=MAX_UTC_SECONDS).contains(&value)
}

fn valid_window(start: i64, end: Option<i64>) -> bool {
    valid_time(start) && end.is_none_or(|end| valid_time(end) && end >= start)
}

impl ScheduleTimingV1 {
    pub fn validate(&self) -> Result<(), ScheduleRecipeErrorV1> {
        let valid = match self {
            Self::Once { at_utc_seconds } => valid_time(*at_utc_seconds),
            Self::Interval {
                first_at_utc_seconds,
                every_seconds,
                last_at_utc_seconds,
            } => {
                valid_time(*every_seconds)
                    && valid_window(*first_at_utc_seconds, *last_at_utc_seconds)
            }
            Self::Calendar {
                cron,
                time_zone,
                not_before_utc_seconds,
                not_after_utc_seconds,
            } => {
                // Temporal validates calendar syntax and IANA zone at
                // installation. Do not silently normalize caller values.
                !cron.is_empty()
                    && cron.len() <= 512
                    && cron.trim() == cron
                    && !cron.chars().any(char::is_control)
                    && !time_zone.is_empty()
                    && time_zone.len() <= 128
                    && time_zone
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
                    && valid_window(*not_before_utc_seconds, *not_after_utc_seconds)
            }
        };
        if !valid {
            return Err(ScheduleRecipeErrorV1::InvalidTiming);
        }
        Ok(())
    }

    /// Check the nominal (not actual delivery) time from a trusted Temporal
    /// firing. For calendar expressions only the explicit window is checked
    /// here: matching cron and time zone is Temporal's responsibility.
    pub fn validate_nominal_time(
        &self,
        nominal_utc_seconds: i64,
    ) -> Result<(), ScheduleRecipeErrorV1> {
        self.validate()?;
        let valid = valid_time(nominal_utc_seconds)
            && match self {
                Self::Once { at_utc_seconds } => nominal_utc_seconds == *at_utc_seconds,
                Self::Interval {
                    first_at_utc_seconds,
                    every_seconds,
                    last_at_utc_seconds,
                } => {
                    nominal_utc_seconds >= *first_at_utc_seconds
                        && last_at_utc_seconds.is_none_or(|end| nominal_utc_seconds <= end)
                        && (nominal_utc_seconds - first_at_utc_seconds) % every_seconds == 0
                }
                Self::Calendar {
                    not_before_utc_seconds,
                    not_after_utc_seconds,
                    ..
                } => {
                    nominal_utc_seconds >= *not_before_utc_seconds
                        && not_after_utc_seconds.is_none_or(|end| nominal_utc_seconds <= end)
                }
            };
        if !valid {
            return Err(ScheduleRecipeErrorV1::OutsideSchedule);
        }
        Ok(())
    }
}

impl ScheduledRecipeV1 {
    /// Each firing is compiled against the currently installed catalog.
    /// The caller of this internal boundary supplies the unique, attested
    /// occurrence identity; neither it nor the tenant belongs to the saved
    /// recipe. No authorization or provider I/O occurs here.
    pub fn compile_occurrence(
        &self,
        installed: &TrustedRouteCatalog,
        tenant_id: &str,
        occurrence_run_id: &str,
        nominal_utc_seconds: i64,
    ) -> Result<(OperationDagRunV6, SiteArchitectExpectedStartV1), ScheduleRecipeErrorV1> {
        self.timing.validate_nominal_time(nominal_utc_seconds)?;
        Ok(compile_unadmitted_inline_recipe(
            installed,
            tenant_id,
            occurrence_run_id,
            &self.recipe,
        )?)
    }
}

/// Installation-owned identity of a saved recipe. Signing this record
/// authenticates the user's scheduling intent, not permission to execute
/// its future effects. Every occurrence must pass current Start policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledScheduleV1 {
    pub request_id: String,
    pub tenant_id: String,
    pub context_key: String,
    pub principal_id: String,
    pub recipe: ScheduledRecipeV1,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedScheduleV1 {
    pub definition: InstalledScheduleV1,
    pub signature_hex: String,
}

impl InstalledScheduleV1 {
    fn valid(&self) -> bool {
        uuid::Uuid::parse_str(&self.request_id).is_ok_and(|id| {
            id.get_version() == Some(uuid::Version::Random)
                && id.to_string() == self.request_id
        }) && crate::inline_pure_recipe::valid_scope(&self.tenant_id, &self.request_id)
            && !self.context_key.is_empty()
            && self.context_key.len() <= 512
            && self.context_key.trim() == self.context_key
            && !self.context_key.chars().any(char::is_control)
            && !self.principal_id.is_empty()
            && self.principal_id.len() <= 256
            && self
                .principal_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
            && self.recipe.timing.validate().is_ok()
    }

    fn mac(&self, key: &[u8; 32]) -> Result<Hmac<Sha256>, &'static str> {
        if !self.valid() || key == &[0; 32] {
            return Err("invalid schedule identity");
        }
        let bytes = serde_json::to_vec(self).map_err(|_| "invalid schedule encoding")?;
        if bytes.len() > crate::DAG_MAX_INPUT_BYTES {
            return Err("schedule definition exceeds input budget");
        }
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key)
            .map_err(|_| "invalid schedule key")?;
        mac.update(b"alegria-installed-schedule-v1\0");
        mac.update(&bytes);
        Ok(mac)
    }

    pub fn seal(self, key: &[u8; 32]) -> Result<SignedScheduleV1, &'static str> {
        let signature_hex = hex::encode(self.mac(key)?.finalize().into_bytes());
        Ok(SignedScheduleV1 {
            definition: self,
            signature_hex,
        })
    }
}

impl SignedScheduleV1 {
    pub fn verify(&self, key: &[u8; 32]) -> Result<(), &'static str> {
        if self.signature_hex.len() != 64
            || !self
                .signature_hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid schedule signature");
        }
        let signature = hex::decode(&self.signature_hex)
            .map_err(|_| "invalid schedule signature")?;
        self.definition
            .mac(key)?
            .verify_slice(&signature)
            .map_err(|_| "schedule signature differs")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_schedule_signature_binds_timing_recipe_and_installation() {
        let definition = InstalledScheduleV1 {
            request_id: "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a".into(),
            tenant_id: "tenant".into(),
            context_key: "site".into(),
            principal_id: "subject".into(),
            recipe: ScheduledRecipeV1 {
                timing: ScheduleTimingV1::Once {
                    at_utc_seconds: 1_800_000_000,
                },
                recipe: InlinePureRecipe { steps: vec![] },
            },
        };
        let signed = definition.seal(&[7; 32]).unwrap();
        assert!(signed.verify(&[7; 32]).is_ok());
        assert!(signed.verify(&[8; 32]).is_err());
        let mut altered = signed.clone();
        altered.definition.context_key = "another-site".into();
        assert!(altered.verify(&[7; 32]).is_err());
        let mut altered = signed;
        altered.definition.recipe.timing = ScheduleTimingV1::Once {
            at_utc_seconds: 1_800_000_001,
        };
        assert!(altered.verify(&[7; 32]).is_err());
    }

    #[test]
    fn caller_selected_timing_has_no_implicit_cadence() {
        let once = ScheduleTimingV1::Once {
            at_utc_seconds: 1_800_000_000,
        };
        assert!(once.validate_nominal_time(1_800_000_000).is_ok());
        assert!(once.validate_nominal_time(1_800_000_001).is_err());
        let interval = ScheduleTimingV1::Interval {
            first_at_utc_seconds: 1_800_000_000,
            every_seconds: 73,
            last_at_utc_seconds: Some(1_800_000_146),
        };
        for time in [1_800_000_000, 1_800_000_073, 1_800_000_146] {
            assert!(interval.validate_nominal_time(time).is_ok());
        }
        for time in [1_799_999_999, 1_800_000_001, 1_800_000_219] {
            assert!(interval.validate_nominal_time(time).is_err());
        }
        assert!(ScheduleTimingV1::Interval {
            first_at_utc_seconds: 1_800_000_000,
            every_seconds: 0,
            last_at_utc_seconds: None,
        }
        .validate()
        .is_err());
    }

    #[test]
    fn calendar_preserves_explicit_zone_and_bounds() {
        let calendar = ScheduleTimingV1::Calendar {
            cron: "15 9 * * MON-FRI".into(),
            time_zone: "Europe/Warsaw".into(),
            not_before_utc_seconds: 1_800_000_000,
            not_after_utc_seconds: Some(1_800_100_000),
        };
        assert!(calendar.validate().is_ok());
        assert!(calendar.validate_nominal_time(1_799_999_999).is_err());
        assert!(calendar.validate_nominal_time(1_800_100_001).is_err());
        // This is a window check, not a claim that cron matches.
        assert!(calendar.validate_nominal_time(1_800_000_001).is_ok());
        assert!(ScheduleTimingV1::Calendar {
            cron: "15 9 * * MON-FRI".into(),
            time_zone: String::new(),
            not_before_utc_seconds: 1_800_000_000,
            not_after_utc_seconds: None,
        }
        .validate()
        .is_err());
    }
}

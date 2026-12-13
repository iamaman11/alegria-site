//! Caller-authored timing for any installed recipe, not a monitoring timer.
//! This is an unadmitted definition, not an installed Schedule or a Start
//! grant. The native runtime must create/read the Temporal Schedule, attest
//! each firing and use the normal installed policy before starting effects.

use serde::{Deserialize, Serialize};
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

#[cfg(test)]
mod tests {
    use super::*;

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

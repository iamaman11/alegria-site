//! Versioned private registrations and bounded catalogue queries.
use super::*;
use media_asset_contracts::{MediaInspectionLevelV1, MediaInspectionV1};

fn locale(value: &str) -> bool {
    value.len() <= 35
        && value.split('-').enumerate().all(|(i, part)| {
            (1..=8).contains(&part.len())
                && if i == 0 {
                    part.len() >= 2 && part.bytes().all(|b| b.is_ascii_alphabetic())
                } else {
                    part.bytes().all(|b| b.is_ascii_alphanumeric())
                }
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedMediaRegistration {
    pub draft: MediaAssetDraftV1,
    pub inspection: MediaInspectionV1,
    pub purpose: String,
    pub locale: Option<String>,
    /// Explicit permission to create derivatives, independent of publication.
    pub allow_derivatives: bool,
}

impl AuthorizedMediaRegistration {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.draft.validate(tenant)?;
        if !key(&self.purpose) || self.locale.as_deref().is_some_and(|s| !locale(s)) {
            return Err(Failure::InvalidMetadata);
        }
        if !digest(&self.inspection.content_hash)
            || self.inspection.byte_length == 0
            || self.inspection.format == MediaFormatV1::Unknown
            || self.inspection.level == MediaInspectionLevelV1::Unrecognized
        {
            return Err(Failure::InvalidMaterializationReference);
        }
        if self.allow_derivatives
            && matches!(
                self.draft.rights,
                MediaRightsV1::Restricted { .. } | MediaRightsV1::Unknown { .. }
            )
        {
            return Err(Failure::InvalidRights);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetVersionRef {
    pub site: MediaSiteV1,
    pub asset_key: String,
    pub revision: u64,
    pub content_hash: String,
    pub dispatch_key: String,
    pub input_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RightsFilter {
    Owned,
    Licensed,
    PublicDomain,
    Unknown,
    Restricted,
    Expired,
    Eligible,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaLibraryFilter {
    pub site: MediaSiteV1,
    pub purpose: Option<String>,
    pub locale: Option<String>,
    pub format: Option<MediaFormatV1>,
    pub rights: Option<RightsFilter>,
    pub has_variants: Option<bool>,
    pub variant: Option<String>,
    pub content_hash: Option<String>,
    pub after: Option<String>,
    #[schemars(range(min=1,max=MAX_LIBRARY_ROWS))]
    pub limit: u16,
}
impl MediaLibraryFilter {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.site.valid_for(tenant) {
            return Err(Failure::ScopeDenied);
        }
        if !(1..=MAX_LIBRARY_ROWS).contains(&self.limit)
            || [&self.after, &self.purpose, &self.variant]
                .into_iter()
                .flatten()
                .any(|s| !key(s))
            || self.locale.as_deref().is_some_and(|s| !locale(s))
            || self.content_hash.as_deref().is_some_and(|s| !digest(s))
            || self.variant.as_deref() == Some("original")
            || self.variant.is_some() && self.has_variants == Some(false)
        {
            return Err(Failure::InvalidMetadata);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetSummary {
    pub asset_key: String,
    pub revision: u64,
    pub title: String,
    pub purpose: Option<String>,
    pub locale: Option<String>,
    pub inspection: MediaInspectionV1,
    pub rights: MediaRightsV1,
    pub eligible: bool,
    pub allow_derivatives: bool,
    pub variants: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetPage {
    pub site: MediaSiteV1,
    pub observed_at_utc_seconds: i64,
    pub entries: Vec<AssetSummary>,
    pub next: Option<String>,
}

impl AssetPage {
    pub fn validate_for(&self, q: &MediaLibraryFilter) -> Result<(), Failure> {
        let now = self.observed_at_utc_seconds;
        if self.site != q.site
            || now <= 0
            || self.entries.len() > usize::from(q.limit)
            || self.next.as_ref().is_some_and(|next| {
                self.entries.len() != usize::from(q.limit)
                    || self.entries.last().map(|r| &r.asset_key) != Some(next)
            })
        {
            return Err(Failure::ReceiptMismatch);
        }
        let mut last = q.after.as_deref();
        for r in &self.entries {
            if !key(&r.asset_key)
                || !revision_valid(r.revision)
                || last.is_some_and(|k| k >= r.asset_key.as_str())
                || !r.rights.valid()
                || r.eligible != r.rights.permits_public_use_at(now)
                || q.purpose.is_some() && q.purpose != r.purpose
                || q.locale.is_some() && q.locale != r.locale
                || q.format.is_some_and(|f| f != r.inspection.format)
                || q.content_hash
                    .as_ref()
                    .is_some_and(|h| h != &r.inspection.content_hash)
                || q.has_variants.is_some_and(|v| v == r.variants.is_empty())
                || q.variant.as_ref().is_some_and(|v| !r.variants.contains(v))
                || q.rights.is_some_and(|filter| !r.matches(filter, now))
            {
                return Err(Failure::ReceiptMismatch);
            }
            last = Some(&r.asset_key);
        }
        Ok(())
    }
}
impl AssetSummary {
    fn matches(&self, filter: RightsFilter, now: i64) -> bool {
        use MediaRightsV1 as R;
        use RightsFilter as F;
        match (filter, &self.rights) {
            (F::Owned, R::Owned { .. })
            | (F::Licensed, R::Licensed { .. })
            | (F::Restricted, R::Restricted { .. })
            | (F::Unknown, R::Unknown { .. })
            | (F::PublicDomain, R::PublicDomain { .. }) => true,
            (
                F::Expired,
                R::Licensed {
                    expires_at_utc_seconds: Some(t),
                    ..
                },
            ) => *t <= now,
            (F::Eligible, _) => self.eligible,
            (F::Blocked, _) => !self.eligible,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetVersionQuery {
    pub site: MediaSiteV1,
    pub asset_key: String,
    pub asset_revision: u64,
    pub variant: Option<String>,
    pub after: Option<String>,
    #[schemars(range(min=1,max=MAX_LIBRARY_ROWS))]
    pub limit: u16,
}
impl AssetVersionQuery {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        MediaLibraryReadV1 {
            site: self.site.clone(),
            asset_key: self.asset_key.clone(),
            revision: Some(self.asset_revision),
        }
        .validate(tenant)?;
        if !(1..=MAX_LIBRARY_ROWS).contains(&self.limit)
            || self.variant.as_deref().is_some_and(|v| !key(v))
            || self.after.as_deref().is_some_and(|k| !digest(k))
        {
            return Err(Failure::InvalidMetadata);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Block,
    Card,
    Font,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetUsage {
    pub placement: Placement,
    pub page_key: Option<String>,
    pub cms_revision_id: Option<String>,
    pub block_key: Option<String>,
    pub card_number: Option<u32>,
    pub design_revision: Option<u64>,
    pub font: Option<String>,
    pub templates: Vec<String>,
    pub variant: String,
    pub current_authored: bool,
    pub delivery_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetUsagePage {
    pub site: MediaSiteV1,
    pub asset_key: String,
    pub asset_revision: u64,
    pub latest_revision: u64,
    pub eligible_for_new_release: bool,
    pub entries: Vec<AssetUsage>,
    pub next: Option<String>,
}
impl AssetUsagePage {
    pub fn validate_for(&self, q: &AssetVersionQuery) -> Result<(), Failure> {
        if self.site != q.site
            || self.asset_key != q.asset_key
            || self.asset_revision != q.asset_revision
            || self.latest_revision < q.asset_revision
            || (self.eligible_for_new_release && self.latest_revision != q.asset_revision)
            || self.entries.len() > usize::from(q.limit)
            || self.next.as_ref().is_some_and(|n| {
                !digest(n)
                    || Some(n) == q.after.as_ref()
                    || self.entries.len() != usize::from(q.limit)
            })
            || self.entries.iter().any(|r| {
                !key(&r.variant)
                    || q.variant.as_ref().is_some_and(|v| v != &r.variant)
                    || r.delivery_key.as_deref().is_some_and(|k| !digest(k))
                    || match r.placement {
                        Placement::Font => r.design_revision.is_none() || r.font.is_none(),
                        Placement::Block | Placement::Card => {
                            r.page_key.is_none()
                                || r.cms_revision_id.is_none()
                                || r.block_key.is_none()
                                || (r.placement == Placement::Card) != r.card_number.is_some()
                        }
                    }
            })
        {
            return Err(Failure::ReceiptMismatch);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> MediaSiteV1 {
        MediaSiteV1 {
            tenant_id: "tenant".into(),
            site_key: "shop".into(),
        }
    }

    #[test]
    fn exact_asset_and_tenant_are_required_for_usage() {
        let mut q = AssetVersionQuery {
            site: site(),
            asset_key: "hero".into(),
            asset_revision: 2,
            variant: Some("original".into()),
            limit: 1,
            after: None,
        };
        assert_eq!(q.validate("another"), Err(Failure::ScopeDenied));
        assert!(q.validate("tenant").is_ok());
        q.asset_revision = 0;
        assert!(q.validate("tenant").is_err());
        q.asset_revision = 2;
        q.after = Some("../another".into());
        assert!(q.validate("tenant").is_err());
        let mut page = AssetUsagePage {
            site: site(),
            asset_key: "hero".into(),
            asset_revision: 2,
            latest_revision: 3,
            eligible_for_new_release: true,
            entries: vec![],
            next: None,
        };
        q.after = None;
        assert_eq!(page.validate_for(&q), Err(Failure::ReceiptMismatch));
        page.eligible_for_new_release = false;
        assert!(page.validate_for(&q).is_ok());
    }

    #[test]
    fn rights_filters_use_observation_time_and_validate_the_returned_row() {
        let mut q = MediaLibraryFilter {
            site: site(),
            limit: 10,
            rights: Some(RightsFilter::Expired),
            locale: Some("pt-BR".into()),
            purpose: None,
            format: None,
            has_variants: None,
            variant: None,
            content_hash: None,
            after: None,
        };
        assert!(q.validate("tenant").is_ok());
        let mut p = AssetPage {
            site: site(),
            observed_at_utc_seconds: 99,
            next: None,
            entries: vec![AssetSummary {
                asset_key: "poster".into(),
                revision: 1,
                title: "Poster".into(),
                locale: Some("pt-BR".into()),
                purpose: None,
                inspection: MediaInspectionV1 {
                    format: MediaFormatV1::Pdf,
                    content_hash: "a".repeat(64),
                    byte_length: 15,
                    level: MediaInspectionLevelV1::SignatureOnly,
                    dimensions: None,
                },
                rights: MediaRightsV1::Licensed {
                    license: "Once".into(),
                    evidence: "Receipt".into(),
                    expires_at_utc_seconds: Some(100),
                    attribution: None,
                },
                eligible: true,
                allow_derivatives: false,
                variants: vec![],
            }],
        };
        assert_eq!(p.validate_for(&q), Err(Failure::ReceiptMismatch));
        p.observed_at_utc_seconds = 100;
        assert!(p.validate_for(&q).is_err());
        p.entries[0].eligible = false;
        assert!(p.validate_for(&q).is_ok());
        q.rights = Some(RightsFilter::Eligible);
        assert!(p.validate_for(&q).is_err());
        q.locale = Some("pt--BR".into());
        assert!(q.validate("tenant").is_err());
        q.locale = None;
        q.variant = Some("small".into());
        q.has_variants = Some(false);
        assert!(q.validate("tenant").is_err());
    }
}

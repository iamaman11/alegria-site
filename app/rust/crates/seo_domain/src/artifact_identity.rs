pub use truth_domain::site_scope::{canonical_scope_tuple, scope_signature};

pub use primitives::hash::artifact_key as seo_artifact_key;

pub use planning_domain::identity::ContentGapDetector;

pub fn canonical_slug(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in input.trim().chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

pub use planning_domain::identity::clamp_score;

#[cfg(test)]
mod tests {
    use super::{canonical_scope_tuple, canonical_slug, scope_signature};

    #[test]
    fn scope_tuple_is_order_and_case_stable() {
        let a = canonical_scope_tuple(&[("Market", "BY"), ("Locale", "ru-RU")]);
        let b = canonical_scope_tuple(&[("locale", " RU-RU "), ("market", "by")]);
        assert_eq!(a, b);
        assert_eq!(
            scope_signature(&[("Market", "BY")]),
            scope_signature(&[("market", " by ")])
        );
    }

    #[test]
    fn slug_preserves_human_unicode_keywords() {
        assert_eq!(
            canonical_slug("Виза в Испанию: документы и сроки 2026"),
            "виза-в-испанию-документы-и-сроки-2026"
        );
        assert_eq!(
            canonical_slug("España: visado turístico"),
            "españa-visado-turístico"
        );
    }

    #[test]
    fn slug_is_ascii_and_stable() {
        assert_eq!(
            canonical_slug(" Tourist Visa / Belarus "),
            "tourist-visa-belarus"
        );
    }
}

#[cfg(test)]
mod content_gap_identity_tests {
    use super::ContentGapDetector as Detector;

    #[test]
    fn gap_identity_distinguishes_owner_and_detector() {
        let d = Detector::MissingVerifiedSupport;
        let a = d.key("scope", "page-a", "fees");
        assert_eq!(a, d.key("scope", "page-a", "fees"));
        assert_ne!(a, d.key("scope", "page-b", "fees"));
        assert_ne!(a, Detector::SerpReliability.key("scope", "", "fees"));
        assert_ne!(a, Detector::GraphCoverage.key("scope", "page-a", "fees"));
        assert!(!d.valid_owner(""));
        assert!(!d.valid_owner(" "));
        assert!(Detector::GraphCoverage.valid_owner(""));
        assert!(Detector::ReconcileCoverage.valid_owner(""));
        assert!(!Detector::SerpReliability.valid_owner("page-a"));
        assert_ne!(d.key("a|b", "c", "d"), d.key("a", "b|c", "d"));
        assert_eq!(Detector::from_reason(d.reason()), Some(d));
        assert_eq!(Detector::from_reason("unknown"), None);
    }
}

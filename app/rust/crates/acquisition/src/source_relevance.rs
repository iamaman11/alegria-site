//! Source-page and DOM relevance gates, before any Truth or editorial decisions.
//!
//! Acquisition owns the input classification. Temporal activities orchestrate
//! these pure policies and retain their existing wire/activity names.

use primitives::lexical::LexicalText;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageMode {
    ContentPage,
    MenuPage,
    DirectoryPage,
    LandingPage,
    UtilityPage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageUtilityClassifierInput {
    pub url: String,
    pub title: String,
    pub raw_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PageUtilityClassifierOutput {
    pub page_mode: PageMode,
    pub allow_procedural_extraction: bool,
    pub allow_editorial_extraction: bool,
    pub allow_structural_extraction: bool,
}

pub fn classify_page(input: &PageUtilityClassifierInput) -> PageUtilityClassifierOutput {
    // Page purpose must be supported by its identity or a complete short
    // label, not a keyword mentioned in the main content or footer.
    let title = LexicalText::new(&input.title);
    let body = LexicalText::new(&input.raw_text);
    let leaf = url::Url::parse(&input.url)
        .ok()
        .and_then(|url| {
            url.path_segments()?
                .rfind(|segment| !segment.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let path = LexicalText::new(&leaf);
    let label = |values: &[&str]| {
        values
            .iter()
            .any(|value| title.is_label(value) || path.is_label(value) || body.is_label(value))
    };
    let page_mode = if label(&[
        "sitemap",
        "all countries",
        "directory",
        "каталог",
        "katalog",
    ]) {
        PageMode::DirectoryPage
    } else if label(&[
        "menu",
        "navigation",
        "breadcrumb",
        "breadcrumbs",
        "навигация",
    ]) {
        PageMode::MenuPage
    } else if label(&[
        "login",
        "sign in",
        "signin",
        "privacy",
        "privacy policy",
        "cookie",
        "cookies",
        "cookie settings",
        "privacy and cookies",
        "utility",
        "политика конфиденциальности",
        "polityka prywatności",
    ]) {
        PageMode::UtilityPage
    } else if label(&[
        "landing",
        "hero",
        "hero consultation",
        "book now",
        "consultation",
    ]) {
        PageMode::LandingPage
    } else {
        PageMode::ContentPage
    };

    let (allow_procedural_extraction, allow_editorial_extraction, allow_structural_extraction) =
        match page_mode {
            PageMode::ContentPage => (true, true, true),
            PageMode::LandingPage => (false, true, true),
            PageMode::MenuPage | PageMode::DirectoryPage | PageMode::UtilityPage => {
                (false, false, false)
            }
        };

    PageUtilityClassifierOutput {
        page_mode,
        allow_procedural_extraction,
        allow_editorial_extraction,
        allow_structural_extraction,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlockRole {
    ContentMain,
    Navigation,
    Footer,
    Header,
    Sidebar,
    RelatedLinks,
    Toc,
    Breadcrumbs,
    Promo,
    Form,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomBlockInput {
    pub dom_block_id: String,
    pub block_role: BlockRole,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DomBlockDecision {
    pub dom_block_id: String,
    pub block_role: BlockRole,
    pub content_relevance_score: f32,
    pub allow_extraction: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DomBlockRelevanceOutput {
    pub blocks: Vec<DomBlockDecision>,
}

/// Use identical section-role inference in the real activity and expert trace.
pub fn block_role_for_section(section_type: &str, heading: &str) -> BlockRole {
    let section_type = section_type.to_lowercase();
    let heading = heading.to_lowercase();
    if section_type.contains("nav") || heading.contains("breadcrumb") {
        BlockRole::Navigation
    } else if section_type.contains("toc") {
        BlockRole::Toc
    } else if section_type.contains("footer") {
        BlockRole::Footer
    } else {
        BlockRole::ContentMain
    }
}

pub fn score_dom_blocks(blocks: &[DomBlockInput]) -> DomBlockRelevanceOutput {
    let mut decisions = Vec::with_capacity(blocks.len());
    for block in blocks {
        // Role is a caller-supplied structural observation. Visa/currency
        // terms do not make a block more structurally relevant.
        let score = if block.text.trim().is_empty() {
            0.0
        } else {
            match block.block_role {
                BlockRole::ContentMain => 0.85,
                BlockRole::RelatedLinks => 0.2,
                BlockRole::Toc | BlockRole::Breadcrumbs => 0.1,
                BlockRole::Navigation
                | BlockRole::Footer
                | BlockRole::Header
                | BlockRole::Sidebar
                | BlockRole::Promo
                | BlockRole::Form => 0.05,
            }
        };

        let allow_extraction = matches!(block.block_role, BlockRole::ContentMain) && score >= 0.5;
        decisions.push(DomBlockDecision {
            dom_block_id: block.dom_block_id.clone(),
            block_role: block.block_role.clone(),
            content_relevance_score: score,
            allow_extraction,
        });
    }
    DomBlockRelevanceOutput { blocks: decisions }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionPreludeInput {
    pub page: PageUtilityClassifierInput,
    pub dom_blocks: Vec<DomBlockInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionPreludeOutput {
    pub page_utility: PageUtilityClassifierOutput,
    pub dom_relevance: DomBlockRelevanceOutput,
}

pub fn extraction_prelude(input: &ExtractionPreludeInput) -> ExtractionPreludeOutput {
    let page_utility = classify_page(&input.page);
    let mut dom_relevance = score_dom_blocks(&input.dom_blocks);
    if !page_utility.allow_structural_extraction {
        for block in &mut dom_relevance.blocks {
            block.allow_extraction = false;
        }
    }
    ExtractionPreludeOutput {
        page_utility,
        dom_relevance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(raw_text: &str) -> PageUtilityClassifierInput {
        PageUtilityClassifierInput {
            url: "https://example.org/source".to_string(),
            title: "Travel requirements".to_string(),
            raw_text: raw_text.to_string(),
        }
    }

    fn block(role: BlockRole, text: &str) -> DomBlockInput {
        DomBlockInput {
            dom_block_id: "body-1".to_string(),
            block_role: role,
            text: text.to_string(),
        }
    }

    #[test]
    fn source_page_gates_match_acquisition_rules() {
        let content = classify_page(&page("Visa fee EUR 25"));
        assert_eq!(content.page_mode, PageMode::ContentPage);
        assert!(content.allow_procedural_extraction);
        assert!(content.allow_editorial_extraction);
        assert!(content.allow_structural_extraction);

        let landing = classify_page(&page("Hero consultation"));
        assert_eq!(landing.page_mode, PageMode::LandingPage);
        assert!(!landing.allow_procedural_extraction);
        assert!(landing.allow_editorial_extraction);
        assert!(landing.allow_structural_extraction);

        let utility = classify_page(&page("Cookie settings"));
        assert_eq!(utility.page_mode, PageMode::UtilityPage);
        assert!(!utility.allow_structural_extraction);
        assert!(!utility.allow_editorial_extraction);
    }

    #[test]
    fn article_mentions_do_not_change_page_purpose() {
        let mut input = page("Compare cookie recipes, privacy tools and directory services.");
        input.url = "https://menu.example.org/articles?next=/login".into();
        input.title = "Choosing a consultation service".into();
        assert_eq!(classify_page(&input).page_mode, PageMode::ContentPage);
        input.url = "https://example.org/privacy-policy".into();
        assert_eq!(classify_page(&input).page_mode, PageMode::UtilityPage);
    }

    #[test]
    fn structural_scores_are_subject_neutral_and_blank_content_is_rejected() {
        let output = score_dom_blocks(&[
            block(BlockRole::ContentMain, "Visa fee EUR 25"),
            block(BlockRole::ContentMain, "Wooden table assembly"),
            block(BlockRole::ContentMain, "  "),
        ]);
        assert_eq!(
            output.blocks[0].content_relevance_score,
            output.blocks[1].content_relevance_score
        );
        assert!(output.blocks[1].allow_extraction);
        assert!(!output.blocks[2].allow_extraction);
    }

    #[test]
    fn structural_source_role_cannot_be_bypassed_by_keywords() {
        let blocks = score_dom_blocks(&[
            block(BlockRole::ContentMain, "Visa application fee EUR 25"),
            block(BlockRole::Navigation, "Visa fee EUR 25"),
        ]);
        assert_eq!(blocks.blocks.len(), 2);
        assert!(blocks.blocks[0].allow_extraction);
        assert!(!blocks.blocks[1].allow_extraction);
        assert!(
            blocks.blocks[0].content_relevance_score > blocks.blocks[1].content_relevance_score
        );
    }

    #[test]
    fn page_gate_blocks_dom_extraction_even_for_main_content() {
        let result = extraction_prelude(&ExtractionPreludeInput {
            page: page("Privacy and cookies"),
            dom_blocks: vec![block(BlockRole::ContentMain, "Visa fee EUR 25")],
        });
        assert!(!result.page_utility.allow_structural_extraction);
        assert!(!result.dom_relevance.blocks[0].allow_extraction);
    }

    #[test]
    fn section_role_and_json_discriminators_remain_stable() {
        assert_eq!(
            block_role_for_section("NAVIGATION", "Visa"),
            BlockRole::Navigation
        );
        assert_eq!(
            block_role_for_section("text", "Breadcrumbs"),
            BlockRole::Navigation
        );
        assert_eq!(block_role_for_section("TOC", "Visa"), BlockRole::Toc);
        assert_eq!(block_role_for_section("footer", "Visa"), BlockRole::Footer);
        assert_eq!(
            block_role_for_section("content", "Visa"),
            BlockRole::ContentMain
        );
        assert_eq!(
            serde_json::to_string(&PageMode::DirectoryPage).unwrap(),
            "\"directory_page\""
        );
        assert_eq!(
            serde_json::to_string(&BlockRole::ContentMain).unwrap(),
            "\"content_main\""
        );
    }
}

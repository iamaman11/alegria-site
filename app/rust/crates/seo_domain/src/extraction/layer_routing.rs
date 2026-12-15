//! Classify source sections into editorial and factual extraction lanes.
use primitives::lexical::LexicalText;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LayerRouterInput {
    pub section_id: String,
    pub heading_text: String,
    pub raw_text: String,
    pub source_tier: String,
    pub block_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LayerScores {
    pub procedural: f32,
    pub operational: f32,
    pub editorial: f32,
    pub seo: f32,
    pub commercial: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SecondaryLayer {
    pub layer: String,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LayerRouterOutput {
    pub layer_scores: LayerScores,
    pub primary_layer: String,
    pub secondary_layers: Vec<SecondaryLayer>,
    pub confidence: f32,
    pub needs_hitl: bool,
    pub hitl_reason: Option<String>,
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

pub fn execute(input: &LayerRouterInput) -> LayerRouterOutput {
    // Source authority and block metadata are not observed language.
    let heading = LexicalText::new(&input.heading_text);
    let body = LexicalText::new(&input.raw_text);
    let has = |phrase: &str| heading.has(phrase) || body.has(phrase);
    let prefix = |stem: &str| heading.has_prefix(stem) || body.has_prefix(stem);

    let mut p = 0.15f32;
    let mut o = 0.10f32;
    let mut e = 0.10f32;
    let mut s = 0.05f32;
    let mut c = 0.05f32;

    if has("eur") && (has("fee") || prefix("сбор")) {
        p += 0.12;
    }
    for k in ["документ", "паспорт", "сбор", "fee", "must", "требует"] {
        if has(k) || (matches!(k, "документ" | "паспорт" | "сбор" | "требует") && prefix(k))
        {
            p += 0.12;
        }
    }
    for k in [
        "schedule",
        "service hours",
        "opening hours",
        "business hours",
        "график",
        "выходн",
        "holiday",
        "notice",
        "время работы",
    ] {
        if has(k) || (matches!(k, "график" | "выходн") && prefix(k)) {
            o += 0.14;
        }
    }
    for k in ["faq", "как", "почему", "совет", "ошибка", "pain"] {
        if has(k) || (matches!(k, "совет" | "ошибка") && prefix(k)) {
            e += 0.11;
        }
    }
    for k in ["ключев", "seo", "serp", "ранжир", "интент"] {
        if has(k) || (matches!(k, "ключев" | "ранжир" | "интент") && prefix(k)) {
            s += 0.14;
        }
    }
    for k in [
        "price",
        "цена",
        "услуга",
        "стоимость услуги",
        "под ключ",
        "консультац",
        "заказать",
    ] {
        if has(k) || (k == "консультац" && prefix(k)) {
            c += 0.14;
        }
    }

    let scores = LayerScores {
        procedural: clamp01(p),
        operational: clamp01(o),
        editorial: clamp01(e),
        seo: clamp01(s),
        commercial: clamp01(c),
    };

    let mut ranked = vec![
        ("procedural".to_string(), scores.procedural),
        ("operational".to_string(), scores.operational),
        ("editorial".to_string(), scores.editorial),
        ("seo".to_string(), scores.seo),
        ("commercial".to_string(), scores.commercial),
    ];
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let primary_layer = ranked[0].0.clone();
    let confidence = ranked[0].1;
    let mut secondary_layers = Vec::new();
    for (layer, score) in ranked.iter().skip(1) {
        if *score >= 0.50 {
            secondary_layers.push(SecondaryLayer {
                layer: layer.clone(),
                confidence: *score,
            });
        }
    }

    let needs_hitl = confidence < 0.60;
    let hitl_reason = if needs_hitl {
        Some("low_layer_confidence".to_string())
    } else {
        None
    };

    LayerRouterOutput {
        layer_scores: scores,
        primary_layer,
        secondary_layers,
        confidence,
        needs_hitl,
        hitl_reason,
    }
}

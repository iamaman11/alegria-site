//! Shared Unicode lexical matching. A match is a text feature, not a fact.
#[derive(Debug)]
pub struct LexicalText {
    tokens: Vec<String>,
}

impl LexicalText {
    pub fn new(value: &str) -> Self {
        Self {
            tokens: value
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|token| !token.is_empty())
                .map(|token| token.to_lowercase().replace('ё', "е"))
                .collect(),
        }
    }

    /// Exact token or contiguous token phrase; never an interior substring.
    pub fn has(&self, phrase: &str) -> bool {
        let phrase = Self::new(phrase);
        !phrase.tokens.is_empty()
            && self
                .tokens
                .windows(phrase.tokens.len())
                .any(|window| window == phrase.tokens.as_slice())
    }

    /// Explicit inflection stem at the start of a token, not arbitrary infix.
    /// Callers own the vocabulary and its language limitations.
    pub fn has_prefix(&self, prefix: &str) -> bool {
        let prefix = prefix.to_lowercase().replace('ё', "е");
        !prefix.is_empty()
            && self
                .tokens
                .iter()
                .any(|token| token.starts_with(prefix.as_str()))
    }

    /// The complete text is the label (allowing separators and case variants).
    pub fn is_label(&self, label: &str) -> bool {
        !self.tokens.is_empty() && self.tokens == Self::new(label).tokens
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_boundaries_and_explicit_prefixes() {
        let text = LexicalText::new("Микрочип, ИП; ключевые слова; SELF-EMPLOYED; museum");
        assert!(text.has("ип"));
        assert!(!LexicalText::new("микрочип").has("ип"));
        assert!(text.has("self employed"));
        assert!(text.has_prefix("ключев"));
        assert!(!text.has("seo"));
        assert!(LexicalText::new("Cookie-settings").is_label("cookie settings"));
        assert!(!LexicalText::new("Cookie settings are available").is_label("cookie settings"));
    }
}

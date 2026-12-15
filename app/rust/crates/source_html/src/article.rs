//! Text for a supplied document. Raw capture replay keeps its original
//! heading paths, byte boundaries and hashes in html_sections.
use ego_tree::iter::Edge;
use scraper::{node::Node, Html};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArticleRegion {
    Main,
    Article,
    Body,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ArticleText {
    pub region: ArticleRegion,
    pub text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ArticleError {
    Empty,
    Ambiguous,
}

fn excluded(el: &scraper::node::Element) -> bool {
    matches!(
        el.name(),
        "head"
            | "script"
            | "style"
            | "noscript"
            | "template"
            | "iframe"
            | "canvas"
            | "svg"
            | "nav"
            | "footer"
            | "aside"
            | "button"
            | "select"
            | "textarea"
    ) || el.attr("hidden").is_some()
        || el.attr("inert").is_some()
        || el
            .attr("aria-hidden")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        || matches!(
            el.attr("role"),
            Some("navigation" | "contentinfo" | "complementary" | "search" | "banner")
        )
}

fn line_boundary(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "br"
            | "li"
            | "tr"
            | "section"
            | "article"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "pre"
            | "dt"
            | "dd"
    )
}

/// Choose a single explicit main region, then a single article, then the
/// body of a simple document. Never concatenate unrelated article cards.
/// Both walks are iterative, including for deeply nested supplied HTML.
pub fn supplied_article(html: &str) -> Result<ArticleText, ArticleError> {
    let doc = Html::parse_document(html);
    let mut main = None;
    let mut article = None;
    let mut multiple_articles = false;
    let mut body = None;
    let mut skip = None;
    for edge in doc.tree.root().traverse() {
        let node = match edge {
            Edge::Close(n) => {
                if skip == Some(n.id()) {
                    skip = None;
                }
                continue;
            }
            Edge::Open(n) if skip.is_none() => n,
            _ => continue,
        };
        let Node::Element(el) = node.value() else {
            continue;
        };
        if excluded(el) {
            skip = Some(node.id());
        } else if el.name() == "main" || el.attr("role") == Some("main") {
            if main.replace(node).is_some() {
                return Err(ArticleError::Ambiguous);
            }
        } else if el.name() == "article" {
            multiple_articles |= article.replace(node).is_some();
        } else if el.name() == "body" {
            body = Some(node);
        }
    }
    let (root, region) = match (main, article, body) {
        (Some(n), _, _) => (n, ArticleRegion::Main),
        (_, Some(_), _) if multiple_articles => return Err(ArticleError::Ambiguous),
        (_, Some(n), _) => (n, ArticleRegion::Article),
        (_, _, Some(n)) => (n, ArticleRegion::Body),
        _ => return Err(ArticleError::Empty),
    };

    let mut raw = String::new();
    for edge in root.traverse() {
        let node = match edge {
            Edge::Open(n) | Edge::Close(n) => n,
        };
        if let Some(id) = skip {
            if matches!(edge, Edge::Close(_)) && node.id() == id {
                skip = None;
            }
            continue;
        }
        match node.value() {
            Node::Element(el) if excluded(el) => skip = Some(node.id()),
            Node::Element(el) if line_boundary(el.name()) => raw.push('\n'),
            Node::Element(el) if matches!(el.name(), "td" | "th") => raw.push(' '),
            Node::Text(text) if matches!(edge, Edge::Open(_)) => {
                raw.extend(
                    text.chars()
                        .map(|c| if c.is_whitespace() { ' ' } else { c }),
                );
            }
            _ => {}
        }
    }
    let text = raw
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        return Err(ArticleError::Empty);
    }
    Ok(ArticleText { region, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_main_owns_its_wrapped_headings_not_the_surrounding_page() {
        let doc = supplied_article(
            r#"
            <header><article>Teaser</article></header>
            <nav><h2>News</h2>Menu</nav>
            <main><div><h1>Переезд</h1></div>
              <aside>Promotion</aside><div role="navigation">Links</div>
              <article><h2>Rent</h2><p>Check
                <b>one</b> address.</p>
              <div hidden><p>Private</p></div><p aria-hidden="true">Hidden</p>
              <script>code()</script><template>Other</template>
              <footer>Contact</footer></article>
            </main><footer><h3>About</h3>Sitemap</footer>"#,
        )
        .unwrap();
        assert_eq!(doc.region, ArticleRegion::Main);
        assert_eq!(doc.text, "Переезд\nRent\nCheck one address.");
    }

    #[test]
    fn explicit_regions_and_plain_fragments_are_distinct() {
        assert_eq!(
            supplied_article("<article><p>Test</p></article>")
                .unwrap()
                .region,
            ArticleRegion::Article
        );
        assert_eq!(
            supplied_article("<table><tr><td>12</td><td>USD</td></tr></table>")
                .unwrap()
                .text,
            "12 USD"
        );
        assert_eq!(
            supplied_article("<main hidden>Old</main><div role=main>Now</div>")
                .unwrap()
                .text,
            "Now"
        );
        assert_eq!(
            supplied_article("<main>One</main><main>Two</main>"),
            Err(ArticleError::Ambiguous)
        );
        assert_eq!(
            supplied_article("<article>A</article><article>B</article>"),
            Err(ArticleError::Ambiguous)
        );
        assert_eq!(
            supplied_article("<main><nav>Menu</nav></main><footer>More</footer>"),
            Err(ArticleError::Empty)
        );
    }
}

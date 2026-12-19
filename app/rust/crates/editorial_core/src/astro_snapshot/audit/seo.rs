use super::*;
use crate::cms_content::InlineContentV1;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Graph {
    #[serde(rename = "@context")]
    context: String,
    #[serde(rename = "@graph")]
    nodes: Vec<Node>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "@type", deny_unknown_fields)]
enum Node {
    WebPage {
        name: String,
        url: String,
        #[serde(rename = "inLanguage")]
        language: String,
        description: Option<String>,
    },
    BreadcrumbList {
        #[serde(rename = "itemListElement")]
        items: Vec<Crumb>,
    },
    FAQPage {
        #[serde(rename = "mainEntity")]
        questions: Vec<Question>,
    },
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Crumb {
    #[serde(rename = "@type")]
    kind: String,
    position: usize,
    name: String,
    item: String,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    #[serde(rename = "@type")]
    kind: String,
    name: String,
    #[serde(rename = "acceptedAnswer")]
    answer: Answer,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    #[serde(rename = "@type")]
    kind: String,
    text: String,
}

fn matches_graph(
    graph: Graph,
    doc: &Html,
    page: &AstroPageSnapshotV1,
    origin: &str,
    canonical: &str,
) -> bool {
    let content = &page.revision.content;
    let crumbs: Vec<_> = doc.select(&sel("nav[aria-label=Breadcrumb] a")).collect();
    let questions: Vec<_> = doc.select(&sel("main [data-kind=faq] details")).collect();
    let authored: Vec<_> = content
        .blocks
        .iter()
        .flat_map(|b| match &b.body {
            ContentBlockBodyV1::Faq { items } => items.as_slice(),
            _ => &[],
        })
        .collect();
    if graph.context != "https://schema.org" || authored.len() != questions.len() {
        return false;
    }
    let mut web = false;
    let mut trail = crumbs.is_empty();
    let mut faq = questions.is_empty();
    for node in graph.nodes {
        match node {
            Node::WebPage {
                name,
                url,
                language,
                description,
            } if !web => {
                web = name == content.title
                    && url == canonical
                    && language == page.locale
                    && description == content.meta_description;
                if !web {
                    return false;
                }
            }
            Node::BreadcrumbList { items } if !trail => {
                trail = items.len() == crumbs.len()
                    && items
                        .iter()
                        .zip(&crumbs)
                        .enumerate()
                        .all(|(i, (item, el))| {
                            item.kind == "ListItem"
                                && item.position == i + 1
                                && normal(&item.name) == label(*el)
                                && el.attr("href").is_some_and(|path| {
                                    path.starts_with('/')
                                        && !path.starts_with("//")
                                        && item.item == format!("{origin}{path}")
                                })
                        });
                if !trail {
                    return false;
                }
            }
            Node::FAQPage { questions: rows } if !faq => {
                faq = rows.len() == questions.len()
                    && rows
                        .iter()
                        .zip(&questions)
                        .zip(&authored)
                        .all(|((q, el), source)| {
                            let answer: String = source
                                .answer
                                .iter()
                                .map(|run| match run {
                                    InlineContentV1::Text { text }
                                    | InlineContentV1::Link { text, .. }
                                    | InlineContentV1::Emphasis { text }
                                    | InlineContentV1::Strong { text } => text.as_str(),
                                })
                                .collect();
                            q.kind == "Question"
                                && q.answer.kind == "Answer"
                                && q.name == source.question
                                && q.answer.text == answer
                                && el.select(&sel("summary")).map(label).eq([normal(&q.name)])
                                && el.select(&sel("p")).map(label).eq([normal(&answer)])
                        });
                if !faq {
                    return false;
                }
            }
            _ => return false,
        }
    }
    web && trail && faq
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub language: String,
    pub h1: String,
    pub robots: Option<String>,
    pub canonical_count: u32,
    pub json_ld_count: u32,
    pub issues: Vec<Issue>,
}

pub(super) fn inspect(doc: &Html, page: &AstroPageSnapshotV1, origin: Option<&str>) -> Metadata {
    let mut issues = vec![];
    let lang = doc
        .select(&sel("html"))
        .next()
        .and_then(|el| el.attr("lang"))
        .unwrap_or("");
    let h1: Vec<_> = doc.select(&sel("h1")).map(label).collect();
    let meta = |name: &str| {
        doc.select(&sel("head meta[name]"))
            .filter(|el| {
                el.attr("name")
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
            })
            .map(|el| el.attr("content").unwrap_or("").to_owned())
            .collect::<Vec<_>>()
    };
    let robots = meta("robots");
    let content = &page.revision.content;
    if lang != page.locale {
        issues.push(Issue::Language);
    }
    if !doc
        .select(&sel("head title"))
        .map(label)
        .eq([normal(&content.title)])
    {
        issues.push(Issue::Title);
    }
    if h1 != [normal(&content.title)] {
        issues.push(Issue::Heading);
    }
    if !meta("description")
        .iter()
        .eq(content.meta_description.iter())
    {
        issues.push(Issue::Description);
    }
    if origin.is_none() && robots != ["noindex,nofollow"] || origin.is_some() && !robots.is_empty()
    {
        issues.push(Issue::Robots);
    }
    if doc.select(&sel("base[href]")).next().is_some() {
        issues.push(Issue::BaseUrl);
    }
    let canonicals: Vec<_> = doc.select(&sel("link[rel~=canonical i]")).collect();
    let canonical = origin.map(|o| format!("{o}{}", path(&page.url_path)));
    if !canonicals
        .iter()
        .map(|el| el.attr("href"))
        .eq(canonical.as_deref().map(Some))
    {
        issues.push(Issue::Canonical);
    }
    let scripts: Vec<_> = doc
        .select(&sel("script[type]"))
        .filter(|el| {
            el.attr("type")
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/ld+json")
        })
        .collect();
    if scripts.len() != usize::from(origin.is_some()) {
        issues.push(Issue::StructuredData);
    }
    for script in &scripts {
        match crate::operation_owner_schema_json::decode_astro_graph(
            &script.text().collect::<String>(),
        ) {
            None => issues.push(Issue::InvalidJsonLd),
            Some(graph) => {
                if let (Some(o), Some(url)) = (origin, &canonical) {
                    if script.attr("src").is_some() || !matches_graph(graph, doc, page, o, url) {
                        issues.push(Issue::GraphMismatch);
                    }
                }
            }
        }
    }
    Metadata {
        language: lang.into(),
        h1: h1.into_iter().next().unwrap_or_default(),
        robots: robots.into_iter().next(),
        canonical_count: canonicals.len() as u32,
        json_ld_count: scripts.len() as u32,
        issues,
    }
}

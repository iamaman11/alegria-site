use super::super::tests::fixture;
use super::*;
use crate::cms_content::{ContentBlockV1, ContentQuestionV1};
use planning_contracts::page_route::{PageRouteRevisionV1, PageRouteSelectorV1};

fn preview(snapshot: &AstroSiteSnapshotV1, html: &str) -> pinned::PreviewReceipt {
    let request = pinned::PreviewRequest {
        audit_offset: None,
        page: PrivateAstroPageReadV1 {
            scope: snapshot.design.scope.clone(),
            build_run_id: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
            dispatch_key: "a".repeat(64),
            snapshot_hash: "b".repeat(64),
            page_key: "catalog-home".into(),
            byte_offset: 20,
        },
        manifest_hash: "c".repeat(64),
        viewport_width_css_px: 390,
        viewport_height_css_px: 844,
        observe_browser: false,
    };
    let page = PrivateAstroPageV1 {
        request: request.page.clone(),
        url_path: "/catalog/".into(),
        revision_id: "revision-1".into(),
        content_hash: "d".repeat(64),
        byte_length: html.len() as u64,
        html_chunk: html[20..24].into(),
        next_byte_offset: Some(24),
    };
    pinned::PreviewReceipt::from_html(request, page, html).unwrap()
}

fn plan() -> PreviewPlan {
    use planning_contracts::author::{AuthoredIntentV1, AuthoredPageKindV1};
    let item = PlanPage {
        key: "catalog".into(),
        topic_key: "products".into(),
        market: "GB".into(),
        locale: "en".into(),
        path: "/catalog/".into(),
        kind: AuthoredPageKindV1::Article,
        intent: AuthoredIntentV1::Informational,
        seo_title: "Catalog".into(),
        h1: "Catalog".into(),
        breadcrumb: "Catalog".into(),
        links: vec![],
        parent: None,
        translation_group: None,
        menu: None,
    };
    PreviewPlan {
        pages: vec![item],
        identities: BTreeMap::from([(
            "catalog".into(),
            PlanIdentity {
                page_node_key: "catalog-home".into(),
            },
        )]),
    }
}

#[test]
fn links_include_final_revision_and_fragment_after_route_decisions() {
    let mut snapshot = fixture();
    let route = |key: &str, address: &str, action| PageRouteReceiptV1 {
        page: PageRouteSelectorV1 {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
            page_key: key.into(),
        },
        plan: PageRouteRevisionV1 {
            revision: 1,
            public_path: address.into(),
            content_revision: "live-revision".into(),
            action,
        },
        dispatch_key: "a".repeat(64),
    };
    snapshot.route_plans = vec![
        route("retired", "/gone/", PageRouteActionV1::Retire),
        route(
            "catalog-home",
            "/old/",
            PageRouteActionV1::Move {
                to_path: "/catalog/".into(),
            },
        ),
    ];
    let html = r##"<html lang=en><head><title>Catalog</title><meta name=robots content="noindex,nofollow"></head>
        <body><h1 id="тест">Catalog</h1><a name="legacy"></a><i id="twice"></i><b id="twice"></b>
        <nav><a href="../old/?q=1#%D1%82%D0%B5%D1%81%D1%82">Old &amp; <strong>new</strong></a>
        <a href="/gone/">Retired</a><a href="/missing">Missing</a><a href="#twice">Duplicate</a>
        <a href="#legacy">Legacy</a><a href="javascript:void(0)">Bad</a><a href="//other.invalid/x">Out</a>
        <a href="/catalog%2f">Bad separator</a></nav></body></html>"##;
    let receipt = preview(&snapshot, html);
    let audit = plan()
        .inspect(&snapshot, &BTreeMap::new(), &receipt, 1, html, |_| panic!())
        .unwrap();
    assert_eq!(audit.issues, [Issue::DuplicateAnchor]);
    let rows = audit.transitions;
    assert_eq!(rows[0].issues, [Issue::Redirect]);
    assert_eq!(rows[0].final_path.as_deref(), Some("/catalog/"));
    assert_eq!(rows[0].text, "Old & new");
    assert_eq!(rows[0].revision_id.as_deref(), Some("revision-1"));
    assert_eq!(rows[1].issues, [Issue::Gone]);
    assert_eq!(rows[2].issues, [Issue::MissingTarget]);
    assert_eq!(rows[3].issues, [Issue::DuplicateAnchor]);
    assert!(rows[4].issues.is_empty());
    assert_eq!(rows[5].issues, [Issue::InvalidHref]);
    assert_eq!(rows[6].destination, Destination::ExternalUnchecked);
    assert_eq!(rows[7].issues, [Issue::InvalidHref]);
}

#[test]
fn full_document_and_all_rows_even_on_later_html_chunks() {
    let snapshot = fixture();
    let html=format!("<html lang=en><title>Catalog</title><meta name=robots content='noindex,nofollow'><h1>Catalog</h1><nav>{}<a href='/absent/'>Last</a></nav>", "<a href='/catalog/'>Menu</a>".repeat(80));
    let mut receipt = preview(&snapshot, &html);
    assert_eq!(receipt.links.len(), 64);
    let mut plan = plan();
    let run = |plan: &PreviewPlan, r: &pinned::PreviewReceipt| {
        plan.inspect(&snapshot, &BTreeMap::new(), r, 2, &html, |_| panic!())
    };
    let first = run(&plan, &receipt).unwrap();
    assert_eq!(first.total_findings, 1);
    assert_eq!(first.next_offset, Some(16));
    receipt.request.audit_offset = Some(80);
    let last = run(&plan, &receipt).unwrap();
    assert_eq!(last.next_offset, None);
    assert_eq!(last.q01_rows, [80]);
    assert_eq!(last.transitions[0].issues, [Issue::MissingTarget]);
    receipt.request.audit_offset = Some(81);
    assert_eq!(run(&plan, &receipt), Err(F::InvalidInput));
    plan.identities.clear();
    assert_eq!(run(&plan, &receipt), Err(F::IdentityMismatch));
}

#[test]
fn release_graph_matches_visible_faq_breadcrumbs_and_canonical() {
    let mut snapshot = fixture();
    let page = &mut snapshot.pages[0];
    page.revision.content.blocks.push(ContentBlockV1 {
        key: "faq".into(),
        body: ContentBlockBodyV1::Faq {
            items: vec![ContentQuestionV1 {
                question: "What?".into(),
                answer: vec![InlineContentV1::Text {
                    text: "A & B".into(),
                }],
            }],
        },
        evidence: vec![],
    });
    let html = r#"<html lang=en><head><title>Catalog</title>
        <link rel="canonical" href="https://shop.test/catalog"><script type="application/ld+json">
        {"@context":"https://schema.org","@graph":[
        {"@type":"WebPage","name":"Catalog","url":"https://shop.test/catalog","inLanguage":"en"},
        {"@type":"BreadcrumbList","itemListElement":[{"@type":"ListItem","position":1,"name":"Home","item":"https://shop.test/"},{"@type":"ListItem","position":2,"name":"Catalog","item":"https://shop.test/catalog"}]},
        {"@type":"FAQPage","mainEntity":[{"@type":"Question","name":"What?","acceptedAnswer":{"@type":"Answer","text":"A \u0026 B"}}]}]}
        </script></head><body><nav aria-label="Breadcrumb"><a href="/">Home</a><a href="/catalog">Catalog</a></nav>
        <main><h1>Catalog</h1><section data-kind="faq"><details><summary>What?</summary><p>A &amp; B</p></details></section></main></body></html>"#;
    let check =
        |s: &str| check_release_metadata(&Html::parse_document(s), page, "https://shop.test");
    assert_eq!(check(html), Ok(()));
    for (from, to) in [
        ("A &amp; B", "Other"),
        ("What?</summary>", "Why?</summary>"),
        ("position\":2", "position\":3"),
        ("inLanguage\":\"en", "inLanguage\":\"ru"),
        ("https://schema.org", "https://else.test"),
        (
            "<link",
            "<link rel='alternate CANONICAL' href='/other'><link",
        ),
        ("href=\"https://shop.test/catalog", "href=\"/catalog"),
        ("ld+json", "plain"),
        ("@graph", "bogus"),
        ("<script", "<script src='remote.js'"),
        ("<title>", "<title>Extra</title><title>"),
    ] {
        assert_eq!(
            check(&html.replace(from, to)),
            Err(F::ContentMismatch),
            "{from}"
        );
    }
    let private = seo::inspect(
        &Html::parse_document(&html.replace("@graph", "invalid")),
        page,
        None,
    );
    assert!(private.issues.contains(&Issue::InvalidJsonLd));
    assert!(private.issues.contains(&Issue::Canonical));
    assert!(private.issues.contains(&Issue::StructuredData));
}

#[test]
fn declared_anchor_is_checked_in_its_own_block_and_against_verified_target_bytes() {
    let mut snapshot = fixture();
    let mut other = snapshot.pages[0].clone();
    other.url_path = "/other/".into();
    other.revision.page.page_key = "other-id".into();
    snapshot.pages.push(other);
    let mut plan = plan();
    let mut target = plan.pages[0].clone();
    target.key = "other".into();
    target.path = "/previous/".into();
    plan.pages.push(target);
    plan.identities.insert(
        "other".into(),
        PlanIdentity {
            page_node_key: "other-id".into(),
        },
    );
    plan.pages[0].links.push("other".into());
    snapshot.pages[0]
        .revision
        .content
        .blocks
        .push(ContentBlockV1 {
            key: "cta".into(),
            body: ContentBlockBodyV1::CallToAction {
                label: "Details".into(),
                target: ContentLinkV1::Page {
                    page_key: "other-id".into(),
                },
            },
            evidence: vec![],
        });
    let html="<html lang=en><title>Catalog</title><meta name=robots content='noindex,nofollow'><h1 id='here'>Catalog</h1><main><section data-block=cta><a href='../other/#here'>More</a></section></main>";
    let receipt = preview(&snapshot, html);
    let run = |target: Result<String, F>| {
        plan.inspect(&snapshot, &BTreeMap::new(), &receipt, 1, html, |s| {
            assert_eq!(s, "/other/");
            target.clone()
        })
    };
    assert_eq!(run(Err(F::ReadbackMismatch)), Err(F::ReadbackMismatch));
    let missing = run(Ok("<h1 id='elsewhere'>Other</h1>".into())).unwrap();
    assert_eq!(missing.reached, 0);
    assert_eq!(
        missing.transitions[0].issues,
        [Issue::MissingAnchor, Issue::AnchorText]
    );
    assert_eq!(missing.transitions[1].issues, [Issue::MissingPlannedLink]);
    assert_eq!(missing.transitions[2].issues, [Issue::PlanRoute]);
    assert_eq!(missing.g07_rows, [0, 1]);
    assert_eq!(missing.q01_rows, [0, 1, 2]);
    let valid = run(Ok("<a name='here'>Other</a>".into())).unwrap();
    assert_eq!(valid.reached, 1);
    assert_eq!(valid.transitions[0].issues, [Issue::AnchorText]);
    assert_eq!(
        valid.transitions[0].authored_text.as_deref(),
        Some("Details")
    );
}

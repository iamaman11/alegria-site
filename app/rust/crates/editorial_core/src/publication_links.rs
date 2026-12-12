//! Pure interpretation of exact observed publication bytes.
//! No filesystem, transport, database or effect authority.
use crate::publishing_contracts::{
    publishing_key as key, PublicFileObservationV1, PublishingFailureV1, ReleasePreviewPageV1,
};
use operation_protocol::owner_content_hash as publishing_content_hash;
use scraper::{Html, Selector};
use std::collections::{BTreeMap, BTreeSet};

const MAX_KEYS: usize = 4096;

/// Read exact page identities and canonical routes from the admitted
/// transport manifest. No filesystem or provider access is performed.
pub fn astro_manifest_pages(
    bytes: &[u8],
    origin: &str,
) -> Result<Vec<ReleasePreviewPageV1>, String> {
    #[derive(serde::Deserialize)]
    struct Page {
        page_node_key: String,
        revision_id: String,
        canonical_url_path: String,
        status: String,
    }
    #[derive(serde::Deserialize)]
    struct Manifest {
        base_url: String,
        page_count: usize,
        pages: Vec<Page>,
    }
    let manifest: Manifest =
        serde_json::from_slice(bytes).map_err(|err| format!("Astro manifest decode: {err}"))?;
    if manifest.base_url != origin
        || manifest.page_count != manifest.pages.len()
        || manifest.pages.is_empty()
        || manifest.pages.len() > 512
    {
        return Err("Astro manifest site identity or page coverage differs".into());
    }
    let mut keys = BTreeSet::new();
    let mut routes = BTreeSet::new();
    let mut pages = Vec::with_capacity(manifest.pages.len());
    for page in manifest.pages {
        let path = &page.canonical_url_path;
        if page.status != "published"
            || page.page_node_key.is_empty()
            || page.revision_id.is_empty()
            || !path.starts_with('/')
            || path.starts_with("//")
            || (path != "/" && path.ends_with('/'))
            || path.contains(['?', '#', '\\'])
            || path.chars().any(char::is_control)
            || !keys.insert(page.page_node_key.clone())
            || !routes.insert(path.clone())
        {
            return Err("Astro manifest page identity invalid".into());
        }
        let relative_path = if path == "/" {
            "index.html".to_owned()
        } else {
            format!("{}/index.html", path.trim_matches('/'))
        };
        pages.push(ReleasePreviewPageV1 {
            page_node_key: page.page_node_key,
            revision_id: page.revision_id,
            canonical_url_path: page.canonical_url_path,
            relative_path,
            required_link_paths: Vec::new(),
        });
    }
    pages.sort_by(|a, b| a.page_node_key.cmp(&b.page_node_key));
    Ok(pages)
}

/// Shared evidence extraction for any exact, independently observed release.
/// Binary assets remain bytes; only the declared HTML documents are decoded.
/// A caller must separately establish durable verification authority.
pub fn extract_verified_release_links<'a>(
    origin: &str,
    delivery_key: &str,
    verification_key: &str,
    candidate_hash: &str,
    release_pages: &[ReleasePreviewPageV1],
    release_files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    proof_observations: &[PublicFileObservationV1],
) -> Result<crate::publishing_contracts::PublishedReleaseLinksV1, PublishingFailureV1> {
    use editorial_core::publishing_contracts::{
        PublishedLinkTargetV1, PublishedMediaFileV1, PublishedPageLinksV1, PublishedReleaseLinksV1,
    };
    use PublishingFailureV1 as F;
    if release_pages.is_empty()
        || !key(delivery_key)
        || !key(verification_key)
        || !key(candidate_hash)
    {
        return Err(F::InvalidInput);
    }
    let base = url::Url::parse(origin).map_err(|_| F::InvalidPath)?;
    let normalize = |path: &str| {
        if path == "/" {
            "/".to_owned()
        } else {
            path.trim_end_matches('/').to_owned()
        }
    };
    let mut routes = BTreeMap::new();
    for page in release_pages {
        if routes
            .insert(normalize(&page.canonical_url_path), page)
            .is_some()
        {
            return Err(F::IdentityMismatch);
        }
    }
    let mut files = BTreeMap::new();
    for (path, bytes) in release_files {
        if files.insert(path, bytes).is_some() {
            return Err(F::IdentityMismatch);
        }
    }
    let mut observations = BTreeMap::new();
    for observation in proof_observations {
        if observations
            .insert(observation.relative_path.as_str(), observation)
            .is_some()
        {
            return Err(F::IdentityMismatch);
        }
    }
    let selector = Selector::parse("body a[href], body area[href]").expect("static selector");
    let base_selector = Selector::parse("base[href]").expect("static selector");
    let style_selector = Selector::parse("style").expect("static selector");
    let media_selector = Selector::parse(
        "img[src], audio[src], video[src], source[src], video[poster], link[rel=stylesheet][href]",
    )
    .expect("static selector");
    let mut pages = Vec::new();
    let mut links = 0_usize;
    for page in release_pages {
        let file = files
            .get(page.relative_path.as_str())
            .ok_or(F::ContentMismatch)?;
        let content_hash = publishing_content_hash(file);
        let observed = observations
            .get(page.relative_path.as_str())
            .ok_or(F::ContentMismatch)?;
        if observed.http_status != 200
            || observed.content_hash != content_hash
            || observed.byte_len != file.len() as u64
        {
            return Err(F::ContentMismatch);
        }
        let html = std::str::from_utf8(file).map_err(|_| F::ContentMismatch)?;
        let doc = Html::parse_document(html);
        let document_url = base
            .join(&page.canonical_url_path)
            .map_err(|_| F::InvalidPath)?;
        let resolution_base = match doc.select(&base_selector).next() {
            Some(element) => document_url
                .join(element.value().attr("href").ok_or(F::InvalidPath)?)
                .map_err(|_| F::InvalidPath)?,
            None => document_url,
        };
        let mut targets = BTreeSet::new();
        for element in doc.select(&selector) {
            let Some(href) = element.value().attr("href") else {
                continue;
            };
            let Ok(target) = resolution_base.join(href) else {
                continue;
            };
            if target.origin() != base.origin()
                || !target.username().is_empty()
                || target.password().is_some()
            {
                continue;
            }
            if let Some(other) = routes.get(&normalize(target.path())) {
                if other.page_node_key != page.page_node_key {
                    targets.insert(PublishedLinkTargetV1 {
                        page_node_key: other.page_node_key.clone(),
                        revision_id: other.revision_id.clone(),
                    });
                }
            }
        }
        let inline_style_hashes: BTreeSet<_> = doc
            .select(&style_selector)
            .map(|style| publishing_content_hash(style.text().collect::<String>().as_bytes()))
            .collect();
        let mut media_files = BTreeMap::new();
        for element in doc.select(&media_selector) {
            for attr in ["src", "poster", "href"] {
                let Some(reference) = element.value().attr(attr) else {
                    continue;
                };
                let Ok(resource) = resolution_base.join(reference) else {
                    continue;
                };
                if resource.origin() != base.origin()
                    || !resource.username().is_empty()
                    || resource.password().is_some()
                    || resource.query().is_some()
                {
                    continue;
                }
                let path = resource.path().trim_start_matches('/');
                let Some(media) = files.get(path) else {
                    continue;
                };
                if path.ends_with(".html")
                    || matches!(
                        path,
                        "sitemap.xml" | "robots.txt" | "alegria-static-manifest.json"
                    )
                {
                    continue;
                }
                let observation = observations.get(path).ok_or(F::ContentMismatch)?;
                let media_hash = publishing_content_hash(media);
                if observation.http_status != 200
                    || observation.content_hash != media_hash
                    || observation.byte_len != media.len() as u64
                {
                    return Err(F::ContentMismatch);
                }
                media_files.insert(
                    path.to_owned(),
                    PublishedMediaFileV1 {
                        relative_path: path.into(),
                        content_hash: media_hash,
                    },
                );
            }
        }
        links = links
            .saturating_add(targets.len())
            .saturating_add(inline_style_hashes.len())
            .saturating_add(media_files.len());
        if links > MAX_KEYS {
            return Err(F::InputTooLarge);
        }
        pages.push(PublishedPageLinksV1 {
            page_node_key: page.page_node_key.clone(),
            revision_id: page.revision_id.clone(),
            canonical_url_path: page.canonical_url_path.clone(),
            html_sha256: content_hash,
            targets: targets.into_iter().collect(),
            inline_style_hashes: inline_style_hashes.into_iter().collect(),
            media_files: media_files.into_values().collect(),
        });
    }
    pages.sort_by(|a, b| a.page_node_key.cmp(&b.page_node_key));
    Ok(PublishedReleaseLinksV1 {
        delivery_key: delivery_key.to_owned(),
        verification_key: verification_key.to_owned(),
        candidate_hash: candidate_hash.to_owned(),
        origin: origin.to_owned(),
        pages,
    })
}

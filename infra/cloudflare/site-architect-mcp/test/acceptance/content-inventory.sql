-- Disposable catalogue for the 1,000-item test only. Provision empty page
-- identities in the topic made by MCP. No CMS content or reviews are seeded.
BEGIN;
WITH scope AS (
    SELECT s.scope_signature FROM site.site_scopes s
    JOIN site.page_nodes n USING (scope_signature)
    WHERE s.site_key=:'site_key' AND s.topic_key='products' AND s.locale='en'
      AND n.canonical_url_path='/model-0/' AND n.lifecycle_state='planned'
)
INSERT INTO site.page_nodes(page_node_key,scope_signature,page_type_key,dominant_intent,
    canonical_slug,canonical_url_path,hierarchy_depth,menu_group,canonical_url_family,lifecycle_state,derivation_version)
SELECT encode(public.digest(convert_to(scope_signature||'|'||i::text,'UTF8'),'sha256'),'hex'),
    scope_signature,'article_page','informational','model-'||i,'/model-'||i||'/',1,
    'site','site_root','planned','acceptance'
FROM scope CROSS JOIN generate_series(1,999) i;
UPDATE site.site_scopes SET page_count=1000 WHERE site_key=:'site_key' AND topic_key='products' AND locale='en';
COMMIT;

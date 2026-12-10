-- A single canonical planning snapshot projection for both the existing
-- writer's stale-state fence and the independent admitted reader.
-- SECURITY INVOKER: calling this helper confers no table privileges.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.site_plan_snapshot_rows_v1(p_scope TEXT)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
SELECT jsonb_build_object(
                'scope',CASE WHEN s.subject_kind='topic' THEN jsonb_build_object(
                    'market',s.market,'locale',s.locale,
                    'site_key',s.site_key,'topic_key',s.topic_key)
                ELSE jsonb_build_object(
                    'market',s.market,'locale',s.locale,
                    'country_code',s.country_code,'visa_type',s.visa_type,
                    'applicant_profile',s.applicant_profile) END,
                'tree',jsonb_build_object(
                    'keyword_clusters',COALESCE((
                        SELECT jsonb_agg(jsonb_build_object(
                            'cluster_key',k.cluster_key,'scope_signature',k.scope_signature,
                            'seed_keyword',k.seed_keyword,'dominant_intent',k.dominant_intent,
                            'status',k.status,'cluster_version',k.cluster_version,
                            'reason_code',COALESCE(k.reason_payload->>'reason_code',''),
                            'topic_keys',COALESCE(k.reason_payload->'topic_keys','[]'::jsonb),
                            'triple_refs',COALESCE(k.reason_payload->'triple_refs','[]'::jsonb),
                            'graph_confidence',COALESCE(k.reason_payload->'graph_confidence','0'::jsonb),
                            'support_refs',COALESCE(k.reason_payload->'support_refs','[]'::jsonb)
                        ) ORDER BY k.cluster_key) FROM site.keyword_clusters k
                        WHERE k.scope_signature=s.scope_signature),'[]'::jsonb),
                    'page_nodes',COALESCE((
                        SELECT jsonb_agg(jsonb_build_object(
                            'page_node_key',p.page_node_key,'scope_signature',p.scope_signature,
                            'keyword_cluster_key',COALESCE(p.keyword_cluster_key,''),
                            'blueprint_key',COALESCE(p.blueprint_key,''),
                            'page_type_key',p.page_type_key,'dominant_intent',p.dominant_intent,
                            'canonical_slug',p.canonical_slug,'canonical_url_path',p.canonical_url_path,
                            'lifecycle_state',p.lifecycle_state,
                            'parent_page_node_key',COALESCE(p.parent_page_node_key,''),
                            'hierarchy_depth',p.hierarchy_depth,'menu_group',p.menu_group,
                            'breadcrumb_policy',p.breadcrumb_policy,
                            'canonical_url_family',p.canonical_url_family
                        ) ORDER BY p.page_node_key) FROM site.page_nodes p
                        WHERE p.scope_signature=s.scope_signature),'[]'::jsonb),
                    'page_blueprints',COALESCE((
                        SELECT jsonb_agg(jsonb_build_object(
                            'blueprint_key',b.blueprint_key,'page_type_key',b.page_type_key,
                            'dominant_intent',b.dominant_intent,'scope_class',b.scope_class,
                            'blueprint_version',b.blueprint_version,'status',b.status,
                            'required_sections',COALESCE(b.section_plan->'required_sections','[]'::jsonb),
                            'title_pattern',b.title_pattern,
                            'canonical_url_family',COALESCE(b.section_plan->>'canonical_url_family','')
                        ) ORDER BY b.blueprint_key) FROM site.page_blueprints b
                        WHERE EXISTS(SELECT 1 FROM site.page_nodes p
                            WHERE p.scope_signature=s.scope_signature
                              AND p.blueprint_key=b.blueprint_key)),'[]'::jsonb),
                    'cannibalization_conflicts',COALESCE((
                        SELECT jsonb_agg(jsonb_build_object(
                            'conflict_key',c.conflict_key,'scope_signature',c.scope_signature,
                            'page_key_a',c.page_key_a,'page_key_b',c.page_key_b,
                            'conflict_reason',c.conflict_reason,'severity',c.severity,'status',c.status
                        ) ORDER BY c.conflict_key) FROM site.cannibalization_conflicts c
                        WHERE c.scope_signature=s.scope_signature),'[]'::jsonb)),
                'links',jsonb_build_object('links',COALESCE((
                    SELECT jsonb_agg(jsonb_build_object(
                        'key',l.link_recommendation_key,'scope_signature',l.scope_signature,
                        'source_key',l.source_page_key,'target_key',l.target_page_key,
                        'role',l.link_role,'anchor_strategy',l.anchor_strategy,'required',l.required_flag,
                        'score',l.score,'status',l.status,
                        'reason',COALESCE(l.reason_payload->>'reason_code',''),
                        'shared_topics',COALESCE(l.reason_payload->'topic_keys','[]'::jsonb),
                        'graph_confidence',COALESCE(l.reason_payload->'graph_confidence','0'::jsonb)
                    ) ORDER BY l.link_recommendation_key) FROM site.link_recommendations l
                    WHERE l.scope_signature=s.scope_signature),'[]'::jsonb)),
                'published_page_keys',COALESCE((
                    SELECT jsonb_agg(c.page_node_key ORDER BY c.page_node_key)
                    FROM site.cms_pages c JOIN site.page_nodes p USING(page_node_key)
                    WHERE p.scope_signature=s.scope_signature AND c.published_at IS NOT NULL
                ),'[]'::jsonb))
            FROM site.site_scopes s WHERE s.scope_signature=p_scope
$$;
REVOKE ALL ON FUNCTION pipeline.site_plan_snapshot_rows_v1(TEXT) FROM PUBLIC;

COMMIT;

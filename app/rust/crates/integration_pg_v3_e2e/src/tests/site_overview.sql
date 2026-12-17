DO $$
DECLARE
    query JSONB:='{"tenant_id":"edition_test","site_key":"edition_test","topic_key":"rates",
        "operation":"knowledge.verified.search","object":"rates.de","page":{"limit":1}}';
    first_page JSONB; later JSONB;
BEGIN
    PERFORM set_config('site_architect.work','{"site_key":"edition_test","topic_key":"rates","object":"rates.de"}',true);
    FOR i IN 1..2 LOOP
        PERFORM pg_temp.edition_operation('knowledge.verified.search',
          '{"include_history":false,"window":{"scope":{"tenant_id":"edition_test","site_key":"edition_test","topic_key":"rates"},
            "edition":{"market":"ch","language":"fr"},"offset":0,"limit":1}}');
    END LOOP;
    PERFORM set_config('site_architect.work','',true);
    first_page:=pg_temp.edition_operation('site.state.read',query);
    IF first_page->>'next_after' IS NULL OR first_page#>>'{attempts,0,object}' IS DISTINCT FROM 'rates.de'
        OR first_page->>'history_required' IS DISTINCT FROM 'true'
        OR first_page->>'historical_coverage_complete' IS DISTINCT FROM 'false'
        OR jsonb_typeof(first_page->'fact_editions') IS DISTINCT FROM 'array'
        OR first_page->>'captured_pages' IS NULL OR first_page->>'open_questions' IS NULL
    THEN RAISE EXCEPTION 'Missing attempt'; END IF;
    later:=pg_temp.edition_operation('site.state.read',jsonb_set(query,'{page,after}',first_page->'next_after'));
    IF later->>'next_after' IS NOT NULL OR later#>>'{attempts,0,request_id}' IS NULL
        OR later#>>'{attempts,0,request_id}'=first_page->>'next_after'
    THEN RAISE EXCEPTION 'Attempt repeated'; END IF;
    IF pg_temp.edition_operation('site.state.read',jsonb_set(query,'{object}','"other"'))->'attempts'<>'[]'::jsonb
    THEN RAISE EXCEPTION 'Wrong attempt object'; END IF;
    BEGIN
        PERFORM pg_temp.edition_operation('site.state.read',jsonb_set(query,'{site_key}','"other"'));
        RAISE EXCEPTION 'Foreign topic disclosed';
    EXCEPTION WHEN SQLSTATE 'AV001' THEN NULL; END;
END;
$$;

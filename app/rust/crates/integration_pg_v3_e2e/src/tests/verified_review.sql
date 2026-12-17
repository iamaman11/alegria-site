DO $$
DECLARE
    query JSONB:='{"include_history":false,"review":{"schema_key":"rates","schema_revision":1,"pair_offset":0},"window":{"scope":{"tenant_id":"edition_test","site_key":"edition_test","topic_key":"rates"},"edition":{"market":"ch","language":"fr"},"offset":0,"limit":1}}';
    result JSONB; again JSONB; changed JSONB;
BEGIN
    result:=pg_temp.edition_operation('knowledge.verified.search',query);
    IF result#>>'{snapshot,count}' IS DISTINCT FROM '2'
        OR result#>>'{review,claims,1,claim,claim_key}' IS DISTINCT FROM 'same'
        OR result#>>'{review,claims,1,claim,evidence,quote}' IS DISTINCT FROM 'fr'
        OR result->'rows' IS DISTINCT FROM '[]'::jsonb
    THEN RAISE EXCEPTION 'Lost review membership %',result; END IF;
    query:=jsonb_set(query,'{window,snapshot}',result->'snapshot');
    again:=pg_temp.edition_operation('knowledge.verified.search',jsonb_set(query,'{review,pair_offset}','1'));
    IF result IS DISTINCT FROM again THEN RAISE EXCEPTION 'Moved review boundary'; END IF;
    FOREACH changed IN ARRAY ARRAY[
        jsonb_set(query,'{review,schema_revision}','2'),
        jsonb_set(query,'{review,policy}','{"policy_revision":1}'),
        jsonb_set(query,'{window,edition,language}','"de"'),
        jsonb_set(query,'{window,snapshot,count}','1'),
        jsonb_set(query,'{window,snapshot,sha256}','"wrong"')
    ] LOOP
        BEGIN
            PERFORM pg_temp.edition_operation('knowledge.verified.search',changed);
            RAISE EXCEPTION 'Accepted altered snapshot';
        EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
        END;
    END LOOP;
    -- Model retention without sleeping. A retry must get an expired
    -- reference with no report, even though the same live facts exist.
    UPDATE pipeline.knowledge_windows_v2 SET assessed_at=1,
        reference=jsonb_set(reference,'{expires_at}','86401')
    WHERE id=(result#>>'{snapshot,snapshot_id}')::uuid;
    query:=jsonb_set(query,'{window,snapshot,expires_at}','86401');
    again:=pg_temp.edition_operation('knowledge.verified.search',query);
    IF again->>'expired' IS DISTINCT FROM 'true' OR again ? 'review'
        OR EXISTS(SELECT FROM pipeline.knowledge_window_items_v2
            WHERE id=(result#>>'{snapshot,snapshot_id}')::uuid)
    THEN RAISE EXCEPTION 'Expired review still available'; END IF;
END;
$$;

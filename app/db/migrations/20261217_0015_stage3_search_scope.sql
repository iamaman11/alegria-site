-- Read the same catalog, latest observations and edition-neutral policy as
-- review. Never truncate a scope to make a bounded filter appear complete.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.search_revisions_v1(ctx text, historical boolean)
RETURNS TABLE(source_key text,snapshot_ref text,section_ids text[])
LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE
    tenant text:=pipeline.current_session_tenant_v1();
    assessed bigint:=floor(extract(epoch FROM statement_timestamp()))::bigint;
    rows_doc jsonb;
BEGIN
    IF tenant IS NULL OR historical IS NULL THEN
        RAISE EXCEPTION 'Missing search scope' USING ERRCODE='AV001';
    END IF;
    rows_doc:=pipeline.source_catalog_rows_v1(ctx,tenant,NULL,NULL,NULL,NULL,1025);
    IF jsonb_array_length(rows_doc)>1024 THEN
        RAISE EXCEPTION 'Search revision bound exceeded' USING ERRCODE='AV001';
    END IF;
    RETURN QUERY
    WITH catalog AS MATERIALIZED (
        SELECT CASE WHEN doc->>'kind'='authored' THEN 'authored:'||(doc#>>'{summary,source_key}')
                    ELSE doc->>'source_key' END AS src,
               coalesce(doc#>>'{summary,snapshot_key}',doc->>'snapshot_ref') AS snap,
               coalesce(doc->>'latest_observed_at_utc_seconds',doc->>'observed_at_utc_seconds')::bigint AS observed,
               CASE WHEN doc->>'kind'='authored' THEN
                   ARRAY(SELECT n::text FROM generate_series(0,(doc#>>'{summary,section_count}')::integer-1) n)
               ELSE ARRAY(SELECT jsonb_array_elements_text(doc->'section_ids')) END AS sections,
               doc#>>'{policy,policy,status}' AS status,
               (doc#>>'{policy,policy,freshness_ttl_days}')::bigint AS ttl
        FROM jsonb_array_elements(pipeline.source_catalog_with_policies_v1(ctx,rows_doc)) AS d(doc)
    ), latest AS MATERIALIZED (
        SELECT src,pipeline.latest_source_observations_v1(ctx,tenant,src) AS obs
        FROM (SELECT DISTINCT src FROM catalog) keys
    )
    SELECT c.src,c.snap,c.sections FROM catalog c JOIN latest l USING(src)
    WHERE cardinality(c.sections)>0 AND c.observed BETWEEN 1 AND assessed
      AND c.status IS DISTINCT FROM 'withdrawn'
      -- V1 has no market/language selector. A labelled receipt must not
      -- inherit the unlabelled policy, even for an identical snapshot.
      AND (c.src NOT LIKE 'authored:%' OR EXISTS (
          SELECT FROM pipeline.authored_observations_v2(ctx,tenant,substring(c.src FROM 10),c.snap) a
          WHERE a.edition IS NULL AND a.latest_observed=c.observed
      ))
      AND l.obs->0 IS NOT NULL
      AND (historical OR (
          c.status='enabled' AND assessed<c.observed+c.ttl*86400
          AND l.obs#>>'{0,reference,snapshot_ref}'=c.snap
          AND (l.obs#>>'{0,observed_at_utc_seconds}')::bigint=c.observed
          AND (l.obs#>>'{1,observed_at_utc_seconds}') IS DISTINCT FROM c.observed::text
      ));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.search_revisions_v1(text,boolean) FROM PUBLIC;

CREATE FUNCTION pipeline.source_text_scope_v1(uuid,text,bytea,bytea,text)
RETURNS TABLE(source_key text,snapshot_ref text,section_ids text[])
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE req jsonb;
BEGIN
    PERFORM pipeline.authorize_source_text_search_v1($1,$2,$3,$4,$5);
    req:=convert_from($4,'UTF8')::jsonb;
    IF req#>>'{selection,kind}'='inspect_index' THEN RETURN; END IF;
    RETURN QUERY SELECT * FROM pipeline.search_revisions_v1(
        'topic|'||(req#>>'{scope,site_key}')||'|'||(req#>>'{scope,topic_key}'),
        req->>'freshness'='include_historical');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.source_text_scope_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

CREATE FUNCTION pipeline.source_vector_scope_v1(uuid,text,bytea,text,text,bytea,boolean)
RETURNS TABLE(source_key text,snapshot_ref text,section_ids text[])
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.authorize_source_vector_search_v1($1,$2,$3,$4,$5,$6);
    RETURN QUERY SELECT * FROM pipeline.search_revisions_v1($5,$7);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.source_vector_scope_v1(uuid,text,bytea,text,text,bytea,boolean) FROM PUBLIC;
COMMIT;

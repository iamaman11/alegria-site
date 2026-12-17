-- Observer for the exclusive disposable Worker run only. Never feed an
-- identifier from this query into the client or fetch another page.
BEGIN READ ONLY;
DO $$
DECLARE
    resumed integer;
    registered integer;
BEGIN
    IF (SELECT count(*) FROM pipeline.web_owner_attempts_v1) <> 6
        OR (SELECT count(*) FROM pipeline.web_owner_receipts_v1) <> 6 THEN
        RAISE EXCEPTION 'expected four crawl rounds and two standalone fetches';
    END IF;
    WITH rounds AS (
        SELECT a.dispatch_key, convert_from(r.result_bytes,'UTF8')::jsonb AS doc
        FROM pipeline.web_owner_attempts_v1 a
        JOIN pipeline.web_owner_receipts_v1 r USING (dispatch_key)
        WHERE a.operation_id='web.site.crawl' AND a.operation_revision=2
          AND a.tenant_id='mcp-fixture'
    )
    SELECT count(*) INTO resumed FROM rounds first_round
    JOIN rounds next_round ON first_round.dispatch_key=next_round.doc#>>'{resume_from,dispatch_key}'
    WHERE first_round.doc#>'{inventory,pending_order,0}'=next_round.doc#>'{pages,0,target}'
      AND first_round.doc#>>'{pages,0,target,url}'<>next_round.doc#>>'{pages,0,target,url}'
      AND first_round.doc#>>'{pages,0,snapshot_key}'<>next_round.doc#>>'{pages,0,snapshot_key}';
    IF resumed <> 1 THEN RAISE EXCEPTION 'continuation did not consume the next new page'; END IF;

    SELECT count(DISTINCT a.operation_id) INTO registered
    FROM pipeline.raw_source_registration_receipts_v1 reg
    JOIN pipeline.web_owner_attempts_v1 a ON a.dispatch_key=reg.capture_dispatch_key
    JOIN pipeline.web_owner_receipts_v1 r ON r.dispatch_key=a.dispatch_key
    JOIN raw.pages p ON p.id=reg.page_id AND p.tenant_id=reg.tenant_id
    WHERE reg.tenant_id='mcp-fixture' AND reg.context_key='topic|shop|delivery'
      AND a.operation_id IN ('web.public_page.fetch','web.public_pdf.fetch')
      AND reg.capture_sha256=encode(public.digest(r.result_bytes,'sha256'),'hex')
      AND p.content_hash=convert_from(r.result_bytes,'UTF8')::jsonb->>'content_hash'
      AND EXISTS (SELECT 1 FROM raw.sections s WHERE s.page_id=p.id
        AND s.id=ANY(reg.section_ids) AND s.tenant_id=p.tenant_id AND length(s.content_md)>0);
    IF registered <> 2 OR (SELECT count(*) FROM pipeline.raw_source_registration_receipts_v1) <> 2
        THEN RAISE EXCEPTION 'HTML and PDF registrations must each resolve exactly once'; END IF;
END;
$$;
COMMIT;

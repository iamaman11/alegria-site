-- The first page may be long gone when the final page is read.
DO $$
DECLARE
    query JSONB:='{"include_history":false,"open_only":true,"window":{"scope":{"tenant_id":"edition_test","site_key":"edition_test","topic_key":"rates"},"offset":0,"limit":1}}';
    result JSONB; sid UUID;
BEGIN
    result:=pg_temp.edition_operation('knowledge.research_questions.query',query);
    sid:=(result#>>'{snapshot,snapshot_id}')::uuid;
    IF result#>>'{snapshot,count}' IS DISTINCT FROM '2' THEN RAISE EXCEPTION 'Missing questions'; END IF;
    query:=jsonb_set(jsonb_set(query,'{window,snapshot}',result->'snapshot'),'{window,offset}','1');
    PERFORM pg_temp.edition_operation('knowledge.research_questions.query',query);
    BEGIN
        UPDATE pipeline.knowledge_window_items_v2 SET item='{}' WHERE id=sid AND position=0;
        RAISE EXCEPTION 'Updated a frozen row';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
    -- Simulate storage damage independently of the write guard. Rolling
    -- back the subtransaction restores both the trigger and the original row.
    BEGIN
        ALTER TABLE pipeline.knowledge_window_items_v2 DISABLE TRIGGER knowledge_window_item_guard;
        UPDATE pipeline.knowledge_window_items_v2 SET item='{}' WHERE id=sid AND position=0;
        PERFORM pipeline.frozen_knowledge_page_v2(sid,1,1,2);
        RAISE EXCEPTION 'Final page accepted a same-count replacement on page one';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
    PERFORM pipeline.check_knowledge_window_v2(sid);
END;
$$;

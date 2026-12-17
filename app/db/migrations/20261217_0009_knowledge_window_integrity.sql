-- A count and an offset cannot attest to the contents of a frozen window.
BEGIN;
SET LOCAL lock_timeout='5s';

-- Allocation inserts rows before the deferred FK's header is published.
-- Allow retention to remove expired rows, but never edit or refill a window.
CREATE FUNCTION pipeline.guard_knowledge_window_item_v2()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='INSERT' AND NOT EXISTS (
        SELECT FROM pipeline.knowledge_windows_v2 w WHERE w.id=NEW.id)
    THEN RETURN NEW; END IF;
    IF TG_OP='DELETE' AND EXISTS (
        SELECT FROM pipeline.knowledge_windows_v2 w WHERE w.id=OLD.id
          AND (w.reference->>'expires_at')::bigint<=floor(extract(epoch FROM statement_timestamp()))::bigint)
    THEN RETURN OLD; END IF;
    RAISE EXCEPTION 'Frozen knowledge rows are immutable' USING ERRCODE='AV005';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_knowledge_window_item_v2() FROM PUBLIC;
CREATE TRIGGER knowledge_window_item_guard BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.knowledge_window_items_v2 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_knowledge_window_item_v2();

-- Preserve the digest format for already-open windows. The PK plus count
-- and both endpoints prove contiguous positions, including the empty case.
CREATE FUNCTION pipeline.check_knowledge_window_v2(sid UUID)
RETURNS VOID LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE
    w pipeline.knowledge_windows_v2%ROWTYPE;
    n BIGINT; lo BIGINT; hi BIGINT; checksum TEXT;
BEGIN
    SELECT * INTO STRICT w FROM pipeline.knowledge_windows_v2 WHERE id=sid;
    SELECT count(*),min(position),max(position),
        encode(public.digest(w.selection::text||'|'||w.operation||'|'||coalesce(
            string_agg(encode(public.digest(item::text,'sha256'),'hex'),'' ORDER BY position),''),'sha256'),'hex')
        INTO n,lo,hi,checksum FROM pipeline.knowledge_window_items_v2 WHERE id=sid;
    IF n IS DISTINCT FROM (w.reference->>'count')::bigint OR (n>0 AND (lo<>0 OR hi<>n-1))
       OR checksum IS DISTINCT FROM (w.reference->>'sha256')
    THEN RAISE EXCEPTION 'Incomplete or altered knowledge snapshot' USING ERRCODE='AV005'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.check_knowledge_window_v2(UUID) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.frozen_knowledge_page_v2(sid UUID,first_row BIGINT,page_size INT,total BIGINT)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE items JSONB;
BEGIN
    -- Recheck all positions before signaling completion, without rescanning
    -- the entire payload for every small page of a long read.
    IF first_row+page_size>=total THEN
        PERFORM pipeline.check_knowledge_window_v2(sid);
    END IF;
    SELECT coalesce(jsonb_agg(page.item ORDER BY page.position),'[]'::jsonb) INTO items
    FROM (SELECT i.item,i.position FROM pipeline.knowledge_window_items_v2 i
          WHERE i.id=sid AND i.position>=first_row AND i.position<first_row+page_size) page;
    IF jsonb_array_length(items)<>least(page_size,total-first_row)
    THEN RAISE EXCEPTION 'Incomplete frozen knowledge page' USING ERRCODE='AV005'; END IF;
    RETURN items;
END;
$$;

COMMIT;

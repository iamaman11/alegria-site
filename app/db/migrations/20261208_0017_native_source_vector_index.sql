-- An index operation is a metadata-only effect on the existing Qdrant
-- result. A bounded coordinate read is separately addressable for pure math.
-- Both bind exactly one reference to the current installed Temporal plan.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.authorize_source_vector_index_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_context TEXT,
    p_reference BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_reference,p_instance,p_context,
        'knowledge.source_vectors.index','knowledge_vector',
        'qdrant.knowledge.source_vectors.index','knowledge.embedding_reference');
    PERFORM pipeline.require_knowledge_embedding_reference_v1(p_reference,p_context,TRUE);
END;
$$;

CREATE FUNCTION pipeline.authorize_embedding_read_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_context TEXT,
    p_reference BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_reference,p_instance,p_context,
        'knowledge.embeddings.read','knowledge_vector',
        'qdrant.knowledge.embeddings.read','knowledge.embedding_reference');
    PERFORM pipeline.require_knowledge_embedding_reference_v1(p_reference,p_context,FALSE);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_source_vector_index_v1(
    UUID,TEXT,BYTEA,TEXT,TEXT,BYTEA) FROM PUBLIC;
REVOKE ALL ON FUNCTION pipeline.authorize_embedding_read_v1(
    UUID,TEXT,BYTEA,TEXT,TEXT,BYTEA) FROM PUBLIC;
COMMIT;

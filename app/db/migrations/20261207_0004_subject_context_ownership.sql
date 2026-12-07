-- The accepted 20261203_0002 migration already made the immutable tenant
-- context registry subject-independent. Preserve that generic authority.
-- Reserve the explicit topic key grammar for new administrative bindings.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.guard_topic_context_provision_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF NEW.context_key LIKE 'topic|%' AND (
        NEW.context_key COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
        OR NEW.provisioned_by IS DISTINCT FROM session_user
        OR NOT EXISTS (
            SELECT 1 FROM pg_roles
            WHERE rolname=session_user AND (rolsuper OR rolcreaterole)
        )
    ) THEN
        RAISE EXCEPTION 'topic context requires canonical identity and independent DBA provisioning'
            USING ERRCODE='AV001';
    END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_topic_context_provision_v1() FROM PUBLIC;
CREATE TRIGGER guard_topic_context_provision_v1
    BEFORE INSERT ON pipeline.tenant_context_ownership
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_topic_context_provision_v1();

-- No reclassification of existing generic contexts, no visa FK on the
-- generic authority. Subject-specific constraints belong to subject tables.
COMMIT;

-- One authoritative tenant/context ownership registry for native DAG V2.
-- The visa subtype keeps its foreign key. Topic contexts have their own
-- canonical identity; no fabricated visa row or alternate admission path.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.tenant_context_ownership
    ADD COLUMN subject_kind TEXT NOT NULL DEFAULT 'visa',
    ADD COLUMN visa_context_key TEXT GENERATED ALWAYS AS
        (CASE WHEN subject_kind='visa' THEN context_key ELSE NULL END) STORED,
    ADD CONSTRAINT tenant_context_subject_kind_check
        CHECK (subject_kind IN ('visa','topic')),
    ADD CONSTRAINT tenant_context_topic_identity_check
        CHECK (subject_kind<>'topic' OR
            context_key COLLATE "C" ~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$');

-- This is the same visa foreign-key obligation for existing and future visa
-- bindings. Context ownership is already immutable, including key changes.
ALTER TABLE pipeline.tenant_context_ownership
    DROP CONSTRAINT tenant_context_ownership_context_key_fkey,
    ADD CONSTRAINT tenant_context_ownership_visa_context_key_fkey
        FOREIGN KEY (visa_context_key) REFERENCES kb.visa_contexts(context_key);
CREATE INDEX idx_tenant_context_ownership_visa_context
    ON pipeline.tenant_context_ownership(visa_context_key);

-- Topic provisioning is administrative, never an owner/approver side effect.
-- Do not grant privileges to any login in a schema migration.
CREATE FUNCTION pipeline.guard_topic_context_provision_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF NEW.subject_kind='topic' AND (
        NEW.provisioned_by IS DISTINCT FROM session_user
        OR NOT EXISTS (
            SELECT 1 FROM pg_roles
            WHERE rolname=session_user AND (rolsuper OR rolcreaterole)
        )
    ) THEN
        RAISE EXCEPTION 'topic context requires independent DBA provisioning'
            USING ERRCODE='AV001';
    END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_topic_context_provision_v1() FROM PUBLIC;
CREATE TRIGGER guard_topic_context_provision_v1
    BEFORE INSERT ON pipeline.tenant_context_ownership
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_topic_context_provision_v1();

-- V2 business/governance/one-step guards already consume the authoritative
-- ownership relation and need no bypass or replacement. V1 historical
-- governance and visa-specific data owners keep their original visa checks.
COMMIT;

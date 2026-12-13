-- Astro is the only publisher. Retain all immutable history and guards on
-- historical rows, but remove the old mutating entrypoints, without CASCADE.
BEGIN;
DROP FUNCTION pipeline.record_publishing_rollback_v1(TEXT,TEXT,TEXT,JSONB,JSONB,JSONB,TEXT,TEXT,TEXT,TEXT);
DROP FUNCTION pipeline.reserve_publishing_rollback_v1(TEXT,TEXT,TEXT,JSONB,JSONB);
DROP FUNCTION pipeline.require_publishing_rollback_v1(TEXT,TEXT,TEXT,JSONB,JSONB);
DROP FUNCTION pipeline.finalize_publishing_release_v1(TEXT,TEXT,TEXT,JSONB,JSONB,TEXT,JSONB,TEXT,TEXT,TEXT);
-- Shared transactional snapshot/row lock is still used by Astro finalization.
-- Keep pipeline.lock_publishing_cms_state_v1(TEXT,TEXT).
DROP FUNCTION pipeline.record_publishing_admission_v1(TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,JSONB,JSONB);
COMMIT;

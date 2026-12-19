-- Only the immutable plan bound to this live P04 pin. No latest-plan
-- lookup, mutable inventory, CMS heads or caller-supplied link graph.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE VIEW pipeline.astro_preview_plan_v1 AS
SELECT s.snapshot_key,s.tenant_id,s.site_context,s.receipt,
       a.plan->'pages' AS pages,a.identities
FROM pipeline.astro_snapshots_v1 s
JOIN pipeline.tenant_context_ownership o
  ON (o.context_key,o.tenant_id)=(s.site_context,s.tenant_id)
JOIN site.site_design_revisions_v1 d
  ON (d.site_context,d.revision)=(s.site_context,(s.receipt->>'design_revision')::bigint)
JOIN site.architecture_revisions_v2 a
  ON (a.site_context,a.revision)=(d.site_context,d.plan_revision)
WHERE s.expires_at>statement_timestamp()
  AND a.revision=(s.receipt->>'plan_revision')::bigint
  AND s.receipt#>>'{scope,tenant_id}'=s.tenant_id
  AND 'site|'||(s.receipt#>>'{scope,site_key}')=s.site_context;
REVOKE ALL ON pipeline.astro_preview_plan_v1 FROM PUBLIC;
COMMIT;

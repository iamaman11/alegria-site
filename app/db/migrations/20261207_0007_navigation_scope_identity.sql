-- The public release already has an exact Site Scope. Use that same
-- identity for navigation, never an ambient market/locale partition.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE site.navigation_trees
    ADD COLUMN scope_signature TEXT REFERENCES site.site_scopes(scope_signature),
    ADD CONSTRAINT navigation_scope_version_unique
        UNIQUE(scope_signature,tree_version,policy_version);

DO $migration$
DECLARE predecessor NAME;
BEGIN
    SELECT conname INTO STRICT predecessor FROM pg_constraint
    WHERE conrelid='site.navigation_trees'::regclass AND contype='u'
      AND pg_get_constraintdef(oid)='UNIQUE (market, locale, tree_version, policy_version)';
    EXECUTE format('ALTER TABLE site.navigation_trees DROP CONSTRAINT %I', predecessor);
    SELECT conname INTO STRICT predecessor FROM pg_constraint
    WHERE conrelid='site.silo_groups'::regclass AND contype='u'
      AND pg_get_constraintdef(oid)='UNIQUE (group_type, label, canonical_url_path)';
    EXECUTE format('ALTER TABLE site.silo_groups DROP CONSTRAINT %I', predecessor);
    IF EXISTS(
        SELECT 1 FROM site.navigation_trees t
        WHERE t.status='active' AND (t.tree_version<>1 OR t.policy_version<>'navigation_policy@1')
    ) OR EXISTS(
        SELECT 1 FROM site.navigation_items i
        JOIN site.navigation_trees t USING(navigation_tree_key)
        LEFT JOIN site.site_scopes s ON s.scope_signature=i.scope_signature
        LEFT JOIN site.page_nodes p ON p.page_node_key=i.page_node_key
        LEFT JOIN site.navigation_items parent ON parent.navigation_item_key=i.parent_item_key
        LEFT JOIN site.silo_groups g ON g.silo_group_key=i.silo_group_key
        WHERE t.status='active' AND i.status='active' AND (
            i.item_type<>'page' OR s.scope_signature IS NULL OR p.page_node_key IS NULL
            OR p.scope_signature IS DISTINCT FROM i.scope_signature
            OR s.market<>t.market OR s.locale<>t.locale
            OR (i.parent_item_key IS NOT NULL AND (
                parent.scope_signature IS DISTINCT FROM i.scope_signature
                OR parent.navigation_tree_key IS DISTINCT FROM i.navigation_tree_key
                OR parent.status IS DISTINCT FROM 'active'))
            OR (g.silo_group_key IS NOT NULL AND g.parent_silo_group_key IS NOT NULL)
        )
    ) THEN RAISE EXCEPTION 'ambiguous active navigation cannot be partitioned' USING ERRCODE='AV001'; END IF;
END;
$migration$;

ALTER TABLE site.silo_groups ADD CONSTRAINT silo_scope_label_unique
    UNIQUE NULLS NOT DISTINCT(scope_signature,group_type,label,canonical_url_path);

-- Preserve existing visible item identities and labels during the split.
-- Historical market trees are superseded, not used as a fallback.
INSERT INTO site.navigation_trees(navigation_tree_key,scope_signature,market,locale,
    tree_version,policy_version,status,generated_at)
SELECT 'navigation_scope:'||s.scope_signature,s.scope_signature,s.market,s.locale,
    1,'navigation_policy@1','active',t.generated_at
FROM site.site_scopes s JOIN site.navigation_trees t
    ON t.market=s.market AND t.locale=s.locale AND t.status='active' AND t.scope_signature IS NULL;

INSERT INTO site.silo_groups(silo_group_key,scope_signature,group_type,label,
    canonical_url_path,sort_order,status,derivation_version)
SELECT DISTINCT 'navigation_silo:'||length(i.scope_signature)::text||':'||i.scope_signature||':'||g.silo_group_key,
    i.scope_signature,g.group_type,g.label,g.canonical_url_path,g.sort_order,g.status,g.derivation_version
FROM site.navigation_items i JOIN site.navigation_trees t USING(navigation_tree_key)
JOIN site.silo_groups g ON g.silo_group_key=i.silo_group_key
WHERE t.status='active' AND t.scope_signature IS NULL AND i.status='active'
ON CONFLICT(scope_signature,group_type,label,canonical_url_path) DO NOTHING;

UPDATE site.navigation_items i
SET silo_group_key=scoped.silo_group_key
FROM site.navigation_trees t,site.silo_groups old,site.silo_groups scoped
WHERE t.navigation_tree_key=i.navigation_tree_key AND t.status='active'
  AND t.scope_signature IS NULL AND i.status='active'
  AND old.silo_group_key=i.silo_group_key AND scoped.scope_signature=i.scope_signature
  AND scoped.group_type=old.group_type AND scoped.label=old.label
  AND scoped.canonical_url_path=old.canonical_url_path;

UPDATE site.navigation_items i
SET navigation_tree_key='navigation_scope:'||i.scope_signature
FROM site.navigation_trees t
WHERE t.navigation_tree_key=i.navigation_tree_key AND t.status='active'
  AND t.scope_signature IS NULL AND i.status='active';

UPDATE site.navigation_trees SET status='superseded'
WHERE status='active' AND scope_signature IS NULL;

ALTER TABLE site.navigation_trees ADD CONSTRAINT active_navigation_scope_required
    CHECK(status<>'active' OR scope_signature IS NOT NULL),
    ADD CONSTRAINT canonical_navigation_scope_key
    CHECK(scope_signature IS NULL OR navigation_tree_key='navigation_scope:'||scope_signature);

CREATE FUNCTION site.guard_navigation_scope_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $guard$
BEGIN
    IF NEW.status='active' AND NOT EXISTS (
        SELECT 1 FROM site.navigation_trees t
        JOIN site.page_nodes p ON p.page_node_key=NEW.page_node_key
        WHERE t.navigation_tree_key=NEW.navigation_tree_key
          AND t.status='active' AND t.scope_signature=NEW.scope_signature
          AND p.scope_signature=NEW.scope_signature AND NEW.item_type='page'
          AND (NEW.silo_group_key IS NULL OR EXISTS(
              SELECT 1 FROM site.silo_groups g WHERE g.silo_group_key=NEW.silo_group_key
                  AND g.scope_signature=NEW.scope_signature))
    ) THEN RAISE EXCEPTION 'navigation item outside exact site scope' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$guard$;
REVOKE ALL ON FUNCTION site.guard_navigation_scope_v1() FROM PUBLIC;
CREATE TRIGGER guard_navigation_scope_v1 BEFORE INSERT OR UPDATE ON site.navigation_items
    FOR EACH ROW EXECUTE FUNCTION site.guard_navigation_scope_v1();

COMMIT;

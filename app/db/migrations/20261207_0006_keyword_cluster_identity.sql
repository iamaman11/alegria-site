-- One natural keyword identity for every subject. No silent duplicate
-- deletion or reparenting of old cluster references.
BEGIN;
SET LOCAL lock_timeout='5s';
CREATE UNIQUE INDEX keyword_clusters_scope_natural_unique
    ON site.keyword_clusters(scope_signature,seed_keyword,cluster_version);

CREATE FUNCTION site.guard_keyword_cluster_identity_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF (OLD.cluster_key,OLD.scope_signature,OLD.seed_keyword,OLD.cluster_version,
        OLD.market,OLD.locale,OLD.country_code,OLD.visa_type,OLD.applicant_profile)
       IS DISTINCT FROM
       (NEW.cluster_key,NEW.scope_signature,NEW.seed_keyword,NEW.cluster_version,
        NEW.market,NEW.locale,NEW.country_code,NEW.visa_type,NEW.applicant_profile)
    THEN RAISE EXCEPTION 'keyword cluster identity is immutable' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION site.guard_keyword_cluster_identity_v1() FROM PUBLIC;
CREATE TRIGGER guard_keyword_cluster_identity_v1 BEFORE UPDATE ON site.keyword_clusters
    FOR EACH ROW EXECUTE FUNCTION site.guard_keyword_cluster_identity_v1();
COMMIT;

-- Operator setup only, on a fresh disposable visa topic. Never create a
-- fictitious visa association for a general product or an existing site.
\set ON_ERROR_STOP on
BEGIN;
\set context 'topic|' :site_key '|' :topic_key
SELECT context_key AS owned FROM pipeline.tenant_context_ownership
 WHERE tenant_id = :'tenant_id' AND context_key = :'context' \gset
INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
VALUES (:'owned','ES','tourist','BY');
\set url 'https://existing-evidence.example.test/document'
\set quote 'A recorded candidate may require review.'
-- BLAKE3 of the UTF-8 quote, without a trailing newline.
\set digest '8f110ba98d42c8cd6edf2ee7559cd29c98ade945b226f5bcd29f8e1de32dbf25'
INSERT INTO kb.sources(source_key,source_type,source_label,trust_level)
VALUES (:'url','government','Independent fixture',5);
INSERT INTO raw.pages(url,domain,dtype,tenant_id,content_hash)
VALUES (:'url','existing-evidence.example.test','government',:'tenant_id',:'digest')
RETURNING id AS page_id \gset
INSERT INTO raw.sections(page_id,content_md,content_hash,tenant_id)
VALUES (:page_id,:'quote',:'digest',:'tenant_id') RETURNING id AS section_id \gset
INSERT INTO kb.concepts(concept_key,concept_type) VALUES ('ci-existing-rule','rule');
INSERT INTO extracted.rule_candidates
(rule_candidate_id,context_key,raw_section_id,role,concept_canonical_key,
 raw_mention,confidence,evidence_section_id,evidence_quote,span_start,span_end,
 source_key,source_snapshot_hash,llm_provider,llm_model,prompt_version,epistemic_status,tenant_id)
SELECT id,:'owned',:section_id,sample_role,'ci-existing-rule','candidate',0.98,
 :section_id,:'quote',0,octet_length(:'quote'),:'url',:'digest','chat_manual','fixture',
 'fixture@1',status,:'tenant_id'
FROM (VALUES ('read-b','rejected','FORM_REQUIRED'),('read-a','needs_hitl','STEP')) AS samples(id,status,sample_role);
INSERT INTO verified.rule_instances
(rule_instance_id,context_key,rule_type_key,concept_key,role_type,status,source_key,
 evidence_section_id,evidence_quote,span_start,span_end,source_snapshot_hash)
VALUES ('read-rule',:'owned','step','ci-existing-rule','step','pending',:'url',
 :section_id,:'quote',0,octet_length(:'quote'),:'digest');
COMMIT;

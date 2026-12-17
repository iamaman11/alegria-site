import { createHash } from "node:crypto";

// One synthetic storefront across the 36 exact-revision examples. Writes are
// conditional on the usual owner prerequisites (existing topic, schema, prior
// revisions and permissions). The catalog test never sends an Execute command.
export const tenant = "mcp-fixture";
const scope = { tenant_id: tenant, site_key: "shop", topic_key: "delivery" };
const edition = { market: "ch", language: "de" };
const source_url = "https://shop.example.org/terms";
const snapshot_ref = "delivery-edition-1";
const source = { source_key: source_url, snapshot_ref, section_id: "delivery" };
export const exactSection = {scope, selection:{kind:"exact_section",reference:source}};
const quote = "Delivery within three days.";
const sha256 = value => createHash("sha256").update(value).digest("hex");
const content_hash = sha256(quote);
const evidence = { source, section_content_hash: content_hash, quote, byte_start: 0, byte_end: Buffer.byteLength(quote) };
const schema_key = "rates";
const subject = { entity_key: "standard", entity_type: "service" };
const predicate_key = "delivery-time";
const applicability = {kind: "global"};
const schema = { scope, schema_key, revision: 1, entity_types: ["service"], units: [],
  applicability_dimensions: [], predicates: [{ key: predicate_key, subject_type: "service",
    value_type: {kind:"text"}, cardinality: "single", applicability_dimensions: [], global_allowed: true }] };
const claim_key = "delivery-time";
const claim = { claim_key, scope, schema_key, schema_revision: 1, subject, predicate_key,
  value: {kind:"text",value:"three days"}, applicability, validity: {kind:"timeless"}, evidence };
const claims = [{ claim, section: {scope,source,text:quote} }];
const data = { schema, claims };
const set = { data, conversions: [], expected_count: 1, read_complete: true, revision: 1 };
const coverage = { set, policy_key: "delivery", policy_revision: 1, as_of: {year:2026,month:12,day:17},
  requirements: [{requirement_key:"standard-delivery",subject,predicate_key,applicability,expectation:{kind:"required"}}],
  observed_gaps: {} };
const observed_at_utc_seconds = 1797465600;
const seed = { tenant_id: tenant, source_url, allowed_hosts: ["shop.example.org"], max_response_bytes: 262144,
  max_redirects: 2, timeout_seconds: 10 };
const window = { scope, edition, offset: 0, limit: 5 };
const version = {kind:"exact",revision:1};
const policySource = {kind:"captured",key:source_url};
const decision_key = "delivery-citation";
const reason = "The exact archived terms contain the quoted delivery window.";
const sections = {sections:[{heading_path:"Delivery",heading_level:1,section_order:0,section_type:"timelines",
  content_md:quote,content_hash}]};
const previous = {source_key:source_url,snapshot_ref,content_hash,observed_at_utc_seconds,
  format:"text",parser_revision:1,coverage:"complete",document:sections};

// Generate a small valid PDF with a real xref and ASCII text, with no external assets.
function onePagePdf() {
  const stream = `BT /F1 14 Tf 40 170 Td (${quote}) Tj ET\n`;
  const objects = ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
    `<< /Length ${Buffer.byteLength(stream)} >>\nstream\n${stream}endstream`,
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"];
  let body = "%PDF-1.4\n";
  const offsets = objects.map((object, index) => {
    const offset = Buffer.byteLength(body);
    body += `${index + 1} 0 obj\n${object}\nendobj\n`;
    return offset.toString().padStart(10,"0") + " 00000 n \n";
  });
  return Buffer.from(`${body}xref\n0 6\n0000000000 65535 f \n${offsets.join("")}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n${Buffer.byteLength(body)}\n%%EOF\n`);
}
const pdf = onePagePdf();
// BLAKE3 of the exact fixture bytes, verified by the acquisition owner.
const pdfDigest = "3d236511a82c5bd69320b9bc1bf2f37d4a93b6a6eced4542ec01a2df264b9a3c";
const crawl = { seed, max_pages: 10, max_depth: 2, max_total_bytes: 1048576, max_total_seconds: 60 };
const review = { schema_key, schema_revision: 1 };

// The full form is written explicitly. The paired short form omits only the
// fields the Worker or the installed Rust adapter supplies.
const full = input => ({input});
const short = (input, shortInput, scopePath) => ({input, shortInput, scopePath});
const scoped = (fields, scopePath = ["scope"]) => short(fields, undefined, scopePath);
export const inputs = new Map(Object.entries({
  "acquisition.document.section@1": full({snapshot_ref,format:"text",content:quote}),
  "acquisition.pdf.parse@2": full({pdf_bytes:[...pdf],content_hash:pdfDigest}),
  "evidence.authored_source.import@2": scoped({edition,request:{kind:"text",material:{scope,
    origin:"author_statement",origin_reference:"Delivery policy",permission:"internal_research",
    observed_at_utc_seconds,text:quote}}}, ["request","material","scope"]),
  "evidence.raw_source.register@1": full({context_key:"topic|shop|delivery",capture_dispatch_key:"b".repeat(64),
    source_url,content_hash}),
  "evidence.source_policy.commit@2": scoped({edition,request:{expected_revision:0,policy:{scope,
    source:policySource,revision:1,status:"enabled",authority:{authority_class:"official_publisher",trust_level:4,
      independence_group_key:"storefront"},
    freshness_ttl_days:90,reason}}}, ["request","policy","scope"]),
  "evidence.source_policy.read@1": scoped({scope,source:policySource,version}),
  "evidence.source_versions.compare@2": full({versions:{previous,
    current:{kind:"available",version:{...previous,snapshot_ref:"delivery-edition-2",observed_at_utc_seconds:observed_at_utc_seconds+60}},
    as_of_utc_seconds:observed_at_utc_seconds+120,max_age_seconds:86400},
    dependencies:[{claim_key,snapshot_ref,section_order:0,content_hash}]}),
  "evidence.sources.read@2": short({window},{edition},["window","scope"]),
  "knowledge.admissibility.assess@1": scoped({scope,claim_key,candidate_revision:1,decision_revision:1}),
  "knowledge.candidate.commit@2": scoped({edition,request:{expected_revision:0,revision:1,dictionary_revision:1,claim}},
    ["request","claim","scope"]),
  "knowledge.candidate.read@1": scoped({scope,claim_key,version}),
  "knowledge.claims.validate@1": full({schema,claims}),
  "knowledge.conflicts.classify@2": full({set,pair_offset:0}),
  "knowledge.coverage.assess@2": full(coverage),
  "knowledge.entities.commit@2": scoped({edition,request:{expected_revision:0,dictionary:{scope,schema_key,
    schema_revision:1,revision:1,entities:[{identity:subject,label:"Standard delivery",aliases:["Delivery"]}],relations:[]}}},
    ["request","dictionary","scope"]),
  "knowledge.entities.read@1": scoped({scope,schema_key,version,lookup:{kind:"entity_key",key:subject.entity_key}}),
  "knowledge.evidence.query@1": scoped({scope:{tenant_id:tenant,context_key:"topic|shop|delivery"},kind:"candidate",page:{limit:5}}),
  "knowledge.expert_decision.record@2": scoped({edition,request:{scope,claim_key,candidate_revision:1,
    expected_decision_revision:0,decision_revision:1,conclusion:"confirm",reason,additional_evidence:[]}},["request","scope"]),
  "knowledge.expert_decisions.query@1": scoped({scope,view:"history",limit:5,claim_key}),
  "knowledge.research_question.commit@2": scoped({edition,request:{scope,question_key:"delivery-weekends",
    expected_revision:0,revision:1,question:"Does the delivery window include weekends?",state:"open",reason},
    subject:{kind:"question_only"}},["request","scope"]),
  "knowledge.research_questions.query@2": short({window,open_only:true,include_history:false},{edition},["window","scope"]),
  "knowledge.schema.commit@2": scoped({edition,request:{expected_revision:0,schema}},["request","schema","scope"]),
  "knowledge.schema.read@1": scoped({scope,schema_key,version}),
  "knowledge.schema.validate@1": full(schema),
  "knowledge.source_fragment_decision.read@1": scoped({scope,decision_key,version}),
  "knowledge.source_fragment_decision.record@1": scoped({scope,decision_key,expected_revision:0,
    revision:1,evidence,conclusion:"confirm",reason}),
  "knowledge.verified.commit@2": scoped({edition,request:{scope,claim_key,expected_revision:0,revision:1,
    change:{kind:"confirm",candidate_revision:1,decision_revision:1,source_policy_revision:1},reason}},["request","scope"]),
  "knowledge.verified.read@1": scoped({scope,claim_key,selection:version}),
  "knowledge.verified.search@2": short({window:{...window,limit:1},include_history:false,review:{...review,pair_offset:0}},
    {edition,review},["window","scope"]),
  "semantic.canonicalize_mentions@2": full({source:{snapshot_ref,section_id:source.section_id,text:quote,
    spans:[{byte_start:0,byte_end:8}],complete:true},dictionary_revision:1,aliases:{Delivery:["standard"]}}),
  "semantic.entity_spans@2": full({snapshot_ref,section_id:source.section_id,text:quote,phrases:["three days"]}),
  "truth.adjudicate@2": full({coverage,claim_key}),
  "truth.triples.build@2": full(set),
  "web.public_page.fetch@1": short(seed, undefined, []),
  "web.public_pdf.fetch@1": short({...seed,source_url:"https://shop.example.org/terms.pdf"},undefined,[]),
  "web.site.crawl@2": short({crawl,resume_from:null}, {...crawl,seed:Object.fromEntries(Object.entries(seed).filter(([field])=>field!=="tenant_id"))},
    ["crawl","seed"]),
}));

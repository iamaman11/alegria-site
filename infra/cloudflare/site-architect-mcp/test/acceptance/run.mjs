import { boundaryScope, checkSparseReview } from "./review-checks.mjs";
import { pdfSnapshot } from "./pdf.mjs";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { setTimeout as delay } from "node:timers/promises";
import { connect } from "./mcp.mjs";
import { holdReceiptInsert } from "./receipt-gate.mjs";
import matrix from "../../../../../app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json" with { type: "json" };

const config = JSON.parse(await readFile(process.argv[2], "utf8"));
const sha = execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim();
assert.equal(config.source_sha, sha);
assert.match(config.run_name, /^[a-z0-9][a-z0-9_-]{0,30}$/);
const ops = Object.entries(matrix.product_review.actions).filter(([, action]) => action.stage === 2);
const versions = ops.flatMap(([action, target]) => Object.keys(target.operations)
  .map((key) => ({ action, key, catalog: "unverified", execution: "unverified" })));
assert.equal(ops.length, 23);
assert.equal(versions.length, 36);
assert.equal(new Set(versions.map(({ key }) => key)).size, 36);

const client = await connect(config.native);
const report = { source_sha: sha, environment: "local Worker, isolated signed native listener", versions, cases: {} };
const ref = (key) => {
  const [id, revision] = key.split("@");
  return { id, revision: Number(revision) };
};
const observedFailure = ({status, diagnostic}) => [status, diagnostic?.code].filter(Boolean).join(" ");
function expectStatus(reply, status) {
  assert.equal(reply.status, status, observedFailure(reply));
  return reply.result;
}
async function newSession() {
  const session = client.session();
  await session.open();
  return session;
}
function work(scope, object, attempt) {
  return { ...scope, object: config.run_name + " " + object, attempt };
}
function start(session, request_id, key, input, previous) {
  return session.call("execute", {
    request_id, operation: ref(key), input,
    ...(key === "evidence.raw_source.register@1" ? {} : { short: true }),
    ...(previous ? { previous: { run: previous } } : {}),
  });
}
async function waitFor(session, request_id) {
  const deadline = performance.now() + 120_000;
  while (performance.now() < deadline) {
    const reply = await session.call("get_run", { request_id, view: "diagnostics" }, "poll");
    const result = expectStatus(reply, "observed");
    if (result.status !== "temporal_running") return result;
    await delay(500);
  }
  assert.fail("Temporal result deadline exceeded");
}
async function complete(session, request_id) {
  const result = await waitFor(session, request_id);
  assert.equal(result.status, "completed_history_observed_owner_unverified",
    JSON.stringify(result.failure_observations));
  return result;
}
async function summary(session, request_id, filter) {
  return expectStatus(await session.call("get_run", {
    request_id, summary: true, ...(filter ? { filter } : {}),
  }), "observed");
}
async function run(session, request_id, key, input, previous) {
  expectStatus(await start(session, request_id, key, input, previous), "accepted");
  return recordHistory(session, request_id, key);
}
async function recordHistory(session, request_id, key) {
  const result = await complete(session, request_id);
  const row = versions.find((version) => version.key === key);
  // A completed History is separate from semantic or effect verification.
  if (row) row.execution = result.status;
  return result;
}
async function runFull(session, request_id, key, input) {
  expectStatus(await session.call("execute", {
    request_id, operation: ref(key), input,
  }), "accepted");
  return recordHistory(session, request_id, key);
}
async function search(session, query, expected) {
  const result = expectStatus(await session.call("list_operations", {
    query, limit: 3,
  }, "discovery_search"), "available");
  assert.deepEqual(result.operations[0]?.operation, ref(expected));
  assert.equal(result.target_route_ready, true);
  const brief = expectStatus(await session.call("get_operation", {
    operation: result.operations[0].operation, view: "brief",
  }, "discovery_example"), "available");
  assert.ok(brief.short_example);
  return { operation: expected, search_calls: 1, example_calls: 1 };
}

async function discovery() {
  const crawl = await search(await newSession(), "продолжи обход каталога производителя", "web.site.crawl@2");
  const evidence = await search(await newSession(), "условия доставки", "evidence.sources.read@2");
  return { status: "passed", crawl, evidence };
}
async function catalog() {
  const session = await newSession();
  const full = expectStatus(await session.call("list_operations", { full: true }), "available");
  const declarations = new Map(full.operations.map((entry) => {
    const { id, revision } = entry.contract.reference;
    return [id + "@" + revision, entry];
  }));
  for (const row of versions) {
    const operation = ref(row.key);
    const detail = expectStatus(await session.call("get_operation", { operation }), "available");
    assert.deepEqual(detail.operation.contract.reference, operation);
    assert.equal(detail.operation.owner_schema_build_id, sha);
    assert.equal(detail.owner_schema.fingerprint, declarations.get(row.key)?.owner_schema_hash);
    const brief = expectStatus(await session.call("get_operation", { operation, view: "brief" }), "available");
    assert.equal(brief.reviewed.action, row.action);
    assert.ok(brief.reviewed.example);
    const invalid = await session.call("get_operation", { operation, view: "inputs", port: "missing_port" });
    expectStatus(invalid, "invalid");
    assert.equal(invalid.diagnostic.code, "unknown_port");
    const readOutputs = async () => expectStatus(await session.call("get_operation", { operation, view: "outputs" }), "available");
    assert.deepEqual(await readOutputs(), await readOutputs());
    // Newer Workers advertise the form. Older Workers expose it through
    // their input adapter. Neither check is an owner execution.
    if (typeof brief.short_form === "string") {
      row.short_shape_supported = brief.short_form !== "full_input";
    } else {
      const { shortInput } = await import("../../src/work.ts");
      row.short_shape_supported = shortInput(operation, {}, work(config.site, "matrix", row.action)) !== undefined;
    }
    row.short_example = brief.short_example !== null;
    row.catalog = "passed";

    // Literal placeholders bind the installed ports for structural validation.
    // This mode does not validate the owner DTO or start a business operation.
    const literal = { kind: "literal", value: {} };
    const inputs = Object.fromEntries(Object.keys(detail.operation.contract.inputs).map((port) => [port, literal]));
    const validate = (bindings) => session.call("validate", {
      mode: "structure", steps: [{ id: "acceptance", operation, inputs: bindings }],
    });
    const plan = expectStatus(await validate(inputs), "structurally_valid");
    assert.equal(plan.execution_started, false);
    assert.equal(plan.owner_dto_validated, false);
    assert.deepEqual(plan.planned_steps.map(({ node }) => node.operation), [operation]);
    const rejected = await validate({ ...inputs, acceptance_unknown_port: literal });
    expectStatus(rejected, "invalid");
    assert.equal(rejected.diagnostic.code, "invalid_binding");
    row.structural_preflight = { plan: "passed", unknown_binding: rejected.diagnostic.code };
  }
}

async function crawlRecovery() {
  const session = await newSession();
  await search(session, "продолжи обход каталога производителя", "web.site.crawl@2");
  const { site, similar_site, crawl } = config;
  const object = "каталог";
  const first = work(site, object, "остановлен по лимиту");
  const other = work(site, object, "другой адрес");
  const foreign = work(similar_site, object, "другой сайт");
  await run(session, other, "web.site.crawl@2", crawl.other);
  await run(session, foreign, "web.site.crawl@2", crawl.other);
  client.dropNextExecution("after");
  expectStatus(await start(session, first, "web.site.crawl@2", crawl.first), "start_outcome_unknown");
  // The next client is given neither the Start reply nor an ID.
  const reopened = await newSession();
  const projects = { lookup: config.run_name + " поиск проекта" };
  await run(reopened, projects, "site.project.list@1", {});
  const available = await summary(reopened, projects, { title: config.site_title_filter });
  assert.ok(available.sites.some(({site_key}) => site_key === site.site_key));
  assert.ok(available.sites.some(({site_key}) => site_key === similar_site.site_key));
  assert.equal(available.domain_binding, "unavailable");
  const overview = work(site, "обзор проекта", "поиск попыток");
  await run(reopened, overview, "site.state.read@2", { operation: "web.site.crawl", object: first.object });
  const options = await summary(reopened, overview);
  assert.equal(options.attempts.length, 2);
  assert.equal(options.site, site.site_key);
  const candidates = [];
  for (const { number } of options.attempts) {
    const locator = { overview, number };
    await complete(reopened, locator);
    const detail = await summary(reopened, locator);
    if (detail.stop === "page_limit" && detail.remaining > 0) candidates.push({ locator, detail });
  }
  assert.equal(candidates.length, 1, "show the two attempts instead of guessing the latest");
  const selected = candidates[0];
  const wrongSite = work(similar_site, object, "чужая попытка");
  const denied = await start(reopened, wrongSite, "web.site.crawl@2", crawl.first, selected.locator);
  expectStatus(denied, "invalid");
  assert.equal(denied.diagnostic.code, "incompatible_work_scope");
  assert.equal(client.measurements.at(-1).native_starts, 0);
  const resumed = work(site, object, "продолжение");
  await run(reopened, resumed, "web.site.crawl@2", crawl.first, selected.locator);
  const detail = await summary(reopened, resumed);
  assert.equal(detail.pages, 1);
  assert.equal(detail.progress.attempted_pages, 1);
  assert.equal(detail.remaining, selected.detail.remaining - 1);
  // A late cancellation must never invalidate a committed inventory.
  const late = await reopened.call("cancel_run", { request_id: resumed });
  expectStatus(late, "invalid");
  assert.equal(late.diagnostic.code, "run_not_cancellable");
  assert.deepEqual(await summary(await newSession(), resumed), detail);
  return { available_projects: available.sites.length, attempts: options.attempts.length,
    foreign_starts: 0, cancellation: late.diagnostic.code, completed_preserved: true,
    remaining_before: selected.detail.remaining, remaining_after: detail.remaining,
    limitations: ["checkpoint tampering and revocation require independent owner evidence"] };
}

async function sourceRecovery() {
  const session = await newSession();
  await search(session, "условия доставки", "evidence.sources.read@2");
  const captures = [];
  const failures = {};
  assert.deepEqual(Object.keys(config.sources).sort(), ["page", "pdf"]);
  for (const [type, source] of Object.entries(config.sources)) {
    const capture = work(config.site, type, "захват");
    const registered = work(config.site, type, "регистрация");
    try {
      await run(session, capture, "web.public_" + type + ".fetch@1", source.input);
      await run(session, registered, "evidence.raw_source.register@1", {}, capture);
      captures.push({ type, registered, quote: source.expected_quote });
    } catch (error) {
      failures[type] = error.message;
    }
  }
  const authored = work(config.site, "авторский документ", "импорт");
  await run(session, authored, "evidence.authored_source.import@2", config.authored_source);
  captures.push({ type: "authored", registered: authored,
    quote: config.authored_source.request.material.text });
  const reopened = await newSession();
  const citations = {};
  for (const {type, registered, quote} of captures) {
    assert.ok(typeof quote === "string" && quote.trim(), "expected a nonempty reference quotation");
    const sections = work(config.site, type, "точная цитата");
    await run(reopened, sections, "evidence.sources.read@1", {}, registered);
    const read = await summary(reopened, sections);
    assert.equal(read.result.kind, "sections");
    const first = read.result.sections[0];
    assert.ok(first?.source, "a readable source exposes a section locator");
    // The list exposes a typed identity and digest. ExactSection reads text.
    // Pass the identity returned by MCP without asking the editor to copy it.
    const excerpt = work(config.site, type, "текст первого раздела");
    await run(reopened, excerpt, "evidence.sources.read@1", {
      selection: { kind: "exact_section", reference: first.source },
    });
    const exact = (await summary(reopened, excerpt)).result;
    assert.equal(exact.kind, "found");
    assert.deepEqual(exact.section.source, first.source);
    assert.equal(exact.section_content_hash, first.text_hash);
    const start = Buffer.from(exact.section.text).indexOf(Buffer.from(quote));
    assert.ok(start >= 0, "expected quote in the first section");
    citations[type] = {byte_start: start, byte_end: start + Buffer.byteLength(quote),
      same_section: true, same_digest: true};
  }
  return { ...(Object.keys(failures).length ? { status: "failed", failures } : {}),
    registered: captures.map(({type}) => type), citations,
    limitations: ["old/new revisions, page anchors, market and scan cases require separate evidence"] };
}

async function review() {
  assert.deepEqual(config.reviews.map(({count}) => count), [100, 1025, 9999, 10000, 10001, 10011]);
  const session = await newSession();
  await search(session, "проверить факты", "knowledge.verified.search@2");
  const reopened = await newSession();
  const sql = await readFile(new URL("./sparse-review-oracle.sql", import.meta.url), "utf8");
  const observed = [];
  for (const {scope, count, input, pair_count, expected_pair} of config.reviews) {
    assert.equal(pair_count, 1, "D requires the sparse first/last fixture");
    const request = work(scope, "полный набор", String(count));
    const result = await run(reopened, request, "knowledge.verified.search@2", input);
    const first = await summary(reopened, request);
    const oracle = observe(sql, ["-v", "run_id=" + result.request_id], 30_000);
    observed.push(checkSparseReview(first, count, oracle, expected_pair));
    assert.deepEqual(await summary(await newSession(), request), first);
  }
  return { observed, limitations: ["live changes and separate D-boundaries checks require additional evidence"] };
}

async function reviewBoundaries() {
  const { expired, missing, oversized } = config.review_boundaries;
  const session = await newSession();
  const operation = { id: "knowledge.verified.search", revision: 2 };
  const locator = (label, input) => work(
    boundaryScope(input, config.site, config.tenant_id, input === oversized),
    "границы снимка", label);
  const expiredRun = locator("истёк", expired);
  expectStatus(await session.call("execute", {
    request_id: expiredRun, operation, input: expired,
  }), "accepted");
  const reopened = await newSession();
  await complete(reopened, expiredRun);
  const stale = await summary(reopened, expiredRun);
  assert.equal(stale.expired, true);
  assert.equal(stale.next_action, "restart_expired_selection");
  assert.deepEqual(stale.sample, []);
  assert.equal(stale.comparison, undefined);
  assert.equal(stale.more, false);

  const cases = [
    { attempt: "пропущенная строка", input: missing, code: "knowledge.schema.revision_conflict" },
    { attempt: "свыше 16 МиБ", input: oversized, code: "knowledge.schema.result_too_large" },
  ];
  const refused = [];
  for (const { attempt, input, code } of cases) {
    const request_id = locator(attempt, input);
    expectStatus(await session.call("execute", { request_id, operation, input }), "accepted");
    const outcome = await waitFor(reopened, request_id);
    assert.equal(outcome.status, "temporal_failed", JSON.stringify(outcome.failure_observations));
    assert.ok(outcome.failure_observations.some(({ diagnostic }) => diagnostic?.code === code),
      JSON.stringify(outcome.failure_observations));
    const result = await reopened.call("get_run", { request_id, summary: true });
    if (result.status === "observed") {
      assert.equal(result.result.status, "temporal_failed");
      assert.equal(result.result.comparison, undefined);
      assert.equal(result.result.sample, undefined);
    }
    refused.push({ attempt, code });
  }
  return { status: "passed", expired: { exposed_rows: stale.sample.length, complete: false }, refused };
}

async function compatibility() {
  const { editions, question } = config.compatibility;
  assert.equal(new Set(editions.map(({edition}) => edition.market)).size, 2);
  assert.equal(new Set(editions.map(({edition}) => edition.language)).size, 2);
  assert.ok(editions.length >= 3);
  const session = await newSession();
  await search(session, "проверить факты", "knowledge.verified.search@2");
  if (question) {
    const request = work(config.site, "вопрос о совместимости", "сохранение");
    await run(session, request, "knowledge.research_question.commit@2", question);
  }
  const reopened = await newSession();
  const observed = [];
  for (const {edition, verified_count, question_count} of editions) {
    const locator = edition.market + "-" + edition.language;
    const verified = work(config.site, "совместимость детали", locator);
    const questions = work(config.site, "открытые вопросы", locator);
    await run(reopened, verified, "knowledge.verified.search@2", { edition });
    await run(reopened, questions, "knowledge.research_questions.query@2", { edition });
    assert.equal((await summary(reopened, verified)).total, verified_count);
    const open = await summary(reopened, questions);
    assert.equal(open.total, question_count);
    if (question && edition.market === question.edition.market && edition.language === question.edition.language) {
      assert.ok(JSON.stringify(open.sample).includes(question.request.question_key));
    }
    observed.push({ edition, verified_count, question_count });
  }
  return { observed,
    limitations: ["schema revision, prior decisions, and blocked writes still require owner evidence"] };
}

async function pureReadback(session, key, label, input) {
  const request = work(config.site, key, label);
  await runFull(session, request, key, input);
  const expected = (await summary(session, request)).result;
  assert.deepEqual((await summary(await newSession(), request)).result, expected);
  return expected;
}

async function pureKnowledge() {
  assert.ok(config.tenant_id, "specify the disposable fixture tenant for pure Knowledge inputs");
  const session = await newSession();
  const scope = { ...config.site, tenant_id: config.tenant_id };
  const quote = "Width is 1600 mm.";
  const text = quote + " Width is 1800 mm.";
  // BLAKE3 of the complete section, including the second statement.
  const hash = "10eb1ebead3112368e02568a35394c4687797ed1b8802722f8cfd6c722ed6b79";
  const source = { source_key: "authored:" + hash, snapshot_ref: hash, section_id: "0" };
  const schema = { scope, schema_key: "fit", revision: 1, entity_types: ["part"],
    units: [], applicability_dimensions: [], predicates: [{
      key: "width", subject_type: "part", value_type: { kind: "integer" },
      cardinality: "single", applicability_dimensions: [], global_allowed: true,
    }] };
  const subject = { entity_key: "standard", entity_type: "part" };
  const claim = { scope, schema_key: "fit", schema_revision: 1, claim_key: "width", subject,
    predicate_key: "width", value: { kind: "integer", value: 1600 },
    applicability: { kind: "global" }, validity: { kind: "timeless" },
    evidence: { source, section_content_hash: hash, quote, byte_start: 0, byte_end: Buffer.byteLength(quote) } };
  const section = { scope, source, text };
  const claims = { schema, claims: [{ claim, section }] };
  const read = (key, label, input) => pureReadback(session, key, label, input);

  assert.deepEqual((await read("knowledge.schema.validate@1", "valid", schema)).issues, []);
  const duplicate = await read("knowledge.schema.validate@1", "duplicate predicate",
    { ...schema, predicates: [...schema.predicates, ...schema.predicates] });
  assert.ok(duplicate.issues.some(({ code }) => code === "duplicate_identity"));
  const valid = await read("knowledge.claims.validate@1", "matching quote", claims);
  assert.deepEqual(valid.assessments, [{ claim_key: "width", status: "structurally_valid", issues: [] }]);
  const altered = await read("knowledge.claims.validate@1", "altered source",
    { schema, claims: [{ claim, section: { ...section, text: quote + " Width is 1801 mm." } }] });
  assert.deepEqual(altered.assessments, [{ claim_key: "width", status: "invalid", issues: ["evidence_mismatch"] }]);

  const set = { data: claims, conversions: [], expected_count: 1, read_complete: true, revision: 1 };
  const built = await read("truth.triples.build@2", "complete", set);
  assert.deepEqual(built.normalized, [claim]);
  const incomplete = await read("truth.triples.build@2", "incomplete", { ...set, read_complete: false });
  assert.deepEqual(incomplete.issues, ["incomplete_read"]);
  assert.deepEqual(incomplete.normalized, []);

  const coverage = { set, policy_key: "spec", policy_revision: 1, as_of: { year: 2026, month: 12, day: 17 },
    requirements: [{ requirement_key: "width", subject, predicate_key: "width",
      applicability: { kind: "global" }, expectation: { kind: "required" } }], observed_gaps: {} };
  const covered = await read("knowledge.coverage.assess@2", "covered", coverage);
  assert.equal(covered.assessment.evaluation_complete, true);
  assert.deepEqual(covered.assessment.findings.map(f => [f.status, f.matching_claim_keys]),
    [["covered_by_supplied_claims", ["width"]]]);
  const partial = { ...set, read_complete: false };
  const unchecked = await read("knowledge.coverage.assess@2", "incomplete", { ...coverage, set: partial });
  assert.deepEqual(unchecked.issues, ["incomplete_read"]);
  assert.equal(unchecked.assessment, null);
  const second = { ...claim, claim_key: "other", value: { kind: "integer", value: 1800 },
    evidence: { ...claim.evidence, quote: "Width is 1800 mm.", byte_start: 18, byte_end: 35 } };
  const pair = { ...set, expected_count: 2, data: { schema, claims: [...claims.claims, { claim: second, section }] } };
  const compare = (label, set) => read("knowledge.conflicts.classify@2", label, { set, pair_offset: 0 });
  const conflict = await compare("two widths", pair);
  assert.equal(conflict.comparison_complete, true);
  assert.equal(conflict.compared, 1);
  assert.equal(conflict.conflicts, 1);
  const skipped = await compare("incomplete", { ...pair, read_complete: false });
  assert.equal(skipped.comparison_complete, false);
  assert.deepEqual(skipped.issues, ["incomplete_read"]);
  assert.deepEqual(skipped.pairs, []);
  async function checkPair(label, data, expected) {
    const report = await compare(label, data);
    assert.equal(report.comparison_complete, true);
    assert.deepEqual(report.pairs.map(row => row.comparison), [expected]);
    assert.equal(report.conflicts, 0);
    assert.equal(report.indeterminate, 0);
  }
  const variants = structuredClone(pair);
  variants.data.schema.applicability_dimensions = [{ key: "variant", values: ["small", "large"] }];
  variants.data.schema.predicates[0].applicability_dimensions = ["variant"];
  for (const [i, row] of variants.data.claims.entries()) {
    row.claim.applicability = { kind: "scoped", dimensions: { variant: i ? "large" : "small" } };
  }
  await checkPair("different variants", variants, "disjoint_applicability");
  const dates = structuredClone(pair);
  const day = (day) => ({ year: 2026, month: 12, day });
  for (const [i, row] of dates.data.claims.entries()) {
    row.claim.validity = { kind: "interval", interval: { start: day(i + 1), end_exclusive: day(i + 2) } };
  }
  await checkPair("adjacent intervals", dates, "disjoint_validity");
  const mass = structuredClone(pair);
  mass.data.schema.units = ["g", "kg"].map(key => ({ key, dimension_key: "mass" }));
  Object.assign(mass.data.schema.predicates[0], { key: "mass", value_type: { kind: "quantity", unit_key: "g" } });
  const massHash = "eae4f3bea4f6cefd8c8a6e6f43c978e5f7c3fd9bdc8172dbf4a76e2db922155e";
  const massSource = { source_key: "authored:" + massHash, snapshot_ref: massHash, section_id: "0" };
  for (const [i, row] of mass.data.claims.entries()) {
    row.section = { scope, source: massSource, text: "Mass is 1 kg. Mass is 1000 g." };
    row.claim.predicate_key = "mass";
    row.claim.value = { kind: "quantity", value: { coefficient: i ? 1000 : 1, scale: 0 }, unit_key: i ? "g" : "kg" };
    const quote = i ? "Mass is 1000 g." : "Mass is 1 kg.";
    const byte_start = row.section.text.indexOf(quote);
    row.claim.evidence = { source: massSource, section_content_hash: massHash, quote,
      byte_start, byte_end: byte_start + Buffer.byteLength(quote) };
  }
  assert.equal((await compare("no conversion", mass)).comparison_complete, false);
  mass.conversions = [{ from: "kg", to: "g", multiplier: { coefficient: 1000, scale: 0 } }];
  await checkPair("equivalent units", mass, "same_value");
  const ready = await read("truth.adjudicate@2", "checked", { coverage, claim_key: "width" });
  assert.equal(ready.ready_for_admissibility_check, true);
  const held = await read("truth.adjudicate@2", "missing evidence", {
    coverage: { ...coverage, observed_gaps: { width: "unavailable" } }, claim_key: "width",
  });
  assert.equal(held.ready_for_admissibility_check, false);
  return { status: "passed", covered: 1, conflicts: 1, equivalent_mass: true, disjoint_variants_and_dates: true,
    structurally_valid: 1, mismatch: "evidence_mismatch", incomplete_ready: false };
}

async function pureAcquisition() {
  const session = await newSession();
  const read = (key, label, input) => pureReadback(session, key, label, input);
  const section = (snapshot_ref, content) => read("acquisition.document.section@1",
    snapshot_ref || "missing identity", { snapshot_ref, format: "html", content });
  const delivery = "Delivery within three days.";
  const returns = "Returns within fourteen days.";
  const html = (a, b) => `<p>${a}</p><p>${b}</p>`;
  const original = await section("original", html(delivery, returns));
  assert.equal(original.complete, true);
  assert.deepEqual(original.document.sections.map(row => row.content_md.trim()), [delivery, returns]);
  assert.equal((await section("", html(delivery, returns))).complete, false);
  const snapshot = ({ snapshot_ref, content_hash, document }, observed_at_utc_seconds) => ({
    source_key: "delivery", snapshot_ref, content_hash, document, observed_at_utc_seconds,
    format: "html", parser_revision: 1, coverage: "complete",
  });
  const previous = snapshot(original, 100);
  const dependencies = [{ claim_key: "deadline", snapshot_ref: previous.snapshot_ref,
    section_order: 0, content_hash: previous.document.sections[0].content_hash }];
  const assess = (label, current) => read("evidence.source_versions.compare@2", label, {
    versions: { previous, current, as_of_utc_seconds: 201, max_age_seconds: 300 }, dependencies,
  });
  const compare = async (label, content) => {
    const version = snapshot(await section(label, content), 200);
    const result = await assess(label, { kind: "available", version });
    assert.equal(result.dependencies_valid, true);
    assert.equal(result.comparison.section_comparison_complete, true);
    return result;
  };
  const moved = await compare("moved", html(returns, delivery));
  assert.ok(moved.changes.some(c => c.kind === "moved" && c.previous === 0 && c.current === 1));
  assert.deepEqual(moved.revisit, []);
  const changed = await compare("changed", html("Delivery within five days.", returns));
  assert.deepEqual(changed.changes, [{ kind: "changed", position: 0 }]);
  assert.deepEqual(changed.revisit, ["deadline"]);
  const unavailable = await assess("offline", { kind: "unavailable", source_key: previous.source_key,
    observed_at_utc_seconds: 200, reason: "network" });
  assert.equal(unavailable.comparison.kind, "unavailable");
  assert.equal(unavailable.changes, null);
  assert.deepEqual(unavailable.revisit, ["deadline"]);

  for (const partial of [false, true]) {
    const input = pdfSnapshot(partial);
    const result = await read("acquisition.pdf.parse@2", partial ? "missing page text" : "readable", input);
    assert.equal(result.content_hash, input.content_hash);
    assert.equal(result.complete, !partial);
    assert.deepEqual(result.unavailable_pages, partial ? [2] : []);
    assert.deepEqual(result.document.sections.map(s => s.content_md), [delivery]);
    assert.deepEqual(result.anchors, [{ page: 1, section_order: 0, byte_start: 0, byte_end: Buffer.byteLength(delivery) }]);
  }
  return { status: "passed", moved_rechecks: 0, changed_rechecks: 1, unavailable_rechecks: 1,
    pdf_pages_without_text: [2] };
}

async function pureSemantics() {
  const session = await newSession();
  const input = { snapshot_ref: "delivery-policy-v1", section_id: "0", text: "Für Ada gelten die Bedingungen.",
    phrases: ["Ada"] };
  const read = (key, label, args) => pureReadback(session, key, label, args);
  const source = await read("semantic.entity_spans@2", "utf8", input);
  assert.equal(source.complete, true);
  assert.deepEqual(source.spans, [{ byte_start: 5, byte_end: 8 }]);
  const absent = await read("semantic.entity_spans@2", "no match", { ...input, phrases: ["Eve"] });
  assert.deepEqual(absent.spans, []);
  const aliases = { Ada: ["part-ada", "supplier-ada"] };
  const mapped = await read("semantic.canonicalize_mentions@2", "ambiguous alias",
    { source, aliases, dictionary_revision: 1 });
  assert.deepEqual(mapped.alternatives, [["part-ada", "supplier-ada"]]);
  const unresolved = await read("semantic.canonicalize_mentions@2", "unknown alias",
    { source, aliases: {}, dictionary_revision: 1 });
  assert.deepEqual(unresolved.alternatives, [[]]);
  return { status: "passed", exact_utf8_spans: source.spans, unresolved_alternatives: unresolved.alternatives };
}

async function schemaRevisions() {
  const { earlier, later } = config.schema_revisions;
  assert.equal(earlier.schema_key, later.schema_key);
  assert.deepEqual([earlier.revision, later.revision], [1, 2]);
  assert.notDeepEqual(earlier.predicates, later.predicates, "the newer schema must change a predicate");
  const session = await newSession();
  const save = "knowledge.schema.commit@2";
  const locator = (label) => work(config.site, "редакция схемы", label);
  const input = (schema) => ({ request: { expected_revision: schema.revision - 1, schema } });
  await run(session, locator("первая"), save, input(earlier));
  await run(session, locator("вторая"), save, input(later));
  const reopened = await newSession();
  const stale = locator("устаревшая запись");
  expectStatus(await start(reopened, stale, save, input({
    ...later, predicates: earlier.predicates,
  })), "accepted");
  const result = await waitFor(reopened, stale);
  assert.equal(result.status, "temporal_failed");
  assert.ok(result.failure_observations.some(({ diagnostic }) =>
    diagnostic?.code === "knowledge.schema.revision_conflict",
  ), JSON.stringify(result.failure_observations));

  for (const [label, expected, version] of [
    ["чтение первой", earlier, { kind: "exact", revision: 1 }],
    ["чтение текущей", later, { kind: "current" }],
  ]) {
    const request = locator(label);
    await run(reopened, request, "knowledge.schema.read@1", { schema_key: expected.schema_key, version });
    const { result: { kind, schema } } = await summary(reopened, request);
    assert.equal(kind, "found");
    const { scope, ...body } = schema;
    assert.equal(scope.site_key, config.site.site_key);
    assert.equal(scope.topic_key, config.site.topic_key);
    assert.deepEqual(body, expected);
  }
  return { status: "passed", revisions_read: [1, 2], stale_write: "revision_conflict" };
}

function observe(sql, variables = [], timeout = 5000) {
  assert.ok(process.env.STAGE25_OBSERVER_SERVICE, "configure the read-only PostgreSQL observer");
  return JSON.parse(execFileSync("psql", ["-XqAt", "-w", "-v", "ON_ERROR_STOP=1",
    ...variables, "service=" + process.env.STAGE25_OBSERVER_SERVICE], {
    input: "BEGIN READ ONLY;\n" + sql + "\nCOMMIT;",
    encoding: "utf8",
    timeout,
  }));
}

// Only these fixed observer relations can appear in the read-only SQL.
const writeTargets = new Map([
  ["knowledge.research_question.commit@2", [null, "kb.research_question_revisions_v1"]],
  ["knowledge.schema.commit@2", ["schema", "pipeline.knowledge_schema_commit_receipts_v1"]],
  ["knowledge.entities.commit@2", ["dictionary", "pipeline.knowledge_entity_dictionary_receipts_v1"]],
  ["evidence.authored_source.import@2", ["material", "pipeline.authored_source_receipts_v1"]],
  ["evidence.source_policy.commit@2", ["policy", "pipeline.source_policy_receipts_v1"]],
  ["knowledge.candidate.commit@2", ["claim", "pipeline.knowledge_candidate_receipts_v1"]],
  ["knowledge.expert_decision.record@2", [null, "kb.candidate_expert_decisions_v1"]],
  ["knowledge.verified.commit@2", [null, "kb.verified_knowledge_revisions_v1"]],
]);

async function pairedWrites(readbacks) {
  assert.ok(config.tenant_id && config.peer_site);
  assert.notEqual(config.peer_site.topic_key, config.site.topic_key);
  const observedAt = Math.floor(Date.now() / 1000);
  const effects = [];
  const peer = [];
  const short = await heldWrites({ readbacks, effects, observedAt });
  const full = await heldWrites({ readbacks, effects: peer, site: config.peer_site, fullWrites: true, observedAt });
  assert.deepEqual(full, short);
  assert.deepEqual(peer, effects);
  return { ...short, effects_per_topic: effects };
}

async function heldWrites({ readbacks = false, site = config.site, fullWrites = false, effects,
  observedAt = Math.floor(Date.now() / 1000) } = {}) {
  const session = await newSession();
  const reopened = await newSession();
  const edition = readbacks ? null : { market: "ch", language: "de" };
  const schema_key = config.run_name + "-fit";
  const claim_key = config.run_name + "-width";
  const subject = { entity_key: readbacks ? config.run_name + "-part" : "standard", entity_type: "part" };
  const quote = "The component width is 40 mm.";
  const reason = "Acceptance fixture for component fit.";
  const locator = (label) => work(site, "основание совместимости", label);
  const legacyScope = { ...site, tenant_id: config.tenant_id };
  if (readbacks) assert.ok(config.tenant_id, "specify the disposable fixture tenant for full-form reads");
  const save = async (label, key, input, previous) => {
    const request = locator(label);
    const target = writeTargets.get(key);
    if (!effects || !target) {
      const result = await run(session, request, key, input, previous);
      return { request, id: result.request_id };
    }
    const [field, table] = target;
    const expanded = structuredClone(input);
    const body = field ? expanded.request[field] : expanded.request;
    body.scope = legacyScope;
    const result = fullWrites ? await runFull(session, request, key, expanded)
      : await run(session, request, key, input);
    const record = (await summary(reopened, request)).result;
    const count = observe(`SELECT count(*) FROM ${table}
      WHERE run_id=:'id'::uuid AND context_key=:'context';`,
      ["-v", "id=" + result.request_id, "-v", "context=topic|" + site.site_key + "|" + site.topic_key]);
    const outcome = record.kind ?? record.decision?.conclusion ?? "receipt";
    assert.equal(count, outcome === "held" ? 0 : 1, key + " " + label);
    effects.push({ key, label, count, outcome });
    if (count === 1) {
      const invalid = structuredClone(input);
      if (field === "material") invalid.request.material.text = "";
      else if (field === "schema") invalid.request.schema.revision = 0;
      else if (field === "dictionary") invalid.request.dictionary.revision = 0;
      else if (field === "policy") invalid.request.policy.revision = 0;
      else if (key === "knowledge.expert_decision.record@2") invalid.request.decision_revision = 0;
      else invalid.request.revision = 0;
      const negative = locator(label + " неверный ввод");
      expectStatus(await start(session, negative, key, invalid), "accepted");
      const failed = await waitFor(session, negative);
      assert.equal(failed.status, "temporal_failed", key);
      assert.ok(failed.failure_observations.some(item => item.phase === "validation"), key);
      assert.equal(observe(`SELECT count(*) FROM ${table} WHERE run_id=:'id'::uuid;`,
        ["-v", "id=" + failed.request_id]), 0);
    }
    return { request, id: result.request_id };
  };
  await save("схема", "knowledge.schema.commit@2", { edition, request: {
    expected_revision: 0, schema: { schema_key, revision: 1, entity_types: ["part"], units: [],
      applicability_dimensions: [], predicates: [{ key: "width", subject_type: "part",
        value_type: { kind: "integer" }, cardinality: "single", applicability_dimensions: [], global_allowed: true }] },
  } });
  await save("словарь", "knowledge.entities.commit@2", { edition, request: {
    expected_revision: 0, dictionary: { schema_key, schema_revision: 1, revision: 1,
      entities: [{ identity: subject, label: "Component", aliases: [] }], relations: [] },
  } });
  if (effects) {
    await save("вопрос", "knowledge.research_question.commit@2", {
      edition, request: { question_key: claim_key, expected_revision: 0, revision: 1,
        question: "Which width fits " + schema_key + "?", state: "open", reason }, subject: { kind: "question_only" },
    });
    const read = await save("найти вопрос", "knowledge.research_questions.query@2", { edition, question_key: claim_key });
    const found = await summary(reopened, read.request);
    assert.equal(found.total, 1);
    assert.ok(JSON.stringify(found.sample).includes("Which width fits " + schema_key + "?"));
  }
  const source = await save("источник", "evidence.authored_source.import@2", { edition, request: {
    kind: "text", material: { origin: "author_statement", origin_reference: "Component " + config.run_name,
      observed_at_utc_seconds: observedAt, permission: "internal_research", text: quote },
  } });
  const sections = await save("раздел", "evidence.sources.read@1", {}, source.request);
  const { result: sectionList } = await summary(reopened, sections.request);
  assert.equal(sectionList.kind, "sections");
  const [section] = sectionList.sections;
  assert.ok(section.source.source_key.startsWith("authored:"));
  const policy = { source: { kind: "authored", key: section.source.source_key.slice("authored:".length) },
    revision: 1, status: "enabled",
    authority: { authority_class: "official_publisher", trust_level: 4, independence_group_key: "manufacturer" },
    freshness_ttl_days: 90, reason };
  const setPolicy = (label, expected_revision, body) => save(label, "evidence.source_policy.commit@2",
    { edition, request: { expected_revision, policy: body } });
  await setPolicy("включить источник", 0, policy);
  const candidate = await save("кандидат", "knowledge.candidate.commit@2", { edition, request: {
    expected_revision: 0, revision: 1, dictionary_revision: 1,
    claim: { claim_key, schema_key, schema_revision: 1, subject, predicate_key: "width",
      value: { kind: "integer", value: 40 }, applicability: { kind: "global" }, validity: { kind: "timeless" },
      evidence: { source: section.source, section_content_hash: section.text_hash, quote,
        byte_start: 0, byte_end: Buffer.byteLength(quote) } },
  } });
  assert.equal((await summary(reopened, candidate.request)).result.kind, "committed");
  async function decision(expected, conclusion) {
    const request = { claim_key, candidate_revision: 1, expected_decision_revision: expected,
      decision_revision: expected + 1, conclusion, reason, additional_evidence: [] };
    const label = "решение " + conclusion;
    if (!readbacks) return save(label, "knowledge.expert_decision.record@2", { edition, request });

    // The exact V1 readers address uneditioned records. V2 decision writes
    // require an edition, so prepare this particular record through V1.
    const named = locator(label);
    const result = await runFull(session, named, "knowledge.expert_decision.record@1",
      { scope: legacyScope, ...request });
    return { request: named, id: result.request_id };
  }
  const verify = (label, decision_revision, source_policy_revision) =>
    save(label, "knowledge.verified.commit@2", { edition, request: {
      claim_key, expected_revision: 0, revision: 1, reason,
      change: { kind: "confirm", candidate_revision: 1, decision_revision, source_policy_revision },
    } });
  async function held(label, decision_revision, source_policy_revision, finding) {
    const record = await verify(label, decision_revision, source_policy_revision);
    const { result } = await summary(reopened, record.request);
    assert.equal(result.kind, "held");
    assert.ok(result.report.findings.some((entry) => entry === finding || entry.kind === finding),
      JSON.stringify(result.report.findings));
    const writes = observe(`SELECT count(*) FROM kb.verified_knowledge_revisions_v1
      WHERE run_id=:'attempt'::uuid;`, ["-v", "attempt=" + record.id]);
    assert.equal(writes, 0);
    return { finding, writes };
  }
  const missing = await held("решения нет", 1, 1, "decision_not_found");
  const rejected = await decision(0, "reject");
  const declined = await held("решение отрицательное", 1, 1, "expert_did_not_confirm");
  await decision(1, "confirm");
  const { result: original } = await summary(reopened, rejected.request);
  assert.equal(original.decision.conclusion, "reject");
  assert.equal(original.decision.decision_revision, 1);
  if (readbacks) {
    const assess = async (label, decision_revision) => {
      const read = await save(label, "knowledge.admissibility.assess@1",
        { claim_key, candidate_revision: 1, decision_revision });
      const brief = (await summary(reopened, read.request)).result;
      if (effects) {
        const full = locator(label + " полностью");
        await runFull(session, full, "knowledge.admissibility.assess@1",
          { scope: legacyScope, claim_key, candidate_revision: 1, decision_revision });
        // Independent executions evaluate freshness at their own wall time.
        const { evaluated_at_utc_seconds: firstAt, ...first } = brief;
        const { evaluated_at_utc_seconds: nextAt, ...next } = (await summary(await newSession(), full)).result;
        assert.ok(Number.isSafeInteger(firstAt) && firstAt > 0 && Number.isSafeInteger(nextAt) && nextAt >= firstAt);
        assert.deepEqual(next, first);
      }
      return brief;
    };
    const admissible = await assess("есть подтверждение", 2);
    assert.deepEqual(admissible.findings, []);
    assert.equal(admissible.assessment.status, "structurally_valid");
    const missingDecision = await assess("нет выбранной редакции", 3);
    assert.deepEqual(missingDecision.findings, [{ kind: "decision_changed" }]);
    const confirmed = await verify("подтвердить факт", 2, 1);
    const { result } = await summary(reopened, confirmed.request);
    assert.equal(result.kind, "committed", JSON.stringify(result));
    const writes = observe(`SELECT count(*) FROM kb.verified_knowledge_revisions_v1
      WHERE run_id=:'attempt'::uuid;`, ["-v", "attempt=" + confirmed.id]);
    assert.equal(writes, 1);
    assert.deepEqual(result.receipt.commit.scope, legacyScope);
    const exact = { kind: "exact", revision: 1 };
    if (effects) {
      const key = "knowledge.verified.search@2";
      const search = await save("найти факт", key, { claim_key });
      const found = await summary(reopened, search.request);
      assert.equal(found.total, 1);
      const full = locator("найти факт полностью");
      await runFull(session, full, key, { claim_key, include_history: false,
        window: { scope: legacyScope, offset: 0, limit: 5 } });
      const expanded = await summary(await newSession(), full);
      assert.equal(expanded.total, 1);
      assert.deepEqual(expanded.sample, found.sample);
      const absent = await save("нет факта", key, { claim_key: claim_key + "-missing" });
      assert.equal((await summary(reopened, absent.request)).total, 0);
    }
    const snapshot = [
      ["knowledge.schema.read@1", { schema_key, version: exact },
        { schema_key: schema_key + "-missing" }, (doc) => {
          assert.equal(doc.kind, "found");
          assert.equal(doc.schema.predicates[0].key, "width");
        }],
      ["knowledge.entities.read@1", { schema_key, version: exact, lookup: null },
        { schema_key: schema_key + "-missing" }, (doc) => {
          assert.equal(doc.kind, "found");
          assert.deepEqual(doc.dictionary.entities[0].identity, subject);
        }],
      ["evidence.source_policy.read@1", { source: policy.source, version: exact },
        { version: { kind: "exact", revision: 2 } }, (doc) => {
          assert.equal(doc.kind, "found");
          assert.equal(doc.recorded.policy.status, "enabled");
        }],
      ["knowledge.candidate.read@1", { claim_key, version: exact },
        { claim_key: claim_key + "-missing" }, (doc) => {
          assert.equal(doc.kind, "found");
          assert.equal(doc.recorded.candidate.claim.evidence.quote, quote);
        }],
      ["knowledge.verified.read@1", { claim_key, selection: exact },
        { claim_key: claim_key + "-missing" }, (doc) => {
          assert.equal(doc.kind, "found");
          assert.equal(doc.record.receipt.commit.claim_key, claim_key);
        }],
      ["knowledge.expert_decisions.query@1", { claim_key, view: "history", after: null, limit: 3 },
        { claim_key: claim_key + "-missing" }, (doc) => {
          assert.deepEqual(doc.records.map(({ decision }) => decision.conclusion), ["reject", "confirm"]);
        }],
    ];
    const checked = [];
    for (const [key, input, absent, check] of snapshot) {
      const short = await save(`${key} кратко`, key, input);
      const readSession = await newSession();
      const { result: brief } = await summary(readSession, short.request);
      check(brief);
      const full = locator(`${key} развёрнуто`);
      await runFull(readSession, full, key, { scope: legacyScope, ...input });
      assert.deepEqual((await summary(await newSession(), full)).result, brief);
      const missing = await save(`${key} отсутствует`, key, { ...input, ...absent });
      const negative = (await summary(readSession, missing.request)).result;
      if (key === "knowledge.expert_decisions.query@1") assert.deepEqual(negative.records, []);
      else assert.equal(negative.kind, "not_found");
      checked.push(key);
    }
    return { status: "passed", verified_writes: writes, short_full_equal: checked,
      admissibility_on_wrong_revision: "decision_changed" };
  }
  await setPolicy("отозвать источник", 1, { ...policy, revision: 2, status: "withdrawn" });
  const withdrawn = await held("источник отозван", 2, 2, "source_withdrawn");
  return { status: "passed", prior_decision: original.decision.conclusion,
    held: [missing, declined, withdrawn] };
}

async function fragmentDecisions() {
  assert.ok(config.tenant_id, "specify the disposable fixture tenant for full-form writes");
  const session = await newSession();
  const locator = (label) => work(config.site, "решение по цитате", label);
  const quote = "Delivery takes three days.";
  const source = locator("запись источника");
  await run(session, source, "evidence.authored_source.import@2", {
    request: { kind: "text", material: { origin: "author_statement", origin_reference: config.run_name,
      observed_at_utc_seconds: Math.floor(Date.now() / 1000), permission: "internal_research", text: quote } },
  });
  const sections = locator("поиск раздела");
  await run(session, sections, "evidence.sources.read@1", {}, source);
  const reopened = await newSession();
  const { result: { sections: [section] } } = await summary(reopened, sections);
  const scope = { ...config.site, tenant_id: config.tenant_id };
  const decision = { expected_revision: 0, revision: 1, conclusion: "confirm",
    reason: "Exact delivery wording.", evidence: { source: section.source, section_content_hash: section.text_hash,
      quote, byte_start: 0, byte_end: Buffer.byteLength(quote) } };
  const writeKey = "knowledge.source_fragment_decision.record@1";
  const short = locator("краткая запись");
  const firstKey = config.run_name + "-short";
  const secondKey = config.run_name + "-full";
  const first = await run(reopened, short, writeKey, { ...decision, decision_key: firstKey });
  const full = locator("развёрнутая запись");
  const second = await runFull(reopened, full, writeKey, { scope, ...decision, decision_key: secondKey });
  const written = await summary(await newSession(), short);
  assert.equal(written.result.kind, "recorded");
  const saved = written.result.record;
  const expanded = (await summary(reopened, full)).result;
  assert.equal(expanded.kind, "recorded");
  assert.deepEqual({ ...expanded.record.decision, decision_key: firstKey }, saved.decision);

  const readKey = "knowledge.source_fragment_decision.read@1";
  const input = { decision_key: firstKey, version: { kind: "exact", revision: 1 } };
  const read = locator("чтение в новом сеансе");
  await run(reopened, read, readKey, input);
  assert.deepEqual((await summary(await newSession(), read)).result, { kind: "found", record: saved });
  const fullRead = locator("развёрнутое чтение");
  await runFull(reopened, fullRead, readKey, { scope, ...input });
  assert.deepEqual((await summary(await newSession(), fullRead)).result, { kind: "found", record: saved });

  const missing = locator("нет редакции");
  await run(reopened, missing, readKey, { ...input, version: { kind: "exact", revision: 2 } });
  assert.equal((await summary(reopened, missing)).result.kind, "not_found");
  const tampered = locator("подмена цитаты");
  const rejected = await run(reopened, tampered, writeKey, { ...decision, decision_key: config.run_name + "-wrong",
    evidence: { ...decision.evidence, quote: "Delivery takes seven days." } });
  assert.equal((await summary(reopened, tampered)).result.kind, "evidence_mismatch");
  const count = (id) => observe(`SELECT count(*) FROM kb.source_fragment_decision_revisions_v1
    WHERE run_id=:'attempt'::uuid;`, ["-v", "attempt=" + id]);
  assert.deepEqual([count(first.request_id), count(second.request_id), count(rejected.request_id)], [1, 1, 0]);
  return { status: "passed", short_full_equal: [writeKey, readKey], wrong_quote_writes: 0 };
}

async function evidenceQuery() {
  const { tenant_id } = config;
  assert.ok(tenant_id, "specify the disposable fixture tenant");
  const session = await newSession();
  const key = "knowledge.evidence.query@1";
  const locator = (label) => work(config.site, "поиск доказательства", label);
  const scope = { tenant_id, context_key: `topic|${config.site.site_key}|${config.site.topic_key}` };
  const input = { kind: "candidate", page: { after: null, limit: 3 } };
  const reopened = await newSession();
  async function compare(label, request) {
    const short = locator(label + " кратко");
    await run(session, short, key, request);
    const { result: brief } = await summary(reopened, short);
    const full = locator(label + " полностью");
    await runFull(reopened, full, key, { ...request, scope });
    const { result: expanded } = await summary(await newSession(), full);
    const { observed_at: briefAt, ...briefEvidence } = brief;
    const { observed_at: fullAt, ...fullEvidence } = expanded;
    assert.ok(briefAt && fullAt);
    assert.deepEqual(fullEvidence, briefEvidence);
    assert.deepEqual(brief.request, { ...request, scope });
    return brief;
  }
  const candidates = await compare("список", input);
  assert.equal(candidates.next_after, null);
  const seeded = config.observation_fixture === true;
  if (seeded) {
    const rules = await compare("правило", { ...input, kind: "rule" });
    assert.equal(rules.next_after, null);
    const rows = [...candidates.rows, ...rules.rows];
    assert.deepEqual(rows.map(row => [row.record_id, row.role, row.state.kind, row.state.status]), [
      ["read-a", "STEP", "candidate", "needs_hitl"],
      ["read-b", "FORM_REQUIRED", "candidate", "rejected"],
      ["read-rule", "step", "rule", "pending"],
    ]);
    assert.equal(candidates.rows.length, 2);
    assert.equal(rules.rows[0].state.publish_admissibility, "not_admissible");
    for (const row of rows) {
      assert.equal(row.concept_key, "ci-existing-rule");
      assert.equal(row.source_policy_confirmed, false);
      assert.equal(row.source_key, "https://existing-evidence.example.test/document");
      assert.equal(row.evidence.url, row.source_key);
      assert.equal(row.evidence.quote, "A recorded candidate may require review.");
      assert.equal(row.evidence.span_start, 0);
      assert.equal(row.evidence.span_end, Buffer.byteLength(row.evidence.quote));
      assert.equal(row.evidence.recorded_snapshot_hash,
        "8f110ba98d42c8cd6edf2ee7559cd29c98ade945b226f5bcd29f8e1de32dbf25");
    }
    const page = (after) => ({ kind: "candidate", page: { after, limit: 1 } });
    const first = await compare("начало", page(null));
    assert.equal(first.next_after, candidates.rows[0].record_id);
    const last = await compare("остаток", page(first.next_after));
    assert.equal(last.next_after, null);
    assert.deepEqual([...first.rows, ...last.rows], candidates.rows);
  } else {
    assert.deepEqual(candidates.rows, []);
  }
  const invalid = locator("недопустимый размер");
  expectStatus(await start(reopened, invalid, key, { ...input, page: { after: null, limit: 0 } }), "accepted");
  const failure = await waitFor(reopened, invalid);
  assert.equal(failure.status, "temporal_failed");
  assert.ok(failure.failure_observations.some(({ phase }) => phase === "validation"));
  if (seeded) return { status: "passed", candidates: 2, rules: 1, pages: 2,
    short_full_equal: [key], invalid_page: "rejected_before_read" };
  return { rows: 0, short_full_equal: [key], invalid_page: "rejected_before_read",
    limitations: ["nonempty observations are untested in a product topic"] };
}

async function editionWindows() {
  const { tenant_id } = config;
  assert.ok(tenant_id, "specify the disposable fixture tenant for full-form reads");
  const session = await newSession();
  const reopened = await newSession();
  const edition = { market: config.run_name, language: "de" };
  const other = { ...edition, language: "fr" };
  const scope = { ...config.site, tenant_id };
  const origin_reference = config.run_name + " delivery";
  const authored = work(config.site, "условия доставки", "запись");
  await run(session, authored, "evidence.authored_source.import@2", {
    edition, request: { kind: "text", material: { origin: "author_statement", origin_reference,
      observed_at_utc_seconds: Math.floor(Date.now() / 1000), permission: "internal_research",
      text: "Delivery takes three days." } },
  });
  const compare = async (key, selector, extra) => {
    const short = work(config.site, key, "кратко");
    const full = work(config.site, key, "развёрнуто");
    const foreign = work(config.site, key, "другой язык");
    await run(reopened, short, key, { edition, ...selector });
    const first = await summary(await newSession(), short);
    assert.equal(first.total, 1);
    assert.equal(first.more, false);
    await runFull(reopened, full, key, { ...selector, ...extra, window: { scope, edition, offset: 0, limit: 5 } });
    const second = await summary(await newSession(), full);
    if (key === "evidence.sources.read@2") {
      const compared = (rows) => rows.map(({ edition, source }) => {
        const { assessed_at_utc_seconds, ...assessment } = source.assessment;
        assert.ok(assessed_at_utc_seconds > 0);
        return { edition, source: { ...source, assessment } };
      });
      assert.deepEqual(compared(second.sample), compared(first.sample));
    } else {
      assert.deepEqual(second.sample, first.sample);
    }
    assert.equal(second.total, first.total);
    assert.equal(second.more, false);
    await run(reopened, foreign, key, { edition: other, ...selector });
    const absent = await summary(await newSession(), foreign);
    assert.equal(absent.total, 0);
    assert.deepEqual(absent.sample, []);
    return first.sample[0];
  };
  const foundSource = await compare("evidence.sources.read@2", {}, {});
  assert.deepEqual(foundSource.edition, edition);
  assert.equal(foundSource.source.provenance.origin_reference, origin_reference);

  const question_key = config.run_name + "-thread";
  const question = "Which standard defines the component thread?";
  const questionRun = work(config.site, question, "запись");
  await run(session, questionRun, "knowledge.research_question.commit@2", {
    edition, request: { question_key, expected_revision: 0, revision: 1, question,
      state: "open", reason: "Find the controlling standard." },
    subject: { kind: "question_only" },
  });
  const item = await compare("knowledge.research_questions.query@2", { question_key },
    { open_only: true, include_history: false });
  assert.deepEqual(item.edition, edition);
  assert.ok(JSON.stringify(item).includes(question));
  return { status: "passed", source_rows: 1, question_rows: 1, rows_in_other_language: 0,
    short_full_equal: ["evidence.sources.read@2", "knowledge.research_questions.query@2"] };
}

async function writeRecovery() {
  const observeDebits = process.env.STAGE25_OBSERVE_DEBITS === "1";
  function counts(requestId) {
    assert.match(requestId, /^[0-9a-f-]{36}$/);
    return observe(`SELECT json_build_object(
          'runs', (SELECT count(*) FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=:'request'::uuid),
          'governance', (SELECT count(*) FROM pipeline.operation_dag_run_governance_v2 WHERE canonical_run_id=:'request'::uuid),
          'receipts', (SELECT count(*) FROM pipeline.authored_source_receipts_v1 WHERE run_id=:'request'::uuid)
          ${observeDebits ? `, 'paid_dispatches',
            (SELECT count(*) FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=:'request'::uuid)` : ""}
        );`, ["-v", "request=" + requestId]);
  }
  const session = await newSession();
  const operation = "evidence.authored_source.import@2";
  const before = work(config.site, "черновик условий", "ответ потерян до передачи");
  const after = work(config.site, "условия", "ответ потерян после передачи");
  client.dropNextExecution("before");
  const disconnected = await start(session, before, operation, config.authored_source);
  expectStatus(disconnected, "start_outcome_unknown");
  const second = await newSession();
  const absent = await second.call("get_run", { request_id: before, view: "diagnostics" });
  assert.notEqual(absent.status, "observed");
  const ledger = observeDebits ? { paid_dispatches: 0 } : {};
  const neverStarted = { runs: 0, governance: 0, receipts: 0, ...ledger };
  assert.deepEqual(counts(disconnected.request_id), neverStarted);
  const once = { runs: 1, governance: 1, receipts: 1, ...ledger };
  let precommit;
  if (process.env.STAGE25_RECEIPT_GATE_SERVICE) {
    const pending = work(config.site, "условия", "ответ потерян до фиксации");
    const release = await holdReceiptInsert(process.env.STAGE25_RECEIPT_GATE_SERVICE);
    let lost;
    try {
      client.dropNextExecution("after", async (id) => {
        const deadline = performance.now() + 15_000;
        while (performance.now() < deadline) {
          const waiting = observe(`SELECT count(*) FROM pg_locks
            WHERE relation = 'pipeline.authored_source_receipts_v1'::regclass
              AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
              AND mode = 'RowExclusiveLock' AND NOT granted;`);
          const state = counts(id);
          if (waiting === 1 && state.runs === 1 && state.receipts === 0) {
            precommit = state;
            return;
          }
          await delay(100);
        }
      });
      lost = await start(second, pending, operation, config.authored_source);
      expectStatus(lost, "start_outcome_unknown");
      assert.ok(precommit, "the owner must be waiting before committing its receipt");
      if (observeDebits) assert.equal(precommit.paid_dispatches, 0);
      const reopened = await newSession();
      const running = expectStatus(await reopened.call("get_run", {
        request_id: pending, view: "diagnostics",
      }), "observed");
      assert.equal(running.status, "temporal_running");
      assert.deepEqual(counts(lost.request_id), precommit);
    } finally {
      await release();
    }
    await complete(await newSession(), pending);
    assert.deepEqual(counts(lost.request_id), once);
  }
  let committed = false;
  client.dropNextExecution("after", async (id) => {
    const deadline = performance.now() + 30_000;
    while (performance.now() < deadline) {
      if (counts(id).receipts === 1) {
        assert.deepEqual(counts(id), once);
        committed = true;
        return;
      }
      await delay(500);
    }
  });
  const submitted = await start(second, after, operation, config.authored_source);
  expectStatus(submitted, "start_outcome_unknown");
  assert.equal(committed, true, "the owner receipt must exist before losing the response");
  const third = await newSession();
  await complete(third, after);
  const raw = expectStatus(await third.call("get_run", {
    request_id: submitted.request_id,
  }, "technical_comparison"), "observed");
  const rawMetrics = client.measurements.at(-1);
  assert.equal(raw.history_receipt_plan_consistency_verified, true);
  const original = await summary(third, after);
  const summaryMetrics = client.measurements.at(-1);
  assert.equal(original.source.request_id, raw.request_id);
  const replaySession = await newSession();
  const duplicate = await start(replaySession, after, operation, config.authored_source);
  assert.equal(duplicate.request_id, submitted.request_id);
  assert.ok(["accepted", "start_outcome_unknown"].includes(duplicate.status), observedFailure(duplicate));
  const repeats = await summary(await newSession(), after);
  assert.deepEqual(repeats, original);
  assert.deepEqual(counts(disconnected.request_id), neverStarted);
  assert.deepEqual(counts(submitted.request_id), once);
  return { status: precommit && observeDebits ? "passed" : "partial",
    before: { mcp: observedFailure(absent), sql: neverStarted },
    ...(precommit ? { before_owner_commit: { waiting_for_receipt: precommit, after_release: once } } : {}),
    after: { mcp: "same output in new session", repeated_delivery: duplicate.status, sql: once },
    same_example_read: {
      full_by_uuid: { mcp_calls: 1, bytes: rawMetrics.bytes, elapsed_ms: rawMetrics.elapsed_ms },
      summary_by_name: { mcp_calls: 1, bytes: summaryMetrics.bytes, elapsed_ms: summaryMetrics.elapsed_ms },
    },
    limitations: [...(precommit ? [] : ["loss between ingress and owner commit"]),
      ...(observeDebits ? [] : ["debits require separate evidence"])] };
}

const cases = { catalog, discovery, A: crawlRecovery, B: sourceRecovery, C: compatibility, D: review, E: writeRecovery,
  "paired-held": () => pairedWrites(false), "paired-confirm": () => pairedWrites(true),
  "C-schema": schemaRevisions, "C-held": heldWrites, "C-readbacks": () => heldWrites({ readbacks: true }),
  "pure-acquisition": pureAcquisition, "pure-knowledge": pureKnowledge, "pure-semantics": pureSemantics, "fragment-decisions": fragmentDecisions,
  "evidence-query": evidenceQuery,
  "edition-windows": editionWindows,
  "D-boundaries": reviewBoundaries };
try {
  for (const name of config.cases ?? ["catalog", "A", "B", "C", "D", "E"]) {
    assert.ok(Object.hasOwn(cases, name), "unknown case");
    const offset = client.measurements.length;
    const started = performance.now();
    try {
      report.cases[name] = { status: name === "catalog" ? "passed" : "partial", ...await cases[name]() };
      if (report.cases[name].status === "failed") process.exitCode = 1;
    } catch (error) {
      report.cases[name] = { status: "failed", error: error.message };
      process.exitCode = 1;
    }
    const reads = client.measurements.slice(offset);
    const count = (type) => reads.filter((measurement) => measurement.type === type).length;
    report.cases[name].metrics = {
      mcp_calls: reads.filter(({ type }) => type !== "session" && type !== "poll").length,
      discovery_searches: count("discovery_search"),
      discovery_examples: count("discovery_example"),
      technical_comparisons: count("technical_comparison"),
      sessions: count("session"),
      polls: count("poll"),
      native_reads: reads.reduce((sum, item) => sum + item.native_reads, 0),
      native_starts: reads.reduce((sum, item) => sum + item.native_starts, 0),
      max_reply_bytes: Math.max(0, ...reads.map(({bytes}) => bytes)),
      total_reply_bytes: reads.reduce((sum, item) => sum + item.bytes, 0),
      elapsed_ms: Math.round(performance.now() - started),
      user_turns: null,
      user_corrections: null,
      cost: "not_measured",
    };
  }
  console.log(JSON.stringify(report, null, 2));
} finally {
  await client.close();
}

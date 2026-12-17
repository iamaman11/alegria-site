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
  const result = await complete(session, request_id);
  const row = versions.find((version) => version.key === key);
  if (row) row.execution = result.status;
  return result;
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
  const resumed = work(site, object, "продолжение");
  await run(reopened, resumed, "web.site.crawl@2", crawl.first, selected.locator);
  const detail = await summary(reopened, resumed);
  assert.equal(detail.pages, 1);
  return { available_projects: available.sites.length, attempts: options.attempts.length,
    remaining_before: selected.detail.remaining, remaining_after: detail.remaining,
    limitations: ["checkpoint tampering, revocation and cancellation still require owner evidence"] };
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
  for (const {type, registered, quote} of captures) {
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
    assert.equal(exact.section_content_hash, first.text_hash);
    assert.ok(exact.section.text.includes(quote), "expected quote in the first section");
  }
  return { ...(Object.keys(failures).length ? { status: "failed", failures } : {}),
    registered: captures.map(({type}) => type),
    limitations: ["old/new revisions, coordinates, market and scan cases remain open"] };
}

async function review() {
  assert.deepEqual(config.reviews.map(({count}) => count), [100, 1025, 9999, 10000, 10001, 10011]);
  const session = await newSession();
  await search(session, "проверить факты", "knowledge.verified.search@2");
  const reopened = await newSession();
  const observed = [];
  for (const {scope, count, input, pair_count, expected_pair} of config.reviews) {
    const request = work(scope, "полный набор", String(count));
    await run(reopened, request, "knowledge.verified.search@2", input);
    const first = await summary(reopened, request);
    assert.equal(first.total, count);
    assert.equal(first.expired, false);
    assert.equal(first.comparison.comparison_complete, true);
    assert.equal(first.comparison.compared, pair_count);
    assert.ok(first.sample.length <= 5 && first.examples_of_pairs.length <= 5);
    if (expected_pair) {
      assert.equal(first.examples_of_pairs.length, 1);
      const { left_claim_key, right_claim_key } = first.examples_of_pairs[0];
      assert.deepEqual([left_claim_key, right_claim_key].sort(), [...expected_pair].sort());
    }
    assert.deepEqual(await summary(await newSession(), request), first);
    observed.push({ count, pair_count, examples: first.sample.length });
  }
  return { observed, limitations: ["full row-by-row comparison, live changes and expiry/tampering checks remain open"] };
}

async function reviewBoundaries() {
  const { expired, missing, oversized } = config.review_boundaries;
  const session = await newSession();
  const operation = { id: "knowledge.verified.search", revision: 2 };
  const locator = (label) => work(config.site, "границы снимка", label);
  const expiredRun = locator("истёк");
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
    const request_id = locator(attempt);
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

function observe(sql, variables = []) {
  assert.ok(process.env.STAGE25_OBSERVER_SERVICE, "configure the read-only PostgreSQL observer");
  return JSON.parse(execFileSync("psql", ["-XqAt", "-w", "-v", "ON_ERROR_STOP=1",
    ...variables, "service=" + process.env.STAGE25_OBSERVER_SERVICE], {
    input: "BEGIN READ ONLY;\n" + sql + "\nCOMMIT;",
    encoding: "utf8",
    timeout: 5000,
  }));
}

async function heldWrites() {
  const session = await newSession();
  const reopened = await newSession();
  const edition = { market: "ch", language: "de" };
  const schema_key = config.run_name + "-fit";
  const claim_key = config.run_name + "-width";
  const subject = { entity_key: "standard", entity_type: "part" };
  const quote = "The component width is 40 mm.";
  const reason = "Acceptance fixture for component fit.";
  const locator = (label) => work(config.site, "основание совместимости", label);
  const save = async (label, key, input, previous) => {
    const request = locator(label);
    const result = await run(session, request, key, input, previous);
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
  const source = await save("источник", "evidence.authored_source.import@2", { edition, request: {
    kind: "text", material: { origin: "author_statement", origin_reference: "Component " + config.run_name,
      observed_at_utc_seconds: Math.floor(Date.now() / 1000), permission: "internal_research", text: quote },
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
  const decision = (expected, conclusion) => save("решение " + conclusion, "knowledge.expert_decision.record@2",
    { edition, request: { claim_key, candidate_revision: 1, expected_decision_revision: expected,
      decision_revision: expected + 1, conclusion, reason, additional_evidence: [] } });
  async function held(label, decision_revision, source_policy_revision, finding) {
    const record = await save(label, "knowledge.verified.commit@2", { edition, request: {
      claim_key, expected_revision: 0, revision: 1, reason,
      change: { kind: "confirm", candidate_revision: 1, decision_revision, source_policy_revision },
    } });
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
  await setPolicy("отозвать источник", 1, { ...policy, revision: 2, status: "withdrawn" });
  const withdrawn = await held("источник отозван", 2, 2, "source_withdrawn");
  return { status: "passed", prior_decision: original.decision.conclusion,
    held: [missing, declined, withdrawn] };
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
  return { before: { mcp: observedFailure(absent), sql: neverStarted },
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
  "C-schema": schemaRevisions, "C-held": heldWrites, "D-boundaries": reviewBoundaries };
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

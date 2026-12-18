import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import test from "node:test";
import { convertV4MiniflareOptions, Miniflare } from "miniflare";
import packageInfo from "../package.json" with { type: "json" };

const origin = "https://mcp.example.test";
const allowedAudience = "fixture-app";
const allowedEmail = "fixture@example.test";
const older = "2025-06-18";
const modern = "2026-07-28";

// Only this outer test module supplies the simulated Access context.
// The imported Worker is the exact bundle produced by the dry run.
const fixture = `
import worker from "./pilot.mjs";
export default {
  fetch(request, env, ctx) {
    const aud = request.headers.get("X-Fixture-Audience");
    if (!aud) return worker.fetch(request, env, ctx);
    const mode = request.headers.get("X-Fixture-Admission");
    const fixtureEnv = mode ? {
      ...env,
      NATIVE_MCP_SIGNING_KEY_HEX: "ab".repeat(32),
      NATIVE_COMMAND: {
        async fetch(native) {
          const proof = await native.json();
          const { request_id, action } = proof;
          if (new URL(native.url).pathname !== "/v1/site-architect/command"
            || proof.subject !== "32085907-1ada-4de0-89da-642cb58cbcba") {
            return Response.json({ code: "wrong_scope_or_route" }, { status: 403 });
          }
          if (mode === "lost" || mode === "unexpected_dispatch") throw new Error("fixture transport lost");
          const payload = JSON.parse(proof.payload_json);
          if (mode === "large_input" && (action !== "execute"
            || payload.input.raw_text !== "Ж".repeat(128 * 1024))) {
            return Response.json({ code: "wrong_document" }, { status: 400 });
          }
          if (mode === "large_site_plan") {
            const pages = (payload.input.changes ?? payload.input).plan.pages;
            if (action !== "execute" || pages.length !== 1000
              || !pages.every((page, i) => page.key === "guide-" + i && page.menu.position === i)) {
              throw Error("incomplete site plan");
            }
          }
          const op = { id: "semantic.entity_spans", revision: 1 };
          const artifact = { id: "semantic.entity_span_input", revision: 1 };
          const fingerprint = "f".repeat(64);
          const declaration = {
            contract: { reference: op, owner: "semantic_extraction", inputs: { input: artifact },
              outputs: { output: artifact }, effects: [], idempotency: "pure" },
            contract_hash: fingerprint, owner_schema_hash: fingerprint, runtime_proof: "not_assessed",
          };
          const readiness = { operation: op, native_start_mode: "pure",
            evidence: { route_pin: "pinned_in_trusted_catalog" } };
          const descriptor = { schema_id: artifact.id, revision: 1, format: "json_schema2020_12",
            json_schema: { type: "object" } };
          const base = { schema_revision: 1, action, request_id };
          const scheduleView = (timing, paused = false) => ({
            kind: "schedule", request_id, schedule_id: "alegria-schedule-v1-" + fingerprint + "-" + request_id,
            timing, step_count: 1, paused, action_count: 0, overlap_skipped: 0, missed_catchup_window: 0,
            future_action_times_utc_seconds: paused ? [] : [1800000000], recent_occurrences: [],
          });
          let status = "available";
          let result;
          const crawl = {id:"web.site.crawl",revision:2};
          const frontier = {progress:{queued_pages:1},stop:"page_limit",inventory:{pending_order:[1],skipped_links:2},pages:[{}],non_pages:[]};
          const continuation = {dispatch_key:"b".repeat(64),result_content_hash:"c".repeat(64)};
          switch (action) {
            case "list_operations":
              if (Object.keys(payload).length !== 0) throw Error("guide crossed the native boundary");
              result = { operations: [declaration], operation_readiness: [readiness],
                readiness: "declarations_only; live_temporal_owner_and_history_not_assessed" };
              break;
            case "get_operation":
              if (Object.keys(payload).join() !== "operation") throw Error("view crossed the native boundary");
              if (mode === "mismatch") descriptor.revision = 2;
              result = { operation: declaration, operation_readiness: readiness,
                owner_schema: { fingerprint, inputs: { input: descriptor }, outputs: { output: descriptor },
                  failure: { ...descriptor, json_schema: false } },
                readiness: "declaration_only; runtime_not_attested" };
              break;
            case "validate":
              if (payload.mode === "owners") {
                status = "accepted";
                result = { status, request_id, step_count: payload.steps.length, run_kind: "owner_validation",
                  parent_workflow_id: "parent-" + request_id, parent_workflow_run_id: "server-run" };
                break;
              }
              status = "structurally_valid";
              result = { validation_level: "installed_contract_and_dag_structure_only",
                required_effects: [], effect_policy: "not_required",
                step_count: payload.steps.length, plan_hash: fingerprint, owner_dto_validated: false,
                owner_validation: "not_performed", execution_started: false, domain_outcome: "not_evaluated" };
              if (payload.schedule !== undefined) result.schedule_validation = {
                timing: mode === "false_schedule_timing"
                  ? { kind: "once", at_utc_seconds: 1800000001 } : payload.schedule,
                validation_level: "timing_shape_and_window_only", temporal_calendar_validation: "not_performed",
                schedule_created: mode === "false_schedule_created", occurrence_authorized: false,
              };
              if (mode === "false_validation") result.owner_dto_validated = true;
              break;
            case "execute":
            case "execute_dag":
              if (mode === "exact_section") {
                const {scope, selection} = payload.input;
                if (action !== "execute" || payload.operation.id !== "evidence.sources.read"
                  || payload.operation.revision !== 1 || payload.installed_scope !== true
                  || Object.keys(payload.input).sort().join() !== "scope,selection"
                  || scope.site_key !== "shop" || scope.topic_key !== "delivery"
                  || selection.kind !== "exact_section" || selection.reference.source_key !== "authored:terms"
                  || selection.reference.snapshot_ref !== "edition-7" || selection.reference.section_id !== "delivery")
                  throw Error("wrong exact section input");
              }
              if (mode === "continuation") {
                const prior = payload.input.resume_from;
                if (action !== "execute" || payload.operation.id !== crawl.id || payload.operation.revision !== crawl.revision
                  || payload.installed_scope !== true || payload.work.site_key !== "shop" || payload.work.topic_key !== "delivery"
                  || payload.input.crawl.max_pages !== 1 || prior.dispatch_key !== continuation.dispatch_key
                  || prior.result_content_hash !== continuation.result_content_hash) throw Error("wrong continuation input");
              }
              status = "accepted";
              if (action === "execute_dag" && payload.schedule !== undefined && mode !== "false_schedule_start") {
                result = scheduleView(payload.schedule);
                break;
              }
              result = { status, request_id, step_count: action === "execute" ? 1 : payload.steps.length,
                run_kind: "execution",
                parent_workflow_id: "parent-" + request_id, parent_workflow_run_id: "server-run" };
              break;
            case "get_run":
              status = "observed";
              if (payload.target === "schedule") {
                result = scheduleView({ kind: "once", at_utc_seconds: 1800000000 });
                break;
              }
              if (payload.archive_page !== undefined) {
                const { step, offset, limit } = payload.archive_page;
                const end = Math.min(offset + limit, 2);
                result = { status: "verified_paid_archive_page", request_id,
                  parent_workflow_run_id: "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d",
                  step: mode === "false_archive_step" ? "wrong" : step,
                  archive_page: { kind: "competitors", page: {
                    result: { request: { scope: { run_id: request_id } },
                      returned_count: 2, archive: { admission_id: "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d",
                        dispatch_execution_key: fingerprint, raw_bytes: 4096,
                        normalized_bytes: 3000, normalized_hash: fingerprint } },
                    offset, next_offset: mode === "false_archive_cursor" ? 9 : end < 2 ? end : null,
                    domains: Array.from({ length: end - offset }, (_, i) => ({ domain: "d" + (offset + i) + ".example" })),
                  } } };
                break;
              }
              result = { request_id, parent_workflow_id: "parent-" + request_id,
                parent_workflow_run_id: "server-run", history_event_count: 7,
                validation_children_started: 1, execution_children_started: 0, execution_children_initiated: 0,
                run_kind: "execution", owner_validation_report: null,
                failure_observations: [{ instance: "one_step", operation: op,
                  phase: "validation", event_id: 6,
                  diagnostic: { code: "semantic.invalid_input", item_index: 0 } }],
                status: "temporal_failed", receipt: null,
                history_receipt_plan_consistency_verified: false, owner_receipt_independently_verified: false };
              if (mode === "continuation" || mode === "multiple_outputs") {
                const json_text = JSON.stringify(frontier);
                const row = port => ({ source:{kind:"saved",request_id,step:"one_step",port},
                  operation:crawl,schema:{id:"crawl.frontier",revision:2},byte_length:new TextEncoder().encode(json_text).length,
                  ...(payload.output ? {json_text,result_ref:continuation} : {}) });
                result = {view:"outputs",request_id,parent_workflow_run_id:"server-run",
                  status:"completed_history_observed_owner_unverified",history_receipt_plan_consistency_verified:true,
                  owner_receipt_independently_verified:false,
                  outputs:payload.output ? [row(payload.output.port)] : mode === "multiple_outputs" ? [row("output"),row("other")] : [row("output")]};
                break;
              }
              if (mode === "site_plan") {
                if (payload.output?.port !== "changes") throw new Error("expected one selected changes read");
                const current = {tree:{page_nodes:[]},links:{links:[]}};
                const changes = {...current, source:{current}, retired_page_keys:[], orphan_page_keys:[],
                  conflict_keys:[], tree:{page_nodes:[{page_node_key:"guide",canonical_url_path:"/guide/",
                    parent_page_node_key:"",menu_group:"nav",hierarchy_depth:1,lifecycle_state:"planned"}]}};
                const json_text = JSON.stringify(changes);
                result = {view:"outputs",request_id,parent_workflow_run_id:"server-run",
                  status:"completed_history_observed_owner_unverified",
                  history_receipt_plan_consistency_verified:true,owner_receipt_independently_verified:false,
                  outputs:[{source:{kind:"saved",step:"author",port:"changes",request_id},
                    operation:{id:"planning.site_plan.author",revision:1},
                    schema:{id:"planning.site_changes",revision:1}, json_text,
                    byte_length:new TextEncoder().encode(json_text).length}]};
                break;
              }
              if (payload.view === "diagnostics" || payload.output || payload.view === "outputs") {
                delete result.receipt;
                delete result.owner_validation_report;
                delete result.parent_workflow_id;
                Object.assign(result, {view:"diagnostics", receipt_present:false, trace:{
                  plan_hash:fingerprint, history_span_ms:47,
                  steps:[{instance:"one_step", operation:mode === "wrong_step_revision" ? {...op,revision:2} : op,
                    owner:"semantic_extraction", contract_hash:fingerprint, inputs:{input:"material"}, outputs:{output:"result"}}]
                }});
                if (mode === "unexpected_data") result.receipt = {secret:"must not forward"};
              }
              break;
            case "cancel_run":
              if (mode === "continuation") return Response.json({...base,status:"invalid",code:"native_application_error",
                diagnostic:{stage:"cancel",code:"run_not_cancellable",next_action:"inspect_original_run_history"}});
              status = "cancel_requested";
              if (payload.target === "schedule") {
                result = scheduleView({ kind: "once", at_utc_seconds: 1800000000 }, mode !== "false_schedule_pause");
                break;
              }
              result = { status, request_id, cancellation_observed: false };
              break;
            case "diagnostics":
              result = { catalog: "verified", temporal_configuration: "verified",
                temporal_namespace_read: "verified", owner_runtime: "not_assessed",
                owner_history: "not_assessed", user_acceptance: "not_assessed" };
              break;
            case "compare_runs":
              result = { ...payload, same_exact_plan_hash: false,
                same_observed_output_bytes_and_schemas: true, owner_receipt_independently_verified: false,
                comparison_level: "temporal_history_and_unverified_owner_receipts" };
              break;
            default:
              return Response.json({ code: "wrong_action" }, { status: 403 });
          }
          if (mode === "wrong_request") base.request_id = "11111111-1111-4111-8111-111111111111";
          return Response.json({ ...base, status, result });
        },
      },
    } : env;
    return worker.fetch(request, fixtureEnv, {
      waitUntil: ctx.waitUntil.bind(ctx),
      passThroughOnException: ctx.passThroughOnException.bind(ctx),
      access: {
        aud,
        async getIdentity() {
          return { email: env.ACCESS_ALLOWED_EMAIL, user_uuid: "32085907-1ada-4de0-89da-642cb58cbcba" };
        },
      },
    });
  },
};
`;

async function rpcResult(response) {
  const body = await response.text();
  assert.equal(response.status, 200, body);
  const data = response.headers.get("content-type")?.includes("text/event-stream")
    ? body.split("\n").find((line) => line.startsWith("data: "))?.slice(6)
    : body;
  const message = JSON.parse(data);
  assert.equal(message.error, undefined);
  return message.result;
}

test("the Worker serves both stateless MCP versions behind the same Access gate", async () => {
  const bundle = await readFile(
    new URL("../.cloudflare/output/v1/workers/default/bundle/index.js", import.meta.url),
    "utf8",
  );
  const runtime = new Miniflare(convertV4MiniflareOptions({ workers: [{
    name: "fixture",
    modules: [
      { type: "ESModule", path: resolve("fixture.mjs"), contents: fixture },
      { type: "ESModule", path: resolve("pilot.mjs"), contents: bundle },
    ],
    compatibilityDate: "2026-11-27",
    compatibilityFlags: ["nodejs_compat"],
    bindings: {
      MCP_SERVER_URL: origin + "/mcp",
      ACCESS_AUD: allowedAudience,
      ACCESS_ISSUER_URL: "https://auth.example.test",
      ACCESS_ALLOWED_EMAIL: allowedEmail,
    },
  }] }));
  try {
    function send(path, audience, protocol, method, params = {}, admissionMode = undefined) {
      const headers = {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        "mcp-protocol-version": protocol,
        "mcp-method": method,
        "cf-access-authenticated-user-email": allowedEmail,
      };
      if (audience) headers["x-fixture-audience"] = audience;
      if (admissionMode) headers["x-fixture-admission"] = admissionMode === true ? "reserved" : admissionMode;
      if (protocol === modern) {
        if (method === "tools/call") headers["mcp-name"] = params.name;
        params = {
          ...params,
          _meta: {
            "io.modelcontextprotocol/protocolVersion": modern,
            "io.modelcontextprotocol/clientCapabilities": {},
          },
        };
      }
      return runtime.dispatchFetch(origin + path, {
        method: "POST",
        headers,
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
      });
    }

    assert.equal((await send("/other", allowedAudience, older, "tools/list")).status, 404);
    const initialized = await rpcResult(await send("/mcp", allowedAudience, older, "initialize", {
      protocolVersion: older, capabilities: {}, clientInfo: { name: "fixture", version: "1.0.0" },
    }));
    assert.equal(initialized.protocolVersion, older);
    assert.equal(initialized.serverInfo.name, "siteArchitect");
    assert.equal(initialized.serverInfo.version, packageInfo.version);
    for (const protocol of [older, modern]) {
      assert.equal((await send("/mcp", undefined, protocol, "tools/list")).status, 403);
      assert.equal((await send("/mcp", "other-app", protocol, "tools/list")).status, 403);
      const listed = await rpcResult(await send("/mcp", allowedAudience, protocol, "tools/list"));
      const actions = ["cancel_run", "compare_runs", "diagnostics", "execute", "execute_dag",
        "get_operation", "get_run", "list_operations", "validate"];
      assert.deepEqual(listed.tools.map(tool => tool.name).sort(), actions.map(action => "site_architect_" + action));
      const dag = listed.tools.find(tool => tool.name === "site_architect_execute_dag");
      assert.match(dag.description, /kind:'produced',step,port/);
      assert.match(dag.description, /Do not copy intermediate artifacts into the chat/);
      assert.match(dag.description, /not a mandatory recipe/);
      for (const tool of listed.tools) {
        assert.equal(tool.outputSchema.type, "object");
        assert.deepEqual(tool.outputSchema.required, ["schema_revision", "result"]);
      }
      const call = (action, args, mode) => send("/mcp", allowedAudience, protocol, "tools/call",
        { name: "site_architect_" + action, arguments: args }, mode).then(rpcResult);
      const missing = await call("list_operations", {full:true});
      assert.equal(missing.isError, true);
      assert.equal(missing.structuredContent.result.code, "private_native_route_not_configured");
      const operation = { id: "semantic.entity_spans", revision: 1 };
      const request_id = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";
      const second_request_id = "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d";
      const input = { section_id: "s1", raw_text: "текст без поставщика" };
      const steps = [{ id: "one", operation, inputs: { input: { kind: "literal", value: input } } }];
      assert.equal(missing.structuredContent.result.diagnostic.stage, "configuration");
      const artifact = {id: "semantic.entity_span_input", revision: 1};
      const found = await call("list_operations", {query: "Semantic spans", limit: 1,
        owner: "semantic_extraction", produces: artifact, accepts: artifact}, "native");
      assert.deepEqual(found.structuredContent.result.result.operations[0].operation, operation);
      assert.equal(found.structuredContent.result.result.matched, 1);
      const none = await call("list_operations", {accepts: {...artifact, revision: 2}}, "native");
      assert.equal(none.structuredContent.result.result.matched, 0);
      const taskIndex = (await call("list_operations", {guide:"tasks"}, "native")).structuredContent.result.result;
      assert.equal(taskIndex.status, "product_review_only");
      assert.ok(taskIndex.tasks.U02);
      assert.deepEqual((await call("list_operations", {}, "native")).structuredContent.result.result,taskIndex);
      assert.ok((await call("list_operations", {full:true}, "native")).structuredContent.result.result.operations);
      const brief=(await call("get_operation",{operation,view:"brief"},"native")).structuredContent.result.result;
      assert.deepEqual(brief.operation,operation);
      assert.equal(brief.effect_verified,false);
      const task = (await call("list_operations", {guide:"U02"}, "native")).structuredContent.result.result;
      assert.ok(task.targets.S04);
      const target = (await call("list_operations", {guide:"S04"}, "native")).structuredContent.result.result;
      assert.equal(target.final_operations["site.state.read@2"].catalog_presence, "not_in_catalog");
      assert.equal(target.execution, "not_started");
      const unavailableGuide = await call("list_operations", {guide:"tasks"});
      assert.deepEqual(unavailableGuide.structuredContent.result.result, taskIndex);
      assert.deepEqual((await call("list_operations", {guide:"tasks"}, "unexpected_dispatch")).structuredContent.result.result, taskIndex);
      const unknownGuide = await call("list_operations", {guide:"U99"}, "native");
      assert.equal(unknownGuide.isError, true);
      assert.equal(unknownGuide.structuredContent.result.diagnostic.code, "unknown_selection");
      const opCheck = (await call("diagnostics", {operation}, "native")).structuredContent.result;
      assert.equal(opCheck.action, "get_operation");
      assert.equal(opCheck.result.runtime, "not_assessed");
      assert.deepEqual(opCheck.result.missing_or_unassessed, []);
      assert.equal(opCheck.result.owner_schema, undefined);
      const selected = (await call("get_operation", {operation, view:"inputs", port:"input"}, "native")).structuredContent.result;
      assert.deepEqual(Object.keys(selected.result.schemas), ["input"]);
      assert.equal(selected.result.schemas.input.schema_id, artifact.id);
      assert.equal(selected.result.owner_schema, undefined);
      const failure = (await call("get_operation", {operation, view:"failure"}, "native")).structuredContent.result;
      assert.equal(failure.result.schemas.failure.json_schema, false);
      const badPort = await call("get_operation", {operation, view:"outputs", port:"input"}, "native");
      assert.equal(badPort.isError, true);
      assert.equal(badPort.structuredContent.result.diagnostic.code, "unknown_port");
      const mixed = await call("get_operation", {operation, view:"inputs"}, "mismatch");
      assert.equal(mixed.isError, true);
      assert.equal(mixed.structuredContent.result.code, "native_reply_unattested");
      const preview = (await call("get_run", {request_id, site_plan_step:"author"}, "native")).structuredContent.result;
      assert.equal(preview.result.view, "site_plan_preview");
      assert.equal(preview.result.status, "temporal_failed");
      assert.equal(preview.result.receipt, undefined);
      assert.equal(preview.result.step, "author");
      assert.equal(preview.result.changes, undefined);
      const projected = await call("get_run", {request_id, site_plan_step:"author"}, "site_plan");
      assert.equal(projected.structuredContent.result.result.changes.pages[0].after.url_path, "/guide/");
      assert.doesNotMatch(JSON.stringify(projected), /private-tenant|payload|receipt_bytes/);
      assert.equal((await call("get_run", {request_id, site_plan_step:"wrong"}, "site_plan")).isError, true);
      assert.equal((await call("get_run", {request_id, site_plan_step:"author", view:"diagnostics"}, "native")).isError, true);
      const runCheck = (await call("diagnostics", {request_id}, "native")).structuredContent.result;
      assert.equal(runCheck.action, "get_run");
      assert.equal(runCheck.result.request_id, request_id);
      assert.equal(runCheck.result.failure_observations[0].diagnostic.item_index, 0);
      assert.deepEqual(runCheck.result.failure_context, [{
        instance:"one_step", events:[{event_id:6,edit_path:null}],
        inputs:[{port:"input",artifact:"material",producer:null}], dependent_steps:[],
      }]);
      assert.equal(runCheck.result.next_action, "inspect_failed_operation_and_input");
      assert.equal(runCheck.result.receipt, undefined);
      assert.equal(runCheck.result.trace.history_span_ms, 47);
      assert.equal(runCheck.result.trace.steps[0].owner, "semantic_extraction");
      for (const bad of ["wrong_step_revision", "unexpected_data"]) {
        const rejected = await call("diagnostics", {request_id}, bad);
        assert.equal(rejected.isError, true);
        assert.ok(!JSON.stringify(rejected).includes("must not forward"));
      }
      assert.equal((await call("diagnostics", {request_id}, "wrong_request")).isError, true);
      const unfinished = await call("get_run",{request_id,summary:true},"native");
      assert.equal(unfinished.structuredContent.result.result.status,"temporal_failed");
      const work = {site_key:"shop",topic_key:"delivery",object:"catalog",attempt:"morning"};
      const exactSection = {request_id:work,operation:{id:"evidence.sources.read",revision:1},short:true,
        input:{selection:{kind:"exact_section",reference:{source_key:"authored:terms",
          snapshot_ref:"edition-7",section_id:"delivery"}}}};
      const quote = await call("execute",exactSection,"exact_section");
      assert.equal(quote.structuredContent.result.status,"accepted");
      const mixedSelection = await call("execute",{...exactSection,input:{...exactSection.input,limit:3}},"exact_section");
      assert.equal(mixedSelection.structuredContent.result.diagnostic.code,"unsupported_short_input");
      const summaryArgs = {request_id:work,summary:true};
      const frontier = (await call("get_run",summaryArgs,"continuation")).structuredContent.result;
      assert.equal(frontier.status,"observed");
      assert.equal(frontier.result.remaining,1);
      assert.equal(frontier.result.owner_verified,false);
      const start = await call("execute",{request_id:{...work,attempt:"afternoon"},operation:{id:"web.site.crawl",revision:2},
        previous:{run:work}, short:true,input:{seed:{source_url:"https://shop.example/"},max_pages:1,
          max_depth:2,max_total_bytes:4096,max_total_seconds:7}},"continuation");
      assert.equal(start.structuredContent.result.status,"accepted");
      const multiple = await call("get_run",summaryArgs,"multiple_outputs");
      assert.equal(multiple.structuredContent.result.diagnostic.code,"select_single_output");
      const selectedPort = await call("get_run",{...summaryArgs,result_step:"one_step",result_port:"output"},"multiple_outputs");
      assert.deepEqual(selectedPort.structuredContent.result.result,frontier.result);
      const cancellation = await call("cancel_run",{request_id:work},"continuation");
      assert.equal(cancellation.structuredContent.result.diagnostic.code,"run_not_cancellable");
      assert.deepEqual((await call("get_run",summaryArgs,"continuation")).structuredContent.result,frontier);
      const cases = [
        ["list_operations", {}, "available"],
        ["get_operation", { operation }, "available"],
        ["validate", { steps }, "structurally_valid"],
        ["execute", { request_id, operation, input }, "accepted"],
        ["execute_dag", { request_id, steps }, "accepted"],
        ["get_run", { request_id }, "observed"],
        ["cancel_run", { request_id }, "cancel_requested"],
        ["diagnostics", {}, "available"],
        ["compare_runs", { first_request_id: request_id, second_request_id }, "available"],
      ];
      for (const [action, args, status] of cases) {
        const response = await call(action, args, "native");
        assert.notEqual(response.isError, true, JSON.stringify(response));
        assert.equal(response.structuredContent.result.status, status);
        const result = response.structuredContent.result.result;
        if (action === "get_operation") assert.equal(result.owner_schema.failure.json_schema, false);
        if (action === "validate") {
          assert.equal(result.owner_validation, "not_performed");
          assert.equal(result.domain_outcome, "not_evaluated");
          assert.equal(result.execution_started, false);
        }
        if (action === "get_run") {
          assert.equal(result.status, "temporal_failed");
          assert.deepEqual(result.failure_observations, [{
            instance: "one_step", operation, phase: "validation", event_id: 6,
            diagnostic: { code: "semantic.invalid_input", item_index: 0 },
          }]);
        }
        if (action === "compare_runs") assert.equal(result.same_observed_output_bytes_and_schemas, true);
      }
      const invalidByAction = {
        list_operations: {full:true,guide:"tasks"},
        get_operation: {operation:{...operation,revision:0}},
        validate: {steps:[]},
        execute: {request_id,operation,input,previous:{run:request_id,port:"output"}},
        execute_dag: {request_id,steps:[],target:"schedule",control:"resume"},
        get_run: {request_id,view:"outputs",output:{step:"one_step",port:"output"}},
        cancel_run: {request_id:"missing"},
        diagnostics: {operation,request_id},
        compare_runs: {first_request_id:request_id,second_request_id:request_id},
      };
      for (const [action] of cases) {
        const rejected = await call(action, invalidByAction[action], "unexpected_dispatch");
        assert.equal(rejected.isError, true, action);
        assert.doesNotMatch(JSON.stringify(rejected), /native_command_outcome_unconfirmed|native_reply_unattested/, action);
      }
      const schedule = { kind: "interval", first_at_utc_seconds: 1800000000,
        every_seconds: 37, last_at_utc_seconds: 1800000074 };
      const checkedSchedule = await call("validate", { steps, schedule }, "native");
      assert.notEqual(checkedSchedule.isError, true, JSON.stringify(checkedSchedule));
      assert.deepEqual(checkedSchedule.structuredContent.result.result.schedule_validation, {
        timing: schedule, validation_level: "timing_shape_and_window_only",
        temporal_calendar_validation: "not_performed", schedule_created: false, occurrence_authorized: false,
      });
      for (const mode of ["false_schedule_timing", "false_schedule_created"]) {
        const refused = await call("validate", { steps, schedule }, mode);
        assert.equal(refused.isError, true);
        assert.equal(refused.structuredContent.result.code, "native_reply_unattested");
      }
      const scheduled = await call("execute_dag", { request_id, steps,
        schedule: { kind: "once", at_utc_seconds: 1800000000 } }, "native");
      assert.notEqual(scheduled.isError, true, JSON.stringify(scheduled));
      assert.equal(scheduled.structuredContent.result.result.kind, "schedule");
      const scheduleRead = await call("get_run", { request_id, target: "schedule" }, "native");
      assert.notEqual(scheduleRead.isError, true, JSON.stringify(scheduleRead));
      assert.equal(scheduleRead.structuredContent.result.result.paused, false);
      const archive = { step: "one_step", offset: 0, limit: 1 };
      const archiveRead = await call("get_run", { request_id, archive_page: archive }, "native");
      assert.notEqual(archiveRead.isError, true, JSON.stringify(archiveRead));
      assert.equal(archiveRead.structuredContent.result.result.archive_page.page.next_offset, 1);
      const archiveLast = await call("get_run", { request_id, archive_page: { ...archive, offset: 1 } }, "native");
      assert.notEqual(archiveLast.isError, true, JSON.stringify(archiveLast));
      assert.equal(archiveLast.structuredContent.result.result.archive_page.page.next_offset, null);
      for (const mode of ["false_archive_step", "false_archive_cursor"]) {
        const refused = await call("get_run", { request_id, archive_page: archive }, mode);
        assert.equal(refused.isError, true);
        assert.equal(refused.structuredContent.result.code, "native_reply_unattested");
      }
      const invalidArchive = await call("get_run", { request_id, target: "schedule", archive_page: archive }, "native");
      assert.equal(invalidArchive.isError, true);
      const schedulePaused = await call("cancel_run", { request_id, target: "schedule" }, "native");
      assert.notEqual(schedulePaused.isError, true, JSON.stringify(schedulePaused));
      assert.equal(schedulePaused.structuredContent.result.result.paused, true);
      const falseStart = await call("execute_dag", { request_id, steps,
        schedule: { kind: "once", at_utc_seconds: 1800000000 } }, "false_schedule_start");
      assert.equal(falseStart.isError, true);
      const falsePause = await call("cancel_run", { request_id, target: "schedule" }, "false_schedule_pause");
      assert.equal(falsePause.isError, true);
      const large = await call("execute", {
        request_id, operation, input: { section_id: "large", raw_text: "Ж".repeat(128 * 1024) },
      }, "large_input");
      assert.equal(large.structuredContent.result.status, "accepted");
      const changes = {
        tenant_id: "editor", site_key: "guides", expected_revision: 0, reason: "First structure",
        plan: {
          pages: Array.from({ length: 1000 }, (_, i) => ({
            key: "guide-" + i, topic_key: "machines", market: "GB", locale: "en", path: "/guide-" + i + "/",
            parent: null, translation_group: null, kind: "article", intent: "informational",
            seo_title: "Repair " + i, h1: "Repair " + i, breadcrumb: "Guide " + i, links: [],
            menu: { group: "main", label: "Guide " + i, position: i, pinned: false },
          })),
          assignments: [], exceptions: [], experiment: null,
        },
      };
      for (const [id, input] of [
        ["planning.site_plan.author", { changes, inventory: [] }],
        ["planning.site_plan.commit", changes],
      ]) {
        const plan = await call("execute", { request_id, operation: { id, revision: 2 }, input }, "large_site_plan");
        assert.equal(plan.structuredContent.result.status, "accepted", id);
      }
      // A dense array can exceed the traversal budget while still fitting in bytes.
      const dense = await call("execute", {
        request_id, operation, input: { values: Array(65_536).fill(0) },
      }, "unexpected_dispatch");
      assert.equal(dense.structuredContent.result.code, "invalid_or_oversized_native_command");
      const oversized = await call("execute", {
        request_id, operation, input: { section_id: "oversized", raw_text: "x".repeat(384 * 1024) },
      }, "native");
      assert.equal(oversized.isError, true);
      assert.equal(oversized.structuredContent.result.code, "invalid_or_oversized_native_command");
      const owners = await call("validate", { steps, mode: "owners", request_id }, "native");
      assert.notEqual(owners.isError, true, JSON.stringify(owners));
      assert.equal(owners.structuredContent.result.result.run_kind, "owner_validation");
      const lostValidation = await call("validate", { steps, mode: "owners", request_id }, "lost");
      assert.equal(lostValidation.structuredContent.result.status, "start_outcome_unknown");
      assert.equal(lostValidation.structuredContent.result.request_id, request_id);
      const lost = await call("execute", { request_id, operation, input }, "lost");
      assert.equal(lost.isError, true);
      assert.equal(lost.structuredContent.result.status, "start_outcome_unknown");
      assert.equal(lost.structuredContent.result.request_id, request_id);
      const name={site_key:"shop",topic_key:"support",object:"Delivery",attempt:"morning"};
      const uncertain=await call("execute",{request_id:name,operation,input},"lost");
      assert.equal(uncertain.structuredContent.result.status,"start_outcome_unknown");
      const history=await call("get_run",{request_id:name},"native");
      assert.equal(history.structuredContent.result.request_id,uncertain.structuredContent.result.request_id);
      assert.equal(history.structuredContent.result.result.status,"temporal_failed");
      const wrong = await call("execute_dag", { request_id, steps }, "wrong_request");
      assert.equal(wrong.structuredContent.result.status, "start_outcome_unknown");
      const invalid = await call("validate", { steps }, "false_validation");
      assert.equal(invalid.isError, true);
      assert.equal(invalid.structuredContent.result.code, "native_reply_unattested");
    }
  } finally {
    await runtime.dispose();
  }
});

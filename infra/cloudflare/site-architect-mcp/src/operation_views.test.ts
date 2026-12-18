import test from "node:test";
import assert from "node:assert/strict";
import {browse, diagnose, diagnosis, discovery, inspect, inspection} from "./operation_views.ts";
import {operationDetail, type NativeResponse} from "./native.ts";
import { productGuide, type CatalogObservation } from "./product_guide.ts";

const request_id = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";
const reference = (revision: number) => ({id:"demo.create", revision});
const revisions = [20, 2, 1, 10];
const declarations = revisions.map(revision => ({
  contract: {reference:reference(revision), owner:"demo", inputs:{page:{id:"page",revision}},
    outputs:{}, effects:[],idempotency:"pure"},
  contract_hash:"c".repeat(64), owner_schema_hash:null, runtime_proof:"not_assessed",
}));
const states = revisions.map(n => ({operation:reference(n),
  native_start_mode:n === 10 ? "unavailable" : "pure"})).reverse();
const catalog = {schema_revision:1, action:"list_operations", status:"available", request_id,
  result:{operations:declarations, operation_readiness:states,
    readiness:"declarations_only; live_temporal_owner_and_history_not_assessed"}} as const;
function result(reply: NativeResponse) {
  if (reply.status !== "available" && reply.status !== "observed") throw Error("unavailable");
  return reply.result;
}

test("discovery preserves exact revisions across pages and joins reordered readiness by identity", () => {
  assert.equal(browse(catalog,{}), catalog);
  const first = result(browse(catalog,{limit:2}));
  assert.deepEqual(first.next_after,reference(2));
  const next = result(browse(catalog,{after:reference(2),limit:2}));
  assert.equal(next.next_after,null);
  assert.ok(Array.isArray(next.operations));
  assert.equal(next.operations.length,2);
  assert.equal((next.operations[0] as {start_mode:string}).start_mode,"unavailable");
  assert.equal(result(browse(catalog,{accepts:{id:"page",revision:1}})).matched,1);
  assert.equal(result(browse(catalog,{idempotency:"at_most_once"})).matched,0);
  assert.equal(discovery.safeParse({limit:51}).success,false);
  assert.equal(discovery.safeParse({queue:"hidden"}).success,false);
  assert.equal(diagnosis.safeParse({request_id,operation:reference(1)}).success,false);
});

test("exact discovery distinguishes revisions and filters declared start modes", () => {
  for (const revision of revisions) {
    const page = result(browse(catalog,{query:"demo.create@" + revision}));
    assert.equal(page.matched,1);
    assert.ok(Array.isArray(page.operations));
    assert.deepEqual((page.operations[0] as {operation:unknown}).operation,reference(revision));
  }
  assert.equal(result(browse(catalog,{query:"page@1"})).matched,1);
  assert.equal(result(browse(catalog,{query:"demo.create@3"})).matched,0);
  assert.equal(result(browse(catalog,{query:"CREATE demo",start_mode:"pure"})).matched,3);
  assert.equal(result(browse(catalog,{start_mode:"unavailable"})).matched,1);
  assert.equal(result(browse(catalog,{start_mode:"installed_policy"})).matched,0);
  assert.equal(discovery.safeParse({start_mode:"ready"}).success,false);
});

test("installation and operation checks cannot turn missing evidence into permission", () => {
  const installation = result(diagnose({...catalog,action:"diagnostics",result:{
    catalog:"verified",temporal_configuration:"verified",temporal_namespace_read:"timed_out",
    owner_runtime:"not_assessed",owner_history:"not_assessed",user_acceptance:"not_assessed",
  }}, 12));
  assert.deepEqual(installation.unresolved,["temporal_namespace_read"]);
  assert.equal(installation.next_action,"inspect_temporal_namespace_read");
  assert.equal(installation.effect_policy,"not_assessed");
  const policy = (configured:boolean) => result(diagnose({...catalog,action:"diagnostics",result:{
    catalog:"verified",temporal_configuration:"verified",temporal_namespace_read:"verified",
    effect_policy_configured:configured,
  }}, 1));
  assert.deepEqual(policy(false).unresolved,["effect_policy"]);
  assert.equal(policy(false).next_action,"configure_effect_policy_or_choose_pure");
  assert.equal(policy(true).effect_policy,"configured_admission_not_assessed");
  assert.deepEqual(policy(true).unresolved,[]);
  const check = result(diagnose({...catalog,action:"get_operation",result:{
    operation:declarations[0]!,operation_readiness:{operation:reference(20)},
    owner_schema:null,readiness:"declaration_only; runtime_not_attested",
  }}, 4));
  assert.deepEqual(check.missing_or_unassessed,["owner_schema","route_pin","native_start_mode"]);
  assert.equal(check.runtime,"not_assessed");
});

test("failed steps resolve plan dependencies once and only locate unambiguous edits", () => {
  const operation = {id:"planning.site_plan.author", revision:1};
  const contract_hash = "c".repeat(64);
  const step = (instance:string, inputs:Record<string,string>, outputs:Record<string,string>) =>
    ({instance, operation, owner:"seo", contract_hash, inputs, outputs});
  const failure = (event_id:number, code:string) => ({
    event_id, instance:"author", operation, phase:"validation", diagnostic:{code, item_index:event_id-1},
  });
  const reply: NativeResponse = {...catalog,action:"get_run",status:"observed",result:{
    request_id, parent_workflow_run_id:"run", history_event_count:10, run_kind:"execution",
    status:"temporal_failed", view:"diagnostics", receipt_present:false,
    validation_children_started:1, execution_children_started:0, execution_children_initiated:1,
    history_receipt_plan_consistency_verified:false, owner_receipt_independently_verified:false,
    failure_observations:[failure(1,"planning.invalid_link_path"),failure(2,"planning.invalid_page"),
      failure(3,"planning.duplicate_edit"),failure(4,"planning.unknown_page"),
      failure(5,"planning.unknown_link_page"),failure(6,"planning.protected_link"),
      failure(7,"planning.protected_page"),failure(8,"planning.reconcile_failed"),
      {...failure(9,"planning.protected_link"),diagnostic:{code:"planning.protected_link",item_index:null}}],
    trace:{plan_hash:contract_hash,history_span_ms:4,steps:[
      step("author",{current:"snapshot",edits:"changes"},{changes:"plan"}),
      step("commit",{plan:"plan"},{out:"saved"}),
      step("read",{},{out:"snapshot"}),
      step("inspect",{saved:"saved",plan:"plan"},{}),
      step("publish",{saved:"saved"},{}),
    ]},
  }};
  const report = result(diagnose(reply, 5));
  assert.equal(report.next_action,"reconcile_original_run_and_effects_before_retry");
  assert.deepEqual(report.failure_context,[{
    instance:"author", dependent_steps:["commit","inspect","publish"],
    inputs:[{port:"current",artifact:"snapshot",producer:{instance:"read",port:"out"}},
      {port:"edits",artifact:"changes",producer:null}],
    events:[{event_id:1,edit_path:"edits.links[0]"},{event_id:2,edit_path:"edits.pages[1]"},
      {event_id:3,edit_path:"edits.pages[2]"},{event_id:4,edit_path:"edits.pages[3]"},
      {event_id:5,edit_path:"edits.links[4]"},{event_id:6,edit_path:"edits.links[5]"},
      {event_id:7,edit_path:"edits.pages[6]"},{event_id:8,edit_path:null},
      {event_id:9,edit_path:null}],
  }]);
  operation.revision = 2;
  const revised = result(diagnose(reply, 5));
  assert.doesNotMatch(JSON.stringify(revised.failure_context),/edits\./);
});

test("route denial preserves the shared owner code and explains public state without assuming it exists", () => {
  const inspect = (id:string, revision=1, code="knowledge.schema.admission_denied") => {
    const operation = {id, revision};
    const contract_hash = "c".repeat(64);
    const reply: NativeResponse = {...catalog,action:"get_run",status:"observed",result:{
      request_id, parent_workflow_run_id:"run", history_event_count:19, run_kind:"execution",
      status:"temporal_failed", view:"diagnostics", receipt_present:false,
      validation_children_started:1, execution_children_started:1, execution_children_initiated:1,
      history_receipt_plan_consistency_verified:false, owner_receipt_independently_verified:false,
      failure_observations:[{event_id:19, instance:"route", operation, phase:"execution",
        diagnostic:{code,item_index:null}}],
      trace:{plan_hash:contract_hash,history_span_ms:4,steps:[
        {instance:"route",operation,owner:"postgres_store",contract_hash,inputs:{},outputs:{}},
      ]},
    }};
    const report = result(diagnose(reply, 1));
    assert.deepEqual(report.failure_observations, reply.result.failure_observations);
    return JSON.stringify(report.failure_context);
  };
  for (const id of ["planning.page_route.read","planning.page_route.commit"]) {
    assert.match(inspect(id), /published page revision/);
    assert.doesNotMatch(inspect(id,2), /prerequisite/);
    assert.doesNotMatch(inspect(id,1,"other.failure"), /prerequisite/);
  }
  assert.doesNotMatch(inspect("knowledge.schema.read"), /prerequisite/);
  const graph = "graph.projection.materialize";
  assert.match(inspect(graph,1,"graph.admission_denied"), /saved.*produced.*bytes/);
  assert.doesNotMatch(inspect(graph,2,"graph.admission_denied"), /prerequisite/);
  assert.doesNotMatch(inspect(graph,1,"other.failure"), /prerequisite/);
  assert.doesNotMatch(inspect("graph.site.prepare",1,"graph.admission_denied"), /prerequisite/);
});

test("task phrases supplement discovery without bypassing installed revisions or filters", () => {
  const ids = ["site.project.create", "cms.content.commit", "planning.page_route.commit",
    "publishing.preview.build", "cms.content.commit"];
  const refs = ids.map((id, i) => ({id, revision: i === 4 ? 2 : 1}));
  const tasks = {...catalog, result: {...catalog.result,
    operations: refs.map(reference => ({...declarations[0]!, contract: {...declarations[0]!.contract, reference}})),
    operation_readiness: refs.map(operation => ({operation, native_start_mode:"installed_policy"})),
  }};
  for (const [query, index] of [["СОЗДАТЬ   сайт", 0], ["create site", 0], ["change title", 1],
    ["редактировать страницу", 1], ["redirect", 2], ["предпросмотр сайта", 3]] as const) {
    const page = result(browse(tasks, {query, limit: 1}));
    assert.ok(Array.isArray(page.operations));
    assert.deepEqual((page.operations[0] as {operation: unknown}).operation, refs[index]);
  }
  const first = result(browse(tasks, {query:"изменить заголовок", limit:1}));
  assert.deepEqual(first.next_after,refs[1]);
  const next = result(browse(tasks, {query:"изменить заголовок", limit:1, after:refs[1]!}));
  assert.equal(next.next_after,null);
  assert.ok(Array.isArray(next.operations));
  assert.deepEqual((next.operations[0] as {operation: unknown}).operation, refs[4]);
  assert.equal(result(browse(tasks,{query:"change title",start_mode:"pure"})).matched,0);
  assert.equal(result(browse(tasks,{query:"change title",owner:"other"})).matched,0);
  assert.equal(result(browse(tasks,{query:"change title",accepts:{id:"other",revision:1}})).matched,0);
  assert.equal(result(browse(tasks,{query:"create site@1"})).matched,0);
  assert.equal(result(browse(catalog,{query:"создать сайт"})).matched,0);
});

test("task priority survives alphabetical cursor boundaries without hiding other matches", () => {
  const ops = ["a.read_site_plan", "planning.site_plan.read", "z.read_site_plan"];
  const refs = ops.map(id => ({id, revision:1}));
  const tasks = {...catalog,result:{...catalog.result,
    operations:refs.map(reference => ({...declarations[0]!,contract:{...declarations[0]!.contract,reference}})),
    operation_readiness:refs.map(operation=>({operation})),
  }};
  let after;
  for (const index of [1,0,2]) {
    const page = result(browse(tasks,{query:"Read site plan",limit:1,after}));
    assert.ok(Array.isArray(page.operations));
    assert.deepEqual((page.operations[0] as {operation:unknown}).operation,refs[index]);
    after = page.next_after ? refs[index] : undefined;
  }
  assert.equal(after,undefined);
});

test("operation inspection keeps exact per-port schemas and distinguishes unavailable from missing", () => {
  const operation = reference(1);
  const pin = "f".repeat(64);
  const field = {id:"page",revision:1};
  const contract = { ...declarations[0]!.contract,reference:operation, inputs:{page:field,edits:field} };
  const descriptor = {schema_id:"page",revision:1,format:"json_schema2020_12",json_schema:{type:"object"}};
  const producers = {page:[{operation:reference(2),port:"saved_page"}],edits:[]};
  const detail = {
    operation:{...declarations[0]!,contract,owner_schema_hash:pin},
    owner_schema:{fingerprint:pin,inputs:{page:descriptor,edits:descriptor},outputs:{},failure:descriptor},
    operation_readiness:{operation,native_start_mode:"unavailable",evidence:{route_pin:"pinned_in_trusted_catalog"}},
    native_single_input:{shape:"port_objects",input_ports:contract.inputs,output_ports:{}},
    structural_port_compatibility:{schema_revision:1,producers_by_input:producers,consumers_by_output:{}},
    readiness:"declaration_only; runtime_not_attested",
  };
  const reply: NativeResponse = {...catalog,action:"get_operation",result:detail};
  assert.equal(inspect(reply,{}),reply);
  const diag = result(diagnose(reply,2));
  assert.equal(diag.next_action,"no_native_start_for_this_revision");
  assert.deepEqual(diag.missing_or_unassessed,[]);
  assert.equal(diag.input_shape,"port_objects");
  assert.deepEqual(diag.structural_port_compatibility,detail.structural_port_compatibility);
  const selected = result(inspect(reply,{view:"inputs",port:"page"}));
  assert.deepEqual(selected.schemas,{page:descriptor});
  assert.deepEqual(selected.structural_port_compatibility,{producers_by_input:{page:producers.page}});
  assert.equal(selected.owner_schema_hash,pin);
  assert.equal(selected.owner_schema,undefined);
  assert.equal(inspect(reply,{view:"inputs",port:"missing"}).status,"invalid");
  assert.equal(inspect(reply,{view:"inputs",port:"constructor"}).status,"invalid");
  assert.equal(inspection.safeParse({operation,port:"page"}).success,false);
  assert.equal(inspection.safeParse({operation,view:"failure",port:"page"}).success,false);
  assert.equal(operationDetail.safeParse(detail).success,true);
  for (const inputs of [{page:descriptor},{...detail.owner_schema.inputs,extra:descriptor},
    {page:{...descriptor,revision:2},edits:descriptor},{page:descriptor,edits:{...descriptor,schema_id:"other"}}]) {
    assert.equal(operationDetail.safeParse({...detail,owner_schema:{...detail.owner_schema,inputs}}).success,false);
  }
  assert.equal(operationDetail.safeParse({...detail,native_single_input:{
    ...detail.native_single_input,shape:"owner_dto"}}).success,false);
  assert.equal(operationDetail.safeParse({...detail,structural_port_compatibility:{
    ...detail.structural_port_compatibility,producers_by_input:{page:[]}}}).success,false);
  assert.equal(operationDetail.safeParse({...detail,operation_readiness:{
    ...detail.operation_readiness,contract_hash:"b".repeat(64)}}).success,false);
  assert.equal(inspect({...reply,result:{...detail,owner_schema:null,
    operation:{...detail.operation,owner_schema_hash:null}}},{view:"inputs"}).status,"not_ready");
});

test("maintenance queries select installed revisions and explain monitoring provenance", () => {
  const page = {id:"monitoring.observations.page",revision:1};
  const form = (id:string, revision:number, inputs:Record<string,typeof page> = {input:page}) =>
    ({...declarations[0]!, contract:{...declarations[0]!.contract,reference:{id,revision},inputs}});
  const operations = [
    form("design.site_spec.validate",2), form("site.state.read",1), form("planning.page_route.read",1),
    form("publishing.release.deliver_astro",1), form("publishing.release.verify_astro",1,{input:{id:"publishing.release.astro_delivery",revision:1}}),
    form("monitoring.projection.http_probe",2,{selection:page,observation:page}),
    form("monitoring.projection.dataforseo_receipt",1),
    form("monitoring.series.compare_pages",1,{baseline:page,current:page}),
    form("other.compare",1,{baseline:page,current:page}),
    form("graph.projection.materialize",1,{input:{id:"graph.snapshot",revision:1}}),
    form("publishing.release.verify_astro",2,{input:{id:"publishing.release.astro_delivery",revision:1}}),
    form("graph.projection.materialize",2,{input:{id:"graph.snapshot",revision:1}}),
    form("publishing.snapshot.read",1),
    form("publishing.astro.build",1,{input:{id:"publishing.snapshot.pinned",revision:1}}),
    form("publishing.astro.build",2,{input:{id:"publishing.snapshot.pinned",revision:1}}),
  ];
  const sample = {...catalog,result:{...catalog.result,operations,
    operation_readiness:operations.map(({contract})=>({operation:contract.reference}))}};
  function first(query:string) {
    const rows = result(browse(sample,{query})).operations;
    assert.ok(Array.isArray(rows) && rows.length);
    return rows[0] as {operation:unknown, composition_hint?:string};
  }
  for(const [index,query] of ["проверить дизайн","site state","опубликованный адрес",
    "опубликовать сайт","проверить публикацию"].entries()) {
    assert.deepEqual(first(query).operation,operations[index]!.contract.reference);
  }
  assert.match(first("monitoring.projection.http_probe@2").composition_hint!,/same_run_produced_observation/);
  assert.match(first("compare observation pages").composition_hint!,/two_external_pages_or_two_same_run/);
  assert.equal(first("monitoring.projection.dataforseo_receipt@1").composition_hint,undefined);
  assert.equal(first("other.compare@1").composition_hint,undefined);
  assert.match(first("graph.projection.materialize@1").composition_hint!,/execute_dag.*saved.*produced/);
  assert.equal(first("graph.projection.materialize@2").composition_hint,undefined);
  assert.deepEqual(first("закрепить снимок сайта").operation,{id:"publishing.snapshot.read",revision:1});
  assert.match(first("сборка Astro").composition_hint!,/separate run.*saved.*produced/);
  assert.equal(first("publishing.astro.build@2").composition_hint,undefined);
  assert.match(first("publishing.release.verify_astro@1").composition_hint!,/separate run.*saved.*produced/);
  assert.equal(first("publishing.release.verify_astro@2").composition_hint,undefined);
  assert.equal(first("publishing.release.deliver_astro@1").composition_hint,undefined);
});

test("compact reads retain paid effects and the installed command scope without inventing a path", () => {
  const operation = {id:"dataforseo.keyword_ideas.discover", revision:1};
  const contract = {...declarations[0]!.contract, reference:operation,
    effects:["dataforseo.keyword_ideas.paid_task_post"], idempotency:"at_most_once"};
  const pin = "f".repeat(64);
  const dto = {schema_id:"page",revision:20,format:"json_schema2020_12",json_schema:{type:"object"}};
  const detail = {
    operation:{...declarations[0]!, contract, owner_schema_hash:pin},
    owner_schema:{fingerprint:pin,inputs:{page:dto},outputs:{},failure:dto},
    operation_readiness:{operation,native_start_mode:"installed_policy",evidence:{route_pin:"pinned_in_trusted_catalog"}},
    readiness:"declaration_only; runtime_not_attested",
  };
  const reply: NativeResponse = {...catalog,action:"get_operation",result:detail};
  const input = {view:"inputs",port:"page"} as const;
  assert.equal(result(inspect(reply,input)).native_command_scope_path,undefined);
  for (const path of [["scope"],["target","scope"]]) {
    const scoped: NativeResponse = {...reply,result:{...detail,native_command_scope_path:path}};
    for (const report of [result(inspect(scoped,input)),result(diagnose(scoped,1))]) {
      assert.deepEqual(report.effects,contract.effects);
      assert.deepEqual(report.native_command_scope_path,path);
      assert.match(String(report.scope_hint),/request UUID/);
    }
  }
  for (const path of [[],[""],["a.b"],["x".repeat(65)],["a","b","c","d","e"]]) {
    assert.equal(operationDetail.safeParse({...detail,native_command_scope_path:path}).success,false);
  }
  for (const changed of [{effects:[]},{inputs:{...contract.inputs,other:contract.inputs.page}}]) {
    const row = {...detail.operation,contract:{...contract,...changed}};
    assert.equal(operationDetail.safeParse({...detail,owner_schema:null,
      native_command_scope_path:["scope"],operation_readiness:{operation},
      operation:{...row,owner_schema_hash:null}}).success,false);
  }
});

test("task search distinguishes provider calls, projections and unavailable revisions", () => {
  const targets = [
    ["dataforseo.google_organic.search","проверить выдачу","google serp"],
    ["dataforseo.keyword_metrics.query","частотность запросов","keyword volume"],
    ["monitoring.projection.dataforseo_metrics","частотность для мониторинга","project keyword metrics"],
    ["google.analytics_data.report.query","отчёт ga4","ga4 report"],
    ["monitoring.projection.analytics","метрика ga4 для мониторинга","project ga4 metric"],
    ["google.search_console.url_inspection.inspect","проверить индексацию страницы","inspect url"],
    ["web.public_pdf.fetch","скачать pdf","fetch public pdf"],
    ["editorial.draft.generate","создать черновик","generate draft"],
  ] as const;
  const operations = targets.map(([id],i)=>({...declarations[0]!,contract:{
    ...declarations[0]!.contract,reference:{id,revision:i === 0 ? 2 : 1}}}));
  const sample = {...catalog,result:{...catalog.result,operations,operation_readiness:operations.map(
    ({contract})=>({operation:contract.reference,native_start_mode:contract.reference.id === "editorial.draft.generate"
      ? "unavailable" : "installed_policy"}))}};
  for (const [i,[,ru,en]] of targets.entries()) {
    for (const query of [ru,en]) {
      const rows = result(browse(sample,{query,limit:1})).operations;
      assert.ok(Array.isArray(rows));
      assert.deepEqual((rows[0] as {operation:unknown}).operation,operations[i]!.contract.reference);
    }
  }
  assert.equal(result(browse(sample,{query:"создать черновик",start_mode:"installed_policy"})).matched,0);
});

test("the shared paid selection port gets revision-specific guidance only", () => {
  const hint = (name:string, revision:number, portRevision=1) => {
    const operation = {id:"monitoring.projection."+name,revision};
    const inputs = {selection:{id:"monitoring.projection.dataforseo_selection",revision:portRevision},
      observation:{id:"provider.result",revision:1}};
    const row = {...declarations[0]!,contract:{...declarations[0]!.contract,reference:operation,inputs}};
    const sample = {...catalog,result:{...catalog.result,operations:[row],operation_readiness:[{operation}]}};
    const page = result(browse(sample,{limit:1})).operations;
    assert.ok(Array.isArray(page));
    return (page[0] as {selection_hint?:unknown}).selection_hint;
  };
  assert.deepEqual(hint("dataforseo_rank",2),{field:"selection.kind",value:"organic_rank"});
  for (const id of ["dataforseo_ideas","dataforseo_metrics"]) {
    assert.deepEqual(hint(id,1),{field:"selection.kind",value:"monthly_demand"});
  }
  assert.equal(hint("dataforseo_rank",1),undefined);
  assert.equal(hint("dataforseo_rank",2,2),undefined);
  assert.equal(hint("other",1),undefined);
});


// The guide is a bounded projection of the canonical matrix, not an alias
// resolver. Related history is not substituted for an undiscovered target.
test("guide traverses tasks, joins exact catalog revisions and preserves unavailable evidence", () => {
  const entry = (id: string, revision: number) => ({
    ...declarations[0]!, contract: {...declarations[0]!.contract, reference:{id,revision}},
  });
  const reply: NativeResponse = {...catalog, result: {...catalog.result,
    operations:[entry("site.state.read",1), entry("semantic.entity_spans",2)],
    operation_readiness:[
      {operation:{id:"semantic.entity_spans",revision:2},native_start_mode:"unavailable"},
      {operation:{id:"site.state.read",revision:1},native_start_mode:"installed_policy"},
    ]}};
  const tasks = result(browse(reply,{guide:"tasks"}));
  assert.ok(Object.hasOwn(tasks.tasks as object,"U02"));
  assert.ok(Object.hasOwn(tasks.tasks as object,"U20"));
  assert.deepEqual(tasks.final_operations,{});
  const task = result(browse(reply,{guide:"U02"}));
  const targets = task.targets as Record<string, Record<string, unknown>>;
  assert.ok(targets.S04);
  assert.equal(targets.S04.operations,undefined);
  const target = result(browse(reply,{guide:"S04"}));
  assert.equal(target.status,"product_review_only");
  assert.equal(target.execution,"not_started");
  const final = target.final_operations as Record<string, {catalog_presence:string;observed:unknown}>;
  assert.deepEqual(final["site.state.read@2"]?.catalog_presence,"not_in_catalog");
  assert.equal(final["site.state.read@2"]?.observed,null);
  assert.equal(target.next_action,"target_revision_not_in_catalog_do_not_substitute");
  const historical = target.related_contracts as Record<string, {catalog_presence:string}>;
  assert.equal(historical["site.state.read@1"]?.catalog_presence,"declared");
  const e04 = result(browse(reply,{guide:"E04"}));
  const e04ops = e04.final_operations as Record<string, {observed?:{start_mode:string;runtime:string}}>;
  assert.equal(e04ops["semantic.entity_spans@2"]?.observed?.start_mode,"unavailable");
  assert.equal(e04ops["semantic.entity_spans@2"]?.observed?.runtime,"not_assessed");
  assert.equal(discovery.safeParse({guide:"U02",query:"site"}).success,false);
  assert.equal(discovery.safeParse({guide:"U02",limit:1}).success,false);
  assert.equal(discovery.safeParse({guide:"__proto__"}).success,false);
  const unknown = browse(reply,{guide:"U99"});
  assert.equal(unknown.status,"invalid");
  const failed: NativeResponse = {schema_revision:1,action:"list_operations",request_id,
    status:"not_ready",code:"installation_unavailable"};
  assert.equal(browse(failed,{guide:"tasks"}),failed);
});

test("guide traverses every canonical action with bounded responses and exact catalog presence", () => {
  const installed = new Map<string, CatalogObservation>([["site.state.read@1", {
    operation:{id:"site.state.read",revision:1},owner:"postgres_store",effects:[],
    contract_hash:"c".repeat(64),owner_schema_hash:null,route:"not_present",
    start_mode:"unavailable",runtime:"not_assessed",
  }]]);
  const index = productGuide("tasks",installed)!;
  const actions = new Set<string>();
  for (const id of Object.keys(index.tasks)) {
    const task = productGuide(id,installed)!;
    assert.ok(Object.keys(task.targets).length);
    for (const action of Object.keys(task.targets)) actions.add(action);
  }
  let exact = 0;
  for (const id of actions) {
    const view = productGuide(id,installed)!;
    assert.equal(view.execution,"not_started");
    exact += Object.keys(view.final_operations).length;
    for (const [ref,item] of Object.entries(view.final_operations)) {
      assert.equal(item.catalog_presence,installed.has(ref)?"declared":"not_in_catalog");
      assert.equal(item.observed,installed.get(ref) ?? null);
    }
    assert.ok(JSON.stringify(view).length < 50_000, id);
  }
  assert.equal(exact,index.final_count);
  assert.equal(productGuide("__proto__",installed),undefined);
});

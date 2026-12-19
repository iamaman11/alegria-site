import { shortExample, shortForm } from "./work_input.ts";
import { locator } from "./work_contracts.ts";
// Read-only views of already authenticated native responses. No second catalog,
// routing decisions, input defaults or synthetic authorization.
import { z } from "zod";
import { readiness, artifact, declarationSchema, diagnosticRun,
  operationRefSchema, operationDetail, nativePayloadSchemas, nativeResultData, operationKey as key, portName, type NativeResponse } from "./native.ts";

import { intended, taskCard, productGuide, taskGuide, type CatalogObservation } from "./product_guide.ts";

export const discovery = z.strictObject({
  full: z.literal(true).optional(),
  guide: z.string().regex(/^(tasks|[A-Z][0-9]{2})$/).optional(),
  query: z.string().trim().min(1).max(128).optional(),
  owner: z.string().min(1).max(128).optional(),
  start_mode: z.enum(["pure", "installed_policy", "unavailable"]).optional(),
  accepts: artifact.strict().optional(),
  produces: artifact.strict().optional(),
  idempotency: z.enum(["pure", "idempotent", "at_most_once"]).optional(),
  limit: z.number().int().min(1).max(50).optional(),
  after: operationRefSchema.optional(),
}).refine(options => (!options.full && options.guide === undefined) || Object.keys(options).length === 1,
  "Choose guide or catalog filters, not both");
// Only the operation reference crosses the native boundary. The view and
// optional port select part of that authenticated response for this chat.
export const inspection = nativePayloadSchemas.get_operation.extend({
  view: z.enum(["inputs", "outputs", "failure", "brief"]).optional(),
  port: portName.optional(),
}).refine(x => x.port === undefined || x.view === "inputs" || x.view === "outputs",
  "A port requires view=inputs or view=outputs");

export const diagnosis = z.strictObject({
  operation: operationRefSchema.optional(),
  request_id: locator.optional(),
}).refine(x => !(x.operation && x.request_id), "Inspect either an operation or a run");

type Ref = z.infer<typeof operationRefSchema>;
type Options = z.infer<typeof discovery>;
const compare = (a: Ref, b: Ref) => a.id === b.id ? a.revision - b.revision : a.id < b.id ? -1 : 1;
// Guidance only. The installed owner validates provenance and admits requests.
// A single-input receipt projection does not require the two-port workflow.
function compositionHint({reference, inputs}: z.infer<typeof declarationSchema>["contract"]) {
  // Materialization verifies the exact snapshot bytes recorded by PostgreSQL.
  // Pasting parsed output as a literal can reorder the JSON object keys.
  if (key(reference) === "graph.projection.materialize@1" && inputs.input?.id === "graph.snapshot"
      && inputs.input.revision === 1 && Object.keys(inputs).length === 1) {
    return {composition_hint: "Use execute_dag with a saved output from graph preparation or a produced input from the preparation step in this run. Preserve the original snapshot bytes."};
  }
  // Publishing validates external inputs only, even when the previous
  // operation exports the exact schema accepted by the next one.
  if (Object.keys(inputs).length === 1 && inputs.input?.revision === 1
      && ((key(reference) === "publishing.astro.build@1" && inputs.input.id === "publishing.snapshot.pinned")
        || (key(reference) === "publishing.release.deliver_astro@1" && inputs.input.id === "publishing.release.astro_admission")
        || (key(reference) === "publishing.release.verify_astro@1" && inputs.input.id === "publishing.release.astro_delivery"))) {
    return {composition_hint: "Start a separate run. Use execute_dag with the saved output of the completed prerequisite. Publishing rejects same-run produced inputs."};
  }
  if (Object.keys(inputs).length !== 2) return {};
  if (reference.id.startsWith("monitoring.projection.") && inputs.selection && inputs.observation) {
    // Three owners share the same selection union. Preflight accepts just
    // one variant per operation. Keep the actual descriptor intact.
    const variant = inputs.selection.id === "monitoring.projection.dataforseo_selection"
      && inputs.selection.revision === 1 ? paidSelectionKind(reference) : undefined;
    return {composition_hint: "execute_dag_with_external_selection_and_same_run_produced_observation",
      ...(variant ? {selection_hint: {field: "selection.kind", value: variant}} : {})};
  }
  if (reference.id === "monitoring.series.compare_pages" && reference.revision === 1
      && inputs.baseline && inputs.current) {
    return {composition_hint: "use_two_external_pages_or_two_same_run_produced_pages"};
  }
  return {};
}
function paidSelectionKind(operation: Ref) {
  switch (key(operation)) {
    case "monitoring.projection.dataforseo_rank@2": return "organic_rank";
    case "monitoring.projection.dataforseo_ideas@1":
    case "monitoring.projection.dataforseo_metrics@1": return "monthly_demand";
    default: return undefined;
  }
}
function overview(row: z.infer<typeof declarationSchema>, state: z.infer<typeof readiness>) {
  const {reference, owner, inputs, outputs, effects, idempotency} = row.contract;
  const startMode: CatalogObservation["start_mode"] = state.native_start_mode ?? "not_assessed";
  return { operation: reference, owner, inputs, outputs, effects, idempotency, ...compositionHint(row.contract),
    schema_pinned: row.owner_schema_hash !== null, route: state.evidence?.route_pin ?? "not_assessed",
    start_mode: startMode, runtime: row.runtime_proof };
}

// Optional search vocabulary for common tasks. Only installed declarations
// can match. A phrase never selects a revision, binds a port or grants Start.
const taskPhrases = new Map<string, string>();
function indexPhrases(id: string, ...phrases: string[]) {
  for (const phrase of phrases) taskPhrases.set(phrase, id);
}
indexPhrases("site.project.commit", "edit site", "site settings", "настройки сайта", "изменить параметры сайта");
indexPhrases("site.project.create", "create project", "create site", "create website", "create a website", "create a site", "создать сайт", "создать проект");
indexPhrases("site.project.list", "list sites", "find site", "найти сайт", "список сайтов", "найти проект");
indexPhrases("site.topic.commit", "create topic", "add topic", "edit topic", "rename topic", "создать тему", "добавить тему", "изменить тему", "переименовать тему");
indexPhrases("site.topic.list", "list topics", "список тем", "найти тему");
indexPhrases("site.state.read", "site state", "site overview", "состояние сайта", "обзор сайта");
indexPhrases("planning.page_route.read", "page url", "published path", "адрес страницы", "опубликованный адрес");
indexPhrases("planning.links.recommend", "suggest internal links", "предложить перелинковку");
indexPhrases("planning.site_inventory.read", "list pages", "show pages", "список страниц", "страницы сайта");
indexPhrases("planning.site_plan.read", "read site plan", "структура сайта", "план сайта");
indexPhrases("planning.site_plan.author", "create page", "add page", "создать страницу", "добавить страницу", "изменить структуру сайта");
indexPhrases("planning.site_plan.commit", "save site plan", "сохранить план сайта");
indexPhrases("planning.site_plan.upload", "large site plan", "upload plan in parts", "большой план сайта", "загрузить план частями");
indexPhrases("planning.page_route.commit", "redirect", "move published page", "редирект", "настроить редирект", "перенести опубликованную страницу");
indexPhrases("cms.content.read", "read page", "открыть страницу", "прочитать страницу");
indexPhrases("cms.content.commit", "edit page", "change title", "edit title", "update title", "редактировать страницу", "изменить страницу", "изменить заголовок", "поменять заголовок");
indexPhrases("cms.content.history", "page history", "история страницы", "история изменений страницы");
indexPhrases("cms.content.compare", "compare revisions", "сравнить версии", "сравнить редакции");
indexPhrases("cms.content.compare_saved", "compare saved revisions", "сравнить сохранённые редакции", "сравнить большие страницы");
indexPhrases("cms.content.review", "review page", "approve page", "согласовать страницу", "одобрить страницу");
indexPhrases("cms.content.approved", "approved revision", "согласованная редакция");
indexPhrases("cms.content.review_history", "review history", "история согласований");
indexPhrases("evidence.authored_source.import", "import source", "добавить источник", "импортировать источник");
indexPhrases("design.site_spec.read", "read design", "show design", "показать дизайн");
indexPhrases("design.site_spec.history", "design history", "история дизайна");
indexPhrases("design.site_spec.validate", "validate design", "проверить дизайн");
indexPhrases("design.site_spec.commit", "save design", "изменить дизайн", "сохранить дизайн");
indexPhrases("media.library.list", "list media", "медиатека", "список медиа");
indexPhrases("media.library.usage", "image usage", "где используется изображение");
indexPhrases("media.asset.inspect", "inspect image", "проверить изображение");
indexPhrases("media.asset.materialize", "import image", "загрузить изображение");
indexPhrases("media.asset.rendition", "resize image", "изменить размер изображения");
indexPhrases("media.library.commit", "save media", "сохранить в медиатеку");
indexPhrases("publishing.snapshot.read", "pin site snapshot", "снимок сайта", "закрепить снимок сайта");
indexPhrases("publishing.astro.build", "build astro", "собрать сайт в astro", "сборка astro");
indexPhrases("publishing.preview.read", "read preview", "get preview", "открыть предпросмотр");
indexPhrases("quality.browser.observe_private", "inspect preview in browser", "открыть предпросмотр в браузере");
indexPhrases("quality.technical.audit", "technical audit", "технический аудит");
indexPhrases("publishing.preview.build", "preview site", "build preview", "предпросмотр", "предпросмотр сайта");
indexPhrases("publishing.release.prepare", "prepare release", "подготовить публикацию");
indexPhrases("publishing.release.check_astro", "check prepared release", "проверить готовность релиза");
indexPhrases("publishing.release.deliver_astro", "publish site", "publish website", "опубликовать сайт");
indexPhrases("publishing.release.verify_astro", "verify publication", "проверить публикацию");
indexPhrases("monitoring.availability.observe", "check site availability", "проверить доступность сайта");
indexPhrases("monitoring.observations.query", "read observations", "показать наблюдения");
indexPhrases("monitoring.series.compare_pages", "compare observation pages", "сравнить страницы наблюдений");
indexPhrases("google.pagespeed.audit", "page speed", "скорость сайта", "проверить скорость страницы");
indexPhrases("google.search_console.sitemaps.list", "list sitemaps", "список карт сайта");
indexPhrases("google.search_console.sitemap.submit", "submit sitemap", "отправить карту сайта");
indexPhrases("dataforseo.backlinks_summary.read", "backlink summary", "сводка обратных ссылок", "проверить обратные ссылки");
indexPhrases("dataforseo.competitor_domains.discover", "find competitors", "найти конкурентов");
indexPhrases("dataforseo.google_organic.search", "google serp", "google organic search", "поисковая выдача google", "проверить выдачу");
indexPhrases("dataforseo.keyword_ideas.discover", "keyword ideas", "подобрать ключевые слова");
indexPhrases("dataforseo.keyword_metrics.query", "keyword volume", "частотность запросов");
indexPhrases("editorial.draft.generate", "generate draft", "создать черновик");
indexPhrases("evidence.raw_source.register", "register raw source", "зарегистрировать исходный материал");
indexPhrases("google.analytics_data.report.query", "ga4 report", "отчет ga4", "отчёт ga4");
indexPhrases("google.crux.metrics.query", "crux metrics", "метрики crux", "полевые данные crux");
indexPhrases("google.search_console.performance.query", "search console performance", "эффективность search console", "отчёт gsc");
indexPhrases("google.search_console.url_inspection.inspect", "inspect url", "проверить индексацию url", "проверить индексацию страницы");
indexPhrases("knowledge.vector_candidates.search", "find vector candidates", "найти векторных кандидатов");
indexPhrases("monitoring.projection.analytics", "project ga4 metric", "метрика ga4 для мониторинга");
indexPhrases("monitoring.projection.crux", "project crux metric", "метрика crux для мониторинга");
indexPhrases("monitoring.projection.dataforseo_ideas", "project keyword ideas", "идеи ключевых слов для мониторинга");
indexPhrases("monitoring.projection.dataforseo_metrics", "project keyword metrics", "частотность для мониторинга");
indexPhrases("monitoring.projection.dataforseo_rank", "project organic rank", "позиция в выдаче для мониторинга");
indexPhrases("monitoring.projection.http_probe", "project availability", "доступность для мониторинга");
indexPhrases("monitoring.projection.page_speed", "project pagespeed score", "оценка pagespeed для мониторинга");
indexPhrases("monitoring.projection.search_console", "project search console metric", "метрика gsc для мониторинга");
indexPhrases("seo.serp_snapshot.persist", "save serp snapshot", "сохранить снимок выдачи");
indexPhrases("web.public_page.fetch", "fetch public page", "загрузить публичную страницу");
indexPhrases("web.public_pdf.fetch", "fetch public pdf", "скачать pdf", "загрузить pdf");
indexPhrases("knowledge.verified.search", "проверить факты", "проверь факты в этой редакции", "проверить знания", "найти факты", "check facts", "verify facts", "find facts");
indexPhrases("evidence.sources.read", "условия доставки", "delivery terms", "найти источники", "показать источники", "find sources", "read sources");
indexPhrases("web.site.crawl", "продолжи обход каталога", "продолжи обход каталога производителя", "resume manufacturer catalog crawl", "resume crawl", "continue crawl", "продолжить обход", "crawl site", "обойти сайт", "сканировать сайт");

function matches(item: ReturnType<typeof overview>, options: Options, words: string[], taskId?: string) {
  const has = (ports: Record<string, Ref>, ref?: Ref) =>
    !ref || Object.values(ports).some(p => compare(p, ref) === 0);
  if ((options.owner && item.owner !== options.owner)
    || (options.start_mode && item.start_mode !== options.start_mode)
    || (options.idempotency && item.idempotency !== options.idempotency)
    || !has(item.inputs, options.accepts) || !has(item.outputs, options.produces)) return false;
  if (!words.length || item.operation.id === taskId) return true;
  const refs = [key(item.operation), ...Object.values(item.inputs).map(key),
    ...Object.values(item.outputs).map(key)].map(ref => ref.toLowerCase());
  const fields = [...refs, item.owner, ...item.effects].join(" ").toLowerCase();
  // A pasted ID@revision is exact. In particular, @1 must never select @10.
  return words.every(word => word.includes("@") ? refs.includes(word) : fields.includes(word));
}

// Navigation through design-only pages never reads installation state.
export function catalogIndependentGuide(request_id: string, selection: string): NativeResponse | undefined {
  const result = taskGuide(selection);
  return result && { schema_revision: 1, action: "list_operations", status: "available", request_id, result: nativeResultData.parse(result) };
}

// Projection is deliberately downstream of nativeResultMatchesAction, which
// rejects duplicate operations, mismatched identities and missing readiness.
export function browse(reply: NativeResponse, options: Options): NativeResponse {
  if (reply.status !== "available" || reply.action !== "list_operations" || options.full || !Object.keys(options).length) return reply;
  if (options.guide) {
    const task = catalogIndependentGuide(reply.request_id, options.guide);
    if (task) return task;
  }
  const rows = z.array(declarationSchema).parse(reply.result.operations);
  const states = z.array(readiness).parse(reply.result.operation_readiness);
  const index = new Map(states.map(s => [key(s.operation), s]));
  if (options.guide !== undefined) {
    const catalog = new Map<string, CatalogObservation>(rows.map(row => {
      const state = index.get(key(row.contract.reference))!;
      const {operation, owner, effects, route, start_mode, runtime} = overview(row, state);
      return [key(operation), {operation, owner, effects, route, start_mode, runtime,
        contract_hash: row.contract_hash, owner_schema_hash: row.owner_schema_hash}];
    }));
    const guide = productGuide(options.guide, catalog);
    return guide ? {...reply, result: nativeResultData.parse(guide)} : {
      action: reply.action, request_id: reply.request_id, schema_revision: 1,
      status: "invalid", code: "invalid_payload",
      diagnostic: {stage:"product_guide", code:"unknown_selection", next_action:"repeat_with_guide_tasks"},
    };
  }
  const words = options.query?.toLowerCase().split(/\s+/) ?? [];
  const taskId = taskPhrases.get(words.join(" "));
  // Keep the intended task ahead of incidental word matches, including
  // when its ID sorts later. Apply the same ordering to the page cursor.
  const target = taskId ? intended(taskId) : undefined;
  const state = target && index.get(target.ref);
  const preferred = state?.evidence?.route_pin === "pinned_in_trusted_catalog"
    && (state.native_start_mode === "pure" || state.native_start_mode === "installed_policy");
  const rank = (r: Ref) => r.id !== taskId ? 2 : preferred && key(r) === target?.ref ? 0 : 1;
  const order = (a: Ref, b: Ref) => rank(a) - rank(b) || compare(a,b);
  const filtered = rows.map(row => overview(row, index.get(key(row.contract.reference))!))
    .filter(item => matches(item, options, words, taskId)).sort((a,b) => order(a.operation, b.operation));
  const tail = filtered.filter(row => !options.after || order(row.operation, options.after) > 0);
  const page = tail.slice(0, options.limit ?? 15);
  const targetPresent = target && index.has(target.ref);
  return {...reply, result: { view: "discovery", readiness: reply.result.readiness!,
    ...(target ? {target:target.ref, action:target.code, target_present:!!targetPresent, target_route_ready:!!preferred} : {}),
    total: rows.length, matched: filtered.length, operations: page,
    next_after: tail.length > page.length ? page[page.length-1]!.operation : null,
    next_action: target && !targetPresent ? "target_revision_not_in_catalog_do_not_substitute" :
      target && !preferred ? "inspect_target_route_before_execution" : page.length ? "inspect_exact_revision_with_get_operation" : "broaden_filters_or_restart_paging" }};
}

// Preserve the installed path even in compact replies. The Worker never
// chooses a tenant or rewrites caller input.
// Retain the owner's declared top-level limits. Nested constraints remain in
// the exact per-port schema, including alternatives and conditional fields.
const boundNames = ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum",
  "minLength", "maxLength", "minItems", "maxItems", "minProperties", "maxProperties"];
function portLimits(properties: unknown) {
  const fields = nativeResultData.safeParse(properties);
  if (!fields.success) return {};
  const bounded = Object.entries(fields.data).flatMap(([name, value]) => {
    const field = nativeResultData.safeParse(value);
    if (!field.success) return [];
    const limits = Object.fromEntries(boundNames.flatMap(key =>
      typeof field.data[key] === "number" ? [[key, field.data[key]]] : []));
    return Object.keys(limits).length ? [[name, limits]] : [];
  });
  return bounded.length ? {limits: Object.fromEntries(bounded)} : {};
}

function commandScope({native_command_scope_path: path}: z.infer<typeof operationDetail>) {
  return path ? {native_command_scope_path: path,
    scope_hint: "Use the installed tenant_id and the request UUID as run_id at this path within the input DTO. For a schedule use its request UUID."} : {};
}

export function inspect(reply: NativeResponse, {view, port}: Pick<z.infer<typeof inspection>, "view" | "port">): NativeResponse {
  if (!view || reply.status !== "available" || reply.action !== "get_operation") return reply;
  const detail = operationDetail.parse(reply.result);
  const {operation, operation_readiness: state, owner_schema: schema} = detail;
  if (!schema) return {
    action: reply.action, request_id: reply.request_id, schema_revision: 1,
    status: "not_ready", code: "installation_unavailable",
    diagnostic: {stage:"operation_view", code:"owner_schema_missing", next_action:"inspect_owner_export_and_installed_catalog"},
  };
  if (view === "brief") {
    const {id} = operation.contract.reference;
    const fields = Object.entries(schema.inputs).map(([port, descriptor]) => {
      const body = descriptor.format === "json_schema2020_12" && descriptor.json_schema;
      const shape = typeof body === "object" ? body : {};
      const required = Array.isArray(shape.required) ? shape.required.map(String) : [];
      const names = Object.keys(shape.properties ?? {});
      return {port, required, optional:names.filter(name => !required.includes(name)),
        ...portLimits(shape.properties), full_input:{view:"inputs",port}};
    });
    const target = intended(id);
    return {...reply,result:{view,operation:operation.contract.reference,owner:operation.contract.owner,
      short_example:shortExample(operation.contract.reference) ?? null,
      short_form:shortForm(operation.contract.reference),
      target:target?.ref ?? null, reviewed:taskCard(operation.contract.reference) ?? null,
      start_mode:state.native_start_mode ?? "not_assessed",
      route:state.evidence?.route_pin ?? "not_assessed",
      permission:"not_evaluated", effect_verified:false, cost:"not_estimated",
      effects:operation.contract.effects, fields,outputs:operation.contract.outputs,
      input_shape:detail.native_single_input?.shape ?? "not_assessed",
      next_action:target && target.ref !== key(operation.contract.reference)
        ? "inspect_target_before_using_another_revision" : "check_inputs_and_diagnostics_before_execution"}};
  }
  const all = view === "failure" ? {failure: schema.failure} : schema[view];
  if (port !== undefined && !Object.hasOwn(all, port)) return {
    action: reply.action, request_id: reply.request_id, schema_revision: 1,
    status: "invalid", code: "invalid_payload",
    diagnostic: {stage:"operation_view", code:"unknown_port", next_action:"repeat_view_without_port_to_list_names"},
  };
  const selected = (name: string) => port === undefined || name === port;
  const links = detail.structural_port_compatibility;
  const related = view === "inputs" ? links?.producers_by_input
    : view === "outputs" ? links?.consumers_by_output : undefined;
  return {...reply, result: {
    view, operation: operation.contract.reference, owner: operation.contract.owner,
    ...compositionHint(operation.contract), effects: operation.contract.effects,
    ...commandScope(detail),
    contract_hash: operation.contract_hash, owner_schema_hash: schema.fingerprint,
    readiness: detail.readiness, start_mode: state.native_start_mode ?? "not_assessed",
    input_shape: detail.native_single_input?.shape ?? "not_assessed",
    schemas: Object.fromEntries(Object.entries(all).filter(([name]) => selected(name))),
    ...(related ? {structural_port_compatibility: {
      [view === "inputs" ? "producers_by_input" : "consumers_by_output"]:
        Object.fromEntries(Object.entries(related).filter(([name]) => selected(name))),
    }} : {}),
  }};
}

type DiagnosticRun = z.infer<typeof diagnosticRun>;
type Failure = DiagnosticRun["failure_observations"][number];

// The shared PostgreSQL owner uses the same denial for missing public state
// and missing authority. Keep the code and avoid inferring page existence.
function routePrerequisite(operation: Ref) {
  return operation.revision === 1 && (operation.id === "planning.page_route.read"
    || operation.id === "planning.page_route.commit")
    ? { prerequisite: "Check the workspace, site and page key, route permissions and published page revision. A planned page or approved draft alone has no public route." }
    : {};
}

function failurePrerequisite({operation, diagnostic}: Failure) {
  if (diagnostic?.code === "knowledge.schema.admission_denied") return routePrerequisite(operation);
  if (diagnostic?.code === "graph.admission_denied" && key(operation) === "graph.projection.materialize@1") {
    return {prerequisite: "Check graph permissions and scope. Use execute_dag with a saved or produced graph preparation output to preserve the original snapshot bytes."};
  }
  return {};
}

function editPath({operation, diagnostic}: Failure): string | null {
  if (operation.id !== "planning.site_plan.author" || operation.revision !== 1
      || !diagnostic || diagnostic.item_index === null) return null;
  switch (diagnostic.code) {
    case "planning.invalid_path":
    case "planning.invalid_page":
    case "planning.duplicate_edit":
    case "planning.unknown_page":
    case "planning.protected_page":
      return `edits.pages[${diagnostic.item_index}]`;
    case "planning.invalid_link":
    case "planning.invalid_link_path":
    case "planning.invalid_link_page":
    case "planning.unknown_link_page":
    case "planning.protected_link":
      return `edits.links[${diagnostic.item_index}]`;
    default:
      return null;
  }
}

// Infer only plan dependencies. A trace does not prove which steps ran or wrote data.
function failureContext({trace, failure_observations}: DiagnosticRun) {
  if (!failure_observations.length) return [];
  const producers = new Map<string, {instance: string, port: string} | null>();
  const consumers = new Map<string, Set<string>>();
  for (const {instance, outputs} of trace.steps) {
    consumers.set(instance, new Set());
    for (const [port, artifact] of Object.entries(outputs)) {
      producers.set(artifact, producers.has(artifact) ? null : {instance, port});
    }
  }
  for (const {instance, inputs} of trace.steps) {
    for (const artifact of Object.values(inputs)) {
      const producer = producers.get(artifact);
      if (producer) consumers.get(producer.instance)!.add(instance);
    }
  }
  return trace.steps.flatMap(({instance, inputs}) => {
    const failures = failure_observations.filter(f => f.instance === instance);
    if (!failures.length) return [];
    const reachable = new Set([instance]);
    for (const source of reachable) {
      for (const target of consumers.get(source)!) reachable.add(target);
    }
    reachable.delete(instance);
    return [{
      instance,
      events: failures.map(f => ({
        event_id: f.event_id, edit_path: editPath(f),
        ...failurePrerequisite(f),
      })),
      inputs: Object.entries(inputs).map(([port, artifact]) => ({
        port, artifact, producer: producers.get(artifact) ?? null,
      })),
      dependent_steps: [...reachable],
    }];
  });
}

// Keep the identity of the actual authenticated read, including failed reads.
// Never copy arbitrary provider output, document bodies or receipts here.
export function diagnose(reply: NativeResponse, elapsed: number): NativeResponse {
  if (reply.status !== "available" && reply.status !== "observed") return reply;
  const base = { view: "diagnostics", read_elapsed_ms: Math.max(0, elapsed) };
  if (reply.action === "get_run") {
    const run = diagnosticRun.parse(reply.result);
    const next_action = run.status === "temporal_running" ? "observe_original_request"
      : run.status === "completed_owner_validation_observed" ? "review_deferred_ports_before_execution"
      : run.status === "completed_history_observed_owner_unverified" ? "inspect_receipt_and_verify_effect"
      : run.failure_observations.length && run.execution_children_initiated === 0
        ? "inspect_failed_operation_and_input" : "reconcile_original_run_and_effects_before_retry";
    return {...reply, result: {...run, ...base, failure_context: failureContext(run), next_action }};
  }
  if (reply.action === "get_operation") {
    const detail = operationDetail.parse(reply.result);
    const {operation: row, operation_readiness: state} = detail;
    const item = overview(row, state);
    const missing = [
      ...(!item.schema_pinned ? ["owner_schema"] : []),
      ...(item.route !== "pinned_in_trusted_catalog" ? ["route_pin"] : []),
      ...(item.start_mode === "not_assessed" ? ["native_start_mode"] : []),
    ];
    const next_action = missing.length ? "inspect_owner_export_and_installed_catalog"
      : item.start_mode === "unavailable" ? "no_native_start_for_this_revision"
      : item.start_mode === "installed_policy" ? "check_effect_policy_and_validate_inputs"
      : "inspect_schema_and_validate_inputs";
    return {...reply, result: {...base, ...item, ...commandScope(detail), ...routePrerequisite(item.operation), contract_hash: row.contract_hash,
      input_shape: detail.native_single_input?.shape ?? "not_assessed",
      structural_port_compatibility: detail.structural_port_compatibility ?? null,
      owner_schema_hash: row.owner_schema_hash, missing_or_unassessed: missing,
      next_action }};
  }
  if (reply.action !== "diagnostics") return reply;
  const checks = ["catalog", "temporal_configuration", "temporal_namespace_read"];
  const unresolved = checks.filter(check => reply.result[check] !== "verified");
  const configured = reply.result.effect_policy_configured;
  if (configured === false) unresolved.push("effect_policy");
  const next_action = unresolved[0] === "effect_policy" ? "configure_effect_policy_or_choose_pure"
    : unresolved.length ? "inspect_" + unresolved[0] : "inspect_operation_or_run";
  return {...reply, result: {...reply.result, ...base, unresolved, next_action,
    effect_policy: configured === true ? "configured_admission_not_assessed"
      : configured === false ? "not_configured" : "not_assessed" }};
}

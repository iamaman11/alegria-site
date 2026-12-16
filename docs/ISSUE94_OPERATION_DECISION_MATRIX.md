# Issue #94 — source-based candidate decision ledger

[Сверка #94 и #235 для этапа 1 плана #150](SITE_ARCHITECT_DOMAIN_MAP.md#как-выбрать-операцию-по-задаче-сайта)
доступна в существующей матрице, CLI и MCP. Числа в ранних разделах ниже относятся к соответствующим версиям каталога.

**Принятая предметная декомпозиция 28.11.2026:** [единая матрица операций](../app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json)
содержит точное соответствие всех 52 исходных строк проектным действиям
(29 KEEP, 12 SPLIT, 11 INTERNAL), 55 уникальных предложенных action IDs
и карту 22 исторических фаз. Три ранее открытые границы
— `load_verified_support_bundle`, `raw_knowledge_ingestion` и
`load_verified_support_bundle.refresh` — получили **source-reviewed решения**
без изменения количества публичных действий. Внешние inventory-пробелы
(PDF/file import и новые поставщики) остаются открытыми.
`python3 automation/check_site_architect_action_matrix.py` сверяет этот
read-only план с исходным Rust/source-аудитом. Это **не** runtime registry,
не решение о допуске эффектов и не утверждение, что 55 действий исполняются.
Нормативное решение — [Issue #94](https://github.com/iamaman11/alegria-site/issues/94).

## Текущая редакция · 07.12.2026 — этап 2

Действует нормативная редакция [#150](https://github.com/iamaman11/alegria-site/issues/150)
и принятая предметная модель #94. Число действий вычисляется из единственной
JSON-матрицы, а не задаётся квотой. Исторический ledger и решения ниже —
доказательства происхождения, не отдельный реестр и не актуальная
очерёдность. Универсальные Knowledge-операции KGEN-01/04/07 дополнены
KGEN-02 (`knowledge.schema.commit@1`) и KGEN-03
(`knowledge.schema.read@1`): неизменяемые версии, точный scoped read,
независимый Temporal Start и PG owner. Регистрация в матрице/экспорте не
означает установленную или live-приёмку; окончательный объём определяется
по мере предметного cutover, Gate A/B остаются в #150.

## Принято 06.12.2026 — расширение жизненного цикла сайта

Пользователь подтвердил расширение по [аудиту #94](https://github.com/iamaman11/alegria-site/issues/94#issuecomment-7447491017).
Единственная машиночитаемая матрица выше содержит 52 исторические строки
и 21 новую строку KEEP: 76 уникальных публичных действий. Три внутренних
маршрута в этот счёт не входят. Исторический source-ledger сохраняется
как доказательство первоначальных решений, не как второй реестр.
Новые строки пока Planned, только проектные порты; ни схемы DTO, ни
маршруты, ни готовность не выдумываются. Все реальные контракты определяются
только владельцами через существующий Operation<Input, Output, Failure>
и структурную V3 проверку. Полный выпуск требует всей принятой матрицы;
успешный #1342 остаётся доказательством прежней базы (55+3), не новым выпуском.
Сначала независимая приёмка всех 76, затем произвольная композиция.
Не добавлять отдельный runtime, дублирующий каталог, второй crawler/SERP
или параллельный план. Служебные команды MCP и расписания не считаются
предметными операциями.

## Финальный функциональный контроль · 06.12.2026

Пользователь подтвердил: 76 — согласованный рабочий объём, не искусственный
предел и не KPI. Не вводить новые action ID без доказанного отдельного
предметного результата/границы эффекта, не дублировать действующих владельцев.
Проверка исходных контрактов PR #182 выявила следующие обязательства:

- `planning_contracts::PlanningScopeV1`, `truth_domain::ValidatedSeoScope` и
  `VerifiedSupportScopeV1` содержат визовые поля. Для универсального сайта
  отделить общие site/tenant/locale identity от предметного профиля; сохранить
  строгие профильные инварианты, не заменять их произвольным JSON.
- `PlannedPageV1`, `PlannedBlueprintV1`, `SiteChangesV1` не содержат полного
  дизайн-контракта. Проверяемая версия дизайна, типизированные компоненты,
  адаптивность, языковые версии, canonical/hreflang, редиректы и retirement
  должны сохраняться/читаться и использоваться существующим Planning/CMS/Publishing.
- `RenderedReleaseFileV1.content: String` не является бинарным media manifest.
  Расширить Publishing типизированными текстовыми/бинарными артефактами с hash,
  MIME, размером, происхождением и revision; не передавать большие байты в History.
- `RawSourceCaptureV1` требует capture dispatch и source URL; доказать штатный
  импорт предоставленных пользователем файлов через существующий архив/регистрацию,
  включая извлечение из PDF и поддерживаемых офисных форматов. Не добавлять второй архив.
- `DataForSeoGoogleOrganicSearchInputV2` явно задаёт device/OS; проверить единый
  SERP контракт, сохранение сопоставимых наблюдений/coverage и отсутствие дублирования поиска.
- `VerifiedSupportResultV1` возвращает правила и поддержку в специализированном
  scope; проверить полноценный авторизованный поиск источников, фактов, правил,
  актуальности и lineage, а также reuse `site.state.read` / `knowledge.evidence.query`.
  `VerifiedTruthCommitReceiptV1` уже содержит demoted_rule_count; не вводить
  отдельный отзыв знаний без проверки этой существующей границы.
- GA4 report не доказывает instrumentation; нужен типизированный consent-aware
  профиль событий и измерения конверсий в существующем renderer. Браузерная
  проверка должна наблюдать фактические формы/CTA без произвольного JS и без
  неразрешённых внешних эффектов. Серверный приём заявок/commerce — только при
  явном продуктовом требовании, не фиктивная форма в статическом HTML.
- Generic MCP/CLI: импорт и чтение артефактов, Start/ValidateOnly, status/result,
  диагностика, receipt, безопасная отмена, история, расписания и уведомления;
  это пользовательское управление существующим Temporal, не новые предметные ID.

Каталог 58 маршрутов (#1342): 918577 байт. Исторический 1 MiB — локальная
защита чтения, не лимит Temporal/MCP. Единый агрегатный ресурсный бюджет
увеличен до 4 MiB с тестами прежней и новой границы; это предварительный
инженерный запас, не функциональное ограничение. Измерить реальный полный
каталог при сборке, сохранять точные schema/route/build/hash проверки и
индивидуальные DTO limits. Не дробить реестр и не урезать контракты.

Порядок #150: реализация и функциональная проверка этих обязательств в тех же
больших owner-срезах, затем полный комплект и индивидуальный Gate A для
фактической согласованной матрицы, потом Gate B. Ни одна запись Planned не
становится доступной без настоящих DTO, owner и доказательств. Внешние
подключения, установка и платные запросы не выполнялись.

## Demand DEM-01 / DEM-02 · 06.12.2026

Две новые декларации в существующем `dataforseo_contracts::demand`:
`DiscoverKeywordIdeasV1` и `QueryKeywordMetricsV1`. Нативные Input/Output/Failure
и V3 схемы через общий генератор DataForSEO; отдельные эффекты и AtMostOnce,
один владелец, общий scope/language validator. Всего 57 SourceDeclared,
19 Planned; это не InstalledContract и не допуск платного исполнения.
Границы Google Ads Keywords Data Standard: до 20 seed terms / 1000 explicit
keywords, до 80 символов в терме, до 20000 suggestions. Отсутствие данных
отличается от нуля, paid competition не является organic difficulty.
Точные ссылки: https://docs.dataforseo.com/v3/keywords_data/google_ads/keywords_for_keywords/task_post/
и https://docs.dataforseo.com/v3/keywords_data/google_ads/search_volume/task_post/.
Остаются реализация provider POST/GET в существующем клиенте, проверка
тарифов и календарного периода по фактической дате, расширение существующего
SQL admission/ledger и Temporal owner routing, хранение больших результатов
через типизированные artifact refs, replay/receipt и тесты. Не выдавать
новые декларации за работающие операции. Никаких paid calls.

## Demand provider wire · 06.12.2026

Официальные Standard endpoints подтверждены по Google Ads Keywords Data.
На странице тарифа поставщика указан $0.06 за задачу (не устаревшие $0.05
из JSON-примеров), Live $0.09. Standard обычно занимает 1–3 часа,
Live — секунды. Существующий SERP Activity ограничен 900 секундами;
не переносить это ограничение на demand и не вводить artificial sleep.
Выбор режима должен соответствовать интерактивной или пакетной работе;
Live допускается только с тем же durable one-POST fence (unknown outcome
не разрешает повторную оплату). Пока реализован чистый codec Standard.

`dataforseo_contracts::demand_wire`: фиксированные endpoints, exact
query/tag/path/UUID, полные календарные месяцы, проверка доступного периода
и operator tariff перед новым POST, Pending/Completed, бесплатный GET,
проверка количества строк, нормализация null/zero/spell/competition/CPC.
Общий decimal USD conversion используется и действующим SERP owner.
128 MiB — временный защитный предел сырого ответа, не допустимый размер
Temporal History; 20k suggestions и 48 месяцев требуют сохранения больших
результатов по ссылке. Измерить реальный максимальный ответ, не обрезать
данные. Схемы DTO остаются owner-native, matrix 57 declared/19 Planned.

Не подключать сеть, пока существующий paid SQL grant/ledger не расширен
по точным action IDs и пока владелец не поддерживает хранение и выдачу
артефактов. Codec не является authorization. Официальные источники:
https://dataforseo.com/pricing/keywords-data/google-ads
https://docs.dataforseo.com/v3/keywords_data/google_ads/keywords_for_keywords/task_get/
https://docs.dataforseo.com/v3/keywords_data/google_ads/search_volume/task_get/

## Demand immutable result transport · 06.12.2026

Shared paid runtime executes the same committed claim / record POST / GET /
confirm / reconstruct sequence for SERP and Demand. Both use the same fixed
HTTPS client. Demand's compiled operation output is now a compact typed
result with the immutable admission/dispatch locator, exact raw and normalized
byte lengths and BLAKE3 hashes. Full result remains in the existing SQL
receipt raw bytes and is reproducible with the checked codec. No raw bulk
payload in History. Raw storage cap 128 MiB applies only to Demand;
SERP remains at 4 MiB, small receipts at 512 KiB. No new table or privilege.
The locator is not a read authorization; authorized paged readback still
requires an exact owner entrypoint. Standard policy requires actual provider
availability/verified tariff; the native operator, worker routing, live
mode and release export are not yet enabled. No paid calls.

## Demand Temporal wiring · 06.12.2026

The existing native DataForSEO Workflow now distinguishes the two exact
Demand contracts from SERP, dispatches through the existing paid Activity,
and ignores stub wakeups for Demand. The independent operator verifies
typed command/port and reciprocal Histories using the same decoded contract.
Stub issue is denied for Demand. The Standard Activity uses a six-hour
schedule-to-close / 120-second start-to-close budget (provider task duration
normally 1–3 hours); Temporal retries only the durable GET after POST.
SERP retains its existing History-compatible options.
New POST requires both operator-owned
`DATAFORSEO_DEMAND_AVAILABLE_PERIOD_JSON` (typed from/through months) and
`DATAFORSEO_DEMAND_STANDARD_TASK_CEILING_USD_MICROS`; no implicit quote.
A missing configuration does not block reading previously posted evidence.
The configuration is deployment-owned and must be verified before use.
No Demand route is exported yet: authorized paged result readback, native
positive/negative Start/History tests, real-provider codec compatibility and
catalog export remain. No external paid effect or deployment was performed.

## Demand typed readback · 06.12.2026

The existing SQL evidence read function is shared by paid execution and
read-only owner retrieval. The local `--read-demand-result` command requires
exact checked invocation + archive locator + typed offset/limit (1–250 rows).
SQL enforces authenticated tenant and exact immutable command/dispatch.
The reader reconstructs the provider POST/GET result, verifies task, cost,
stored output and receipt bytes, normalized/raw hashes, and emits a typed
page in immutable provider order including missing requested terms. It
does not create an effect claim, use provider credentials or call HTTP.
This is owner-local readback, not a new product operation or a public MCP
route. Native SQL positive/negative read tests and end-to-end catalog/
MCP integration remain before acceptance. No deployment.

## Demand catalog / exact Start tests · 06.12.2026

Native DataForSEO export now contains SERP and both Demand contracts with
their exact distinct schemas and one existing owner queue. The release
assembler requires all source-declared operations (currently 57) plus 3
internal routes; Planned operations (19) remain explicitly unavailable,
not fabricated export entries. The canonical set check in native assembler
remains mandatory. Catalog shape alone is not runtime readiness.
The real PostgreSQL one-step reservation test now exercises both Demand
IDs, exact external command hashes, missing/mismatched hashes, unsupported
revision, nonpaid budget and excess request count. Native owner catalog
E2E checks the two additional exact contracts and schema fingerprints.
These are not full paid provider / single-node Temporal execution proofs.
No deployed catalog or permission change; no live billing.

## Demand native denial acceptance scenarios · 06.12.2026

The existing physical Temporal/PostgreSQL DataForSEO E2E now contains two
independent demand Starts with real compiled contracts, exact one-use
grant, real ValidateOnly and effect Child histories, independently verified
operator admission, then a typed budget denial before POST (missing trusted
tariff/period). Both children are replayed from the server Histories.
The ordinary E2E uses invalid credentials and explicitly removes all demand
tariff/period configuration. The authorized live SERP case skips the two
Demand cases and cannot expand the approved billing scope. Positive paid
completion and paged readback still need dedicated proof; do not mark
these denial scenarios as full Gate A. Existing SERP fixture uses the same
single-node factory; no second test harness or provider fallback.

## Demand positive offline receipt tests · 06.12.2026

Both Demand actions have a positive disposable PostgreSQL lifecycle test
using distinct approved exact one-use Start grants and the same isolated
roles: wrong operation denied, single attempt, unknown never repeats POST,
recorded task GET-only, final cost checked, immutable confirmation and
same-tenant readback. A >4 MiB synthetic result proves the expanded
Demand storage bound while SERP retains its original limit. This is SQL
fixture data only, not a provider response or completed Temporal Start.
The real paid executor's typed reconstruction and page reader have
positive unit fixtures for both endpoints, zero/unavailable/missing rows,
end of pagination, altered receipt/cost and partial evidence. Incomplete
stored evidence is now Evidence rather than Pending. No fake production
provider transport, no paid calls, no deployed routes.
The opt-in physical test `live_paid_demand_standard_and_typed_readback`
selects exactly one operation using `CI_DATAFORSEO_DEMAND_OPERATION` (the
unversioned exact operation ID), requires `CI_DATAFORSEO_PAID_AUTHORIZED=true`
and a private `CI_DATAFORSEO_PAID_CREDENTIALS_FILE`, operator-confirmed
`CI_DATAFORSEO_DEMAND_AVAILABLE_PERIOD_JSON` and
`CI_DATAFORSEO_DEMAND_STANDARD_TASK_CEILING_USD_MICROS` (60,000..100,000).
Its public fixture query is "kitchen remodeling"; it admits one Standard task,
never the other Demand or SERP task. It checks actual Child/parent results,
SQL task and receipt, both History replays, and installed typed paged readback
from the actual Child invocation, including tamper denial. This ignored test
must not run in ordinary CI or without explicit authorization. A timeout is
not permission to resubmit. Positive actual provider/Temporal completion remains before full acceptance;
test compilation is not evidence of a paid run.

### Live and Standard execution

Both Demand operations now bind their execution method into the typed
request and exact approved command bytes. Standard is the default;
`target.mode="live"` explicitly selects the official Live endpoint.
The operator must configure the corresponding verified tariff
(`DATAFORSEO_DEMAND_STANDARD_TASK_CEILING_USD_MICROS` or
`DATAFORSEO_DEMAND_LIVE_TASK_CEILING_USD_MICROS`) and available period.
The published Standard/Live prices checked on 2026-12-06 are
$0.06/$0.09 per task, not authorization or a guaranteed account quote
(https://dataforseo.com/pricing/keywords-data/google-ads).
Live POST stores the entire response in the existing immutable task
ledger before finalizing the compact result. Recovery uses those exact
bytes; no GET, repeat POST or automatic Standard fallback. The same
128 MiB bounded raw evidence limit applies to Demand POST/result;
SERP retains its 4 MiB SQL bound and Standard POST its 64 KiB wire bound.
Live HTTP has a 90-second deadline inside the existing 120-second
activity attempt; unconfirmed POST remains OutcomeUnknown. The account
Live request rate limit is provider-owned (12/min), not a new local
retry or wait mechanism. Unit and disposable SQL tests cover both
methods, exact costs, raw equality and local restart reconstruction.
The separate ignored `live_paid_demand_live_and_typed_readback` test
requires the same explicit authorization and operation selection as
Standard, but `CI_DATAFORSEO_DEMAND_LIVE_TASK_CEILING_USD_MICROS`
(90,000..100,000) instead. No real paid acceptance is asserted.

### User-facing Demand page read

The existing tenant-bound read-only Unix operator now accepts the exact
`DemandRunPageRequestV1` (canonical_run_id, demand_page {offset, limit}) via
the same protected socket/file bridge. The local MCP exposes
`site_architect_read_demand`; no caller-supplied command, admission, tenant,
provider endpoint or credentials. Only one completed independent DEM-01/02
run is supported. It reconstructs the exact native parent and both Child
Histories, binds the independently stored SQL receipt to the Child result,
and uses the shared typed Demand verifier. Deployment must explicitly grant
the existing isolated read-only operator SQL LOGIN EXECUTE on
`pipeline.read_dataforseo_paid_evidence_v2(uuid,bytea,text)` (no table or
paid mutation privileges). No new SQL grant is made by this commit.
The existing 64 KiB reply budget is retained; request fewer rows if needed.
The separate status tool remains redacted and does not expose provider data.
This path needs compiled and physical verification, including real provider
completion, before claiming deployed readiness.

## Приоритет индивидуальной приёмки · 03.12.2026

По решению пользователя и [основному плану #150](https://github.com/iamaman11/alegria-site/issues/150):
сначала **55/55 самостоятельных операций**, затем приёмка произвольной
совместимой DAG-композиции. Одиночный запуск использует один узел штатного
Temporal. Типизированные независимые входы либо ранее полученные допустимые
проверяемые артефакты не требуют повторного запуска других действий.
Цепочки в тестах не являются обязательными маршрутами; достоверность,
полномочия и реальные эффекты остаются обязательными.

ED-05 `editorial.pii.redact@1` — самостоятельный pure контракт
`editorial.content_for_redaction@1` → `editorial.redacted_content@1` на
обычных owner-портах `input`/ `output`. Он использует существующий
`sanitize_text`, ограничивает вход и выход 64 KiB, возвращает признак
изменения и явное ограничение покрытия (email, phone, labeled passport
patterns). Не гарантирует полную анонимизацию, отсутствие PII или
пригодность к публикации. Source declaration и E2E fixture не означают
live acceptance.

ED-04a `editorial.content_contract.validate@1` — самостоятельная проверка
явного списка обязательных ролей страницы и переданного контентного
контракта. Использует существующий `seo_domain::content_contract` без
подмены исторических контрактов. Обязательные роли не могут быть объявлены
необязательными флагами черновика. Выход — условная структурная оценка,
недостающие роли и диагностические нарушения; источник доказательств
`caller_supplied`. Не аутентифицирует ссылки на знания, не разрешает
CMS/release и не утверждает универсальность всех исторических политик
контента. Установленный owner и индивидуальная приёмка проверяются отдельно.

ED-04b `editorial.draft_quality.validate@1` — самостоятельная условная
оценка качества переданного черновика по явному профилю
`existing_typed_editorial` с существующим `seo_domain::draft_quality`.
Обязательные роли и локаль задаются явно; проверяются источники,
рендеринг и полнота по правилам этого профиля. Выход содержит диагностику,
условный статус и `caller_supplied` evidence basis; не подтверждает
подлинность источников, универсальность исторических правил или право
публиковать. Внешний вход допустим без запуска ED-04a либо других действий.

ED-05 `editorial.page_admissibility.check@1` — самостоятельная условная
оценка страницы с конкретным ключом и идентификатором редакции, явными
ролями, переданными данными поддержки, состоянием и оценками ED-04a/b.
Использует существующий `seo_domain::page_readiness` и блокирует отрицательные
или внутренне противоречивые оценки. Для Gate A это единый строгий owner DTO,
а не обязательные предшествующие вызовы. Результат `conditionally_eligible`
или `blocked`/`retired` сохраняет `caller_supplied` evidence basis.
Идентификатор редакции — указанный клиентом, не доказательство привязки
оценок к хешу редакции; подлинность/свежесть доказательств, авторизация CMS
и допуск к выпуску должны проверяться соответствующими владельцами.
Историческая семантика page_readiness не объявляется универсальной.

ED-01 `editorial.draft.assemble@1` — самостоятельная сборка плана
черновика из явного брифа, шаблонов, обязательных ссылок и переданной
поддержки. Переиспользует `seo_domain::editorial::planned_content_blocks`,
не запускает LLM, не подставляет исторический шаблон страницы вместо
явного брифа. Недостающие обязательные роли диагностируются; устаревшие,
пустые и неприменимые записи исключаются, дублирующиеся идентификаторы
отклоняются. Выход — условный план и кандидатная поддержка, а не
утверждённый черновик или доверенная выдача знаний. Историческая политика
сопоставления ролей остаётся явным ограничением. Объединённый строгий DTO
для индивидуального Gate A; проверка композиции после индивидуальной приёмки.

ED-03 `editorial.draft.normalize@1` — самостоятельная канонизация формы
существующего типизированного черновика (`editorial.draft@1` →
`editorial.revision@1`). Нормализует CRLF/CR, порядок блоков по секциям и
их тип через существующий `block_type_for_role`; проверяет точное
соответствие тела, секций, блоков, ссылок и обязательности. Не дополняет
пропущенный текст, не создаёт ссылки на доказательства и не меняет
исходные цитаты, claims или traceability. Результат несёт BLAKE3 именно
тела, а не идентификатор утверждённой CMS-редакции; evidence basis —
`caller_supplied`. Канонический формат тела соответствует существующей
typed editorial QA. Произвольный Markdown, не соответствующий секциям,
отклоняется, а не молча переписывается. Проверка качества, PII и CMS —
отдельные действия; исторические replay-контракты не меняются.

ED-02 — **source declarations only** (исполняемые владельцы ещё не
подключены): `editorial.draft.generate@1` — явный LLM provider/model,
scope, assembly и ограничения запроса, эффект `editorial.provider.generate`,
AtMostOnce; `editorial.draft.submit_manual@1` — типизированный ответ,
локатор конкретного задания и исходного SHA-256, PostgreSQL owner,
Idempotent. Оба контракта возвращают тот же строгий `editorial.draft@1`,
что ED-03 принимает. Параметрический preflight проверяет scope, bounds,
согласованность assembly, форму ответа; не аутентифицирует ни tenant, ни
источники, ни исполнителя. Локальный бюджет — граница входа, не допуск
расходов. Исторический provider adapter пока допускает retries/fallback;
его нельзя подключать к AtMostOnce без отдельной нативной защиты и
реального контроля стоимости/лимита. Существующий manual_llm_queue
требует привязки к авторизованному tenant, History и доказуемому receipt.
Нет route, ValidateOnly Child, Start, paid calls, PG writes или приёмки
ED-02 на основании этих объявлений. Не регистрировать в pure owner.

ED-02 adapter preparation: общий renderer для typed manual response и
provider wire, без повторного JSON-декодирования уже типизированного ответа.
Конвертер существующего candidate в точный `editorial.draft@1` проверяет
request/run identity, план секций, ссылки и цитаты по существующей
предметной политике, затем каноническую форму. Не создаёт недостающую
schema markup или доказательство authority. В существующей ручной очереди
повторный submit и readback проверяют сохранённый completion envelope;
UPDATE обязан затронуть ровно одну pending-запись. Новый native bridge
не предоставляет доступ к SQL или LLM; задача, tenant, History, admission
и receipt ещё должны быть связаны исполняемым владельцем. Исторический
manual_llm_jobs не имеет собственного tenant_id; нельзя считать его
автоматически готовым для нового effect owner.

ED-02 PostgreSQL task ownership: additive migration
`20261203_0003_manual_editorial_native_task_ownership.sql` keeps the
existing manual_llm_jobs inbox and gives native tasks a separate storage
discriminator (not a new operation ID), tenant/run/context/issuer identity,
RLS, immutable request, exact PostgreSQL SHA-256 and one task per run/page.
Independent restricted task issuer checks a live existing business root;
no historical tenant backfill. Legacy editorial/truth queries retain their
old discriminator; tenant-bound roles do not inherit unassigned jobs.
Native mutation/completion is intentionally closed until the real admitted
ED-02 submission owner is connected. Issuance validates the outer task
envelope only; not source verification or authenticated user approval.
Real native LOGIN fixture covers tenant isolation, duplicate issuance,
changed request, direct mutation, truncate and revoked root.
No role grants or deployment created by the migration.

ED-02 wire preparation: exact owner descriptors for both effect contracts
use the same schema generator as pure operations, but are excluded from
the pure worker catalog. Bounded typed request decoding checks the actual
execution scope supplied by the future owner, not the task-issuance run.
Candidate conversion pins expected provider/model and reuses the existing
QA rendering/ledger policy to reject coherent-but-forged text; absence of
schema markup or truth snapshot is still a QA blocker, not draft approval.
Full canonical draft bytes and existing owner BLAKE3 content hash support
durable exact result readback; not a new identity algorithm or authority.
Tests check descriptor parity, no pure dispatch, exact whole-artifact hash,
unknown fields, scope mismatch and forged rendering. Real submission
transaction/History admission and provider execution remain open.

ED-02 PostgreSQL completion capability (source, pending CI): migration
`20261203_0004_manual_editorial_native_completion.sql` reuses existing
one-step grant/approval and independently attested parent. An approved
single manual input with one PG effect and zero provider/charge budget is
not an authenticated HTML snapshot. Private transaction checks tenant,
distinct origin and submission roots, parent SHA-256, exact admitted
input bytes, active authorization on first write, task fingerprint and
full result bytes. Existing inbox row stores completion identity and receipt;
exact replay is readback, altered input/output conflicts. No new table,
automatic grants or installed route. SQL fixture uses real PG and distinct
LOGINs with explicitly synthetic parent governance; NOT Temporal child
History or typed renderer acceptance. Future Activity must independently
attest child History, compare the actual sealed BLAKE3 grant/input hashes
and render/verify the typed draft before invoking this capability.
Origin must remain active on first completion; no expiry bypass.

ED-02 renderer layer extraction: moved the existing deterministic
candidate builder, typed claim overlay, native manual adapter and metadata
validation into `seo_steps::editorial_renderer`. Legacy provider/queue
paths reuse these functions. FAQ and historical schema.org serialization
remain in the existing owner JSON codec; no additional JSON exemption,
HTTP client, SQL connection or provider dependency in the shared renderer.
This prepares the PG owner to use the same typed renderer rather than
importing the infrastructure/provider crate. No Activity or completion
authority installed in this extraction. Legacy placeholder markup is
retained only for historical deterministic output, not native approval.

## Основа siteArchitect для развития проекта

```mermaid
flowchart TD
    S["Сайт → локаль → раздел → страница → CMS-ревизия"]
    A["Матрица → область → действие@ревизия"]
    O["Владелец → Rust DTO → OperationContract"]
    R["Рецепт → узлы → порты → ExecutionPlan"]
    T["Temporal V2 → ValidateOnly → Owner Child → квитанция"]
    D["run_id → родительская History → шаги → источники входов"]
    S -->|"сценарий для страницы"| R
    A -->|"OperationRef"| O
    O -->|"типы и ревизии портов"| R
    R -->|"зафиксированный план"| T
    T -->|"проверенное чтение истории"| D
```

| Граница | Владелец и стабильная связь |
| --- | --- |
| Предметная иерархия | Матрица связывает область и решение с `OperationRef { id, revision }`. Карточка исполнения берётся из каталога по той же паре. |
| Контракт операции | Rust-владелец задаёт `Input`, `Output`, `Failure`, именованные порты, ревизии артефактов, эффекты, идемпотентность и инвалидацию. Схема DTO и отпечаток контракта проверяются по коду владельца. |
| Композиция | `SiteRecipe` связывает внешние артефакты и выходы производителей. `ExecutionPlan` фиксирует граф и контракты в `plan_hash`. `recipe_hash` дополнительно привязывает параметры. |
| Исполнение | `OperationDagMachine` определяет порядок, допустимые волны и привязку результатов. Один узел использует тот же протокол, что и сценарий. Независимые права на эффекты проверяются владельцами. |
| Диагностика | Оператор связывает `run_id` с `plan_hash` и родительским Temporal Run ID. Для завершённого графа чтение повторно собирает квитанцию из проверенных результатов Child через тот же `OperationDagMachine`. `trace` показывает ревизию операции, Child Workflow/Run ID, входные зависимости и хеш квитанции. |

При добавлении действия начинайте со строки матрицы и существующего владельца.
Несовместимое изменение DTO, значения порта или смысла операции оформляйте
новой ревизией соответствующего контракта. Проверьте отдельно запуск одного
узла, совместимую связь в DAG и отказ при неверной версии входа. Для действий
с эффектом приёмка также включает доверенный маршрут, независимый допуск и
проверяемую квитанцию владельца. Команды и правила проверки находятся в
[playbook операций](../automation/NEW_OPERATION_PLAYBOOK.md) и
[операторском runbook](OPS_SITE_ARCHITECT_OPERATOR_V1.md).

## Рабочая схема архитектора сайта

`cli_tools site-architect tools` и MCP `site_architect_tools` возвращают один обзор.
В `matrix.areas` дерево организовано по назначению: получение источников,
извлечение, Truth, Knowledge, планирование сайта, редактура, CMS-ревью и выпуск.
У каждой строки есть решение KEEP/SPLIT/INTERNAL и ссылки на действия по точной
паре `id + revision`. Общий поиск кандидатов виден из двух разделов и имеет
одну карточку в `matrix.actions`. Внутренние строки не предоставляют действий.

| Статус в матрице | Где смотреть типы и что уже можно проверить |
| --- | --- |
| `planned` | `proposed_ports` описывает проектные именованные входы и выходы. У каждого порта есть тип артефакта и ревизия. Владелец сверяет их с реальными данными перед реализацией. |
| `source_declared` | `declaration` ведёт к реализации Rust-контракта с конкретными типами входа, результата и ошибки. В текущем каталоге исполнения эта ревизия отсутствует. |
| `installed_contract` | В `operations` по той же паре находятся фактические порты, настройки, эффекты, идемпотентность и условия запуска. Индивидуальная команда `operation` раскрывает карточку. Допуск и факт исполнения подтверждаются в конкретном запуске. |

**Подключение следующей операции.** Выбрать строку матрицы, согласовать портовые
типы с её производителями и потребителями. В модуле владельца реализовать
`Operation::{Input, Output, Failure}` и `contract()`. Задать схему параметров,
эффекты, идемпотентность и инвалидируемые результаты. Заменить проектные порты
ссылкой на объявление в `declared_rust_contracts`. Зарегистрировать контракт
через существующий каталог владельцев. Рецепт ссылается на тот же ID и ревизию.
Схема и установка сами по себе не дают права на сетевые вызовы, запись или выпуск.

**Целевой рабочий цикл.** Архитектор переходит между деревом сайта (страница и
ревизия), графом сценария (действие, настройки, данные) и конкретным запуском
(узел, попытка, результат или типизированная причина). Для отдельного шага нужны
выбор версии входа, проверка настроек и совместимости, проба на одной странице и
просмотр фактического выхода. Для сценария — запуск до выбранного узла, продолжение
с сохранённого артефакта, варианты от одной точки и сравнение по покрытию,
доказательствам, дублям и навигации. Перед пересчётом видны затронутые результаты
и внешние эффекты. Архитектор принимает просмотренную ревизию и отдельно запускает
выпуск. Эта поставка даёт общую матрицу для цикла; статус каждой дальнейшей
возможности определяется её собственным работающим путём.

### Закрытие трёх legacy phase disposition gaps (28.11.2026)

| Legacy phase | Решение по исходному коду | Связь с предложенными действиями |
| --- | --- | --- |
| `load_verified_support_bundle` | Исходная загрузка уже подтверждённых правил из PostgreSQL с проверкой контекста, scope и applicant profile. Публичная функция — одна типизированная операция чтения; запись run-scoped snapshot остаётся делом владельца. | `KN-02c` → **проектный** `knowledge.verified_rules.load@1` |
| `raw_knowledge_ingestion` | Историческая составная Activity, а не самостоятельная пользовательская операция. Реальный код читает готовые `raw.sections`, регистрирует source/context, вызывает extraction, сохраняет кандидатов, валидирует/адъюдицирует, при подтверждении может записать Verified Truth и проверяет projection barrier. В новом пути эти обязанности должны принадлежать соответствующим отдельным владельцам с их границами прав. | `ACQ-07`, `EX-04`, `TR-05`, `TR-06`, `TR-07`; покрытие **по функциям**, не утверждение о пяти установленных маршрутах |
| `load_verified_support_bundle.refresh` | Повторный вызов того же PostgreSQL reader после изменения Truth. Событие инвалидации и порядок повторного вызова — Temporal runtime, отдельное действие `refresh` не нужно. | Тот же `KN-02c` → `knowledge.verified_rules.load@1` |

Source evidence: `seo_application/src/scenario/{initial_phase,planning_phase}.rs`,
`infrastructure/src/adapters/sqlx_seo_adapter/verified_support.rs`,
`infrastructure/src/adapters/raw_crawl_adapter/{raw_section_ingestion,truth_candidate_persistence}.rs`,
`services/temporal/src/activities/registry/mod_registry_impl.rs` (все под `app/rust`).
Все три решения представлены в проверяемом поле
`legacy_phase_dispositions` JSON-манифеста. **Ни один из предложенных здесь
контрактов не становится `ready` автоматически**; `raw_knowledge_ingestion`
должен остаться только историческим compat/drain-путём до подтверждённой
замены. Source-audit продолжает фиксировать 52 строки / 55 проектных IDs /
22 legacy phases; нового публичного шага эта сверка не создала.

Decision baseline: Draft PR #95 at `851c3fa`, reconciled with canonical [Issue #94 §6.3](https://github.com/iamaman11/alegria-site/issues/94).
Latest fully green exact-SHA PR CI checked for this ledger:
[`d472c4b`](https://github.com/iamaman11/alegria-site/actions/runs/46077079856)
(40 successful jobs, 8 skipped, 0 failed). This CI result verifies the
selected tests on that SHA; it is **not** per-candidate acceptance or a
production deployment.
The full current runtime Activity inventory is generated **directly from Rust** by
`python3 automation/audit_operation_inventory.py --format json`. The legacy
22 phases are generated separately from `SeoPhaseKey` and never become the
normative operation set.

This is an **audit ledger, not a runtime registry**. Decision = proposed
KEEP/MERGE/SPLIT/INTERNAL classification; it does not mean an independent typed
operation was implemented or accepted. Owner is a rule owner or the specific
remaining mixed boundary. Effects include the current Activity/transport
effects, not an authorization grant. `TBD` remains deliberately unresolved.
Reachability denotes source call-site family, not deployed runtime observation.
Paths are repository-relative and checked by the audit script.

## Приёмка по доказательствам (текущий срез Draft PR #95)

### Цель siteArchitect: все пользовательские операции, а не пять демонстраций

Решение владельца проекта от 27.11.2026: единое имя продукта —
**siteArchitect**; любой предметный шаг, пригодный для пользователя, должен
быть независимо доступен для выбора, полного typed authoring, ValidateOnly,
разрешённого Temporal Start, статуса, диагностики и получения результата.
Произвольная композиция должна пользоваться **тем же** проверенным DAG,
а не новым прямым RPC к PostgreSQL, Qdrant, Neo4j или поставщику данных.

Минимальные независимо выбираемые внешние действия: `dataforseo.google_organic.search@2`
(получить SERP по ключевому запросу) и `web.public_page.fetch@1` (скачать
публичную HTTPS-страницу). В текущем коде есть их строго типизированные
контракты, но **нет двух принятых живых владельцев**: DataForSEO ограничен
HTTP fixture, web fetch не установлен как разрешённый Temporal owner. До
подтверждённого одиночного E2E и авторизованного Start статус — `needs_adapter`,
не `ready`; прямое исполнение через общий MCP недопустимо.

В базовой матрице **41 потенциально пользовательская строка** (29 KEEP +
12 SPLIT) и **11 INTERNAL**, которые не следует искусственно превращать в
видимые инструменты. SPLIT может дать несколько новых независимых контрактов,
поэтому конечное количество настоящих пользовательских операций уточняется
по реализованным owner boundaries, а не объявляется равным 41 или 52 заранее.
Обязательная цель — покрыть **каждую** из 41 строк реальными готовыми
контрактами (или документированным отказом от первоначальной классификации),
не считать пять pure-операций завершением программы.

Для каждого исполняемого контракта необходимы: точные Rust Input/Output/Failure
DTO и структурный owner-issued schema descriptor; независимые owner build,
deployment/readiness и `ValidateOnly`; one-step Temporal History, tenant/ACL,
budget и effect admission; реальный typed owner receipt и source attestation
там, где есть внешние эффекты; успешный/отрицательный E2E и replay на точном
SHA. Только после этого siteArchitect может показывать статус **готово к
исполнению**. Предварительный каталог и structural preview не равны работе.

До прохождения этой приёмки показатели остаются фактическими: пять
установленных pure-операций, отдельные пока не установленные owner-only контракты,
**0/52 fully accepted**. Переименование интерфейса не изменяет ни эти
числа, ни сохранённые Temporal History или SQL authority identities.

### Фактический CI-бюджет и безопасная граница миграции

На exact-SHA `d472c4b` обязательный PR CI прошёл за **351 с (5:51)**;
цель **1–3 минуты пока не достигнута**. После ускорения Rust `verify`
критический путь проходит через исторический `rust-e2e-legacy-binaries`
(226 с, из них 194 с Cargo build), native Temporal harness (189 с)
и зависящий от них реальный legacy E2E (81 с). Три старых бинарника
собираются **одним** Cargo invocation: простое разнесение их по jobs
повторно скомпилирует общие зависимости и не является подтверждённым
ускорением.

`temporal_worker` пока содержит действующие legacy Activity с прямыми
зависимостями от PostgreSQL, Qdrant и Neo4j; новый generic
`temporal_orchestrator` уже отделён от этих провайдеров по умолчанию.
Следующая оптимизация требует переноса конкретных Activity к их
владельцам с сохранением старых Workflow Types и зарегистрированных
Activity до доказанного replay прежних History. Принимать такой перенос
можно только по exact-SHA independent owner build/ValidateOnly, реальным
Temporal E2E/replay, tenant/ACL/effect отказам и замеру *полного* PR CI
до/после. Исторический Worker остаётся совместимым, пока это не доказано.

### Дополнительный owner-local срез (полная приёмка всё ещё ожидается)

В независимых предметных модулях подготовлены **13 отдельных pure-контрактов**
для кандидатов матрицы. Они не добавлены в пользовательский каталог
siteArchitect, пока нет доказанного владельцем исполняемого пути. Этот
перечень показывает продвижение по source-level разработке, **не 13 новых
работающих кнопок**:

| Строка | Версионированная операция | Граница владельца |
| --- | --- | --- |
| ACQ-01 | `acquisition.classify_source_page@1` | `acquisition` |
| ACQ-02 | `acquisition.evaluate_dom_blocks@1` | `acquisition` |
| EX-04 | `seo_steps.extract_procedural_rules@1` | `seo_steps` |
| EX-07 split A | `semantic.seo_signals@1` | `seo_signal_extraction` |
| EX-07 split B | `semantic.commercial_signals@1` | `commercial_signal_extraction` |
| TR-02 | `truth.judge_completeness@1` | `truth_domain` |
| TR-03 | `truth.detect_contradictions@1` | `truth_domain` |
| PL-02 | `seo_steps.normalize_serp_queries@1` | `seo_steps` |
| PL-03 | `seo_steps.build_seo_opportunities@1` | `seo_steps` |
| ED-04a | `ValidateContentContract` | `seo_domain` |
| ED-04b | `ValidateDraftQuality` | `seo_domain` |
| PUB-02 | `ValidateRenderPreview` | `seo_domain` |
| PUB-04 | `DetectRebuildImpact` | `seo_domain` |

Для ACQ-01/02 добавлен изолированный, **opt-in** native Temporal пакет
`temporal_acquisition_pure`, фиксированная очередь
`alegria-acquisition-pure-owner-v1` и два отдельных Workflow Types
`AlegriaOwnerValidateV1Workflow`/`AlegriaOwnerOperationV1Workflow`.
Выпуск worker binary не создаёт сам по себе trusted deployment route в
generic DAG parent; нельзя обходить issuer, tenant, бюджет или owner History.
До появления независимой проверки Temporal History предыдущего Child этот
Worker **отклоняет Produced-входы**, даже при согласованных локальных hash;
текущий исходный срез пригоден только для External-артефактов с отдельно
организованным admission. Источник URL/документа сам по себе не аттестован.
Следующий физический срез CI добавляет opt-in тест
`acquisition_native_v2_both_independent_one_step_operations_and_replay`:
два отдельных one-node старта на подлинном Temporal 1.32/PostgreSQL 18,
независимые ValidateOnly и owner Child, V3-структурный root-owned каталог,
типизированные результаты, негативный неизвестный DTO-параметр и native
SDK replay captured server History на собственном exact-SHA бинарнике.
До успешного прогона и отдельной tenant/issuer аттестации это **не** новый
принятый пользовательский инструмент и не production-ready маршрут.
Нативные server History, активный Build-ID, индивидуальные приемочные
прогоны и пользовательская регистрация для этих 13 операций **отсутствуют**.
`SPLIT` не закрыт чистой половиной, когда в исходной операции остаются
внешние эффекты. Цель — покрыть каждую релевантную строку, а не остановиться
на этом source-only срезе.
Отдельная ACQ-02 возвращает только *сырые оценки блоков*: в исходном
`extraction_prelude` запрет структурного извлечения из ACQ-01 дополнительно
сбрасывает `allow_extraction` у **всех** блоков. Композиция, в которой
положительный ответ ACQ-02 обходил бы page-level gate, недопустима.

В PR #96 `acquisition.prepare_entity_span_input@1` объединяет эти проверки
для одного переданного блока. Его выход и вход `semantic.entity_spans@1`
используют общий Rust-контракт `semantic.entity_span_input@1`. Далее
`semantic.canonicalize_mentions@1` принимает результат извлечения. Нативный
сценарий V2 сверяет обе связи по истории Temporal и читает три шага по
одному `run_id`. [Порты и настройки воркеров](OPS_SITE_ARCHITECT_OPERATOR_V1.md#связка-acquisition-и-семантики)

### Новая проверяемая структурная граница (после исходного baseline)

Новый owner-local код `seo_application::operation_adapter::owner_dto_schema`
генерирует JSON Schema draft 2020-12 **непосредственно из Rust DTO** пяти
`semantic.*` операций из `JsonSchema` derives. Генератор явно использует
`SchemaSettings::draft2020_12().for_deserialize()` для фактического входного
Serde wire (`Input`) и `for_serialize()` для выходного wire (`Output`):
расхождения `rename`/`skip_serializing` нельзя маскировать общей схемой.
Для этих пяти безошибочных pure-операций доменный `Failure = Infallible`:
структурная wire-схема Failure — логическое `false`, что не выдумывает
несуществующий сериализуемый error payload. Rust-регрессии проверяют
изменение дескриптора при смене типа поля, `Option` или enum-варианта,
а также вложенные структуры и реальные `serde`-имена. **Это пока только
пять конкретных owner DTO, не все 52 строки матрицы.**

`operation_protocol::owner_schema_v3` сохраняет owner DTO descriptors как
ограниченные по размеру, версионированные байты; проверяет идентичности,
порты, целостность pin/fingerprint, а для JSON Schema направляет строго
ограниченную проверку в `owner_schema_json`. Для **Protobuf
FileDescriptorSet** ядро сохраняет только непрозрачные байты — никаких
`prost`/`prost-types` зависимостей у `operation_protocol` нет. Реальная
декодировка Protobuf descriptor и отказ на повреждённые/пустые наборы
выполняется **при доверенной установке** в `trusted_owner_catalog`, а не
транзитивно через все domain crates. Это проверка корректности границы IDL,
**не доказательство соответствия чужих дескрипторов их настоящим DTO**.
Независимая установка
версионированных схем доступна в `trusted_owner_catalog` из доверенного
root-owned каталога, а входной self-sealed pin сверяется с установленным.
Для `schema_revision=3` эффектные owner routes требуют собственного
`owner_schema`, а отдельные `schema_entries` предназначены только для
бесэффектных pure-контрактов. Чистым операциям не создаётся фиктивная
эффектная Temporal Child Route. Записанный в trusted catalog `build_id`
должен быть дополнительно подтверждён как идентичность действительно
запущенного owner Worker; один правильный SHA-подобный текст сам по себе
не удостоверяет запущенный бинарник. Параметр `parameter_schema` siteArchitect
не эквивалентен полной owner DTO-схеме и не выдаёт admission.

Новый opt-in `AlegriaPureOperationDagV3Workflow` / `alegria-pure-dag-v5`
фиксирует в immutable Temporal Start input версионированные структурные
схемы запрошенных pure-операций и перед исполнением сравнивает их с
owner-generated DTO схемами **из скомпилированного владельца**.
Существующие V3/V4 Workflow Types, очереди и V2 fingerprints сохраняются.
Источник authority для V5 pure — linked owner implementation; конфигурация
каталога эффектных owner и их внешний issuer остаются отдельной границей.

Успешный full CI на `d472c4b` подтверждает выбранные CI-тесты на этом SHA,
включая заявленные native Temporal E2E/replay suites. Но это **не**
индивидуальная аттестация всех кандидатов: source-level Python/mutation gates
сами по себе не доказывают серверную History, а локально записанная
History **не заменяет replay исторической production History**.

Нельзя изменять показатель `0/52`, пока для каждой конкретной строки
не приложены индивидуальные source, native Temporal и owner receipt
evidence, включая негативные эффекты и отказ при чужом tenant.

В этой таблице **52 предварительных кандидата** (29 KEEP, 12 SPLIT,
11 INTERNAL), но **не 52 принятые самостоятельные операции**. Полный
машинно-читаемый source-audit, включая отдельную строку и степень проверки
для каждого кандидата:

```bash
python3 automation/audit_operation_inventory.py --format summary
python3 automation/audit_operation_inventory.py --format readiness
python3 automation/audit_operation_inventory.py --format json
```

Нельзя отождествлять число кандидатов с 73 Temporal Activity endpoints,
22 историческими `SeoPhaseKey` или пятью *уже установленными* pure-контрактами
`semantic.*`. Их исходные Rust `Operation`-контракты привязаны к
`seo_application::operation_adapter::semantic_extraction_registry`; пять
отдельных one-node DAG unit tests проверяют прямой typed-вызов каждого
контракта и отказ на чужой scope/неверный payload/schema. Это **проверка
пути по исходникам и unit-тесты**, не подтверждённый production Temporal E2E.

`ACQ-01` и `ACQ-02` дополнительно выделены в `acquisition::operations` как
строгие типизированные *owner-only* pure-контракты: DTO не изменяют
десериализацию исторических Temporal V1 payload. **Они не включены** в
`semantic_extraction_registry`, siteArchitect или пользовательский Temporal
исполнитель и потому не прибавляются к пяти установленным операциям.
Для `EX-03` исполнена только pure-часть SPLIT, не внешний Qdrant enrichment.

| Доказательство | Уровень, который оно подтверждает | Текущий статус |
| --- | --- | --- |
| Строка матрицы, исходный owner и классификация | Source inventory | 52/52 записаны; финальные границы не утверждены |
| Rust typed `Input`/`Output`/`Failure`, versioned `Operation::contract` | Source-level owner contract; **компиляция требует CI** | 5 `semantic.*` + 13 owner-only (включая 2 ACQ); не все 52 |
| Доверенная регистрация и однозначный исполнитель | Source-level installed/dispatch | 5 `semantic.*`; новые 13 — нет |
| Независимый one-node вызов и отрицательные случаи | Unit tests + после прогона CI проверка на SHA | Новые тесты для пяти pure; не подтверждает эффектные owner-гейты |
| Native Temporal History, PG/Outbox owner receipt, replay, failures, tenant isolation | Physical E2E **на конкретном SHA** | 0 из 52 атрибутированы как fully-accepted |
| Режимы production: RLS, provider budgets, rollback, Build-ID/drain | Production readiness | Не утверждено |

Даже завершение unit-тестов пяти pure-операций **не закрывает** кандидатов
с внешними эффектами, не подтверждает каждый `SPLIT` целиком, не разрешает
использовать fixture-only DataForSEO как live-provider proof. Полных
приёмок по §6.3 — **0**, ожидают окончательной приёмки **52**. Скрипт
сознательно использует `not_verified` там, где нет надёжной положительной
атрибуции, а не утверждает, что нужный код отсутствует.

Выявленные отрицательные критерии на следующую приёмку: в новом срезе
`TR-01` заменяет `unwrap()` при соединении section-id на типизированный
`DomainError::ContractViolation`; положительный и два отрицательных теста
требуют CI-подтверждения на новом SHA. `PL-01` pure-модель выдаёт только *предварительное* число SERP
snapshots, а фактический PG/provider receipt принадлежит application;
`ED-05` PII prepass сейчас встроен в сборку черновика, а `CMS-01a`/`CMS-02`
различаются `publish_mode` одного обработчика. `PUB-01` и `PUB-03` пока
совмещают PG/FS/CDN эффекты; их отдельный эффектный admission не доказан.

## Почему Protobuf и JSON существуют одновременно

**Не было миграции «с Proto на JSON».** Legacy-путь хранит/передаёт
`alegria.temporal.v1` protobuf DTO из `app/contracts/proto/temporal_payloads.proto`
через `prost`; рядом уже исторически используются JSON DTO для части
ACQ/EX/TR (в `proto_runtime_payload_store/registered_payload_impls.rs`
статически зарегистрированы **43 protobuf и 24 JSON** типа). Даже старый
`StepEnvelope` имел строковый type tag и непрозрачные `bytes`, а некоторые
протокольные сообщения содержат `sections_json` или `extra_json_utf8`.

Новый динамический DAG использует **один provider-free Rust-протокол**
`operation_protocol::Operation<Input, Output, Failure>` и проверяемую
`OperationContract`/pinned fingerprint; формат JSON применяется для
редактируемого siteArchitect authoring и конкретных сериализованных данных.
Проверку конкретных DTO выполняет владелец, а не неограниченный словарь
внутри orchestration. siteArchitect remote owner требует отдельного
`ValidateOnly`; JSON schema от автора сама по себе не даёт права запуска.

**Остающийся P0:** `OperationContract::fingerprint()` включает ID/revisions,
порты, владельца и effects, но **не полный структурный descriptor полей
Rust Input/Output/Failure**. Изменение DTO без ревизии может оставить прежний
hash. На текущей V2 History-схеме нельзя добавить descriptor in-place,
поскольку это изменит исторические pinned fingerprints. В отдельном
`operation_protocol::owner_schema_v3` предоставляет независимые Input/Output/
Failure descriptor bytes, ограничение размера, собственный fingerprint и
сверку с доверенным owner pin. Для пяти semantic pure DTO теперь добавлены
реальная owner-side генерация и отдельный Temporal V5 History-контракт,
но масштабирование на остальных владельцев, публичная регистрация,
production доверие к live source/provider и доработка owner Failure wire
для fallible операций остаются P0. V2 Contract/History не меняются.
Проверки raw duplicate JSON и typed round-trip в pure-исполнителе
защищают от молча проигнорированных параметров **сейчас**, но не заменяют
полного структурного descriptor. Исходные boundary regressions:
`python3 automation/test_operation_wire_boundary.py`; эти source-checks
не доказывают E2E всех 52 кандидатов.

В CI дополнительно запинены **декларации legacy Protobuf V1**, включая
импорт `condition.proto`, и неизменяемый сериализуемый layout/Blake3
fingerprint `OperationContract` V2. Комментарии и форматирование Proto не
считаются изменением деклараций; добавление/замена полей старой версии
обязательно требует отдельного review на исторический replay. Это защищает
старый wire от случайного изменения, но **не удостоверяет** полную структуру
owner DTO и не может заменить отдельную V3 schema attestation.

Проверки authoring и pure artifact ingress используют один нейтральный
`seo_application::typed_json`: отказ на дубли ключей, проверка сохранности
авторских полей и нормализация через фактический Serde wire (включая `f32`,
без ложного отказа при представлении `f32` как `f64`). Это **не** новая
предметная IDL и не отдельный каталог операций. Консервативно отклоняются
alias/skip-поля, которые не сохранили исходное JSON-представление.

**Temporal V3/V4 replay boundary:** исторический V3 Workflow Type
`AlegriaPureOperationDagV1Workflow` на очереди `alegria-pure-dag-v3`
продолжает вызывать `execute_pure_dag_legacy_v3` с прежним Serde ingress и
`String`-результатом. Новая строгая проверка относится к отдельному V4
Workflow Type `AlegriaPureOperationDagV2Workflow`, очереди
`alegria-pure-dag-v4`, типизированному `PureDagReceipt` и отдельному
`ALLOW_PURE_DAG_ORCHESTRATOR_V4` opt-in. Один бинарник worker, новые
бизнес-операции не добавляются; одна очередь не подменяет другую.
Сохранение исходного пути V3 проверяется статическими негативными тестами,
но **фактический replay сохранённых V3 Histories по server History ещё
требует проверки** перед deployment. Отсутствие изменений в Protobuf V1
само по себе не доказывает совместимость всех исторических запусков.

Verified static reachability at the baseline: 55 Activity methods referenced
from canonical V1, 14 additional expert-only methods, two other operational
workflows, two test-only methods; V2 source-only reuses five of the existing
methods (not five new business operations). New generic pure-DAG Workflow
does not turn any of these technical methods into a required fixed site step.

| Candidate | Decision | Owner (actual/proposed) | Effects and boundaries | Reachability | Source |
| --- | --- | --- | --- | --- | --- |
| ACQ-01 | KEEP | acquisition | PURE classifier; Temporal journal | expert+V1 | app/rust/crates/acquisition/src/source_relevance.rs |
| ACQ-02 | KEEP | acquisition | PURE relevance; Temporal journal and PG sweep read | expert+V1 | app/rust/crates/acquisition/src/source_relevance.rs |
| ACQ-03 | INTERNAL | acquisition | PURE extraction prelude, not site step | application-internal | app/rust/crates/acquisition/src/source_relevance.rs |
| ACQ-04a | INTERNAL | acquisition | PURE HTML metadata parsing | application-internal | app/rust/crates/acquisition/src/html_sections.rs |
| ACQ-04b | KEEP | acquisition | PURE sectioning; Activity PG input/journal | V1 | app/rust/crates/acquisition/src/html_sections.rs |
| ACQ-05 | KEEP | acquisition | PURE PDF parser; external file acquisition separate | application-internal | app/rust/crates/acquisition/src/pdf_parser.rs |
| ACQ-06 | INTERNAL | acquisition | PURE robots/retry policy; HTTP execution separate | application-internal | app/rust/crates/acquisition/src/crawl_policy.rs |
| ACQ-07 | SPLIT | acquisition + PG runtime | HTTP crawl, raw PG, optional Qdrant projection; fence TBD | V1+CLI | app/rust/services/cli_tools/src/cli/static_site.rs |
| EX-01 | KEEP | seo_domain extraction | PURE route; PG journal in Activity | expert+V1 | app/rust/crates/seo_domain/src/extraction/layer_routing.rs |
| EX-02 | KEEP | seo_domain extraction | PURE spans; PG journal in Activity | expert+V1 | app/rust/crates/seo_domain/src/extraction/entity_spans.rs |
| EX-03 | SPLIT | seo_domain canonical mapping + knowledge vector port | PURE alias mapping versus Qdrant lookup; optional enrichment not Truth authority | expert+V1+pure-DAG | app/rust/crates/seo_domain/src/canonical_mapping.rs;app/rust/crates/seo_application/src/knowledge.rs |
| EX-04 | KEEP | seo_steps procedural rule | PURE extraction; Activity PG journal | expert+V1 | app/rust/crates/seo_steps/src/procedural_extraction_step.rs |
| EX-05 | KEEP | seo_domain extraction | PURE operational facts; Activity PG journal | expert+V1+pure-DAG | app/rust/crates/seo_domain/src/extraction/operational_entities.rs |
| EX-06 | KEEP | seo_domain extraction | PURE topics; Activity PG journal | expert+V1+pure-DAG | app/rust/crates/seo_domain/src/extraction/editorial_topics.rs |
| EX-07 | SPLIT | seo_domain TBD: SEO signal + commercial signal | Two distinct inline rules, PG section read and Activity journal; owner extraction pending | V1 | app/rust/services/temporal/src/activities/operations/truth_extraction_ops/layered_extraction.rs |
| EX-08a | INTERNAL | seo_steps ontology gate | PURE validation; Activity journal | V1 | app/rust/services/temporal/src/activities/operations/truth_extraction_ops/layered_extraction.rs |
| EX-08b | INTERNAL | seo_steps contract gate | PURE schema check; Activity journal | V1 | app/rust/services/temporal/src/activities/operations/truth_extraction_ops/candidate_validation.rs |
| EX-08c | INTERNAL | acquisition + seo_steps gate | PURE CAS and sectioning checks; PG journal | V1 | app/rust/services/temporal/src/activities/operations/acquisition_section_ops.rs |
| TR-01 | KEEP | truth_domain + seo_steps | PURE triple synthesis; Activity journal | expert+V1 | app/rust/services/temporal/src/activities/operations/truth_extraction_ops/triple_builder.rs |
| TR-02 | KEEP | truth_domain | PURE completeness decision; Activity journal | expert+V1 | app/rust/crates/truth_domain/src/completeness.rs |
| TR-03 | KEEP | truth_domain | PURE contradiction decision; Activity journal | expert+V1 | app/rust/crates/truth_domain/src/review_decisions.rs |
| TR-04a | INTERNAL | truth_domain | PURE HITL routing policy; PG task is separate | expert | app/rust/crates/truth_domain/src/hitl_decision.rs |
| TR-04b | KEEP | truth_domain | PURE conflict resolution; Activity journal | V1 | app/rust/crates/truth_domain/src/review_decisions.rs |
| TR-05 | KEEP | truth_domain + Temporal candidate adapter | PURE candidate/quantity validation; PG manual queue read | V1 | app/rust/services/temporal/src/activities/operations/truth_extraction_ops/candidate_validation.rs |
| TR-06 | KEEP | truth_domain | PURE governance/adjudication; PG journal | V1 | app/rust/crates/truth_domain/src/semantic_truth_write.rs |
| TR-07 | KEEP | truth_domain policy + PG transaction owner | PostgreSQL atomic Truth/HITL/Outbox/step journal; COMMIT fence is mandatory | V1 | app/rust/crates/infrastructure/src/adapters/sqlx_truth_write_adapter.rs |
| TR-08 | SPLIT | truth_domain + PG manual queue + Temporal wait | Manual task persisted in PG, wakeup signal, typed human decision | V1+CLI | app/rust/services/temporal/src/workflows/seo_site_build_canonical_cutover/manual_truth_gate.rs;app/rust/services/cli_tools/src/cli/manual_llm.rs |
| TR-09 | INTERNAL | seo_domain page readiness | PURE verified support admissibility; Activity journal | V1 | app/rust/crates/seo_domain/src/page_readiness.rs |
| KN-01a | INTERNAL | seo_application knowledge | PG source-context read; retrieval cache is not Truth | V1+application | app/rust/crates/seo_application/src/knowledge.rs |
| KN-01b | INTERNAL | seo_application knowledge | Qdrant semantic read/rerank; no authoritative mutation | V1+application | app/rust/crates/seo_application/src/knowledge.rs |
| KN-02a | SPLIT | seo_domain mapping + seo_application knowledge | Optional Qdrant read, retains HITL; not merged with pure canonical mapping | V1+application | app/rust/crates/seo_application/src/knowledge.rs |
| KN-02b | INTERNAL | vector/embedding adapter | Voyage embedding preparation; external I/O | V1+application | app/rust/crates/runtime_composition/src/adapters/semantic_search_adapter.rs |
| KN-02c | KEEP | seo_application knowledge | Verified PostgreSQL rule read; PURE verified-block rendering | V1+application | app/rust/crates/seo_application/src/knowledge.rs |
| PL-01 | SPLIT | seo_application SERP + PG owner | External SERP provider read and PG persist separated | V1+semi-auto | app/rust/crates/seo_steps/src/serp_ingest_step.rs |
| PL-02 | KEEP | seo_steps SERP | PURE normalize; PG journal in Activity | V1+semi-auto | app/rust/crates/seo_steps/src/serp_normalize_step.rs |
| PL-03 | KEEP | seo_steps opportunity | PURE discovery; PG persistence separately | V1+semi-auto | app/rust/crates/seo_steps/src/opportunity_build_step.rs |
| PL-04 | KEEP | seo_domain IA + seo_steps | PURE page/blueprint planning; PG persistence separately | V1+semi-auto | app/rust/crates/seo_steps/src/ia_build_step.rs |
| PL-05 | KEEP | seo_domain link policy | PURE scoped page-link rules; PG/Neo4j projection separately | V1+semi-auto | app/rust/crates/seo_domain/src/link_recommendation.rs |
| PL-06 | SPLIT | seo_steps reconcile policy + PG atomic owner | Global site plan and navigation, one PG transaction + Outbox | V1+semi-auto | app/rust/crates/seo_steps/src/global_site_reconcile_step.rs |
| ED-01 | KEEP | seo_steps editorial | PURE draft assembly; input references verified Truth | V1+semi-auto | app/rust/crates/seo_steps/src/draft_assemble_step.rs |
| ED-02 | SPLIT | seo_application editorial + LLM/PG manual queue | External LLM draft and optional manual human submission | V1+CLI | app/rust/services/cli_tools/src/cli/manual_llm.rs |
| ED-03 | KEEP | seo_steps editorial | PURE normalization; PG journal | V1+semi-auto | app/rust/crates/seo_steps/src/draft_normalize_step.rs |
| ED-04a | KEEP | seo_domain content contract | PURE content validation; PG journal | V1+semi-auto | app/rust/crates/seo_domain/src/content_contract.rs |
| ED-04b | KEEP | seo_domain draft QA | PURE QA policy; PG journal | V1+semi-auto | app/rust/crates/seo_domain/src/draft_quality.rs |
| ED-05 | SPLIT | seo_steps PII sanitizer + seo_domain page readiness | PII sanitization and editorial admissibility are distinct safety policies | V1+semi-auto | app/rust/crates/seo_steps/src/pii_redaction_prepass_step.rs;app/rust/crates/seo_domain/src/page_readiness.rs |
| CMS-01a | KEEP | seo_application CMS review | PG task creation, scoped immutable CMS revision | V1+semi-auto | app/rust/crates/seo_application/src/cms_review.rs |
| CMS-01b | SPLIT | seo_domain CMS decision + PG/Temporal HITL | Human approve/block/reopen; PG durable state plus Temporal wake | V1+CLI | app/rust/crates/seo_application/src/cms_review.rs |
| CMS-02 | KEEP | seo_application review publish + PG owner | Exact approved revision selection; PG transaction | V1+semi-auto | app/rust/crates/seo_application/src/review_publish.rs |
| PUB-01 | SPLIT | seo_domain publishing + infrastructure renderer | PG read and candidate static filesystem materialization; no delivery authorization | V1+CLI | app/rust/crates/seo_application/src/review_publish.rs |
| PUB-02 | KEEP | seo_domain render preview | PURE output validation; selected readback separate | V1+semi-auto | app/rust/crates/seo_domain/src/render_preview.rs |
| PUB-03 | SPLIT | seo_domain publish policy + PG/FS/CDN owners | Exact CMS freshness fence then remote delivery/readback/rollback | V1+semi-auto | app/rust/crates/seo_application/src/review_publish.rs |
| PUB-04 | KEEP | seo_domain rebuild | PURE affected-pages decision; PG readiness and scheduling separate | V1+semi-auto | app/rust/crates/seo_domain/src/rebuild.rs |

## Explicitly unresolved; no architecture-freeze claim

- Detailed versioned input/output/error contracts and causal artifact
  schemas for all effectful entries have **not** been extracted from Temporal DTOs.
- The choice to KEEP a candidate is **not** proof that it is the final
  business operation; source facts and new research may merge or split it.
- Non-Temporal entrypoints E01–E18 are a separate technical map in
  [ISSUE94_OPERATION_BOUNDARY_DECISIONS.md](ISSUE94_OPERATION_BOUNDARY_DECISIONS.md),
  particularly the direct ontology Qdrant/Neo4j and advisory auto-seed writes.
- `normalize_run_mode` currently maps unknown values to
  `publish_with_hitl` in legacy application code; **generic admission must
  reject unknown run modes before any effect**.
- Three arbitrary real-effect Temporal DAG compositions, provider-side effect
  admission, historical replay and four owner-only rebuild results remain open.


## STATE-01 / KN-03 independent observations · 06.12.2026

The accepted main 9eea9d5 contains 57/76 declarations. The next code slice
adds two actual native PG contracts (59/76), exported by the existing
PG owner, with external typed input and a single-node Temporal Start.
`site.state.read@1` observes an exact context-owned site scope: page URL,
parent/depth/lifecycle, recorded CMS status/current revision and latest
publication event. It is not public URL verification or a full reconcile
input. `knowledge.evidence.query@1` reads either recorded candidate or
rule rows (including disputed/rejected/pending); explicit provenance,
recorded status, curator policy confirmation and owned source section.
It does not re-adjudicate knowledge or replace verified support.
Both use a shared bounded keyset page (1..50), independent repeatable-read
read-only snapshots with a UTC observation time; pages are not a frozen
multi-request snapshot. The existing PG Temporal worker owns ValidateOnly,
History-bound Activity and typed result/receipt. Separate restricted
LOGIN DSN `PG_SCOPED_OBSERVATION_READER_DATABASE_URL_FILE`; explicitly grant
only the two new SQL read functions, no table/mutation capability.
No new tables, services, dependencies or direct MCP SQL path. Migration
and physical independent Start/read/History tests still require CI proof.

## DES-01 — independent authored design-specification validation

The existing pure SEO owner evaluates the same complete authored design snapshot
that the PostgreSQL design owner saves. The operation `design.site_spec.validate@2`
replaces the narrower V1 contract: colors, fonts, typography, spacing, radius,
responsive grid, all CMS components and page templates. Its structured assessment
returns the exact first invalid field and issue code, or a consistent specification.
It is not rendered-page or asset-rights certification. No browser, filesystem,
provider or database effect; input is independently supplied through the same
one-node Temporal path. The retired V1 input must not be silently reinterpreted.
The linked MED-01/MED-02 source changes use the existing publication runtime
and exact History/Start grant. Both have independent typed input with expected
BLAKE3 and byte length: inline bytes use the existing wire budget, or a staged
reference resolves to an operator-provisioned private media inbox under exact
authenticated tenant/context. Staged bytes are streamed, not embedded in History.
Inspection hashes all bytes and reports format signatures and raster header
sizes for PNG/JPEG/GIF/WebP; this is not full codec decoding or licensing proof.
Materialization writes a private content-addressed file via a synced same-directory
stage and atomic no-overwrite hard link, then reads back length/hash/metadata.
A confirmed result rechecks the physical manifest. No public delivery, arbitrary
paths, new service or new grant mechanism. Unknown formats remain private binary
assets, explicitly unrecognized; no browser/pixel correctness is claimed.
The existing PG/Temporal suite adds independent inspect/write/refused Start,
SQL receipt and both Child replay checks. Exact-head CI is still required.

## QA-01 / QA-03 — independent quality assessments

Both are native pure SEO owner operations. Technical audit parses the provided
HTML with the existing scraper and URL libraries and verifies the exact content
hash. Optional HTTP status and X-Robots-Tag observations remain unknown when
absent; the assessment does not perform link availability, robots.txt, crawler
precedence, or indexing checks. Browser audit independently evaluates the supplied
viewport and document geometry, timing, console, request failure and image-alt
measurements. Missing signals are not treated as zeros. Both reports explicitly
identify caller-supplied evidence; neither certifies live indexing, full WCAG,
or Google field metrics. QA-02 (native browser observation) remains proposed;
its real network and browser execution must be admitted and tested separately.

## QA-02 — native offline snapshot browser observation

The first implemented mode is an independent, hash-checked HTML snapshot rendered
in a real headless Playwright Chromium, using the existing publication runtime
and exact Start/History/SQL durable result. The request URL is provenance only;
a single owner-intercepted synthetic document is rendered with an offline context,
page scripts disabled, service workers blocked, downloads denied and Chromium
sandbox enabled. Every other intercepted request is aborted. The typed result
records the actual viewport/DOM geometry and missing alt attributes plus the
snapshot hash. The simulated response is not a real HTTP observation: timing,
console, network error and CWV measurements remain unmeasured. No silent fallback.
The PG/Temporal suite exercises actual browser render and ungranted denial plus
both replays; the selected CI shard provisions the locked Playwright driver and
Chromium. Native live HTTPS navigation with safe independent egress, and deployed
browser availability, are still open. No live website quality claim.

QA-02 follow-up: CI must provision the exact browser only on its native PG
shard, while every artifact-authentication and actual execution step remains
mandatory. Native browser SDK errors are classified into actionable typed
failure reasons without raw user input or credentials; the synthetic fixture
reports the Child failure code and has a real private TCP listener which must
observe no connection. The existing Web operator policy now derives bounded
subresource requests from the same authorized document/tenant/host set, reusing
its per-hop DNS and redirect checks. This is a prerequisite for live navigation,
not an installed live browser transport. A normal direct browser launch beside
a database is not a verified egress boundary; live execution still requires
independently enforced isolation and actual network-effect tests.

QA-02 transport continuation: the existing native Web HTTPS implementation now
supports both HTML documents and typed browser resources through one guarded GET
loop. Both retain independent tenant/host admission, all-answer public DNS,
pinned TLS peer, robots and per-hop redirect checks. HTML evidence remains HTML-only.
A browser-resource session consumes one shared byte/time budget (including robots),
verifies the actual response bytes and fails closed on transfer failure. This is
not a live browser operation yet: no Chromium route uses this session until
independent network isolation and actual browser behavior are verified. No new
runtime service or direct untrusted browser egress is introduced.

QA-02 live static mode: the shared guarded HTTP implementation has moved into
one dedicated transport crate (no service, no alternate network implementation).
The single browser operation accepts an exact snapshot or a live public HTTPS
request. The latter requires an independently DBA-provisioned existing Web
egress policy for the restricted publication owner and tenant, in addition to
the exact Temporal Start grant. First permit snapshots that policy; a caller
cannot supply it or expand it. Real GETs use pinned TLS, robots, shared
byte/time budgets and validated redirects; Chromium stays offline and receives
only the captured document and admitted CSS/image/font responses. Subresource
redirects are validated but not falsely rendered at the old URL; they are
reported as incomplete. Scripts, direct browser egress and dynamic CWV/console
measurements remain disabled/unmeasured. This is an explicit live static mode,
not full dynamic browser observation. Native live policy denial cases do not
contact the Internet. Positive real-site execution, full dynamic behavior and
deployed acceptance still require evidence. No new service or paid request.

QA-02 diagnostic hardening: live browser egress is authorized before launch,
and the real public document is fetched only after successful Chromium startup.
A browser launch failure cannot spend an admitted network request. Native Web
failures retain distinct safe categories (DNS, destination, peer, robots,
budget, redirect, response, integrity). A failed resource session preserves its
first typed failure instead of retrying or replacing it with a generic error.

## DEM-03 / DEM-04 — competitor domains and backlink summary

Two independent provider-owned typed operations in the existing DataForSEO owner:
`dataforseo.competitor_domains.discover@1` and
`dataforseo.backlinks_summary.read@1`. Both use the same installed Temporal
owner, exact History admission, context budget, one paid Live POST and immutable
PostgreSQL receipt. No new service, table or MCP tool. Missing fields are not
zero; whole-domain and intersecting-keyword metrics remain distinct. Backlink
scope is explicitly domain or page. Operator-configured endpoint tariff ceilings
are mandatory for a first send. Stored POST bytes are sufficient for replay; no
GET or repeated POST is permitted for these Live operations. These are source
declarations and installed routing code, not accepted live provider evidence.
The external inventory gaps remain open until the final review and exact-head
runtime acceptance. Provider docs: https://docs.dataforseo.com/v3/dataforseo_labs/google/competitors_domain/live/
and https://docs.dataforseo.com/v3/backlinks/summary/live/.


## Stage 9 — supplied Office document source inventory

`evidence.supplied_office.import@1` (KN-SRC-03c) selects DOCX or XLSX explicitly.
It consumes a previously confirmed private `media.asset.materialize@2` receipt,
reads the exact immutable original through the same media store, checks OOXML
content type and scoped identity, and commits authored material with the same
PostgreSQL transaction as supplied PDF. It creates neither a second source store
nor a new MCP command. An authored-text caller cannot claim either reserved
materialization identity. The deployment writer receives only EXECUTE on its
exact Office function, not the shared private helper.

DOCX coverage: transitional OOXML main body paragraphs and table text, excluding
deleted and moved-from text. XLSX coverage: transitional workbook worksheet
relationships, sheet names, addressed cells, shared/inline strings, raw stored
values, formula text and separately labeled cached values. No formula execution,
style-based date/number interpretation, chart/embedded-object/OCR extraction or
rendered document fidelity is claimed. External relationships required for a
read are rejected; other links are not fetched. Original bytes, XML expansion,
entry count, sheet count and extracted text are bounded; over-budget data is
rejected, never silently truncated. The office library uses the existing locked
ZIP library and a bounded native XML parser; no Office/LibreOffice executable.

The existing native PG/Temporal test now installs the exact migration and scoped
EXECUTE grant, materializes two real Office fixtures, imports both, reads their
source text and rejects format substitution and changed original bytes. These
are committed test scenarios, not a claim of passing CI or installed Gate A.


### Stage 9 — availability outcome revision 2

`monitoring.availability.observe@2` and `monitoring.projection.http_probe@2`
retain the existing Web owner ledger, independent egress policy and exact
receipt projection. The same guarded HTTPS loop records HTTP responses or
the timeout of an actual authorized GET after successful DNS/robots
admission. A timeout carries the attempted target, admitted redirect trace,
robots proofs and observed elapsed time, with no HTTP status. It contributes
zero to the sampled availability series; it cannot contribute a response
latency sample. For recurring availability use the availability projection
without making it depend on the latency projection. DNS/robots failures,
unsafe destinations, generic budget or transport errors and unknown effects
remain explicit execution failures; no zero sample is fabricated for them.
The existing SQL helper independently checks the exact scoped receipt,
time, status, measurement identity and value. Tests use deterministic guarded
transport and independently admitted SQL fixtures; no live outage is claimed.


### Stage 9 — multilingual technical quality and schedule readback

`quality.technical.audit@2` adds exact declarations from the supplied HTML
head and local hreflang diagnostics (lexical language syntax, alternate relation,
duplicate language, invalid or relative target, and missing self-reference).
It resolves references with the same HTML base as the existing canonical audit.
No alternate URL is fetched, no registry of supported language codes is claimed,
and cross-page reciprocity/indexability is not inferred. The existing native
SEO owner test exercises the new result through Temporal. The existing signed
schedule integration test checks the exact operation references, redacted
literal input links, recipe hash and overlap policy before and after retiming
and worker restart. No new MCP command, owner, or runtime timer is added.

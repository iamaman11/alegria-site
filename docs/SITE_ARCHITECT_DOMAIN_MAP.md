# siteArchitect — предметная карта и аудит исходных алгоритмов

Единственный план работ — [#150](https://github.com/iamaman11/alegria-site/issues/150), предметный объём — [#94](https://github.com/iamaman11/alegria-site/issues/94).
Это навигация по реализации и проверяемые выводы аудита, не второй реестр операций, не схема исполнения и не акт готовности.

## Как читать приложение

- Предметная декомпозиция, 76 публичных идентификаторов и ссылки на точные Rust-объявления: `app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json`. Существующий `automation/check_site_architect_action_matrix.py --coverage-json` извлекает конкретные Input/Output/Failure из исходников; не дублировать эти типы в руководстве.
- Provider-free протокол, идентичности, схема графа, инварианты и машина исполнения: `app/rust/crates/operation_protocol`. Доверенные версии, отпечатки и маршруты — `trusted_owner_catalog`. Это разные ответственности, не разные исполнители.
- Нативные предметные владельцы: `app/rust/services/temporal_*`, `gsc_sync`, существующий Publishing owner. Сам оркестратор по умолчанию не связывается с SEO/Truth и хранилищами; сохранить это ограничение. Один узел — тот же DAG, не специальный исполнитель.
- Предметные алгоритмы — в acquisition, seo_domain, truth_domain, seo_steps, editorial_core, planning_domain и специализированных модулях владельцев. Контракты не должны зависеть от адаптеров. Ресурсные роли, сетевые и SQL-эффекты остаются у владельцев.
- Физическая топология — `infra/site_architect/compose.release.yml`, выпуск — существующий CI. Источники данных, вычисление, разрешение эффекта и доказательство эффекта — различные вещи; не заменять одно другим.
- Результаты CI и уровни доказательств: раздел Current technical inventory в [операторской документации](OPS_SITE_ARCHITECT_OPERATOR_V1.md). Наличие DTO/регистрации не подтверждает качество алгоритма или установленное исполнение.

## Первый предметный срез: pure SEO owner

Разделение по смыслу внутри существующего crate, без нового сервиса, очереди, протокола или предметной операции. Один реестр `owner_pure_contracts`; единственный набор реализаций. Сохраняются идентификаторы, DTO, порядок регистрации, код алгоритмов и исходные тесты. Внутренний `PrepareOpportunityInput` остаётся техническим мостом, а не 77-й публичной операцией.

| Модуль | Что содержит | Предметная граница |
| --- | --- | --- |
| `seo_steps/src/owner_pure_operations/procedural.rs` | EX-04 | Извлечение кандидатов процедурных правил, без Truth-записи |
| `seo_steps/src/owner_pure_operations/search_demand.rs` | PL-02, PL-03, внутренний мост | Нормализация запросов и оценка возможностей, без внешнего поиска/хранения |
| `seo_steps/src/owner_pure_operations/planning.rs` | PL-04, PL-05 | Кандидатная архитектура и ссылки, без публикации или записи |
| `seo_steps/src/owner_pure_operations/editorial.rs` | ED-04a, ED-04b, две операции ED-05 | Условная оценка предоставленного материала, без CMS-допуска |
| `seo_steps/src/owner_pure_operations/tests.rs` | Существующие независимые DTO/алгоритмические тесты | Проверки, не часть runtime-реестра |

## Что реально делают рассмотренные операции

| Операция | Алгоритм и основание результата | Ограничение / дальнейшая предметная проверка |
| --- | --- | --- |
| EX-04 `seo_steps.extract_procedural_rules@1` | `procedural_extraction_step::execute`: по предоставленным mentions формирует fee, timeline, passport, insurance с фиксированными confidence | Не анализирует raw_text или отрицание/условия; confidence не калиброванная вероятность; тип Failure=Infallible. Нельзя выдавать за универсальное извлечение достоверных правил. Нужны контрпримеры и предметно обоснованное решение о расширении. |
| PL-02 `seo_steps.normalize_serp_queries@1` | `serp_normalize_step::execute`: trim/lowercase, дедупликация, эвристика intent по английским/русским подстрокам, reliability по числу токенов | Не анализирует реальные результаты SERP или позиции; reliability эвристическая, не измеренная надёжность. Проверить многоязычность и семантику поля. |
| PL-03 `seo_steps.build_seo_opportunities@1` | `opportunity_build_step::execute`: токенное пересечение topic signals, confidence tie-break, представитель семейства, построение кластеров и gaps | Не доказательство поискового спроса; проверить scope/lineage, порядок при равенстве, Unicode-токены и валидацию независимо предоставленных чисел. |
| PL-04 `planning.ia.build@1` | `ia_build_step::execute`, `seo_domain::ia_planning`: scope, кандидаты страниц, blueprint, hub, canonical paths и конфликты | Код явно ориентирован на country/visa (country/visa hubs, title pattern); не считать универсальным IA для любой тематики. Входы ограничены, проверяются scope/cluster identity. |
| PL-05 `planning.links.recommend@1` | `seo_domain::link_recommendation::recommend_links`: предоставленное дерево, темы, бюджет, правила и причины ссылок | Кандидатные ссылки, не измеренная SEO-эффективность; проверить основания баллов и независимость от порядка. |
| ED-05 `editorial.pii.redact@1` | `pii_redaction_prepass_step::sanitize_text`: регулярные выражения email/телефон/маркированный паспорт, сохраняет валидный IPv4 URL authority, input/output 64 KiB | Не полная анонимизация или сертификат приватности; результат явно ограничивает coverage. |
| ED-04a `editorial.content_contract.validate@1` | `ValidateContentContract`: обязательные роли из brief, недостающие роли, violations, структурная согласованность | CallerSupplied; не аутентифицирует evidence. |
| ED-04b `editorial.draft_quality.validate@1` | `ValidateDraftQuality`: явный brief/locale, поддержанные и неподдержанные claims, диагностика политики | CallerSupplied; условная согласованность, не независимое доказательство истины. Проверить полноту исторических правил для разных тематик. |
| ED-05 `editorial.page_admissibility.check@1` | `page_readiness::page_admissibility`: проверка identity, brief, согласованности оценок, support/gaps и причины блокировки | CallerSupplied, условная пригодность, не CMS-решение или допуск публикации. |

## Следующие проверки по #150

Не менять публичные типы или алгоритмы вслепую. Разобрать обнаруженные ограничения (особенно visa-специфичность, эвристические confidence и различие между гипотезой и фактом); предметное изменение обосновывать входами, выходами, отрицательными тестами и нужной версией контракта. Проверить, почему общий helper `pure_contract` для seo_steps размещён в editorial_core; не вводить вторую фабрику.

Остальные предметные области требуют такой же проверки реального алгоритма, данных, ограничений, диагностики и ресурсов; 76 source-declared не означает 76 предметно проверенных алгоритмов. Не наращивать абстракции из-за размера файла. Устранять только доказанное смешение обязанностей/дублирование и сохранять единый протокол, каталог и Temporal. Gate A остаётся открытым, Gate B только после A.

## Второй предметный срез: Acquisition, Semantic и Truth

Ниже — анализ исходного кода ещё 17 публичных операций (4 + 7 + 6), не новая матрица и не подтверждение live-готовности. Для каждого результата нужно различать наблюдение, лексическую гипотезу, условную проверку и авторитетное доказательство.

| Операция | Фактический алгоритм и ограничение |
| --- | --- |
| `acquisition.classify_source_page@1` | `acquisition/source_relevance.rs::classify_page`: подстроки в объединённых URL, title и raw_text, фиксированный приоритет directory/menu/utility/landing/content. Слова cookie/privacy/menu в основном содержании могут изменить класс всей страницы; не универсальный классификатор. |
| `acquisition.evaluate_dom_blocks@1` | Там же `score_dom_blocks`: балл по предоставленной роли DOM, бонусы visa/документ/fee/EUR, порог допуска. Роль предоставлена вызывающим; балл эвристический, не оценка истинности текста и не полномочие на извлечение. |
| `acquisition.html.section@1` | `source_html/html_sections.rs::extract_sections_typed`: H1–H4, обход DOM и текстовых соседей, запасные пути для main/article и документов, BLAKE3 content hash. Тип раздела выбирается по словарю заголовков; не выполняет JavaScript и не подтверждает полноту визуального DOM. |
| `acquisition.pdf.parse@1` | `acquisition/pdf_parser.rs::parse_pdf_sections_v1`: проверка immutable bytes/digest, строгий lopdf, ограничения объектов/страниц/распаковки/текста, явный отказ при нечитаемой или пустой странице. Нет OCR и гарантии реконструкции пространственных таблиц. |
| `semantic.layer_route@1` | `seo_domain/extraction/layer_routing.rs`: пять фиксированных словарных баллов, secondary >= 0.50, HITL при primary < 0.60. Confidence — эвристика, даже пустой ввод получает primary; не вероятность правильности и не авторизация исполнения. |
| `semantic.entity_spans@1` | `entity_spans.rs`: токены, соседние число/единица EUR или дни, строки формы даты, словарные фразы. Выход содержит текстовые mentions, но не координаты span; форма даты не проверяет календарную валидность. Не универсальный NER или источник фактов. |
| `semantic.canonicalize_mentions@1` | `seo_domain/canonical_mapping.rs::map_mentions`: типизированный ключ, точный/нормализованный alias, лексикон, unresolved/HITL. Визовый словарь; фиксированные confidence; pure операция не вызывает Qdrant. |
| `semantic.operational_entities@1` | `operational_entities.rs`: словарные признаки расписания, закрытия, записи. Выходные значения вроде office_schedule_detected не содержат фактического расписания/даты/слота. |
| `semantic.editorial_topics@1` | `editorial_topics.rs`: FAQ, pain point, self-employed по подстрокам, фиксированные ключи включая visa_refusal_pain_point. Кандидат темы, не извлечённый смысл произвольной статьи. |
| `semantic.seo_signals@1` | `seo_signals.rs`: присутствие seo/serp/keyword/ключев, два вида маркеров. Не измеренные позиции и не данные поискового спроса. |
| `semantic.commercial_signals@1` | `commercial_signals.rs`: service/консультация/price и другие подстроки. Не извлекает реальную цену, валюту или факт продажи. |
| `truth.judge_completeness@1` | `truth_domain/completeness.rs`: сравнение множеств переданных чисел (запятая -> точка), несколько русских признаков исключений/альтернатив, штраф 0.12 за missing element. Пустые множества без признаков могут дать 1.0; не доказательство полноты, единиц, кратности или смысла. |
| `truth.detect_contradictions@1` | `contradictions.rs`: группировка subject/predicate, представитель каждого нормализованного строкового значения по confidence и source tie-break, сравнение с первым значением, thresholds 0.75/0.90. Нет явной applicability в этом входе; различие строк не само по себе логическое противоречие. Confidence предоставлен вызывающим, не доверенный балл. |
| `truth.candidate.validate@1` | `operations.rs::ValidateTruthCandidateV1` и `truth_candidates::validate_truth_candidate`: типизированная конвертация, структурная/цитатная валидация, конечность чисел, identity, issues. CallerSupplied, не аутентифицирует источник. |
| `truth.triples.build@1` | `operations.rs::BuildFactAssertionsV1`: уже извлечённые предложения, BTreeMap по candidate ID, отказ дубликатов, проверка source identity, объекта, applicability и точного UTF-8 byte span. Не извлекает утверждения из текста самостоятельно и не доказывает entailment цитаты. |
| `truth.conflicts.resolve@1` | `ResolveFactConflictV1`: повторная проверка кандидатов, идентичность subject/predicate, uncertainty, разные значения в заявленной single-value dimension, точная сигнатура typed object. Разделяет applicability только при предоставленной политике; не выбирает произвольно победителя и не пишет Truth. |
| `truth.adjudicate@1` | `AdjudicateFactsV1` и существующий truth_governance: однородность фактов, отсутствие дубликатов, согласованность текста источника, policy/trust/independence/freshness/completeness, deterministic conditional decisions и reason. CallerSupplied; даже внутренняя метка verified преобразуется в ConditionalSupport; не авторитетный commit. |

### Централизация общего протокола

Пять конструкторов чистого однопортового контракта (Acquisition, Semantic, Semantic signals, Truth, Editorial/SEO) раньше самостоятельно собирали одинаковые input/output, effects, invalidates и idempotency. Теперь это один `OperationContract::pure_single_port` в provider-free `operation_protocol`. Владелец передаёт типизированные OperationRef, OperationOwnerId, ArtifactSchema; локальные короткие объявления сохраняют свои IDs и версии. Многопортовые контракты по-прежнему явно объявляют реальные порты. Тест сравнивает полный контракт и fingerprint с прежней явной формой, включая разные ревизии входа/выхода. Никакой новый каталог, маршрутизация или полномочия.

### Предметный вывод

Условные Truth-операции уже существенно лучше отделяют данные от доказательств, чем ранние лексические эвристики Semantic. Нельзя автоматически повышать heuristic confidence до авторитетной уверенности. Требуется отдельный предметный срез для устранения конкретных ложных срабатываний и границ узкой тематики, с тестами на неродственные тексты, отрицания, альтернативы, scope, язык и единицы. В этом структурном срезе алгоритмы не изменены; не заявлять устранение этих ограничений.

Итого первичный разбор 26/76 публичных операций; оставшиеся 50, более глубокая верификация вызванных доменных функций и физическая приёмка ещё открыты.

## Третий предметный срез: Knowledge, Web, Evidence, DataForSEO и Site State

Первичный разбор ещё 12 операций. Ссылки на реализации дополняют единственную матрицу; не являются альтернативным каталогом.

| Операция | Реализация, фактическое основание результата и границы |
| --- | --- |
| `knowledge.vector_candidates.search@1` | `knowledge_vector_core::execute_admitted_search`, native `temporal_knowledge_vector`: до 32 уникальных текстов, Voyage embedding, Qdrant top-5, при нескольких результатах rerank top-3. Meter проверяет лимиты до платных запросов, native owner фиксирует dispatch и квитанцию. Результат — предложения канонических идентичностей, не факты. Dense и reranked scores имеют разные основания; числовая величина не вероятность истинности. |
| `knowledge.canonical_enrich@1` | `seo_domain/knowledge_operations.rs::EnrichCanonicalMappings` и `canonical_mapping::resolve_vector_candidates`: проверяет символические mappings, группы для всех и только unresolved texts, конечность, порядок и уникальность кандидатов. Сохраняет alias mappings; auto-map при top >= 0.88 и margin >= 0.03, review при top >= 0.75, иначе новый кандидат. Пороги эвристические, нет калибровки по типу ranking/model. Не присваивает Truth authority. |
| `knowledge.verified_rules.load@1` | `temporal_pg_effects/verified_support_owner.rs` → `postgres_store/verified_support.rs`: read-only scoped SQL после History/governance, решение applicability по профилю и исключениям; пересекающиеся semantic rules исключаются и диагностируются. Вывод — цитаты и зарегистрированное происхождение, без выдуманных параметров. Текущий scope ориентирован на визовые правила; не независимая перепроверка всех источников. |
| `knowledge.evidence.query@1` | `scoped_observation_owner.rs` → `postgres_store/scoped_observation.rs::query_knowledge_evidence`: ограниченный read-only repeatable-read SQL по tenant/context, keyset page до 50, фактические записанные статусы, время наблюдения и provenance. Разные страницы могут отражать разные снимки БД; чтение не делает adjudication. |
| `site.state.read@1` | Тот же scoped PG owner, отдельный typed contract и SQL `read_site_state_for_run_v1`: наблюдение текущего scoped site state; не запись и не неизменяемый снимок всех будущих чтений. |
| `web.public_page.fetch@1` | `temporal_web_fetch/page.rs` → `web_https_transport::capture_admitted_public_page_v1` → immutable archive, timestamp/hash/locator. Native owner проверяет History, policy, committed one-use permit, затем подтверждает payload в SQL. Не browser rendering, не юридическая или фактическая достоверность HTML. После неоднозначного эффекта нет автоматической повторной отправки. |
| `web.site.crawl@1` | `temporal_web_fetch/crawl.rs`: typed frontier, admitted host/budget/time, HTML a/area href, UTF-8 и лимит links, архив; отказ capture прекращает обход без ложной частичной успешной квитанции. Ограниченный обход доступных ссылок, не доказательство полного покрытия сайта или JS-маршрутов. |
| `evidence.raw_source.register@1` | `temporal_pg_effects/raw_source_owner.rs`: подтверждает реальные parent/child History Web, scope, capture/receipt/hash и архив, преобразует HTML через `source_html/raw_source_registration`, пишет snapshot/sections/receipt атомарно. Не вызывает Web, не принимает произвольный файл как доказательство; запись сырого источника не делает его истинным. |
| `dataforseo.google_organic.search@1` | `temporal_dataforseo/paid_runtime.rs` + `paid_provider.rs`: typed keyword/location/language/device/depth, тариф и разрешённый бюджет, фиксированный provider, durable paid claim, task POST/GET, сопоставление response и original request, receipt/hash/actual cost. Снимок выдачи по параметрам, не стабильная позиция/прогноз трафика. Не повторять неоднозначный POST. |
| `dataforseo.keyword_ideas.discover@1` | `dataforseo_contracts/demand.rs` + demand_wire, общий paid_runtime: typed seeds (до 20), target/period/mode, проверка quote, provider evidence и архив. До 20 000 результатов по контракту. Идеи провайдера не доказательство релевантности или объёма органического трафика. |
| `dataforseo.keyword_metrics.query@1` | Тот же общий paid owner и demand contracts: до 1000 ключевых слов, typed period и target, нормализованные месячные метрики, архив и постраничное чтение. Paid competition не сложность органического SEO; отсутствие метрики не должно превращаться в нулевое значение. |
| `seo.serp_snapshot.persist@1` | `temporal_pg_effects/serp_snapshot_owner.rs`: отдельный PG writer без provider transport, повторно сверяет original request, обе реальные History, ledger bytes/receipt/provider hash/task id, tenant и result count; транзакция фиксируется только после подтверждения. Не выполняет поиск, не принимает fixture как реальный provider result. |

### Обнаруженные и устранённые несогласованности

- Символический unresolved mapping обязан иметь точный `candidate:` ключ, производный от исходного текста. Ранее `unresolved_texts` проверяла stage/method/confidence, но пропускала отсутствующий или подменённый ключ. Генерация и проверка теперь используют одну функцию `unresolved_candidate_key`. Негативный тест покрывает None, чужой canonical key и чужой candidate key; ошибка остаётся существующей InvalidMentions. Выход корректного символического mapping не изменён.
- Architecture freshness guard искал локальную строку invalidates в Semantic; после переноса construction проверяет именно общий helper и пять вызовов. Mutation tests запрещают обход, эффект или инвалидацию, сохраняется поведенческий Rust test.
- Последующая предметная проверка: разграничить dense/rerank score и heuristic confidence; проверить точное значение и актуальность scope, причины исключённых knowledge rows, stop reason crawl и качество полученного HTML. Не заменять реальные provider observations синтетическими PASS.

Итого первичный разбор 38/76 операций. Не утверждать полный аудит вложенных алгоритмов или внешних эффектов; остаются 38 операций и ранее найденные ограничения.

## Четвёртый предметный срез: Editorial, CMS, Publishing

Первичный разбор 16 дополнительных публичных операций. Разные уровни результата нельзя подменять друг другом: план материала, черновик, проверенная структура, решение редактора, актуальный CMS approval, артефакт, разрешение на delivery, подтверждённое публичное состояние. Ни один промежуточный успех не равен публикации.

| Операция | Фактический алгоритм, ответственность и пределы |
| --- | --- |
| `editorial.draft.assemble@1` | `editorial_core/owner_pure_operations.rs::AssembleEditorialDraft`: проверяет brief/roles/links/support IDs, исключает неактуальную и нерелевантную support, строит planned blocks и missing required roles. Это план, не готовая статья; CallerSupplied, не аутентификация источников. |
| `editorial.draft.normalize@1` | `NormalizeEditorialDraft`: нормализует переносы, block type по role, проверяет однозначность roles и совпадение section/block/body, BLAKE3 тела. Не дополняет факты и не меняет цитаты. Body hash не равен full-revision identity. |
| `editorial.draft.generate@1` | `temporal_editorial_provider/src/main.rs` → `editorial_core/generation.rs`: exact prompt, source snapshot, model/quote, one-use SQL permit, OpenAI transport, typed response renderer, проверка billable usage и receipts. Не гарантия достоверного текста. Не повторяет неоднозначный send. |
| `editorial.draft.submit_manual@1` | `temporal_pg_effects/manual_editorial_owner.rs`: проверяет History и issued task, восстанавливает canonical request, типизированно принимает manual response и сохраняет completion receipt через ограниченные SQL functions. Не вызывает LLM; ручной ответ не является approval. |
| `cms.review.request@1` | `cms_review_contracts::prepare_review_candidate` и `temporal_pg_effects/cms_review_owner.rs`: повторная нормализация, условная пригодность, точная revision identity, current scoped data и SQL receipt. Не выдаёт одобрение. |
| `cms.review.decision.check@1` | `CheckCmsReviewDecision`: совпадение request/candidate, допустимые identity/role/source/reason, проверка human-review policy. Pure, не аутентифицирует actor и не меняет БД. |
| `cms.review.decision.commit@1` | `cms_review_owner.rs`: реальная History и отдельная SQL authority; проверяет request/current revision и actor authorization, durable decision receipt. Может отозвать approval; проверенная DTO не является полномочием. |
| `cms.approved_revision.select@1` | `validate_selection` + тот же PG owner: exact full revision hash, approved decision, проверка latest stored decision и текущей пригодности. Не гарантирует неизменность approval в будущем. |
| `publishing.render_candidate@1` | `temporal/src/publishing_owner.rs` → infrastructure `publishing_owner_adapter` → `native_publishing_executor` и static_site_builder_adapter: читает canonical approved revision и актуальный scope, строит файлы/pages/identity/hashes. Не upload. |
| `publishing.artifact.materialize@1` | `materialize_current_native_candidate_in_tx`: заново получает CMS receipt и рендерит текущий candidate, проверяет полное равенство, immutable file write/readback. Подмена HTML не принимается даже с корректным digest; не activation. |
| `publishing.preview.validate@1` | `seo_steps/publishing_operations.rs` и `seo_domain/render_preview.rs`: проверка artifact/hash, HTML markers, canonical, links, blockers, deterministic diagnostic codes. В этом срезе canonical и ссылки проверяются по DOM, а не наличию текста; остаётся условная статическая проверка, не browser/security certificate. |
| `publishing.release.check@1` | `publishing_contracts::validate_release_check` + `execute_native_publishing_admission_in_tx` / `publication_release.rs`: связывает актуальную approval, candidate/materialization, preview, реальное immutable storage, записывает admission. Отдельная PG-owned очередь; не deployment. |
| `publishing.release.deliver@1` | `publication_release.rs::deliver_native_publishing_release` через `NativeCloudflareStaticDelivery`: exact release, проверка допуска, journal, ограниченный upload-only deployment, delivery receipt. Не считать acknowledgement доказательством публичной страницы. |
| `publishing.release.verify@1` | `verify_and_finalize_native_publishing_release`, `observe_live_release`: независимое публичное HTTPS readback всех ожидаемых файлов/байтов, HTTP status, hash и scoped finalization. Только подтверждённая доставка и readback допускают published state. |
| `publishing.release.rollback@1` | `rollback_native_publishing_release`: явный санкционированный business effect с exact previous verified release, scope/identity, journal и независимым readback. Не скрытый автоматический retry/fallback, не механизм обновления приложения. |
| `publishing.rebuild_impact.detect@1` | `DetectPublishingRebuildImpact`: пересечение changed dependency keys с предоставленной page lineage, trigger classification/priority, стабильный порядок. Не обнаруживает отсутствующие зависимости сам; CallerSupplied. |

### Исправление проверяемого дефекта

`ValidatePublishingPreview` раньше считал совпадение текста href или canonical достаточным. HTML comment или span с href могли имитировать реальные ссылки. Используется уже имеющийся scraper: единственный canonical link в head с точным href, реальные a/area в body, nav.breadcrumbs, JSON-LD script и DOM markers. Существующий render policy остаётся дополнительной проверкой; коды диагностики, DTO, contract и registry не расширены. Негативные тесты на comment, non-link href, duplicate canonical и commented H1. Это не полноценный HTML sanitizer, JS/browser audit или проверка содержания JSON-LD.

Первичный разбор 54/76; остаются 22 операции (Truth writes 3, Planning 2, Design/Media/Quality 6, Google 7, Monitoring 4). Не считать первичное чтение окончательной проверкой всех внутренних алгоритмов.

## Пятый предметный срез: Truth writes, Planning, Design, Media, Quality, Google, Monitoring

Последние 22 публичные операции первичного разбора. Сохраняются существующие владельцы, независимые Start, scoped authority и типизированный единый каталог.

| Операция | Фактический алгоритм, ответственность и пределы |
| --- | --- |
| `truth.verified.commit@1` | `temporal_pg_effects/verified_truth_commit_owner.rs` → `postgres_store/verified_truth_commit.rs`: locked полный набор durable candidates, governance, freshness, applicability, overlapping slots, rejection veto, повторная adjudication. Сравнение candidate-set и adjudication SHA256, atomic apply/demotion/receipt. Не принимает authored verdict как истину; не обращается к внешним источникам. |
| `truth.review.request@1` | `truth_review_request_owner.rs::execute`: attested History и отдельная SQL authority, task identity включает candidate/snapshot hash/claim digest; atomic task и receipt. Не голос и не Verified Truth. |
| `truth.review.submit@1` | `truth_review_request_owner.rs::submit`: два typed ports, exact task/decision/command hashes, authenticated vote, scoped SQL receipt, recorded/already_recorded. Решение редактора не заменяет повторную проверку актуальной Truth policy. |
| `planning.site_reconcile@1` | `planning_contracts/reconcile.rs::ReconcileSite` → `global_reconcile`: проверяет scoped tree/blueprints/links, охраняет существующие draft/review/approved/published identities, вычисляет orphan/conflict/retirement; retirement ограничен неприменёнными opaque plans. Не делает DB read, не определяет factual coverage. |
| `planning.site_plan.commit@1` | `temporal_pg_effects/site_plan_owner.rs` → `postgres_store/site_plan_commit.rs::commit_site_plan_typed`: повторно выводит допустимый change set через prepare_site_plan_write, сравнивает scoped актуальный snapshot, пишет IA/links/navigation/retirement и receipt в транзакции. Не генерирует материал. |
| `design.site_spec.validate@1` | `seo_steps/design_spec.rs`: проверяет identity, ordered breakpoints с base=0, columns, styles/templates refs, opaque sRGB contrast (4.5:1 normal, 3:1 large). Только авторская design specification, не фактическое исполнение CSS, не полный WCAG-аудит. |
| `media.asset.inspect@1` | `infrastructure/adapters/media_asset_adapter.rs::inspect`: private staged/inline source, BLAKE3 и точная длина, raster headers PNG/JPEG/GIF/WebP, signature-only иных форматов или unrecognized. Не декодирует все пиксели/кадры, не проверяет лицензию или отсутствие вредоносного содержимого. |
| `media.asset.materialize@1` | Тот же adapter: scoped content-addressed destination, staging/fsync, атомарный hard link без замены, readback manifest и digest. Файл остаётся приватным; это не optimization/transcoding/publication. |
| `quality.technical.audit@1` | `seo_steps/quality_audit.rs::AuditTechnicalQuality`: digest supplied HTML, DOM title/description/lang/viewport/H1, canonical/base, robots directives, links/images и отсутствующие измерения. Не проверяет реальный HTTP без предоставленного статуса, индексацию Google или доступность ссылок сетевым запросом. |
| `quality.browser.observe@1` | `infrastructure/adapters/playwright_rs_adapter.rs`: headless Chromium с sandbox, offline/live static/dynamic modes, independently admitted mediated GET, dynamic isolation, measurements/cleanup, bounded timing/error counters. Нативный owner выдаёт typed observation, не field data реальных посетителей и не исчерпывающий тест интерактивности. |
| `quality.browser.audit@1` | `AuditBrowserQuality`: проверяет source-dependent observation invariants, HTTP, layout overflow, timing/error/alt presence и incomplete resources; отсутствующие метрики отмечаются отдельно. CallerSupplied, mediated lab only, без сетевого эффекта и без автоматического вывода о реальном CWV. |
| `google.search_console.performance.query@1` | `google_contracts/wire.rs` + `response.rs::performance`: Search Analytics POST, scoped property, dates/dimensions/filters/aggregation/page, проверка row shape, unique keys, finite metrics/CTR, incomplete-data metadata. Provider observation, не полный перечень запросов или точные мгновенные позиции. |
| `google.search_console.url_inspection.inspect@1` | `response.rs::inspection`: index:inspect для property и URL, index verdict/coverage/canonical/crawl, mobile/rich results если предоставлены. Отражает данные Google об индексации, не live test страницы. |
| `google.search_console.sitemaps.list@1` | `response.rs::sitemaps`: GET с optional sitemapIndex, URL entries, submitted/downloaded/pending, errors/warnings и counts. Наличие sitemap не доказывает индексацию всех URL. |
| `google.search_console.sitemap.submit@1` | PUT exact property/sitemap, отдельный SearchConsoleWrite credential и admission, принимает успешный HTTP с пустым телом, receipt. Не гарантирует обработку sitemap или индексацию; явный внешний mutation effect. |
| `google.analytics_data.report.query@1` | GA4 runReport POST: exact property/date/dimensions/metrics/offset/limit, header/row validation, finite values, sampling и quota metadata. Сохраняет typed dimension/metric identities; не принимает GA4 sessions/users как число всех посещений независимо от настройки сбора. |
| `google.pagespeed.audit@1` | PageSpeed GET, Lighthouse response: requested URL equality, final URL, runtime failure, version/time, requested categories, score/units/audits. Это lab result, не CrUX field metrics и не гарантированный показатель Google ranking. |
| `google.crux.metrics.query@1` | CrUX queryRecord POST, exact URL/origin/form factor или подтверждённая нормализация, collection period, p75 и histogram; missing metrics остаются видимыми, 404 → NoData. Не синтетический lab result, не нулевое значение при отсутствии данных. |
| `monitoring.availability.observe@1` | `web_https_transport::observe_admitted_availability_v1`: pinned public HTTPS/robots policy, final response headers/status, elapsed time/redirect proofs, native Web permit и receipt. Единичное наблюдение, не uptime за период, не download/browser performance; transport failure не подменяется выдуманным HTTP status. |
| `monitoring.observations.persist@1` | `temporal_pg_effects/monitoring_owner.rs` → `postgres_store/monitoring_observations.rs::persist`: scoped ordered measurements, exact metric units, immutable batch + receipt, conflict typed refusal. CallerSupplied даже если declared_source_reference заполнен; не выдавать за authenticated Google observation. |
| `monitoring.observations.query@1` | Отдельный read role и SQL query, exact scope/identity, half-open UTC window/keyset page (до 50), проверка возвращённого payload/receipt. Не вычисляет missing samples и не гарантирует неизменность последующих страниц. |
| `monitoring.series.compare@1` | `seo_steps/monitoring_series.rs`: одинаковый subject/segment/metric, nonoverlapping ordered windows, min/max/count/incremental sample mean, absolute delta и relative ratio (None при нулевом baseline). Не time-weighted uptime, статистическая значимость, причинность или агрегированная CTR/position. |

Все семь Google операций используют единый `gsc_sync` native owner, `GoogleCommand` и `GoogleResult` на wire boundary. Перед send: real History, scoped policy, credential class, committed one-use permit; после: typed response, exact hashes/receipt и SQL confirmation. CredentialUnavailable отличается от NoData, QuotaExceeded и OutcomeUnknown. Реальный внешний ответ ещё требует live-приёмки.

### Исправление общей семантики мониторинга

Хранение и запрос требуют положительного UTC timestamp/window, а pure comparison раньше принимал нулевое/отрицательное время. Теперь `MonitoringSampleV1::valid_for` и `valid_observation_window` принадлежат существующему shared `planning_contracts::monitoring`; persistence/query/compare используют общие инварианты. Negative tests на -1/0, пустой интервал и недопустимый sample; сохраняются InvalidWindow/InvalidSample и все DTO, IDs и routes. Это не дополнительная операция.

## Итог первичной инвентаризации 76/76

Эта карта фиксирует прочитанные исходные алгоритмы и ограничения каждой операции, не полный proof их корректности. Установленная приёмка и внешний live outcome по-прежнему отдельны. Следующий предметный проход в рамках #150 должен закрывать конкретные недостатки, а не создавать новый интерфейс:

- Устранить ложную универсальность ранних Acquisition/Semantic/Planning/Truth эвристик (visa-specific vocabulary, фиктивные уверенности, отсутствие отрицаний/единиц/контекста). Проверять неродственные темы, разные языки, конфликтующие и неполные данные; не выдавать частичный результат за полный.
- Сохранить чёткую семантику evidence: сырые bytes, heuristic candidate, conditional assessment, persisted authoritative decision, external observation. Проверить диагностическую связь с фактическим источником и основанием решения; не повышать caller-supplied measurements или vector score до verified.
- Завершить устранение фактического смешения ответственности: крупные owner entrypoints и общие helpers анализировать по зависимостям, не делить механически. Не добавлять crate/очередь/исполнитель без доказанной необходимости.
- Проверить согласованность типизированных величин, временных окон, источников, отсутствующих измерений и ограничений на всех путях, особенно Google → Monitoring и Knowledge → Editorial. Нельзя считать совпадающий JSON или float достаточной предметной совместимостью.
- Подтвердить отрицательные и положительные проверки текущего SHA, CI latency, далее подписанный выпуск и физическая индивидуальная приёмка. Gate B только после Gate A.

## Предметное исправление 1: Acquisition и Semantic

Исправлены доказанные ложные срабатывания без новых DTO/operation IDs/owners:

- Общий `primitives::lexical::LexicalText` выполняет Unicode token/phrase matching и явные word-prefix stems; не произвольное substring matching. Это лексический helper, не семантический классификатор или новая зависимость.
- `classify_source_page`: purpose определяется точным label заголовка, последнего URL path segment или полного текста; host/query и отдельные слова в статье не определяют mode. Это консервативная эвристика, а не распознавание произвольной страницы; неизвестный тип остаётся ContentPage.
- `evaluate_dom_blocks`: устранены visa/document/currency score bonuses; score отражает предоставленную structural role, blank text имеет score 0 и не допускается. Не считать score вероятностью релевантности.
- `semantic.layer_route`: heading и body анализируются отдельно; source_tier/block_type не считаются текстовым доказательством. Токены и явные stems заменяют infix. Сохраняются существующие эвристические веса и low_layer_confidence. Неизвестный материал по-прежнему требует review.
- `semantic.entity_spans`, `semantic.operational_entities`, `semantic.editorial_topics`, `semantic.seo_signals`, `semantic.commercial_signals`: token boundaries предотвращают ложные совпадения ИП внутри микрочип, SEO внутри museo, SERP внутри serpent, price внутри priceless, service внутри microservice, closed внутри enclosed. Общий pain-point не должен автоматически получать visa-specific key; визовая специализация только при явном слове о визе.
- Regression tests: неродственные темы, metadata-only signals, чужие слова, non-visa editorial problems, neutral content role, URL host/query contamination. Исходные confidence values остаются heuristic, generic NER/negation/date semantics/Planning scope/Truth completeness требуют отдельного предметного исправления. Не заявлять полную универсальность.

CI #1464 был остановлен rustfmt до компиляции; точный hunk monitoring invariant test исправлен. Проверка нового HEAD нужна для всех изменений. Предыдущие описания алгоритмов выше фиксируют состояние на момент первичного аудита; этот раздел описывает внесённые изменения.

## Предметное исправление 2: процедурные кандидаты и Truth

- `seo_steps.extract_procedural_rules@1`: прежнее правило превращало любой caller-supplied fee/timeline/passport/insurance mention в обязательство даже при отсутствии текста. Теперь поддерживается небольшой явный grammar subset EN/RU: целые source clauses, обязательный визовый/консульский сбор с точным EUR-значением, processing time с целым числом дней, явно обязательный паспорт/medical insurance. Входные mentions должны совпасть с соответствующим источником. Числа извлекаются из поддержанных source clauses независимо от списка mentions; конкурирующие значения не сводятся к первому. Условия/отрицания/альтернативы/вопросы/цитаты по фиксированным маркерам исключают unconditional candidate. Это консервативный кандидатный фильтр, не универсальный анализ entailment или applicability. V1 output только rules: пустой результат не доказывает отсутствие требований; причины abstention пока не выдаются типизированно. Пороговые confidence остаются эвристиками.
- `truth.judge_completeness@1`: независимая ASCII numeric inventory из raw_text дополняет проверку supplied tokens, выявляет omitted/absent fragments; пустой assessment basis → 0 и HITL. Исключения/альтернативы/условия/отрицания EN/RU дают конкретный marker/reason/action; простое наличие ключа exception не снимает review. Сохраняется прежний bounded penalty score (не вероятность и не полнота всех утверждений). Не полноценная количественная семантика, календарь, единицы, multiplicity или доказательство корректной applicability.
- `truth.detect_contradictions@1`: invalid identity или nonfinite/out-of-range confidence → review, недопустимые assertions не участвуют в сравнении. Existing conflict pairs report potential discrepancy with applicability not established, not proven logical inconsistency; critical gate remains conditional. For actual typed scope conflict use the existing `truth.conflicts.resolve`.
- Tests: положительный EX-04 owner/Temporal fixture теперь содержит подтверждающий source clause; отрицательные cases: fabricated amount, unrelated fee, question, negation, conditional/alternative, fractional days, multiple source amounts with omitted mention, missing/forged numeric inventory and invalid confidence. Исторический CI #1472 не прошёл rustfmt; применены точные hunks из лога, без ослабления проверок. Новые subject tests и full CI ещё требуют подтверждения. Новых операций, DTO, владельцев, зависимостей или внешних действий нет.

## Предметное исправление 3: Planning и SEO demand

- `seo_steps.normalize_serp_queries@1` — lexical whole-word matching, explicit comparison/troubleshooting/commercial precedence, selected Polish markers. A coffee machine or priceless collection does not become a fee query merely by a substring. Reliability is still a bounded lexical heuristic, not observed ranking.
- `seo_steps.build_seo_opportunities@1` — Unicode topic matching, stable topic tie-break, one complete selected representative per (scope, family). Its query, intent, evidence and reliability come from the same observation; no longer mix the first input's metadata with a later winner's query. Regression reverses input with differing intents and confidence.
- `planning.ia.build@1` — same shared lexical matching for specialization, canonicalized ordering of topic keys, deterministic candidate order (descending graph score, then cluster key). Duplicate topics or URLs retain the first selected owner; rejected candidates remain diagnostics and do not create a duplicate page. Diagnostic IDs include rejected cluster identity. This is a deterministic ranking policy, not proof of superior topic quality.
- `planning.links.recommend@1` and existing reconcile mandatory-link calculation share `planning_domain::link_recommendation`. Required relation follows explicit parent edge, not labels alone; unrelated hubs and FAQ pages cannot invent mandatory links to every page in scope. Topic intersection is unique, sorted and excludes blank keys. Existing role names retained, no new link vocabulary.

### Architectural constraint discovered: genuinely generic site planning

Universal planning is not accomplished by changing title templates or renaming fields. `planning_contracts::PlanningScopeV1` and protobuf `SeoScopePayload` encode market, locale, country_code, visa_type, applicant_profile; `truth_domain::site_scope` restricts applicant profiles and defines persisted scope signature. `seo_domain::ia_planning::scope_paths`, `seo_steps::ia_build_step` and `planning_contracts::global_reconcile` prescribe country/visa hubs, levels and menu families. PostgreSQL natural identities, evidence scopes and publication consume those identities.

A coordinated migration is needed in the existing #150 line: one typed site/locale/topic scope with explicit subject-specific applicability, one explicit site hierarchy and page requirements independent of visa terminology, and a single canonical signature used by all contracts/SQL/adapters. Keep visa semantics in the visa-specific subject policy; do not smuggle arbitrary site categories into visa_type/applicant_profile or invent parallel execution. Before changing wire/schema/SQL identities, inventory consumers and define exact migration/retirement of obsolete representations and replay evidence. This slice does not yet implement that migration; full arbitrary-domain IA remains open.

CI #1480 stopped at rustfmt before compilation; exact formatting hunks applied. New algorithm regression tests and full acceptance still pending. No new operations, dependencies or owners.

## Предметное исправление 4: независимая структура сайта, первый срез миграции

Общий `planning_domain::hierarchy` теперь владеет проверкой explicit parent graph: unique page keys, existing parent, same scope, cycle detection и checked depth. Depth вычисляется по фактическим ребрам; существующий root depth offset сохраняется, неуказанный root depth становится 1. Несколько корней допустимы. Typed `ReconcileSite::validate_tree` и `global_reconcile::execute` используют один алгоритм. Global Reconcile больше не ищет первый country/visa hub для принудительного переподчинения всех страниц, не навязывает фиксированную глубину 2/3/4 и визовые menu/URL family defaults. Явные metadata сохраняются; пустые получают нейтральные site/site_root/site_child. Missing/cross-scope/cyclic parent graph отклоняется, а не исправляется выдуманной связью. В валидном дереве orphan list пуст. Existing IA visa policy по-прежнему формирует свои явные hubs/labels; это единственный пока реализованный scope, не универсальная IA.

Regression coverage: произвольные ветви furniture/warranty/hardware и отдельная delivery, глубина, explicit edges, обязательные ссылки только между parent/child, missing parent, cross-scope parent, cycle, duplicate key. Native Windows rustfmt 1.100.0 read-only stdin check прошёл на четырёх затронутых Rust-файлах; CI pin 1.100.1, exact-head full CI требуется. CI #1489 stopped before compilation at rustfmt; exact log hunks applied. No Windows installation or application activation.

### Точная граница оставшейся миграции scope (в рамках #150)

| Канонический источник | Привязка, которую нельзя обходить |
| --- | --- |
| `app/contracts/proto/temporal_payloads.proto::SeoScopePayload` и `planning_contracts::PlanningScopeV1` | Обязательная схема country_code/visa_type/applicant_profile; shape/identity shared by Rust, wire, owner schema and catalog. |
| `truth_domain/src/site_scope.rs`, `planning_contracts/src/scope.rs` | Единственный canonical scope tuple/signature, validation of explicit raw tuple/hash, finite visa applicant profile vocabulary. |
| `app/db/schema.sql::site.site_scopes` | FK context_key → kb.visa_contexts; site identity and visa-specific context are conflated. |
| `app/db/schema.sql::site.keyword_clusters` | Natural UNIQUE(market, locale, country_code, visa_type, applicant_profile, seed_keyword, cluster_version); generic scope needs one exact scoped natural identity, not nullable visa placeholders. |
| `app/db/schema.sql::site.page_nodes/page_blueprints/silo_groups` | Visa defaults, blueprint identity and URL/intent uniqueness; maintain stable protected page identities, valid graph ownership and canonical URL uniqueness. |
| `20261125_0020_operation_dag_run_governance_v1.sql` | Governance context_key NOT NULL FK kb.visa_contexts, i.e. admission itself is domain-specific, not only Planning. |
| `20261204_0008_native_site_plan_commit.sql` | SQL admission checks country/type/profile and equality to kb.visa_contexts; independent owner receipts must retain actual scope authority. |
| `20261206_0003_native_site_knowledge_observations.sql` | Scope/context identity and readback relationships are enforced for site state. |
| `infrastructure/src/adapters/sqlx_seo_adapter/scope_bootstrap.rs` and `postgres_store/src/site_plan_commit.rs` | Scope creation/lookup and native snapshot serialization assume visa identity. |

Следующий связанный срез: first define one canonical typed subject/context identity and site scope (explicit domain/application applicability, not arbitrary JSON or magic placeholders); migrate wire declarations, signatures, actual DB context/admission/constraints and all consumers together. Visa becomes a subject-specific typed policy, not common governance requirement. Preserve tenant/scope checks, owner authority, immutable receipts and exact history evidence; no fallback or parallel execution path. Inventory all remaining consumers before cutover, test non-visa subject from actual owner Start through durable plan/readback, and separately visa policy. Existing known visa scope is still used at this commit; full generic scope migration remains unimplemented. Do not call generic pure hierarchy proof a generic installed site proof.

# siteArchitect — предметная карта и аудит исходных алгоритмов

Единственный план работ — [#150](https://github.com/iamaman11/alegria-site/issues/150), предметный объём — [#94](https://github.com/iamaman11/alegria-site/issues/94).
Это навигация по реализации и проверяемые выводы аудита, не второй реестр операций, не схема исполнения и не акт готовности.

## Как выбрать операцию по задаче сайта

В новом сеансе вызовите `site_architect_tools` с аргументом `{"guide":"tasks"}`.
Выберите задачу по ожидаемому результату, затем запросите её код. Например,
`{"guide":"U02"}` показывает, как вернуться к существующему сайту.
`{"guide":"S04"}` раскрывает требования к обзору, связанные контракты,
решения автора и проверки полноты. Вызов с `{}` по-прежнему возвращает весь каталог.

Те же три запроса через CLI

```sh
cli_tools site-architect tools --guide tasks
cli_tools site-architect tools --guide U02
cli_tools site-architect tools --guide S04
```

- `targets` описывает цель и критерий приёмки из #94. Классы эффекта в проекте
  означают вычисление (P), чтение (R), запись (W), наблюдение или обращение
  к поставщику (M), внешний эффект (X). `stage` задаёт этап разработки.
- В `related_contracts` поле `review.user` объясняет, какое решение остаётся
  автору. Поле `review.check` задаёт проверку результата. Предлагаемые объединения
  и служебные шаги остаются доступны по текущим ID до проверки преемника.
  Например, авторский ввод C02 доступен независимо от генерации C07.
- Для проверки доступности передайте объект `operation` из выбранной строки
  в `site_architect_operation`. Сверьте фактического владельца, версию, порты,
  полномочия и ограничения. Отсутствующий владелец обозначен `null`.
  Справочник не выполняет запросы к поставщикам и не запускает Temporal.

### Состав операций после добавления загрузки плана частями

Для 92 действий предусмотрены **142 операции**. Состав зафиксирован в
[`product_review.actions`](../app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json)
единой матрицы. В каждой строке `operations` перечисляет точные ID и версии.
Сверка с 171 исходным контрактом выполнена по [#235](https://github.com/iamaman11/alegria-site/issues/235).
Для L03 уместны два способа сохранения. Если план помещается в одну команду,
используйте `planning.site_plan.commit@2`. Для передачи частями используйте
[`planning.site_plan.upload@1`](../infra/site_architect/README.md#multipart-site-plans).
Промежуточный ответ `staged` подтверждает приём части. Только `committed`
содержит номер новой редакции.

| Решение | Число | Правило |
|---|---:|---|
| retain | 55 | Сохраняется точная версия. При проверке полного каталога владелец, хеш контракта и хеш схемы должны совпасть со свидетельствами исходной ревизии. |
| revise | 66 | Изменение смысла либо объединение функций с проверкой переноса возможностей. Старую схему нельзя выдать за новую. |
| split | 8 | Самостоятельная цель или право внутри существующего действия. Сюда входят создание сайта, загрузка плана частями, кластеризация, сравнение сохранённых редакций, запрос редакционной проверки, снимок, сборка и фиксация выпуска. |
| expose | 4 | Открыть самостоятельную возможность поверх внутреннего механизма. Это заказ черновика, оценка браузерных данных и две операции расписаний. |
| add | 9 | Новые задачи с отдельными входами, результатами или полномочиями. Включая ранжируемые запросы конкурента, пересечение спроса и импорт журналов обхода. |

В исходном обзоре KEEP относится к полезности функции. Сохранение неизменной версии
решается отдельно. Например, для № 5 и 113 нужны объединённые входы разбора и
импорта, для № 52 — чтение оснований решения, для № 60 — разделение прав рецензента
и автора запроса, для № 101 — хранение многомерных наблюдений. Так объясняется
расхождение между 63 KEEP и 55 неизменёнными контрактами.

В ответе по конкретному действию `final_operations` содержит проектные границы.
Для новых интерфейсов `ports` фиксирует имена входа, результата и ошибки.
Для сохранённых действуют исходные типы владельца в `source_contract` и схемы
`structural_owner_report` полного отчёта. `authority` задаёт требуемую возможность,
`readback` — где проверить запись после перезапуска, `sources` — откуда перенести
возможности и регрессионные примеры. Исторический номер указывает на `review.check`
и первичный опыт. Поле `input_basis` задаёт пример самостоятельного ввода и
возможных производителей данных. Циклы чтения, изменения и повторного чтения
здесь естественны. Граф одного исполнения проверяется отдельно.

`gap: true` отмечает отсутствие прямого соответствия в исходных 171 контрактах.
Для всех девяти случаев `resolution` содержит решение, отрицательный пример
и проверяемые имена функций или структур. Реальные маршруты определяются
только установленным каталогом. Появление ID в проектном списке не даёт ему
маршрут, полномочия или положительное свидетельство Gate A.

| Действия | Почему разделены | Проверка |
|---|---|---|
| P01, P02, P03 | Наблюдение разрешённой цели, расчёт изменений без сети и применение точного разрешённого плана имеют разные полномочия. | Пустая разница, чужой домен, частичная запись и сверка по исходному ID. |
| P08 | Человек решает судьбу одного манифеста в одной среде. P07 проверяет действительность решения. | Одобрения редакции страницы недостаточно. Замена среды и отзыв решения блокируют доставку. |
| P11 | Сейчас № 167 соединяет проверку с финализацией. P10 выдаёт проверяемое свидетельство. Только P11 меняет опубликованную версию, историю, ссылки и outbox одной транзакцией. | Отказ при гонке версий или несовпадении байтов. Повтор подтверждения не создаёт дубликатов. |
| P12 | Чтение по сайту, среде и исходному ID доступно после потери ответа. Восстановление журнала с эффектом в чтение не входит. | Неизвестный исход виден в новом сеансе без повторной доставки. |
| Q05 | Стабильные ключи замечаний и покрытие нужны даже при одинаковом количестве ошибок. M11 остаётся сравнением метрик. | Исправление одной ошибки и появление другой различимы. Непроверенная страница остаётся неизвестной. |
| M12, M13 | Логический владелец temporal_schedule использует существующий адаптер Temporal. Настройка разрешённых наблюдений и чтение фактического состояния требуют разных прав. | Смена расписания с устаревшей версией отклоняется. Читатель не может запустить эффект. Пропущенное срабатывание не становится нулевым измерением. |

Переход выполняется в этапах 2–9. Сначала проверить преемников по всем исходным
сценариям, отказам и истории, выполнить миграцию данных и только затем заменить
публичные маршруты. В частности, выделение P11 требует одновременного отключения
финализации в старой № 167. Повторная публикация прежней бизнес-версии требует
нового допуска. Изменения исполняемой матрицы и тестов доказательств входят
в тот же предметный PR. Исторический CSV не переписывается.

### Как воспроизвести сверку

Единая JSON-матрица содержит раздел `product_review`. Поле `baseline` сохраняет
решения по 76 исходным ID. Поле `contracts` связывает 171 точную пару ID и версии
с номером опыта [#235](https://github.com/iamaman11/alegria-site/issues/235).
Сверка проходит по 22 задачам и всем предложениям A1–A14 и B1–B11.
Новые целевые ID выводятся отдельно от действующих объявлений владельцев.

```sh
python3 automation/check_site_architect_action_matrix.py --coverage-json
python3 automation/test_site_architect_action_matrix.py
cd app/rust
cargo test --locked -p cli_tools -p seo_application site_architect
cargo test --locked -p truth_domain --lib separate_complete_reports
cargo test --locked -p editorial_core --lib one_build_request
cargo test --locked -p planning_domain --test site_inventory -- --nocapture
```

Добавьте к первой команде `--catalog-audit <путь-к-отчёту-V3> --require-complete-v3`
для сверки с выгрузкой владельцев. В `structural_owner_report` видны владелец,
идентификатор сборки и фактические схемы из проверенного по форме отчёта.
При отсутствии доказательства поле остаётся пустым. Для выпуска требуется
отдельная проверка точного SHA в `assemble_site_architect_release_catalog.py`.

Проверки границ фиксируют исходное поведение. Две успешные порции из 64 и 1
утверждения теряют конфликт между строками 1 и 65, общий запрос отклоняется.
Одна заявка Astro принимает 512 страниц и отклоняет 513. На этапах 2 и 8
нужны проверки полного снимка поверх этих локальных ограничений.
Тест перелинковки сравнивает каждое обязательное ребро с эталоном двух деревьев
с повторяющимися ключами, разными языками и разным числом дочерних страниц.
Он охватывает 65, 513, 10 000 и 100 000 страниц. Время генерации не включает
обход Neo4j, сборку, доставку и измерение поисковой выдачи.

## Как читать приложение

- Предметная декомпозиция, исторические решения по 76 ID, проверка 171 контракта и ссылки на точные Rust-объявления: `app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json`. Существующий `automation/check_site_architect_action_matrix.py --coverage-json` извлекает конкретные Input/Output/Failure из исходников; не дублировать эти типы в руководстве.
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
Настройка общего OAuth, проверка доступа к конкретным ресурсам и коды ошибок описаны в [руководстве по подключению Google](GOOGLE_CONNECTION.md).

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

## Предметное исправление 5: общий корень предметного допуска

Уточнение предыдущей карты: действующий native DAG V2 уже использует независимый `pipeline.operation_dag_business_runs_v1` и `operation_dag_run_governance_v2` (migration 20261125_0022). Требование seo_site_build относится к историческому V1. Не переносить его в V2 и не создавать новый механизм допуска. V2 business root, governance и one-step DBA policy проверяют существующее immutable `pipeline.tenant_context_ownership`. Его прежний FK на kb.visa_contexts был фактическим ограничением.

Migration `20261207_0004_subject_context_ownership.sql` изменяет именно эту существующую таблицу: subject_kind visa/topic, generated visa_context_key с обязательным FK для visa и строгая canonical topic identity `topic|site_key|topic_key` для topic. Existing visa bindings сохраняют исходные keys/tenant/provenance; не переписываются receipt или History. Отдельная регистрация topic допускается только независимым DBA; без автоматических grants, aliasing, fictional visa rows or alternate authorization. Existing immutable ownership trigger сохраняется. FK ON UPDATE CASCADE заменён NO ACTION: key ownership already immutable. Rust `truth_domain::site_scope::TopicContextIdentity` проверяет ту же bounded ASCII key grammar; natural-language topic labels не являются identifiers.

Existing PostgreSQL native site-plan integration fixture now applies migration to a populated ownership table and exercises current business-root issuer: expected own topic allowed; foreign/unregistered denied; invalid topic key and missing visa FK denied; temporarily granted INSERT does not let ordinary issuer provision topic context. This is a real SQL test specification, not yet CI PASS and not a completed native topic Start. Existing site-plan fixture continues on original visa scope. No new table, executor or owner. Generic Site Scope, admission checks specific to PG site operations, native subject plan/readback, generic IA/blueprints remain open. No production DBA provisioning performed.

### Verification regression from #1494

Impact and Architecture and Rust succeeded, but verify failed three infrastructure expert_extraction_core tests (114 passed, 3 failed, 1 ignored in that crate). The overall run was cancelled after subsequent changes. Causes: older fixtures asserted mandatory consular fee from generic bare fee; overly broad section-level preposition for suppressed unrelated footer content; competing amounts intentionally no longer emit unconditional scalar candidates. Adjusted positive fixtures to explicit mandatory visa source clauses; narrower standalone qualification detection, preserving exact clause matching and cross-clause negation/condition refusal; conflict fixture now requires no verified result, one remaining explicit passport candidate, completeness review and HITL. No suppression of test failures or broadening of fabricated fee extraction. Potential conflicting scalar values still lack a dedicated typed abstention result; current refusal is through completeness diagnostics. Native rustfmt stdin check used to identify and correct the layout hunk; full CI remains mandatory.

## Предметное исправление 6: единый тип Site Scope в нативном pure Planning

Точная инвентаризация архивного снимка 90fbc5d выявила 31 файл с PlanningScopeV1 / SeoScopePayload / derive_scope_from_payload, включая исторические protobuf consumers. Вместо отдельного нового planning API существующий `PlanningScopeV1` теперь enum Visa/Topic, две disjoint strict object shapes (deny_unknown_fields). Visa shape retains original field names and signature. Topic requires market, locale, site_key, topic_key; mixed visa/topic fields are rejected, no magic visa placeholders. `normalized/signature` derive exact canonical tuple and BLAKE3 using existing identity functions, verify supplied hash/tuple; topic context matches previous TopicContextIdentity grammar. Pure validation does not authenticate tenant authority.

Native existing NormalizeSerpQueries/BuildSeoOpportunities use the same validated signature and shared algorithms as their historical transport adapters. Explicit scope rejects foreign SERP patterns/graph context. Native BuildInformationArchitecture chooses subject layout, with shared append_clusters (ordering, classification, collision diagnostics). Topic root /{locale}/{site_key}/{topic_key}/, neutral topic_scope blueprints (overview/related_pages, FAQ for leaf), no automatic visa support-derived pages. This is a conservative candidate plan, not an arbitrary authored hierarchy or a completed editorial factual brief. RecommendInternalLinks remains shared. ReconcileSite and prepare_site_plan_write normalize the same scope enum and call single global_reconcile implementation with validated signature. Native pure scenario covers Normalize → PrepareOpportunityInput → BuildOpportunities → IA → Links → Reconcile, rejects mixed/forged scope. Existing operation references remain 76, owner routes unchanged; expanded strict owner schema must be accepted in exact-source catalog/CI/History, no claim of historical catalog replay yet.

Historical SeoScopePayload and visa-specific DB owners are not silently generalized. Native PostgreSQL site-plan commit explicitly refuses Topic via visa_payload before any SQL write. Next mandatory cutover: extend existing site.site_scopes identity and context FK, actual SQL admission and snapshot serialization, canonical navigation/persistence constraints, then native non-visa Start/receipt/readback. Editorial/Publishing and broader knowledge contexts still need subject-specific review. No database or production authority mutated.

CI #1500 impact and architecture-and-rust passed; Verify policy failed because check_expert_core_activation_contract still expected old name of conflicting-values test. Updated exact source guard name, not suppressed test. New slice formatted with existing Windows Rustfmt via read-only stdin and atomically committed formatting batches; CI 1.100.1 remains authoritative. No full green or full universal-site claim.

## Предметное исправление 7: универсальный persisted Site Scope и native plan commit

Migration `20261207_0005_site_scope_subject_identity.sql` expands the existing site.site_scopes table; no new registry/table/route. Visa subtype retains a FK to kb.visa_contexts; topic subtype has strict site/topic keys and FK to immutable tenant_context_ownership with subject discriminator. Topic has no visa fields. Identity binding is DBA-provisioned and immutable against the normal writer. Scope signature remains the existing Rust canonical BLAKE3 identity; topic SQL constrains its shape and exact identity fields, not independent BLAKE3 calculation. Existing native prepare_site_plan_commit_v1 replaced forward-only; retains exact Start/approval/grant/tenant/History/hashes, locking, receipt and replay checks. Subject-specific scope admission checks the same authorized context. Market/locale navigation remains a single shared projection, and this slice explicitly refuses a mixed tenant, visa/topic or distinct topic-site key in that partition instead of merging unrelated sites. This is a conservative current partition constraint, not fully generalized multi-site navigation. Existing scope counts/status update no longer rewrites identity from keyword clusters. The canonical PG writer loads the exact persisted subject scope, normalizes it through PlanningScopeV1 and persists both variants through one transaction. Historical migration files unchanged.

Native PG/Temporal integration fixture extends populated visa upgrade with a DBA-provisioned Topic binding, rejects malformed/unregistered bindings and writer identity mutation, actual one-node Topic commit, exact repeated receipt with no duplicate outbox, wrong-context admitted plan refusal, independent Topic readback, both existing and new child replay checks. Test uses explicit two-page tree without invented keyword-cluster evidence; not a full demand-to-storage composition. Topic keyword-cluster persistence/natural identity, Editorial/Publishing and broader knowledge still require coordinated subject migration. No production database applied or Windows application installed.

CI #1516 Impact and Architecture and Rust passed; Verify policy failed C004. Raw JSON test moved from pure scope.rs to existing approved operation_owner_schema_json.rs boundary without adding exception. #1517 and #1518 stopped at rustfmt on three lines in site_plan_commit.rs; exact hunks fixed. Current source still needs complete compile, SQL integration, catalog and History Replay acceptance. No Gate A/B or installed Topic acceptance claim.

## Предметное исправление 8: сохранение принадлежности кластеров и стабилизация CI

CI #1519: Impact, Architecture and Rust, Consistency PASS. Verify остановился на двух старых IA тестах (116 passed, 2 failed в seo_steps): прежние assertions требовали owner chain через suppressed page и двух page_nodes с одним URL. Теперь тесты проверяют единственного реально оставленного owner, стабильность результата при перестановке input и отдельные conflict keys для разных отвергнутых кластеров. Existing prepare_site_plan_write keeps conflicts with missing/self-identical candidate as receipt diagnostics rather than inventing FK rows.

Detected an additional subject boundary bug: final keyword merge keyed only by (seed_keyword, cluster_version) could merge separate scopes. Shared algorithm now keys by (scope_signature, seed_keyword, cluster_version). Native BuildSeoOpportunities enforces a single observed scope even when full optional scope is absent (typed PrepareOpportunityInput preserves per-pattern identity); rejects mixed pattern/graph/page scopes and out-of-range confidence. These checks do not authenticate tenant authority. Regression tests cover independent same-keyword scopes and foreign graph page scope. No new operation or owner.

Actual DB writer is still legacy visa-shaped planning_persistence.rs, with natural tuple market/locale/country/type/profile and mutable scope_signature on cluster-key UPSERT. Do not equate pure merge correction with DB migration. Native Topic commit test remains explicit tree, not persisted demand composition. Next cutover must migrate the existing cluster identity/owner coherently and respect native admission (pure PL-03 cannot silently add SQL side effect). Navigation is also consumed by sqlx_static_site_adapter publication read/fingerprint and lock queries. Multi-site partition migration must update writer and reader together; previous conservative refusal remains active. No unsafe schema relaxation.

CI #1520: Impact and Architecture and Rust PASS; Verify cancelled after newer commit; rust-security FAILED due to newly published RUSTSEC-2026-0649 and RUSTSEC-2026-0650 for serde_json 1.0.154. Both require >=1.0.157. Workspace minimum and exact Cargo.lock entry updated to 1.0.157 using crates.io version checksum, verified non-yanked, same published feature map and compatible locked dependency versions. No audit ignore, blanket allowlist or new crate. Lock edit is constrained to one package entry; actual cargo resolution/build/audit still requires CI. No completed full CI or installed acceptance claim.

## Стабилизация native Gate A: исправление фактической цепочки миграций

CI #1523: Impact, Architecture and Rust, Verify, Rust Security PASS. Четыре обязательных E2E shards failed: pg_app_planning and pg_effect_cms_planning shared SQLSTATE 42704 in 20261207_0004; temporal_seo_steps rejected a blank scope_signature in independent PL-03 input; temporal_grant_composition expected a directory exclusion for a non-exact "Approved directory" label.

Critical correction to earlier sections: accepted migration 20261203_0002_truth_run_context_observation.sql already removed the visa FK from pipeline.tenant_context_ownership and made it generic. Do not reintroduce that FK or classify all historical generic contexts as visa. Unmerged 20261207_0004 now contains only canonical topic-prefix / DBA provisioning guard on the existing immutable registry. 20261207_0005 retains the visa-specific FK on site.site_scopes and topic-specific FK to existing generic ownership, without a new discriminator in the authority registry. Migration fixture explicitly preserves preexisting non-visa and visa ownership, denies malformed topic provisioning and unauthorized INSERT, and verifies a generic context without a visa record cannot bind a visa Site Scope. Existing authority and exact History/Start/grant/tenant checks unchanged.

Native fixtures now use explicit nonblank PL-03 scope and a genuinely exact Directory page identity, and grounded procedural source rather than fabricated fee mention. No weakening of owner validation or removal of independent Start/readback/replay tests. All five files changed in atomic commit f80f18e570c75b59e876eeac45a86ba06f6deccb. Full CI #1524 must confirm these changes, particularly actual migrated Topic commit and independent readback. No DB application to production, no merge. No further schema expansion before baseline stabilization.

## Предметное исправление 9: типизированный инвентарь кластеров и единый writer

Baseline exact CI #1526 at ef463e6 SUCCESS (48 PASS, 15 skipped). Actual native Topic commit, receipt, scope refusal and independent readback verified by #1525/#1526. This is disposable CI, not installed acceptance.

`OpportunityKeywordClusterV1` moved unchanged in shape from seo_steps to existing planning_contracts; same typed DTO shared by PL-03, IA, Reconcile and PostgreSQL. `IaBuildOutputV1.keyword_clusters` is explicit inventory (empty is meaningful for manually authored trees without demand). IA validates scope/identity/status/version/confidence and natural duplicates, passes full candidate inventory. Reconcile validates inventory and page references, preserves existing cluster inventory, refuses rebind, duplicate natural identity or missing referenced cluster. Snapshot comparison includes the inventory. Native CommitSitePlan persists only explicitly desired cluster rows inside the existing admitted SQL transaction before page writes and receipt finalization; canonical snapshot reads typed inventory, no hidden demand operation or separate owner. Existing legacy opportunity writer calls the same PostgreSQL helper, resolving existing natural owner by scope/keyword/version. Shared writer refuses cluster-key rebind; writes existing projection/outbox events, does not verify topic evidence or call providers.

Migration 20261207_0006 creates scope/seed/version uniqueness and removes exact predecessor visa-tuple constraint, refuses incompatible/duplicate historical data rather than silently deleting; immutable identity guard covers cluster key/scope/seed/version and scope projection fields. Native test grants INSERT plus limited metadata UPDATE to the existing plan writer (deployment role provisioner must receive these exact permissions separately; no production grants made). Topic native test now supplies a typed cluster referenced by a page, checks SQL row and nullable visa field, exact receipt replay and no duplicate row, rejects duplicate natural identity and scope mutation. Pure regression checks foreign/duplicate/missing cluster inventory. Existing SiteStateRead returns page state, not full cluster inventory or complete snapshot retrieval; remaining operator-visible inventory/readback and multi-site navigation require follow-up. Subject model still supports Visa/Topic, not arbitrary fully general multi-site publication.

Code commit 9f7828a83f92ab94e8068cc4ed9c975182272e26; CI #1527 stopped at Rustfmt; applied exact emitted hunks in f8efef5, removed unused DTO import. Full new-slice compile/SQL/Temporal/catalog/replay pending. No new operations, tables, services, dependencies or production database/Windows installation; no merge.

### Cluster writer startup capability correction

CI #1530 (4570a39) passed 46 jobs, including the PostgreSQL app planning shard; native pg_effect_cms_planning timed out, so the new Topic cluster acceptance is not established. Source inspection identified a concrete mismatch: the existing native worker startup capability allowlist excluded site.keyword_clusters while both integration roles now grant INSERT and limited UPDATE. The owner could reject its own deployment role before serving any Activity. The worker now explicitly requires cluster SELECT/INSERT and precisely the five mutable metadata UPDATE columns, rejects any UPDATE of identity or other fields, and retains all existing unrelated write/DELETE/TRUNCATE prohibitions. No broad UPDATE grant or authorization bypass. The native integration test now identifies each case and reports actual parent/owner process exit status on timeout, without increasing the timeout or introducing sleeps. The prior CI does not contain process exit diagnostics, so startup mismatch is a code-confirmed defect, not independently proven to be the sole cause of the timeout. No navigation migration mixed into this repair.

## Предметное исправление 10: точная область навигации и публикации

CI #1531 at 2cd55ef SUCCESS (48 PASS, 15 skipped), confirms previous native typed cluster commit slice. New navigation cutover in 603f0e6 and follow-up: the existing writer now uses only the canonical scope_signature, deriving market/locale from the authoritative row. One scope = one current navigation tree (navigation_scope:<scope_signature>), exact page and retirement filters, scoped silo groups. Publishing loads only matching tree/item/group scope and locks that same tree for candidate/public fingerprint. Existing legacy Global Reconcile calls the same writer with its canonical scope, no old global writer or runtime fallback. Forward migration 0007 splits existing active market menus, preserves actual active item identities/labels and scoped group membership, supersedes old mixed tree; rejects ambiguous active rows rather than guessing scope. 0008 replaces only active exact Start admission, removing the former market-wide fence now that canonical writes are scoped. Existing tenant/context checks and receipts remain. Added test for same market/locale separate sites and real foreign-tenant populated menu upgrade, unchanged after admitted Topic commit; cross-scope Publishing fixture uses same market/locale. Migration 0007 runs on disposable common PG harness baseline before tests; native V3 applies explicit migrations. Tests still require exact-head CI. No production migration/refresh, no new operation or service; global administrative static snapshot remains a separate existing multi-scope export, not an authorized per-site publication. Existing public releases are not automatically redeployed by schema migration; the next normal render/refresh must use the new menu identity. Navigation remains per exact scope, not a proposed multi-topic shared site-wide menu.

### Navigation CI stabilization before editorial cutover

CI #1534: native Site Plan Commit PASS, including populated foreign tenant navigation migration and unchanged foreign menu after authorized Topic write. The combined CMS/Planning shard failed in native CMS, and two historical Temporal workflows failed at the materialization gate (missing PostgreSQL verified_rules_4 ledger; 3 verified rows, no vector rows). The independent CMS fixture did not apply navigation migration 0007 while the shared Publishing reader already uses the new column; added the real migration and case-specific failure diagnostic. Historical happy-path source fixtures contained an implicit fee statement and an explicit passport sentence not recognized by the deliberately narrow procedural grammar. Keep mandatory-payment evidence explicit in both synthetic HTML sources and their exact quote fixtures; accept the exact passport requirement sentence and test actual entity mention → procedural extraction with three required rules. No relaxation of negation, ambiguity, support, or projection checks. This is a source-confirmed mismatch and likely contributor, not proof of the complete legacy failure cause; the test additionally reports candidate-state counts on failure. No artificial delays or additional operations. New-slice CI must verify both historical workflows and native CMS. Editorial audit found fixed travel-visa fallback title, a deterministic consular-fee assertion, provider-specific travel-visa system text, and Visa FK/joins in native CMS receipts and publishing admissions. These are the next concrete cutover targets; not changed before current CI stabilization.

### Editorial neutralization and explicit scalar conversion

CI #1535 b581530: 51 PASS, 13 skipped, one failed truth_certification shard (plus aggregate failure). CMS/Publishing and two historical manual/restart workflows now pass. Full historical Truth certification only 3/16 pass; 13 mismatches, including absent candidate rows after conservative procedural abstention. Do not equate absence with rejection or weaken the verified-rule projection gate. Before accepting PR, resolve representation of source-grounded uncertain candidates and qualification gaps in the existing Truth model; do not restore arbitrary currency mentions as mandatory payments or merely rewrite expected results. Independent completed native Topic navigation and cluster tests remain evidence.

This slice removes fabricated subject-specific fallback editorial headings from the deterministic renderer and legacy provider overlay, uses one localized neutral review heading in markdown and Article schema, removes unsupported consular-fee category/exception assertion, centralizes subject-neutral provider system instruction and uses neutral section labels. Actual typed metadata and evidence validation unchanged. Also replaces legacy procedural candidate mapping's default zero, digit stripping and default DOCUMENT_REQUIRED with strict Result conversion, exactly one scalar with expected unit and explicit known rule, preserving valid literal zero, decimal comma and integer days. Canonical candidate intake propagates section/rule diagnostic rather than fabricating a value. Regression tests cover invalid/multiple/wrong-unit/fractional values. This does not fix all 13 historical certification cases; no claim of successful latest CI. Native CMS/publishing subject-specific receipt FK and active scope constraints, full generic Truth/Editorial subject model, installed acceptance and CI SLA remain open. No new operation, table, owner or service.

### Procedural abstention diagnostics

CI #1537 stopped at two formatting hunks in the editorial JSON boundary, fixed exactly in d230d16. CI #1538 cancelled after new commit. Commit 257e3e5 adds typed `ProceduralReviewReasonV1` and section-byte-range review items to the existing EX-04 output. Explicit obligations remain separate from review items. Reasons distinguish ambiguity, competing scalars, unsupported scalar statements, missing/mismatched mentions and unmodeled document mentions; no new fact, authority decision or mandatory rule is invented. Legacy procedural sweep and expert stage journal preserve the same review items; empty historical review field is omitted. Tests cover ambiguous source, mixed valid/unsupported numeric statements, multiple amounts even when a caller hides a mention, and actual native owner output. Mention confidence must be in (0,1]. Existing adjudication does not yet consume these items as durable review dispositions; existing completeness and verification gates are unchanged. This is diagnostic work, not a claim that the 13 failing Truth certification scenarios are fixed. Native EX-04 result schema changed; export/validate the exact release catalog and replay on new CI, do not mix old and new artifacts. No additional operation/service, no migration, no deployed acceptance.

### EX-04 review handoff to existing Truth completeness and resolution

CI #1540 stopped at one exact rustfmt assertion hunk, corrected in 4bdaa2c. This linked slice connects the five typed EX-04 abstention reasons to existing Truth MissingElement diagnostics and completeness scoring for eligible deterministic sections. Whole-section UTF-8 byte range and duplicate reasons are checked against the loaded raw source; malformed review input produces a traced ContractViolation. Each gap contributes to the existing needs_hitl and resolution pause decision. No candidate role, scalar, assertion, verification or rejection is fabricated. Existing explicit manual Truth mode retains its own candidate path rather than treating a heuristic abstention as an additional independent owner; the original completeness assessment still runs. Missing raw/entity/ontology/schema joins now return traced contract failures rather than panic. Tests cover every reason, malformed/duplicate range and monotonic conservative completeness. No new operation, table, owner, or service. This does not create durable review tickets for sections without candidates, repair all 13 certification mismatches, or establish exact-head CI success. Further subject-general Truth and CMS/Publishing acceptance remain open.

### Editorial compile boundary correction

CI #1542 Impact PASS, compilation failed E0433 in infrastructure's legacy provider/overlay adapter: editorial_core is not a direct dependency. Use the existing seo_steps::editorial_renderer re-export of the single editorial_core implementation for all five provider instructions, neutral overlay title and regression test. No new dependency or duplicated renderer. Exact-head full CI pending; no claim of Truth certification or installed acceptance.

### Distinguish section review from candidate decisions

The existing Truth step result retains section dispositions, but CandidateValidation previously labeled an abstention-only section accepted and final summary reported only candidate HITL counts. Deterministic eligible review-required sections now show needs_hitl even without candidate decisions. Adjudication exposes derived counts of unresolved sections and unresolved sections without candidate decisions, using the existing durable step results and final workflow diagnostics. Added a domain regression for an empty unresolved section. Candidate counters keep their exact meaning; no synthetic rule or queue task is created. The existing candidate-review queue requires an exact candidate identity; a durable independently actionable section-review ticket remains open. No exact-head CI success claimed.

### Restore explicit test evidence in five certification scenarios

Five historical certification scenarios (projection, rebuild, eligible primary override, conflicting official fee, non-independent mirror) are tests of admissibility and source governance, not tests of inferring an obligation from an implicit fee mention. Their synthetic HTML and exact model-stub quotations now explicitly state mandatory consular fee, consistent with the previously accepted happy-path fixture. In the conflict case actual second HTML says 120 EUR while stale stub said 35 EUR; stub now matches actual HTML and the existing expected 120. All expected_outcomes, source registry overrides, verification policies and no-promotion invariants are unchanged; conservative implicit-fee and qualification refusal tests remain. Other certification cases require further analysis. No claim of passing exact-head CI.

## Certification: separate extraction abstention from source governance

The historical visa certification suite previously expected candidate decisions from ambiguous or non-procedural text. This is inconsistent with conservative extraction: a missing candidate is not a rejected candidate, and a competitor's service fee is not a consular fee. Four scenarios now assert the actual explicit completeness evidence and a durable adjudication section requiring review (candidate-free review where no claim can be formed). Verified/rejected sets, projection, draft, publish and rebuild outcomes remain exact and unchanged. The reporter records actual section IDs independently of candidate decisions; missing review evidence fails the fixture.

Four source-governance scenarios (agency override, stale low-trust source, stale primary authority, weak corroboration) retain their original expected governance decisions and source metadata. Their synthetic source statements now explicitly assert a mandatory fee so they exercise governance rather than fail at extraction; the archived notice still explicitly says it is outdated and retained for record-keeping. The original reported/qualified sentences remain tested as extraction abstentions in the procedural unit suite. No runtime grammar, source authority, freshness, completeness or publication gate is relaxed. Exact-head CI is required; this is not a claim of passing certification or an independently actionable section-review task.

## Stage 2 — generic authored knowledge foundation

The accepted #94 subject audit defines 92 conceptual target handles, not executable IDs. The first implementation in the existing truth_domain adds a strict subject-neutral knowledge model (schema/entity type/predicate/cardinality/unit/applicability/validity/exact evidence). No new service, crate, dependency, DB or runtime registry. Reuse TopicContextIdentity and FactSourceV1/FactApplicabilityV1; site/topic and tenant remain explicit, with no visa assumption. Fixed-point decimal is exact and canonical, no hidden currency or unit conversion; dates validate Gregorian calendar and half-open intervals. Claims use closed value types and exact UTF-8 evidence spans/hash against supplied section; structural validity is neither entailment, verified truth, source authority nor authenticated tenant. Unknown applicability/validity stays NeedsReview. Comparison distinguishes different identity, explicit disjoint applicability/validity, equal value, multi-valued predicate and single-value conflict, without choosing a winner. Tests include non-visa furniture examples, cross-site, stale schema, unit, Unicode span, wrong wire types, calendar, duplicates and scoped comparisons.

This is the internal shared contract/algorithm slice for K01/K04/K07, not a public operation or proof of Temporal acceptance. Existing 76 public registry unchanged until the owner-native operation/descriptor/route and independent native tests land in the same versioned cutover. The PG owner must independently prove registered schema/entity/source/evidence/permissions and durable candidate/adjudication state; no caller report may confer Verified. No second catalogue or durable knowledge store is introduced. Exact-head CI required.

### Native generic Knowledge assessments (K01/K04/K07)

The existing Truth pure owner now declares, exports and dispatches `knowledge.schema.validate@1`, `knowledge.claims.validate@1`, and `knowledge.conflicts.classify@1`; one shared typed claim-set input, distinct assessment outputs, explicit conditional evidence. Both ValidateOnly and execute enforce payload tenant against admitted RunScope; no SQL/provider or source authentication. Batch validation rejects empty/oversize/duplicate IDs/inconsistent source section identities. Conflict evaluation compares all same-subject/predicate pairs after a single per-claim assessment, reports incompleteness rather than silently dropping invalid claims, and leaves uncertain comparisons visible. Initial max 64 claims bounds 2,016 pair records within existing 512 KiB DAG result budget; exact encoded budget still enforced. New tests reuse the existing native Truth one-node/receipt/readback/History replay suite, including forged nested fields and foreign payload tenant. The single existing matrix now has 79 transitional source declarations; three new generic actions are not installed/live accepted. Legacy public contracts still present pending verified subject cutover (not a commitment to backwards compatibility or final N). Target remains 92 reviewed capabilities. No new owner/dependency or execution mechanism.

### Durable authored schema foundation (K02/K03 schema portion)

Forward migration 20261207_0009 adds immutable exact schema revisions and a write receipt referencing the stored revision. Reuses the existing immutable topic context authority; no additional site or tenant registry. Existing exact Start gate extended in place for prospective schema commit/read IDs; both SQL functions require matching independently authorized parent and exact source bytes. No execution grants or public operation registration yet. PostgreSQL adapter validates typed next-revision request, exact readback and dispatch receipt, distinguishes missing revision, stale write, denial and uncertain transaction commit. Actual schema assessment remains centralized in truth_domain. Existing native PG fixture adds DBA-only storage identity/revision/immutability checks, not proof of native schema Start; exact owner wiring, issuer permissions and positive/negative native receipt/History proof remain to complete before cutover. Entities/candidates later reference exact schema revision. No direct SQL MCP or alternative runtime path.

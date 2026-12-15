# Добавление и изменение операции Alegria

Цель — менять один понятный предметный owner и только затронутые потребители.
Не нужно для каждой новой функции заводить proto, crate, отдельный слой, CI
job или универсальный фасад. Сначала изучите
[действующие границы](../docs/ARCHITECTURE_BOUNDARIES.md).
Для действий siteArchitect начните с
[карты #94](../docs/ISSUE94_OPERATION_DECISION_MATRIX.md). Она связывает
предметную область, ревизию контракта, узел рецепта и результат запуска.

## Быстрый старт для siteArchitect

Откройте [инструкцию по регистрации у владельца](../docs/OPS_SITE_ARCHITECT_OPERATOR_V1.md#как-добавить-или-изменить-операцию).
Для изменения существующей операции из корня проекта выполните

```bash
python3 automation/manage_operation.py find site_plan
python3 automation/manage_operation.py explain planning.site_plan.author@1
python3 automation/manage_operation.py bind planning.site_plan.author@1
python3 automation/manage_operation.py check
```

Команда `bind` находит файл по точной паре ID и ревизии и показывает разницу.
После добавления Rust-реализации для нового утверждённого кандидата используйте
`bind ID@1 --candidate CODE`. Для новой ревизии используйте
`bind ID@2 --previous ID@1`. Применяйте `--write` после проверки разницы.
Это меняет выбор в матрице. Регистрация обработчика у владельца, проверка совместимости
сохранённых планов и тесты поведения выполняются отдельно.

## 1. Определите владельца существующей операции

Найдите принятие решения и его рабочий маршрут:

```bash
rg -n 'имя_операции|публичный_тип|reason_code' app/rust
```

| Изменяется | Правильное место |
| --- | --- |
| HTML/PDF, robots, retry, source relevance | `acquisition` |
| VERIFIED evidence, HITL, Truth intake | `truth_domain` |
| Структура страниц, редакция, QA, ссылки, восстановление, approval | `seo_domain` |
| Композиция нескольких решений, эффекты через typed ports | `seo_application` |
| PostgreSQL, Qdrant, Neo4j, LLM, HTTP, Outbox delivery в историческом site workflow | `infrastructure::adapters` и выделенные capability/owner crates |
| Новый siteArchitect action с внешним эффектом | собственный независимый native owner через Temporal Child, **не** прямой вызов другого владельца |
| Внешние protobuf входы/выходы существующего шага | `seo_steps` wire mapper и Temporal activity |
| Длительные вызовы, retry, signal, replay, регистрация | Temporal workflow/worker |
| Общие значения без предметной политики | `primitives` или существующий `runtime_models` |

Примеры: `seo_domain::editorial` владеет правилами блоков;
`seo_domain::content_contract::validate` — единым набором QA blockers;
`seo_steps::{editorial_wire,page_wire}` — преобразованием protobuf.
Не возвращайте редакционные правила в удалённый `runtime_models::seo_blocks`.

## 2. Сделайте вертикальный срез

1. Поменяйте typed вход, выход и решение **одного** существующего owner.
2. Обновите действующие вызовы (Application, SQLx adapter, Temporal, CLI).
3. Удалите прежний дублирующий алгоритм и мёртвый re-export.
4. Если понадобился внешний эффект — определите конкретную операцию порта;
   не создавайте generic storage/provider architecture.
5. Меняйте protobuf только при реальном изменении внешнего Temporal контракта.
   При таком изменении нужны генерация, `automation/PROTO_CONTRACTS.md` и
   проверка существующего wire identity; не переиспользуйте удалённые теги.

Для типового локального изменения внутри существующего шага обычно достаточно
изменить доменный модуль и его реальные вызовы. Никаких обязательных десяти
пустых этапов нет.

### Новый siteArchitect action — один проверяемый вертикальный контракт

Новый инструмент не добавляет условие в generic DAG и не создаёт альтернативный
исполнитель. Владелец публикует **одно** версионированное
`operation_id@revision`, реальные Rust `Input`/`Output`/`Failure` DTO,
полные структурные V3-дескрипторы, эффекты, idempotency/invalidates и
owner-issued `ValidateOnly` Child. Оператор устанавливает trusted catalog
вне пользовательского recipe; `operation_protocol` выполняет центральную
проверку типа каждого producer→consumer ребра. Затем один
`AlegriaOperationDagV2Workflow` используется и для одного узла, и для
произвольной допустимой группы.

До отдельно подтверждённого реального владельца, tenant/source допуска,
Temporal History и независимого receipt UI/MCP показывают `not_ready`, даже
если DTO/план прошли локальную проверку. Pure-операции используют закрытый
native-канал без одноразового SQL grant; внешние эффекты сохраняют собственный
fail-closed допуск до принятия автоматической политики возможностей и квот
по #150. Наличие маршрута не означает возможность принять Produced-артефакт.
Контракт из проектной матрицы #94 не становится исполняемым по имени.
Нельзя отправлять SQL/HTTP/provider вызов из authoring CLI/MCP в обход Child.
Для независимой сверки parent/Child/Produced History используется узкий
read-only адаптер `temporal_owner_history`. Он зависит только от нейтрального
`operation_protocol` и Temporal client/proto SDK; не импортирует предметных
владельцев, не регистрирует Workflow и не выполняет бизнес-операции.
Исторические имена Activity и Workflow сохраняются.
Для PL-02 → PL-03 зарегистрирован технический pure-переход
`seo_steps.prepare_opportunity_input@1`: он сохраняет канонические сигнатуры
нормализованных паттернов, проверяет их согласованность и не создаёт графовые
доказательства. Это не новый предметный кандидат #94. Операции по-прежнему
доступны отдельно. Produced-ветка SEO использует native patch marker и
проверку реальных parent/Child/producer History до вычисления.

Проверку покрытия нескольких владельцев запускайте над одним собранным V3
каталогом. Команда использует те же проверки, что и загрузка каталога, и
показывает версии портов и ошибки, отпечатки контракта и схемы, build SHA и
наличие маршрута для каждого действия. Пропущенная обязательная операция или
несовпадение схемы останавливают проверку.

```bash
cargo run --locked --manifest-path app/rust/Cargo.toml -p cli_tools -- \
  site-architect catalog-audit --catalog-file owner-catalog.json \
  --require acquisition.classify_source_page@1 \
  --require seo_steps.extract_procedural_rules@1 \
  --require truth.judge_completeness@1
```

`structurally_valid_only` подтверждает структуру кандидата. Установка,
происхождение сборки, допуск и квитанции исполнения проверяются отдельно.

### Единая схема операций V3

В `app/rust/crates/operation_protocol` тип `Operation` связывает вход, выход
и ошибку. `OperationContract` задаёт идентификатор, ревизию, владельца,
артефакты портов, эффекты и правила повтора. `owner_schema_json` выводит
из них схему для чтения входа и записи результата и ошибки.
`owner_schema_v3` сверяет порты и отпечатки при создании и загрузке схемы.
Доверие к установленному каталогу проверяется отдельно.

Для нового JSON-контракта включите `owner-schema`
в крейте, который экспортирует схему. Для типа ошибки
один раз реализуйте `OwnerFailureSchema` с `SCHEMA_ID` и `SCHEMA_REVISION`.
Повторно используйте его во всех операциях с этой же ошибкой.

```rust
use operation_protocol::{named_owner_schema, owner_schema_json::typed_owner_schema};

// Имена changes и receipt уже есть в контракте записи.
let commit = typed_owner_schema::<CommitSitePlan>()?;

// Имена совпадают с полями AuthorSitePlanInputV1. Типы выводит компилятор.
let author = named_owner_schema!(AuthorSitePlan, current, edits)?;
```

Для `Infallible` используйте `infallible_owner_schema` или
`infallible_named_owner_schema` с идентификатором и версией владельца.
Если имя порта отличается от имени поля, свяжите их через
`InputField::<O>::new(port.name, |i| &i.field)`. Повтор, пропуск или
лишний порт приводят к отказу при построении схемы. Ошибка `Port`
содержит операцию, ревизию, направление, порт и причину. `PortCount`
показывает, когда выбран генератор с неподходящим количеством портов.

Для одного входа и нескольких выходов используйте
`owner_schema_with_outputs::<O>` и укажите по одному
`OutputField::<O>::new(port.name, |result| &result.field)` на выход.
Так `ObserveTruthSourceV1` связывает наблюдение и HTML-снимок с полями
результата. Генератор проверяет имена и полноту выходных портов.

### Четыре пути от контракта до результата

Пути в таблице указаны относительно `app/rust`. Для новой операции
добавьте тип и его обработчик в соответствующую регистрацию. Для новой
ревизии учитывайте действующие планы и истории. При согласованной замене
приложения завершите или явно разрешите старые исполнения, сохраните данные
и историю, а старые рецепты проверьте заново по текущему каталогу. Поддержка
старого исполняемого контракта не обязательна. Команда `manage_operation.py
diff OLD.json NEW.json` показывает структурные различия для диагностики,
не является условием выпуска. Для выпуска используйте реальный идентификатор
сборки и проверяйте точные контракты текущих владельцев.

| Пример | Где описать и зарегистрировать | Что проверяет владелец и чем подтвердить результат |
|---|---|---|
| Вычисление `planning.site_plan.author@1` | `crates/planning_contracts/src/author.rs` и `crates/seo_steps/src/operation_owner_schema_json/site_author.rs`. Обычное вычисление с одним входом добавляется через `leaf::<O>(External)` в реестре `seo_steps`. | Проверить доступные порты до запуска, затем обе части вместе. При переносе страницы сверить её ключ и ссылки. При отказе сверить тип и индекс правки. |
| Чтение `planning.site_plan.read@1` | `crates/planning_contracts/src/site_plan_read.rs`, строка `Reader` в `services/temporal_pg_effects/src/knowledge_schema_owner/operations.rs` и запрос в `crates/postgres_store/src/site_project.rs`. | Сверить область доступа до запроса и снимок через `validate_snapshot` после него. Проверить чтение известной ревизии и отказ для чужого проекта. |
| Запись `planning.site_plan.commit@1` | `crates/planning_contracts/src/lib.rs`, `services/temporal_pg_effects/src/site_plan_owner.rs` и транзакция в `crates/postgres_store/src/site_plan_commit.rs`. | Проверить происхождение входа, актуальность снимка, квитанцию и Outbox. Перечитать изменения независимо. Повтор и конфликт не должны создавать вторую запись. |
| API `google.search_console.performance.query@1` | `crates/google_contracts/src/lib.rs` и одна пара в `google_operations!` в `wire.rs`. Там же подготовить запрос, в `response.rs` разобрать и проверить данные. | Проверить свойство, период, измерения, строки и связь ответа с запросом. `services/gsc_sync` отвечает за допуск и отправку. При неизвестном исходе исключить повторную отправку. |

Общая схема не выдаёт прав на эффекты. Источник входа, доступ к проекту,
разрешение на запись или отправку и предметные ограничения остаются у
владельца. Для публичной диагностики используйте `OwnerFailureDiagnosticV1`.
При проверке CLI и MCP сверяйте код и позицию по истории. Строка из
журнала процесса сама по себе не подтверждает доставку ошибки пользователю.

## 3. Проверяйте поведение и последствия

```bash
python3 automation/dev_rust_feedback.py --base HEAD
python3 automation/check_ci_impact.py
python3 automation/check_module_boundaries.py
python3 automation/check_rust_adapter_boundaries.py
```

`dev_rust_feedback.py` включает локальные правки и даёт Cargo scope; для
committed diff можно указать `--base HEAD~1`. Не путайте это с доказательством
GitHub exact-head CI. Перед PR нужен `cargo fmt --all -- --check`; CI сам
выбирает `cargo test` и реальные suite по `automation/ci_impact.py`.
В Rust boundary guard `DAG_GENERIC_PARENT_STATIC_DEFAULT_CLOSURE=PASS`
гарантирует только provider-neutral Cargo source graph default generic
orchestrator. `DAG_GENERIC_PARENT_PHYSICAL_ISOLATION=RUSTC_AB_PENDING`
означает, что отдельный точный rustc A/B proof ещё не выполнен.

### Как проверить, что операция решает задачу пользователя

Сформулируйте ожидаемый результат до вызова. Сравните с ним конкретные поля,
используя независимый пример с известным ответом. Для записи перечитайте
результат отдельным запросом. Для отказа проверьте причину, точное место,
если оно известно, и отсутствие побочных эффектов. Оставляйте пример рядом
с тестами владельца. Подтверждение выполнения в CI учитывайте отдельно.

| Задача | Какой результат проверить | Что может пройти обычную проверку типов |
|---|---|---|
| Перенести страницу | Стабильный ключ, новый путь, ссылки в обоих направлениях, старый адрес после выпуска | Старая ссылка осталась в меню или потерялась связь с родителем |
| Исправить факт | При изменении источника видны затронутые утверждения и страницы, посторонняя редакция остаётся прежней | Обновление коснулось другого периода или языка |
| Сохранить план | Из двух конкурирующих правок принят один актуальный снимок, повтор запроса не порождает вторую запись | Квитанция есть, но перечитано состояние другой ревизии |
| Сравнить показатели | Сверены адрес, ревизия, период, сегмент и единица измерения. Пропущенное наблюдение явно отмечено | Сравнили разные устройства или приняли отсутствие данных за ноль |

Минимальная приёмка в PR:

- В новом owner есть тест решения (валидный, отказ, крайние значения).
- Компилируются все активные consumers, без запрещённых Cargo edges.
- Изменение соответствующего исходника выбирает настоящую integration suite,
  когда операция затрагивает внешнюю систему: CMS revision, Draft QA scenario,
  Temporal restart, Knowledge A13, Outbox A14 или Publishing A17.
- Все применимые jobs в **единственном** `.github/workflows/ci.yml` завершились
  `success`; отсутствие suite отражено как `not_applicable`, не как PASS.
- Измерены затраты, не добавлена новая церемония ради одного теста.
- Объединяйте принятый PR штатным GitHub Merge или Squash с доказанным
  точным PR head. Основной CI проверяет provenance, базу, идентичность Git
  tree и все обязательные задания принятого source CI; неподтверждённый
  способ слияния запрещён.

## 4. Release — отдельное действие

Для сверки всех предметных действий с проверенным каталогом передайте JSON
из `site-architect catalog-audit` в проверку матрицы:

```sh
python automation/check_site_architect_action_matrix.py --coverage-json --catalog-audit catalog-audit.json
```

Отчёт отдельно показывает объявление в Rust и наличие проверенной структуры V3.
`--require-complete-v3` завершает проверку ошибкой при любом пропущенном действии.
Фактический запуск и допуск проверяются в отдельной приёмке владельца.

Машинный отчёт `--coverage-json` (revision 2) показывает для каждого из 55
действий `evidence_stage`: `proposed_port_only`,
`rust_source_declaration_only` или `v3_structural_report_only`.
`readiness` остаётся `not_ready` на **всех** трёх этапах; поле
`missing_evidence` включает независимый допуск и квитанцию исполнения.
Ни исходный Rust-контракт, ни переданный JSON-аудит не доказывают реальную
установку owner, доступ пользователя или Temporal History. JSON-отчёт от
`catalog-audit` следует получать штатной Rust-командой из операторского
каталога: Python проверяет форму полученного отчёта, но не проверяет его
подлинность и не заменяет исходную проверку V3-дескрипторов в Rust.

Для приёмки **конкретного** уже реализуемого действия можно требовать
декларацию Rust и структурный V3, не блокируя остальные 38 запланированных
портов:

```sh
python3 automation/check_site_architect_action_matrix.py \
  --catalog-audit catalog-audit.json \
  --require-v3-for acquisition.classify_source_page@1
```

Это только структурный барьер, **не** продвижение в `ready`. Действующая
проверка матрицы в CI запрещает как замену общего `not_accepted` на `ready`,
так и добавление произвольных полей с заявлениями о готовности. Положительная
готовность возможна только после отдельной проверяемой runtime-приёмки;
пока такой источник не подключён, ни одно действие не маркируется `ready`.

После принятого PR на `main` штатные `select-image` и `package` определяют,
нужен ли Worker artifact. `package` проверяет offline startup, source identity,
архив и подпись. Это не развёртывание на staging или в production.
Сценарии эксплуатации, восстановление и публичная readback-приёмка выполняются
по их настоящим runbook/санкционированному release, а не при каждом переносе
доменных функций.

**Антипаттерны:** дубли блокирующих условий в Draft QA и Content Contract;
правила в SQL/Temporal adapters; универсальный DTO там, где уже есть
доменный тип; сохранение старого runtime API; новый CI job для проверки,
которую уже запускает действующий owner.

# Проверки MCP для #241

База сравнения — `5754103bc174d96e028deb32ab26b133dcdca7c9`, результат #239. Примеры используют синтетический магазин под `example.org` и вымышленные материалы. [Исходное задание](https://github.com/iamaman11/alegria-site/issues/241)

## B1. Совместимость двух протоколов

Имена на проводе имеют префикс `site_architect_`. В таблице `op` означает `{id:"semantic.entity_spans",revision:1}`, `id` и `other` — два UUID, `steps` — один шаг с `op` и входом `input` вида `{kind:"literal",value:{section_id:"s1",raw_text:"текст"}}`. Проверка повторяет все девять успешных запросов и отказов на `2025-06-18` и `2026-07-28`. Успешные ответы передаются в `structuredContent.result` и в текстовом блоке. Ошибку обозначает `isError:true`. [Проверка обоих протоколов](../infra/cloudflare/site-architect-mcp/test/worker-mcp.test.mjs)

| Команда | Успешный пример | Отказ | Форма успешного результата |
| --- | --- | --- | --- |
| `list_operations` | `{}` | `full` вместе с `guide` | `available`, обзор задач. `full:true` возвращает исходный каталог с `operations` и `operation_readiness` |
| `get_operation` | `{operation:op}` | Нулевая ревизия | `available`, точная декларация и схемы портов |
| `validate` | `{steps}` | Пустой список шагов | `structurally_valid`, `owner_validation:"not_performed"`, `execution_started:false` |
| `execute` | `{request_id:id,operation:op,input:{section_id:"s1",raw_text:"текст"}}` | `previous.port` без `previous.step` | `accepted`, UUID, идентификаторы родительского запуска, число шагов |
| `execute_dag` | `{request_id:id,steps}` | Рецепт вместе с управлением расписанием | `accepted`, число шагов и идентификаторы запуска |
| `get_run` | `{request_id:id}` | `view` вместе с `output` | `observed`, состояние и квитанция при наличии. `output:{step,port}` возвращает `json_text` выбранного порта |
| `diagnostics` | `{}` | Одновременно `operation` и `request_id` | `available`, состояние каталога, Temporal и настройки политики |
| `cancel_run` | `{request_id:id}` для активного запуска | Некорректный UUID или отмена завершённого запуска | `cancel_requested`, `cancellation_observed:false` |
| `compare_runs` | `{first_request_id:id,second_request_id:other}` | Одинаковые UUID | `available`, результат сверки хешей и наблюдаемых выходов |

Тесты проверяют чтение по старому UUID, точную прежнюю версию, сохранённый результат, `full:true` и доступность завершённого результата после отказа в отмене. [История выходов](../infra/cloudflare/site-architect-mcp/src/run_outputs.test.ts) · [Поиск ревизий](../infra/cloudflare/site-architect-mcp/src/task_access.test.ts) · [Worker](../infra/cloudflare/site-architect-mcp/test/worker-mcp.test.mjs)

## B2–B5. Каталог, входы и отказы

| Пункт | Результат | Проверка |
| --- | --- | --- |
| B2 | Пройдено. 22 задачи, 23 действия, 36 точных версий и 12 запросов RU/EN на экспорте Rust. Карточка даёт маршрут, режим запуска, полномочия, состояние оценки стоимости, поля, объявленные пределы и путь к полной схеме. | [Сверка экспорта](../infra/cloudflare/site-architect-mcp/test/stage-two-catalog.mjs) |
| B3 | Пройдено. 36/36 примеров прошли проверку по схемам владельцев, штатную структурную валидацию Rust и реальный `ValidateOnly` у соответствующего владельца. 24 коротких запроса этапа 2 дают тот же точный ввод после `bind_scope`, для 12 версий используется полная форма. Отдельно проверена совместимость точного чтения цитаты через `evidence.sources.read@1`. Контрольная передача E06/K12 сохраняет редакцию, цитату, область и ограничение охвата. | [Примеры](../infra/cloudflare/site-architect-mcp/test/stage-two-inputs.mjs) · [Rust](../app/rust/services/temporal_orchestrator/src/native_mcp.rs) · [ValidateOnly](../app/rust/services/temporal_orchestrator/src/fixtures/validate_owner_fixtures_json.rs) · [E06/K12](../infra/cloudflare/site-architect-mcp/src/work.test.ts) |
| B4 | Пройдено на контролируемых данных. При отсутствии @2 поиск требует отдельного выбора. Хранятся номера из исходного снимка. Неоднозначный шаг или порт требует явного выбора. Подменённые выходы, чужая область, отказ авторизованного чтения, просроченные снимки, отозванные попытки и смена редакции отклоняются при подготовке. Неопределённый ответ на запуск сохраняет UUID и не запускает повтор автоматически. | [Выбор и отказы](../infra/cloudflare/site-architect-mcp/src/work.test.ts) · [Два протокола](../infra/cloudflare/site-architect-mcp/test/worker-mcp.test.mjs) |
| B5 | Пройдено. Выбор номера и порта проверяется на данных в памяти. Схемы Zod отделяют форму MCP от входа владельца. Тест меняет версию и пример только в исходной матрице и проверяет поиск и карточку. | [Контракты](../infra/cloudflare/site-architect-mcp/src/work_contracts.ts) · [Изменение матрицы в тесте](../infra/cloudflare/site-architect-mcp/src/task_access.test.ts) |

### B3. История проверок у владельцев

Отдельный проект Docker использует закрытую сеть и собственные PostgreSQL и Temporal. В PostgreSQL установлена тестовая политика с выключенным допуском эффектов и нулевым платным бюджетом. Настоящие бинарники владельцев обслуживают свои очереди. Тестовый workflow отбирает маршрут из доверенного каталога и запускает только штатный `AlegriaOwnerValidateV1Workflow`. Публичный `validate(mode=owners)` сохраняет ограничение на чистые планы. Такой тест проверяет вход у владельца также для 25 версий с политикой. Проверка реальных эффектов относится к #240.

| Владелец Rust | Принятые ревизии |
| --- | ---: |
| `acquisition` | 3 |
| `postgres_store` | 21 |
| `postgres_truth` | 1 |
| `semantic_extraction` | 2 |
| `truth_domain` | 6 |
| `web.public_fetch.owner` | 3 |

У каждой из 36 ревизий совпали хеш запроса, операция и владелец. History содержит один завершённый ValidateOnly Child. Исполняющих детей и Activities в родительской и дочерней истории нет. Число бизнес-запусков, веб-попыток и веб-квитанций в тестовой базе равно нулю.

В первом прогоне владелец отклонил зарезервированный суффикс `.example` в веб-примерах, SHA-256 вместо BLAKE3 в примере PDF и параметры политики источника. Примеры исправлены. Для нового короткого обхода адаптер теперь передаёт `resume_from:null` в канонический DTO. Продолжение подставляет ссылку из выбранного результата, как и прежде.

### Совместимость `evidence.sources.read@1`

В #240 короткий вызов с `selection.kind:"exact_section"` добавлял к DTO верхнеуровневый `limit:3`. Теперь явный селектор передаётся с областью именованной попытки. Значение `limit` по умолчанию относится только к списку разделов из `previous`. При попытке смешать явный селектор с параметрами списка Worker возвращает отказ. На обоих протоколах MCP проверяется точный подписанный вход. Изолированный прогон сравнивает его с полной формой после `bind_scope` и проверяет её штатным `ValidateOnly` PostgreSQL-владельца. Это дополнительный случай совместимости вне 36 ревизий этапа 2. [Исходное воспроизведение](https://github.com/iamaman11/alegria-site/issues/241#issuecomment-7804659544) · [Worker](../infra/cloudflare/site-architect-mcp/test/worker-mcp.test.mjs)

### Удалённые дубли

| Прежние места | Источник правила | Проверка |
| --- | --- | --- |
| `work.ts`, `operation_views.ts`, `product_guide.ts` вручную собирали одну строку `id@revision` | `operationKey` рядом со схемой ссылки в `native.ts` | Поиск точного `@1`, отсутствие `@2`, изменение версии в матрице |
| `work.ts` и `native_tools.ts` независимо проверяли допустимые операции с `lookup` | `shortForm` в `work_input.ts` | Обзор проектов, сборка короткого вызова, отказ несовместимого вызова |
| Продолжение и краткое представление отдельно перечисляли три операции со снимками | `usesWindow` в `work_results.ts` | Продолжение просмотра K12 и контрольная передача E06/K12 |
| `native.ts`, `native_tools.ts` и `work.ts` повторяли ограничение идентификатора шага | `stepName` в `native.ts` | Отказы Zod, выбор шага и порта в двух протоколах |
| Определения `ProductGuide` вручную повторяли типы входной матрицы | Проверка исходной матрицы в `product_guide.ts` с типами из схем Zod | Проход по всем 22 задачам и изменение единственного источника в тесте |
| Путь подготовки запуска в `native_tools.ts` и работа с результатом в `work.ts` смешивали выбор, чтение и ввод | `prepareExecution` применяет `resolveRun` и `readOne`, затем `bindPrevious` к прочитанным данным | Сравнение полного и короткого ввода и единичный вызов Worker |

## B6. Размеры и чтения

Сравнение на одном экспорте Rust. Байты — UTF-8 сериализованного JSON. Оболочка MCP в таблице содержит и текст, и `structuredContent`. Трафик Worker ↔ Rust указан в байтах тел без заголовков. Время оглавления — медиана 30 повторов с локальным обработчиком, подающим тот же экспорт. Оно включает подпись и разбор ответа в базовом варианте. [Измерение](../infra/cloudflare/site-architect-mcp/test/measure-guide.mjs)

| Метрика | До | После |
| --- | ---: | ---: |
| JSON обзора задач | 6 547 | 6 547 |
| MCP-оболочка вместе с обзором | 13 737 | 13 737 |
| Чтения Rust для обзора | 1 | 0 |
| Тело подписанного запроса | 506 | 0 |
| Тело нативного ответа | 280 595 | 0 |
| Медиана обзора с локальным обработчиком | 14,54 мс | 0,04 мс |
| Сумма 36 кратких карточек | 46 083 | 47 975 |
| Сумма 36 полных карточек | 348 904 | 348 904 |

Краткие карточки выросли на 1 892 байта суммарно. Они теперь явно показывают форму ввода и числовые ограничения верхнего уровня, объявленные в схеме владельца. Поиск по доступным операциям и `full:true` по-прежнему читают весь каталог. [Сверка размеров карточек](../infra/cloudflare/site-architect-mcp/test/stage-two-catalog.mjs)

| Контрольный запрос | Что выбирает пользователь | Обращения до и после | Максимум JSON одного нативного результата и размер краткого ответа до и после |
| --- | --- | --- | --- |
| «Продолжи обход каталога» | Сохранённое имя или номер попытки, адрес и бюджет раунда. В коротком `input` пять полей | 2 чтения перед одним запуском | 835 Б и 295 Б |
| «Проверь факты в этой редакции» | Именованная попытка, рынок и язык, схема и её ревизия. В коротком `input` два поля | 2 чтения перед одним запуском | 1 509 Б и 418 Б |

На данных в памяти время подготовки и краткого представления в одном прогоне составило около 3–4 мс на сценарий для обеих версий. Два чтения выбирают порты из наблюдаемого результата и читают точный порт. Пользователь не переносит UUID, хеш очереди, `snapshot`, курсор или смещение сравнения. Отбор использует прежний снимок, отказ сохраняется при истечении срока. В тесте сравнивается вход для запуска и число чтений, фактическое списание отсутствует, цена реального запроса не измерена. [Контрольные сценарии](../infra/cloudflare/site-architect-mcp/src/work.test.ts)

## Воспроизведение

Из `infra/cloudflare/site-architect-mcp`, под Node 26.

```sh
npm ci --no-audit --no-fund
npm run check
npm test
npm run build
npm run test:worker
npm run test:rust-contract
MCP_SCENARIO_REPORT=1 node --experimental-strip-types --test src/work.test.ts
```

Соберите нативных экспортёров из проверяемого SHA и соберите каталог через `automation/assemble_site_architect_release_catalog.py` по процедуре [автономной сборки каталога](OPS_SITE_ARCHITECT_OPERATOR_V1.md#complete-native-catalog-candidate-offline-before-installation). В изолированной среде с неизменяемым каталогом в `/etc/alegria` получите один `--list-pure-operations` и 36 ответов `--get-pure-operation` в JSONL. `MCP_VALIDATE_ONE` указывает на исполняемый `temporal_orchestrator` или обёртку, запускающую его с тем же каталогом и тестовым tenant `mcp-fixture`. Скрипт передаёт `--validate-pure-one` и ввод по stdin. Без переменной он проверяет структуру по экспортированным схемам и отмечает, что нативный прогон отсутствует.

```sh
MCP_VALIDATE_ONE=/path/to/offline-orchestrator \
  node --experimental-strip-types test/stage-two-catalog.mjs catalog.json details.jsonl "$sha" > report.json
node --experimental-strip-types test/measure-guide.mjs catalog.json /absolute/baseline/src /absolute/candidate/src
```

Отдельно в `app/rust` запустите Rust с полным путём к отчёту. `--include-ignored` включает проверку, которой требуется отчёт Worker.

```sh
MCP_STAGE_TWO_REPORT=/absolute/report.json \
  cargo test --locked -p temporal_orchestrator --features native-policy native_mcp -- --include-ignored
```

### Запустить ValidateOnly у владельцев

Соберите `validate_owner_fixtures` и пять фактических владельцев из проверяемого исходного кода. Передайте путь к собранному каталогу, `report.json` с полями `ownerCases` и `compatibilityCases`, каталог бинарников и каталог для протоколов. Поддерживаемое окружение скрипта — Linux x86-64 с Docker, `jq` и локальными образами `postgres:18.7-alpine`, `temporalio/server:1.32.2` и `temporalio/admin-tools:1.32.2`.

```sh
cargo build --locked --manifest-path app/rust/Cargo.toml -p temporal_orchestrator --example validate_owner_fixtures
cargo build --locked --manifest-path app/rust/Cargo.toml \
  -p temporal_acquisition_pure -p temporal_truth_pure -p temporal_semantic_pure \
  -p temporal_pg_effects -p temporal_web_fetch
infra/cloudflare/site-architect-mcp/test/b3/run.sh \
  /absolute/trusted-owner-catalog.json /absolute/report.json app/rust/target/debug /absolute/evidence
```

Скрипт сохраняет `validate-only.jsonl` с точными ревизиями и хешами 36 основных и одного дополнительного запроса совместимости и `database.json` со счётчиками стенда. Он удаляет собственные контейнеры и тома после прогона.

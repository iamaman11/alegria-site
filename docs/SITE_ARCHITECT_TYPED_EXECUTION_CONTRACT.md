# siteArchitect — строгий типизированный контракт исполнения

**Статус:** нормативная архитектура для [основного плана #150](https://github.com/iamaman11/alegria-site/issues/150), не сертификат готовности production.  
**Канонический источник:** удалённый `iamaman11/alegria-site` `main`; локальная ветка, PR, тестовая фикстура и этот документ не заменяют его.  
**Предметный реестр:** [#94](https://github.com/iamaman11/alegria-site/issues/94) и [матрица решений](ISSUE94_OPERATION_DECISION_MATRIX.md).

## 1. Одна схема от запроса до результата

```mermaid
flowchart TD
  U["Пользователь: operation@revision + JSON DTO / рецепт"]
  E["Cloudflare: строгая форма + подписанная native-команда"]
  C["Доверенный Rust-каталог: контракт и owner DTO"]
  P["Typed preflight: DAG, порты, эффекты, бюджеты"]
  T["Один Temporal DAG Parent → owner Child"]
  R["Server History → типизированный статус / результат"]
  U --> E --> C --> P --> T --> R
```

* **Предметная операция** — версионированное действие конкретного owner, а не
  `#[activity]`, CLI, SQL query, Worker-инструмент или шаг фиксированного сценария.
  `operation_protocol::Operation` сохраняет у владельца конкретные Rust-типы
  `Input`, `Output`, `Failure`. `OperationContract` несёт `OperationRef`, owner,
  входные/выходные `ArtifactSchema` (`id` + `revision`), invalidation, effects,
  idempotency и fingerprint.
* **Запрос** содержит ссылку на **установленную** операцию с точной ревизией и
  DTO либо рецепт с идентификаторами шагов, входными литералами и ссылками
  `Produced(step, port)`. Пользователь **не** выбирает owner, Task Queue,
  Workflow Type, tenant/principal, policy ID, секрет, SQL, URL поставщика,
  идентичность результата или право на эффект. Эти значения берутся только из
  доверенной установки и аутентифицированного канала.
* **Компиляция** связывает каждое потребляемое имя порта с объявленным входом,
  `Produced` — с точным типом/ревизией порта производителя, запрещает циклы,
  недействительные зависимости, устаревшие после invalidation артефакты и
  выход за ресурсные лимиты. `ExecutionPlan::seal/validate` закрепляет полные
  fingerprint контрактов, `PLAN_SCHEMA_REVISION`, canonical plan hash и
  детерминированный порядок. Для сейчас допустимого чистого подмножества
  применяется `compile_inline_pure_recipe`. Семантику неизвестного JSON DTO
  проверяет **конкретный owner `ValidateOnly`**, а не общий DAG-компилятор.
* **Исполнение** — только через один Temporal parent и owner-local child. Ни
  PostgreSQL, ни Qdrant/Neo4j, ни Worker не становятся вторым оркестратором.
  Новый ввод или перестановка допустимых шагов **не требует пересборки**
  Worker, ядра DAG или Docker-образа: достаточно зарегистрированного
  исполняемого контракта, совместимых входов и политики установки.
* **Результат** — receipt/History с неизменным `request_id`, точной ревизией
  операции, `plan_hash`, стадией, безопасным reason code и типизированным
  payload. Наблюдение события `WorkflowExecutionCompleted` **не равно**
  независимой аттестации owner receipt или провайдера.

## 2. Где лежит типизация и кто отвечает

| Граница | Кодовый контракт | Доказательство / предел ответственности |
| --- | --- | --- |
| Rust domain | [`operation_protocol/src/lib.rs`](../app/rust/crates/operation_protocol/src/lib.rs): `Operation`, `OperationRef`, `ArtifactSchema`, `OperationContract` | Утверждённые owner `Input/Output/Failure`, revision и fingerprint; само объявление не создаёт маршрут |
| Структура DTO | [`owner_schema_v3.rs`](../app/rust/crates/operation_protocol/src/owner_schema_v3.rs), [`trusted_owner_catalog`](../app/rust/crates/trusted_owner_catalog/src/lib.rs) | Проверяемый доверенный owner/build schema pin; schema-only **не runnable** |
| Рецепт и DAG | [`inline_pure_recipe.rs`](../app/rust/crates/operation_protocol/src/inline_pure_recipe.rs), `ExecutionPlan` | Совместимость входов/выходов, версия, provenance-связи, freshness, cycles, bounds; pure не даёт разрешения на платный I/O |
| Закрытый transport | [`signed_native_mcp_v1.rs`](../app/rust/crates/operation_protocol/src/signed_native_mcp_v1.rs), [`native_mcp.rs`](../app/rust/services/temporal_orchestrator/src/native_mcp.rs) | Девять фиксированных команд; проверка issuer/resource/subject, UUID, временного окна, payload hash и HMAC; не SQL grant |
| Temporal owner | [`workflow.rs`](../app/rust/services/temporal_orchestrator/src/workflow.rs), [`direct_pure.rs`](../app/rust/services/temporal_orchestrator/src/direct_pure.rs) | Parent/Child `ValidateOnly` и Start; серверная History и readback; без подписи owner нельзя утверждать owner-verified |
| Cloudflare MCP | [`infra/cloudflare/site-architect-mcp`](../infra/cloudflare/site-architect-mcp/README.md) | Внешняя форма тех же девяти инструментов и установление identity; не собственный реестр бизнес-операций |

Наличие JSON Schema или `schema_revision` не превращает произвольный
`serde_json::Value` в безопасный DTO: в **каждом** месте стирания Rust-типа
нужны проверка ожидаемого варианта команды, полей, размеров, версии, порта и
передача в зарегистрированный owner. Новая ревизия контракта не должна
молча переинтерпретировать старую History или менять семантику Workflow Type.

## 3. Девять инструментов — не девять отдельных исполнителей

| Инструмент | Строгий смысл |
| --- | --- |
| `list_operations` | Установленные маршруты и отдельно schema-only; точная стадия readiness |
| `get_operation` | Один `OperationRef` с fingerprint/схемой и реальным статусом установки |
| `validate` | Структурный preflight формы/портов/эффектов **без Start**; реальный owner `ValidateOnly` должен отдельно удостоверить DTO до исполнения, но пока не является частью этого read-only инструмента |
| `execute` | Один установленный шаг, асинхронный Start и `request_id` |
| `execute_dag` | Несколько установленных совместимых шагов, **один** Temporal parent |
| `get_run` | Только серверная Temporal History и детальный результат, не локальное предположение |
| `cancel_run` | Запрос отмены; успех запроса не доказывает финального `canceled` |
| `diagnostics` | Раздельные сигналы transport/catalog/config/connection/owner/readback |
| `compare_runs` | Сопоставление двух **наблюдённых** результатов с точным уровнем аттестации |

Native-канал имеет отдельную версию (`SignedNativeMcpCommandV1`) и лимиты wire/
payload. `request_id` и nonce — UUIDv4; подпись связывает actor/issuer,
resource, действие, срок и hash payload. Это транспортная аутентификация,
**не** предметное approval. Не открывать TCP/Temporal напрямую пользователю.

## 4. Классификация готовности: источник ≠ исполнение

Стадии не смешивать и не повышать по соседней операции или общему CI:

| Уровень | Минимальное независимое основание | Чего он ещё не означает |
| --- | --- | --- |
| `proposed` | Утверждённый action ID в решениях #94; описан будущий owner | Нет Rust DTO, owner install и Start |
| `declared` | Source `Input/Output/Failure` и revision/fingerprint | Нет route или проверки конкретного owner |
| `contract_validated` | Проверенный pin + структурный DTO/port/ABI contract | Нет работающего Child/poller |
| `owner_installed` | Доверенный route, build ID, конфигурация и owner | Нет доказательства текущей доступности/Start |
| `direct_executable` | Пройден preflight, owner и доступный runtime для данного типа операции | Нет независимой завершённой History |
| `history_verified` | Наблюдены server parent/child History и сопоставлены exact план/результаты | Нет автоматического подтверждения провайдера, внешнего эффекта или user acceptance |
| `user_accepted` | Кандидат-специфичная физическая E2E приёмка с отчётом и контрпримерами | Не гарантирует статус других кандидатов |

Уровень должен сопровождаться `candidate/action_id`, `operation@revision`,
immutable owner/build pin, конкретным commit SHA, `evidence_uri`/History IDs,
временем и вердиктом аттестации; пропуски означают `unverified`/`unresolved`,
никогда «успешно по умолчанию». `owner_installed`, `direct_executable` и
`history_verified` — отдельные наблюдения, а не чисто порядковое число;
для части эффектных операций стадия `not_allowed` действует поверх них.

Исходная матрица содержит **52 кандидата**: 29 KEEP, 12 SPLIT, 11 INTERNAL.
После декомпозиции предложены **55 уникальных предметных action ID**:
**17 source-declared** и **38 proposed-only** по инвентаризации в #150.
Это не 55 зарегистрированных runners и не 52/52 PASS. Пять `semantic.*`
исходно имеют pure-реализации, но их fixture/DTO не являются автоматически
физической пользовательской приёмкой каждого кандидата. Для `EX-03`
раздельны pure canonical mapping и необязательное vector enrichment.

Для машинной перепроверки (из корня репозитория):

```bash
python3 automation/check_site_architect_action_matrix.py
python3 automation/audit_operation_inventory.py --format readiness
python3 automation/check_site_architect_action_matrix.py --coverage-json
```

## 5. Эффекты — политика установки, а не grant на шаг

Новый pure-путь **не требует** цепочки `Cloudflare Access → SQL approval →
one-use grant`. Для платного, сетевого, write или публикующего действия
предусматривается отдельный **долговечный `ExecutionPolicy`** для
аутентифицированного actor/tenant/context: разрешённые owner/operation/effect,
resource allowlist, цена/квота, срок и отзыв. Его проверяет владелец
непосредственно перед эффектом; списание квоты должно быть атомарным и
повторение — связано с durable execution key/receipt. Неизвестный outcome
не превращать в разрешение на повторный платный POST.

**Это целевой P0-D в #150, не заявление, что effectful native execution уже
реализовано.** Пока owner `ExecutionPolicy`, receipt fence, live proof и
изоляция ресурсов отсутствуют, `execute`/`execute_dag` для эффектных операций
fail-closed. Предметные действия человека (редакторское решение, публикация,
ревизия Truth) остаются domain HITL, **не** транспортными approval/grant.

## 6. Типизированный результат, ошибки и наблюдаемость

Разделять как минимум следующие классы, в ответе сохранять stage + reason
code + `request_id` (где он уже надёжно установлен), не отражать секреты:

* **Input/contract:** `invalid_input`, `unknown_operation`, `not_installed`,
  `invalid_port_binding`, `contract_revision_mismatch`, `effect_not_allowed`.
* **Runtime/Start:** `native_not_ready`, `validating`, `accepted`, `running`,
  `start_outcome_unknown`, `request_payload_conflict`.
* **Execution/History:** `validation_failed`, `execution_failed`,
  `history_unavailable`, `completed_history_observed_owner_unverified`,
  `completed_owner_verified` (только с отдельной проверкой owner).

Это **целевая нормализация**. Не считать все названия реализованным wire ABI:
в текущем native адаптере есть также статусы `invalid`, `not_ready`,
`unavailable` и конкретные коды (`invalid_payload`,
`operation_or_recipe_not_runnable`, `temporal_history_not_observed`). При
cutover требуется явная versioned mapping-таблица с отрицательными тестами,
не бесшумная замена статусов для старых клиентов.

`diagnostics` должен различать «каталог читается», «Temporal настроен»,
«соединение проверено», «owner polling проверен», «History прочитана» и
«receipt удостоверен». Один зелёный флаг не доказывает другие. `get_run`
не должен говорить `not_found`, когда сеть или History недоступны; timeout
после Start означает **неизвестный** исход, а не безопасный повтор.

## 7. Приёмочные ворота до merge / deploy

Работа выполняется с привязкой к [#150](https://github.com/iamaman11/alegria-site/issues/150):

1. Два разных DTO `semantic.entity_spans@1` и один неизменный образ,
   без пересборки между заданиями, с независимой History.
2. Двух- и трёхузловой typed DAG с `Produced` между разными owners,
   отрицательные tests на port/revision/fingerprint/cycle/effect/unknown op.
3. Девять native MCP-инструментов доступны через **закрытый** канал
   реального пользователя; отказ при неверной подписи/identity.
4. Раздельные статусы Start/History/owner attestation при разрывах,
   ambiguous POST, отмене, чтении чужой History и несовпадении hash.
5. Для effectful — установленная policy, budget fence, отказ до RPC,
   durable receipt и negative retries; до этого только pure slice.
6. Canary/cutover на проверенный образ; устаревший SQL grant путь выводить
   из эксплуатации **после** доказательства, не удалять replay-совместимость
   исторических Workflow.

CI может удостоверить компиляцию, contracts и fixture-тесты; production
readiness требует независимых физических доказательств. Цель CI ≤180 с из
#43/#150 проверяется тремя полными PR event-to-green измерениями, а не одним
ускоренным job. Draft PR #152 на момент составления спецификации **не является
live deploy и не разрешает включать эффектные команды**.

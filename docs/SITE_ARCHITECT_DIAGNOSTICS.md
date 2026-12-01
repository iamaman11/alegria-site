# siteArchitect — одна сквозная диагностика

**Назначение:** компактный пользовательский результат и проверяемые инженерные
сведения об одном и том же `request_id`, без второго исполнителя, новой БД
«истины» или логики в UI. Основной план — [#150](https://github.com/iamaman11/alegria-site/issues/150),
предметные действия — [#94](https://github.com/iamaman11/alegria-site/issues/94),
границы Rust/Temporal — [типизированный контракт](SITE_ARCHITECT_TYPED_EXECUTION_CONTRACT.md).

**Статус на 01.12.2026:** это целевой операционный контракт, **не** заявление
о готовой физической сквозной диагностике. Девять Cloudflare MCP-команд
находятся в [Draft PR #152](https://github.com/iamaman11/alegria-site/pull/152).
Текущий `diagnostics` в PR проверяет конфигурацию/каталог и делает ограниченный
read-only запрос видимости namespace к Temporal; успешный запрос **не**
удостоверяет heartbeat владельца, отдельную History или внешний эффект.
Физическая приёмка — [native canary runbook](SITE_ARCHITECT_NATIVE_PILOT_RUNBOOK.md).

## Что видит пользователь

ChatGPT и будущий тонкий UI используют только четыре предмета:

1. **Инструменты** — что установлено и что действительно допускается запускать.
2. **Сценарий** — какие операции, входы, связи и зависимости выбраны.
3. **Результат** — данные, источники и уровень их независимого подтверждения.
4. **Диагностика** — конкретный этап, причина и безопасное следующее действие.

Для отдельной операции: выбрать → заполнить вход → `validate` → `execute` →
`get_run`. Для группы: выбрать операции → связать совместимые порты →
`validate` → `execute_dag` → `get_run`. `cancel_run` запрашивает отмену,
`compare_runs` сравнивает уже наблюдённые результаты, `diagnostics` сообщает
состояние среды. **Никакой** второй DAG в ChatGPT/Cloudflare/UI: Temporal
остаётся единственным механизмом исполнения.

По умолчанию показывать одну короткую карточку:

| Поле | Смысл |
| --- | --- |
| Операция/сценарий | Человеческое имя, шаг `N/M`, точное `operation@revision` — в деталях |
| Состояние | «Ожидает», «Проверяется», «Выполняется», «Завершено по History», «Подтверждено владельцем», «Ошибка» или «Не удалось проверить» |
| Причина | Один конкретный безопасный reason code и объяснение без технических секретов |
| Следующее действие | Проверить прежний запуск, исправить ввод, проверить зависимость, обратиться к оператору и т.п. |
| Доказательство | Ссылка/локатор наблюдаемого факта и его уровень подтверждения, если он имеется |

По запросу раскрывать **подробный** режим (все шаги, связи, фазы, длительности,
типы и происхождение) и **инженерный** режим (точные безопасные идентификаторы,
Git SHA/build pin, контрактные хеши, Temporal Workflow/Run/Event, owner receipt).
Это разные представления **одного** API, не собственное состояние UI.

## Одна идентичность и семь независимых проверок

`request_id` (канонический UUIDv4) фиксируется **до** потенциально
неопределённого Temporal Start. Для анализа он связывает неизменный
`plan_hash`, step/operation ID + revision, trusted route/owner build,
точную идентичность parent Workflow и server Run ID, Child History,
input/output hashes и provenance/receipt **там, где они наблюдены**.
Наличие поля в одном компоненте не разрешает выдумывать его в соседнем.

| Уровень | Что действительно проверяем | Что нельзя выводить автоматически |
| --- | --- | --- |
| 1. Identity/transport | Access identity, AUD, resource и HMAC private ingress | Право на эффект и существование Workflow |
| 2. Catalog/contract | Точный trusted route/build, Input/Output/Failure, fingerprint | Что owner доступен сейчас |
| 3. Plan/preflight | Типы и ревизии портов, циклы, freshness, лимиты, эффекты | Что owner DTO прошёл `ValidateOnly` |
| 4. Temporal Start/History | Server-issued Run ID, server History и реальные события parent/Child | Что owner receipt достоверен или provider выполнил эффект |
| 5. Owner | Отдельный `ValidateOnly`, выполнение и конкретный typed outcome | Что HTTP/SQL/publisher подтвердил внешний результат |
| 6. Effect/provider | Долговечная квитанция, допуск/бюджет, сохранённый результат | Что источник независим и содержимое истинно |
| 7. Result/evidence | Exact output bytes/hash/lineage, owner/source attestation | Что пользователь уже принял исследование или публикацию |

`diagnostics` выполняет **только ограниченные read-only probes** для
configuration, catalog, подключения Temporal и доступности owners. Она
должна указывать, когда/каким способом проверен каждый сигнал. Отсутствие
пробы — `not_checked`, отказ — `failed`, отсутствие соединения —
`unavailable`; не подменять это одним `healthy` или `false`. Чтение
`get_run` по конкретному ID — отдельное доказательство server History.
Проверка внешнего эффекта/receipt — отдельное действие соответствующего owner.

## Статусы и безопасная обработка отказов

У текущего Draft native wire закрыты observation-статусы `available`,
`valid`, `accepted`, `running`, `completed_history_observed_owner_unverified`,
`failed`, `cancel_requested`; отдельные error-статусы: `invalid`,
`not_ready`, `start_outcome_unknown`, `unavailable`. Полная целевая
диагностическая модель не должна объявляться реализованным ABI до
versioned Rust/TypeScript parity-проверки.

- `accepted` — подтверждён только Start, а не работа owner.
- `completed_history_observed_owner_unverified` — наблюдено завершение
  Temporal, но независимая owner/provider аттестация **не проведена**.
- `cancel_requested` — запрос отмены, а не доказанный терминальный `canceled`;
  повторно читать `get_run`.
- `start_outcome_unknown` — Start мог состояться; **не** повторять запрос
  автоматически, читать History по **прежнему** `request_id`.
- `unavailable`/`history_unavailable` — канал наблюдения недоступен;
  это **не** `not_found`, `failed` или разрешение на повторный платный вызов.
- `invalid` при невалидном DTO или port binding — отказ **до** запуска;
  по возможности давать точный stage, field и nonsecret reason code.
- `failed` после чтения server History — реальный наблюдённый failure,
  не транспортная проблема. Эффекты сверяются отдельно до нового Start.

Для каждого отказа возвращать **одну причинную фазу и типизированный код**
(например, `catalog/operation_not_installed`,
`preflight/invalid_port_binding`, `temporal/history_unavailable`,
`owner/validation_failed`) и разрешённое read-only следующее действие.
Примеры здесь — **план диагностической нормализации, не новые wire codes**.

Не отражать в публичных MCP-ответах/логах секреты, email, полный пользовательский
payload, source URL с параметрами, SQL, данные Windows/контейнеров или
необработанный stack trace. Для воспроизведения достаточно безопасного
correlation ID, типа/ревизии, времени, фазы и стабильного reason code.
Сырой Temporal History/owner receipt доступны только авторизованному
оператору и не становятся автоматически внешне проверенными фактами.

## Реестр готовности не заменяет диагностику запуска

Для каждого кандидата #94 хранить **раздельные доказательства**: `proposed`,
`declared`, `contract_validated`, `owner_installed`, `direct_executable`,
`history_verified`, `user_accepted`. Подписанные installed SHA/route,
физические History/receipt, точная дата и источник evidence — обязательны
для соответствующего положительного утверждения. Pure, provider-effect и
HITL-пути могут иметь разные ограничения; «контракт есть» не равно «кнопка
доступна».

Статическая матрица `automation/check_site_architect_action_matrix.py`
подтверждает **52 исходных кандидата / 55 проектных действий** и не может
самостоятельно повысить ни одно действие до `runtime_ready`.

## Минимальная физическая приёмка диагностики

1. Один installed pure owner, два разных входа, **один неизменный image digest**;
   два независимых Start и две настоящие server History.
2. Два/три узла с реальным producer→consumer DTO и обязательными Child
   History; неверный порт, версия, цикл, эффект и лимит отклоняются до Start.
3. Сбой Access/HMAC, отсутствующий route, неработающий Temporal, ошибочный
   owner DTO, timeout после Start, неизвестная History, отмена и повтор ID
   с несовпадающим payload: различимые коды, этап и безопасный next action.
4. Ни один `completed`, digest или healthcheck не повышает результат до
   `owner_verified` без независимого owner receipt/evidence.
5. Тот же отчёт воспроизводим через Cloudflare MCP, CLI/CONTROL и тонкий UI,
   без собственного параллельного учёта запусков.

Пока эти доказательства не получены на Windows B через закрытый canary,
**G1–G6 из #150 остаются открытыми**. Архитектурный CI подтверждает код,
а не физический пользовательский запуск.

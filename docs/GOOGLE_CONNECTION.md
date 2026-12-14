# Подключение Search Console и Google Analytics 4

Модуль `app/rust/crates/google_connection` обслуживает чтение из GSC и GA4.
Один процесс `gsc_sync` использует одну учётную запись Google. Для изолированных
клиентов с разными аккаунтами нужны отдельные процессы и конфигурации.
Вход пользователя и первое согласие выполняются один раз вне приложения.

## Первое подключение

1. В [Google Cloud Console](https://console.cloud.google.com/apis/library) включите
   **Google Search Console API** и **Google Analytics Data API**.
2. Создайте OAuth-клиент, настройте экран согласия и добавьте тестового пользователя,
   если проект в режиме Testing. Аккаунту нужен доступ к выбранным ресурсам GSC и GA4.
3. Для ручной настройки можно использовать [OAuth Playground](https://developers.google.com/oauthplayground/).
   Для этого создайте клиент типа Web application с разрешённым адресом перенаправления
   `https://developers.google.com/oauthplayground`. В настройках Playground включите
   **Use your own OAuth credentials**, укажите данные этого клиента, выберите
   **Offline** и запросите согласие с обоими разрешениями чтения.

   ```text
   https://www.googleapis.com/auth/webmasters.readonly
   https://www.googleapis.com/auth/analytics.readonly
   ```

4. Выполните **Authorize APIs** и **Exchange authorization code for tokens**.
   Сохраните refresh token от того же клиента в хранилище секретов.
   При отсутствии refresh token повторите выдачу согласия с offline access и prompt=consent.
   У внешнего приложения в режиме Testing refresh token для этих разрешений
   обычно истекает через семь дней. Подробнее в [документации Google](https://developers.google.com/identity/protocols/oauth2#expiration).
5. Передайте три значения в процесс Google Worker и в окружение оператора
   для диагностики. После смены настроек перезапустите процесс.

| Имя | Назначение |
|---|---|
| `GOOGLE_CLIENT_ID` | Идентификатор OAuth-клиента |
| `GOOGLE_CLIENT_SECRET` | Секрет этого клиента |
| `GOOGLE_REFRESH_TOKEN` | Разрешение на обновление для выбранного аккаунта |
| `GSC_SITE_URL` | Для диагностики, например `sc-domain:example.org` или `https://example.org/` |
| `GA4_PROPERTY_ID` | Для диагностики, числовой ID ресурса GA4, например `123456789` |

В Codex используйте личные Secrets для первых трёх полей с областью HTTPS
`oauth2.googleapis.com`. Последние два поля задаются как обычные переменные.
Проверьте доставку через прокси именно для OAuth POST с формой.
В релизном Compose Google Worker читает приватный файл
`${SITE_ARCHITECT_RELEASE_CONFIG_DIR}/google.env` вне репозитория.
Ограничьте доступ владельцем процесса. Секреты не передавайте через параметры
командной строки, историю Temporal, Git, отчёты или задачи GitHub.

Для обновления используется только `https://oauth2.googleapis.com/token`.
Чтение требует HTTPS-доступа к `www.googleapis.com`, `searchconsole.googleapis.com`
и `analyticsdata.googleapis.com`. Клиент учитывает HTTPS-прокси процесса.
Работоспособность в CLI и в контейнере проверяется отдельно.

## Проверка

Из `app/rust` выполните нужную команду.

```sh
cargo run --locked -p cli_tools -- google-access-check
cargo run --locked -p cli_tools -- google-access-check --service gsc --live
cargo run --locked -p cli_tools -- google-access-check --service ga4 --live
cargo run --locked -p cli_tools -- google-access-check --live
```

Обычная проверка выполняется без запросов к Google. Статус `configured`
означает, что обязательные параметры заданы и идентификаторы прошли локальную проверку.
С `--live` выполняется обмен OAuth и чтение конкретного свойства Search Console
или метаданных GA4. Статус `ok` подтверждает только эту проверку.
Для подтверждения получения отчётов нужен отдельный разрешённый запуск через Temporal.
Код завершения 0 означает успех выбранных проверок, 2 означает ошибку доступа или настроек.

| Код | Что проверить |
|---|---|
| `google.credential_unavailable`, `google.oauth_incomplete` | Наличие всех трёх полей OAuth в нужном процессе |
| `google.oauth_invalid_client` | Пару client ID и secret |
| `google.oauth_invalid_grant` | Повторное согласие, срок действия и привязку refresh token к клиенту |
| `google.oauth_missing_scope` | Наличие разрешения чтения выбранной службы |
| `google.invalid_property`, `google.property_not_found` | Формат и точное имя ресурса |
| `google.token_rejected` | Отклонённый токен сброшен. Для временного токена нужна ручная замена |
| `google.permission_denied` | Права пользователя на ресурс, включение API в проекте и разрешения OAuth |
| `google.connection_failed`, `google.invalid_access_response` | HTTPS, прокси, доверенные сертификаты и доступность API |
| `google.quota_exceeded` | Квоты проекта |

## Поведение при исполнении

- При отсутствии всех трёх полей OAuth поддерживаются отдельные временные
  `GSC_ACCESS_TOKEN` и `GA4_ACCESS_TOKEN`. Частичный OAuth и отказ обновления
  завершаются ошибкой без переключения на другой аккаунт.
- Токен хранится только в памяти. Перед обращением за минуту до истечения
  обычного часового токена выполняется обновление. Одновременные операции
  используют один результат. Каждый новый процесс CLI получает свой токен.
- При исполнении через Temporal локальная проверка настроек предшествует
  резервированию попытки. Сетевой обмен возможен только после фиксации
  одноразового разрешения в PostgreSQL. Отказ обновления после этой точки
  расходует разрешение. После исправления нужен новый разрешённый запуск.
- Ответ 401 сбрасывает только использованный токен. Запрос к API автоматически
  не повторяется. Ответ 403 сохраняет токен для других доступных ресурсов.
- Отправка Sitemap требует отдельного `GSC_WRITE_ACCESS_TOKEN`.
  PageSpeed и CrUX продолжают использовать собственные ключи.

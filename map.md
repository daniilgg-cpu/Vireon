# Карта проекта Vireon (map)

Быстрая навигация по репозиторию: где какой файл лежит и за что отвечает.
Подробности об устройстве, палитре и логике — в файле [`дата.md`](дата.md).

## Дерево проекта

```
Vireon/
├── Cargo.toml            # Манифест: пакет vireon 0.1.0, зависимости, release-профиль (LTO)
├── Cargo.lock            # Зафиксированные версии зависимостей
├── build.rs              # Сборка Slint-разметки: slint_build::compile("ui/app-window.slint")
├── README.md             # Описание проекта, сборка, текущий статус (на русском)
├── map.md                # Этот файл — карта проекта
├── дата.md               # Полная база знаний о проекте (палитра, архитектура, API)
├── src/
│   └── main.rs           # Вся логика на Rust (~2700 строк): сеть, markdown, чаты, файлы, AI-агент в чате
└── ui/
    └── app-window.slint  # Весь интерфейс (~2900 строк): тема, компоненты, экраны
```

Других исходных файлов нет: весь Rust — в одном `main.rs`, вся разметка — в одном `app-window.slint`.

## src/main.rs — за что отвечает каждая часть

| Строки (примерно) | Что | Назначение |
|---|---|---|
| 1–9 | Импорты | `slint` (ComponentHandle, Model, ModelRc, VecModel), `PathBuf`, `Command`, `Rc`, `Arc/Mutex`, `thread`, `Duration` |
| 12–17 | `struct ModelCfg` | Конфиг модели для запроса: name, url, key, folder (Folder ID Yandex) |
| 19–22 | `is_yandex` | Определение Yandex Cloud AI Studio по URL (содержит `yandex.net` или `yandex.cloud`) |
| 24–37 | `normalize_endpoint` | Приводит любой адрес к `…/v1/chat/completions` (понимает `https://api.groq.com/openai/v1`, `…/v1`, `…/chat/completions`) |
| 39–55 | `normalize_models_endpoint` | Приводит адрес к `…/v1/models` |
| 57–70 | `normalize_base` | Базовый адрес провайдера без суффиксов `/chat/completions`, `/responses`, `/models` (+ `http://` без схемы) |
| 72–78 | `yandex_model_uri` | Идентификатор модели Yandex `gpt://<FOLDER_ID>/<MODEL_NAME>` (полный `gpt://…` передаётся как есть; без folder — имя без изменений) |
| 80–102 | `response_text` | Извлечение текста ответа: `output_text` → `output[*].content[*].text` (Responses API) → `choices[0].message.content` (chat/completions) |
| 104–116 | `http_err` | Единый формат ошибки сети: `HTTP <код>: <текст>` либо «Сеть: …» |
| 118–152 | `request_chat` | Единая точка запроса: для Yandex — сначала проверка Folder ID (понятная ошибка, если пуст), затем Responses API (`request_responses`) — основной путь по официальным примерам; при 404/405/501 или 403 «нужна роль ai.assistants.*» — откат на `/v1/chat/completions`; если резерв тоже упал — возвращаются обе ошибки; для остальных провайдеров — сразу chat/completions |
| 153–179 | `request_responses` | POST `{base}/responses` (Responses API): заголовки `Authorization: Api-Key <ключ>` и `OpenAI-Project: <Folder ID>`, body с моделью `gpt://<folder>/<model>`, `instructions: ""`, `input` = сообщения, `stream: false` |
| 181–207 | `request_chat_completions` | POST `…/v1/chat/completions`: `Bearer` (для Yandex — `Api-Key`), `OpenAI-Project` для Yandex, парсинг через `response_text` |
| 209–228 | `fetch_models` | Обёртка над `fetch_models_request`: возвращает `(список, примечание)`; для Yandex при 403/404/405 — базовый список `yandexgpt`, `yandexgpt-lite` и примечание с исходной ошибкой API (ошибка не скрывается) |
| 230–293 | `fetch_models_request` | GET `…/v1/models`: `Bearer` (для Yandex — `Api-Key`) + `OpenAI-Project: <Folder ID>`, парсинг `data[].id` |
| 87–146 | `fetch_models` | GET `…/v1/models`, парсинг `data[].id` — автозагрузка списка моделей провайдера |
| 271–326 | `inline_clean`, `flush_para`, `push_text_blocks` | Разбор Markdown-текста на блоки: параграфы (kind 0), заголовки `#` (kind 2), inline-элементы (kind 3) |
| 328–355 | `looks_like_filename` | Белый список ~60 расширений (py, rs, html, toml…); решает, является ли токен именем файла |
| 357–383 | `fence_parts` | Разбор info-строки fence: ```` ```python main.py ```` и ```` ```python:main.py ```` → (язык, имя файла) |
| 385–404 | `comment_filename` | Имя файла из первой строки-комментария кода: `# main.py`, `// index.html`, `<!-- x.html -->`, `/* app.css */` |
| 406–447 | `parse_markdown` | Главный парсер ответа: split по ` ``` `, код-блоки (kind 1) с языком/именем файла, текст — через `push_text_blocks` (текст вокруг кода сохраняется); учитывает имя файла из строки перед блоком (`trailing_filename`); без имени — `default_filename(&lang)` (до замены пустого языка на «код») |
| 449–464 | `trailing_filename` | Имя файла из последней непустой строки текста перед код-блоком: `**main.py**`, `main.py:`, `` `main.py` `` |
| 466–506 | `default_filename` | Имя `code.<расширение>` по языку блока (python→py, rust→rs, …, неизвестный → txt); вызывается из `parse_markdown`, когда у код-блока нет имени |
| 508–515 | `sanitize_filename` | Очистка имени файла от управляющих символов и `/` `\` |
| 517–533 | `downloads_dir` | Папка сохранения: `$HOME/Downloads` или `$HOME/Загрузки`, иначе создание `$HOME/Downloads` |
| 535–591 | `ask_save_path` | Системный диалог сохранения: `zenity --file-selection --save` → `kdialog --getsavefilename` → фолбэк в Downloads с автодедупликацией имён `file (1).ext` |
| 593–596 | `struct ChatSession` | Сессия чата: `title: String`, `messages: Vec<(role, markdown)>` |
| 598–603 | `sessions_file` | Путь `$HOME/.local/share/vireon/sessions.json` (+ `create_dir_all`) |
| 605–624 | `save_sessions` | Сохранение всех чатов: `{"active": N, "chats": [{"title", "messages": [["user","…"], …]}]}` |
| 626–665 | `load_sessions` | Загрузка sessions.json при старте; при любой ошибке — пустой список |
| 667–675 | `chat_title_from` | Автозаголовок чата: схлопывание пробелов, первые 40 символов + `…` |
| 677–703 | `load_chat_into_ui` | Заполняет историю чата в UI. ВАЖНО: не подменяет модель, а через `downcast_ref::<VecModel<ChatMsg>>` + `set_vec` обновляет существующую (иначе сообщения перестают отображаться — модель, захваченная в `on_send_message`, «отсоединяется»); код-блоки получают подсветку `highlight_code` |
| 705–714 | `refresh_chat_list` | Перестраивает список чатов в сайдбаре (`VecModel<ChatSessionInfo>`) + `set_active_chat` |
| 716–722 | `scroll_chat_to_bottom` | Автопрокрутка чата вниз: `content_y = (view - content).min(0)` |
| 724–748 | Константы, локализация | `AGENT_MAX_ATTEMPTS`, `AGENT_RUN_TIMEOUT_SECS`, `AGENT_GUI_STOP_SECS`, `AGENT_OUTPUT_TAIL`, `AGENT_BUSY`, `LANG_EN`; `trs(ru, en)` / `trf(ru, en, args)` — строки интерфейса по языку из настроек |
| 750–791 | `PromptEntry`, `StoredModel`, `AppSettings` | Настройки: тема, язык, поведение, системные промпты (`sys_default` + `model_prompts` по имени модели), подключённые модели (`models: Vec<StoredModel>` с полем `folder`); сериализуются в settings.json |
| 793–928 | `settings_file`, `save_settings`, `load_prompt`, `load_settings`, `sync_models_settings` | Персистентность `$HOME/.local/share/vireon/settings.json` (включая список моделей); при отсутствии/ошибке — значения по умолчанию; `sync_models_settings` переносит `VecModel<ModelInfo>` в `AppSettings.models` перед сохранением |
| 930–953 | `system_prompt_for`, `with_system_prompt` | Выбор промпта (свой для модели → общий, если включён); `with_system_prompt` добавляет сообщение с ролью `system` в начало истории запроса |
| 955–1066 | `apply_theme` | Применение темы к `global Theme`: тёмная (значения по умолчанию в .slint) и светлая палитры — базовые цвета, градиенты, кнопки, код, режимы |
| 1068–1203 | Подсветка синтаксиса | `code_keyword` (белый список ключевых слов C-подобных/Python/Rust/JS), `highlight_line` (строки/комментарии/числа, спаны kind 1–4), `highlight_code` (построчно собирает `CodeLine {text, kind}` — kind не 0, только если строка целиком один спан: комментарий/строка/число), `empty_code_lines` |
| 1205–1858 | **Секция AI-агента** | См. таблицу ниже |
| 1860–2443 | `main()` | Инициализация UI, загрузка сессий, настроек и моделей, применение темы/языка, все обработчики колбэков, состояние агента (cancel/child) |
| 2445–2676 | `mod agent_tests` | Юнит-тесты парсера ответа, whitelist install-команд, выбора entry-файла, подсветки кода, настроек промптов (`cargo test`) |

### Секция AI-агента в src/main.rs (строки 1205–1858)

Агент встроен в обычный чат (принцип Mistral Vibe): отдельной вкладки нет, задача запускается автоматически, когда в ответе модели появляются код-блоки. Ход работы отображается в раскрывающейся панели непосредственно под ответом.

| Строки (примерно) | Что | Назначение |
|---|---|---|
| 1205–1216 | `agent_error_status`, `AgentPlan` | Компактный статус ошибки для панели; план агента: файлы + install-команды |
| 1218–1234 | `AGENT_CHAT_SUFFIX` | Суффикс к исходящему сообщению: формат ответа (код-блоки с именами файлов + блок ` ```install ` в конце); добавляется только к задачам на код (см. `looks_like_code_task`); в sessions.json хранится оригинал |
| 1236–1253 | `is_display_error` | Детект display-ошибок в выводе (TclError, qt.qpa.plugin, «no display», «cannot open display»…) — GUI-сбой из-за подавления дисплея не считается ошибкой кода |
| 1255–1265 | `looks_like_code_task` | Эвристика «задача на код?»: ключевые слова (напиши/создай/программа/скрипт/код, write/create/build…); решает, добавлять ли `AGENT_CHAT_SUFFIX` и запускать ли агента |
| 1267–1290 | `agent_fix_prompt` | Промпт исправления: задача + текущие файлы + хвост вывода (последние 4000 символов) |
| 1292–1357 | `parse_agent_response` | Разбор ответа модели: код-блоки → файлы (имя из fence/строки перед блоком/`code.<ext>`, уникализация `main-2.py`), install-блоки и pip-строки → список команд установки |
| 1359–1407 | `agent_ext_of`, `agent_unique_name`, `agent_collect_install_line`, `install_command_args` | Расширение по языку, уникализация имён, распознавание pip-строк; белый список install-команд: `pip install`, `pip3 install`, `python* -m pip install`; запрет `;|&><` `` ` `` `$` `\` и всего остального |
| 1409–1444 | `agent_tasks_root`, `agent_task_dir`, `agent_entry_file` | Рабочие папки `~/.local/share/vireon/agent/task-<unix_secs>` — отдельная на задачу; выбор точки входа: main.py → app.py → run.py → первый .py (расширение на другие языки) |
| 1446–1495 | `AgentUi` | Обёртка над строкой чата для фонового потока: поля `ui/row/active_chat`; `with_msg` → `invoke_from_event_loop` → guard активного чата → downcast `VecModel<ChatMsg>` → правка строки через `set_row_data`; `log(kind, …)` (0=этап, 1=инфо, 2=команда, 3=вывод, 4=ошибка, 5=файл, 6=успех) пишет в `msg.agent-log`, `status(текст, running)` — в `msg.agent-status`/`agent-running` |
| 1497–1516 | `agent_create_venv` | `python3 -m venv .venv` в папке задачи (изолированное окружение на задачу) |
| 1518–1562 | `agent_install` | Установка зависимостей: rewrite `pip` → `.venv/bin/pip`, `python -m pip` → `.venv/bin/python -m pip`; не-whitelist — блокировка с логом |
| 1564–1704 | `agent_run` | Headless-запуск `.venv/bin/python <entry>`: child без дисплея (`DISPLAY`/`WAYLAND_DISPLAY` пустые, `SDL_VIDEODRIVER=dummy`) — окна приложений не показываются пользователю; чтение stdout/stderr построчно в 2 потоках с логом (флаг `err_seen` при stderr); авто-остановка через `AGENT_GUI_STOP_SECS` = 3 с, если ошибок нет (возврат кода 0); display-ошибка при ненулевом коде — тоже успех (`is_display_error`); таймаут 120 с, cancel-флаг, возврат (код, вывод) |
| 1706–1858 | `agent_task_new` | Главный цикл чат-агента: первый ответ уже получен чатом; системный промпт (`sys_prompt`) добавляется к fix-запросам через `with_system_prompt`, инструкции агента (`AGENT_CHAT_SUFFIX`) не перезаписываются; сохранение файлов → venv → установка → запуск; при ошибке — fix-запрос через `request_chat` той же модели, до 3 попыток; статусы панели: «Выполняю…» → «Ran N commands» / «Остановлено» / «Ошибка · …» |

### Обработчики колбэков в main()

| Колбэк | Что делает |
|---|---|
| `on_new_chat` | Новый пустой чат: push в sessions, активным делает последний, сброс generating/status/scroll, обновление UI и списка, сохранение на диск |
| `on_select_chat(index)` | Переключение на чат с проверкой границ; та же последовательность, что у new_chat |
| `on_add_model(name, url, key, folder, power)` | Ручное добавление модели (включая Folder ID для Yandex): валидация (имя+адрес, дубликаты), push в `VecModel<ModelInfo>`, выбор её в дропдауне; сохранение списка в settings.json (`sync_models_settings`) |
| `on_set_model_power(index, power)` | Смена мощности подключённой модели (`downcast_ref::<VecModel<ModelInfo>>`); сохранение в settings.json |
| `on_remove_model(index)` | Удаление модели; если удалили выбранную — сброс выбора; сохранение в settings.json |
| `on_download_file(filename, code)` | Скачивание файла из код-блока: `ask_save_path` → `std::fs::write` (содержимое без изменений); статус «Файл сохранён: …» |
| `on_refresh_models(url, key, folder)` | Автозагрузка моделей провайдера (`fetch_models`; для Yandex при 403/404/405 GET /models — базовый список yandexgpt/yandexgpt-lite и предупреждение с текстом ошибки API в статусе), в отдельном потоке, мерж с ручными (без дубликатов), бейдж «авто»; сохранение списка в settings.json |
| `on_send_message(text)` | Отправка: заголовок чата из первого сообщения, push user-сообщения в sessions + UI, snapshot истории; суффикс `AGENT_CHAT_SUFFIX` у последнего user-сообщения — только если `looks_like_code_task` (в sessions хранится оригинал), запрос в фоне (`thread::spawn` + `invoke_from_event_loop`); ответ пишется в чат `send_idx`, а в UI — только если пользователь не переключил чат; если запрос — задача на код (`looks_like_code_task`), в ответе есть код-блоки и агент свободен (`AGENT_BUSY.swap`) — строке ответа задаётся статус «Выполняю…» и запускается `agent_task_new` в фоне |
| `on_agent_stop()` | Остановка агента (кнопка «■ Остановить» в панели под ответом): cancel-флаг + kill активного child-процесса из слота |
| `on_theme_changed(dark)` | Смена темы: `apply_theme` + сохранение в settings.json |
| `on_lang_changed(en)` | Смена языка интерфейса: `LANG_EN` + перезагрузка окна с новыми строками (`trs`/`trf` и `L10n.tr`) + сохранение |
| `on_opts_changed(scroll, open_last)` | Поведение приложения (автопрокрутка, открывать последний чат) + сохранение |
| `on_save_default_prompt(text, on)` | Сохранение/включение общего системного промпта + сохранение в settings.json |
| `on_select_prompt_model(name)` | Выбор модели в разделе «Системный промпт»: загрузка её промпта в редактор |
| `on_save_model_prompt(name, text, on)` | Сохранение/включение персонального промпта модели + сохранение; удаление модели также чистит её промпт |
| `on_open_settings()` / `on_back_to_chats()` | Переход в настройки (сайдбар заменяется меню навигации) и возврат к чатам |

## ui/app-window.slint — за что отвечает каждая часть

| Строки (примерно) | Компонент | Назначение |
|---|---|---|
| 4–47 | Структуры | `ModelInfo {name, power, url, key, folder, manual, prompt-set}`, `CodeSpan {text, kind}`, `CodeLine {text, kind}`, `Block {kind, text, lang, filename, code-lines}`, `AgentLogLine {kind, text}`, `ChatMsg {role, blocks, agent-log, agent-status, agent-running}`, `ChatSessionInfo {title}` |
| 49–103 | `global Theme` | Вся палитра токенами (см. дата.md): базовые цвета, градиенты, кнопки, код (`code-keyword`, `code-string`, `code-number`), режимы (`mode-grad-1/2`, `mode-border`); тёмные значения — по умолчанию, светлые применяются из `apply_theme` |
| 105–185 | `global L10n` | Локализация интерфейса: `tr(s)` — словарь «русский → английский», включается `lang-en` (заполняется из настроек) |
| 187–281 | Иконки | `ChatIcon`, `ThreadsIcon`, `GearIcon`, `ClipIcon`, `SendIcon`, `ChevronIcon`, `DownloadIcon`, `XIcon`, `VMark` (логотип) — Path/Rectangle |
| 283–354 | `TabButton` | Вкладка меню; свойство `disabled` + бейдж «Скоро» для неактивных вкладок |
| 356–435 | `ModeCard` | Карточка выбора режима на welcome-экране |
| 437–469 | `IconButton` | Круглая кнопка-иконка (скрепка, отправка) |
| 471–509 | `FieldInput` | Однострочное поле ввода с плейсхолдером (формы настроек) |
| 511–540 | `CopperButton` | Медная градиентная кнопка («Подключить», «Добавить», отправка) |
| 542–655 | `DropdownChip` | Компактный выпадающий список (выбор модели в панели ввода); popup открывается ВВЕРХ |
| 657–816 | `ModelChip` | Чип выбранной модели в панели ввода |
| 818–834 | `PowerSelect` | Выбор мощности (Большая/Средняя/Маленькая) |
| 836–978 | `CodeBlock` | Блок кода: заголовок с языком/именем файла, кнопка «Копировать», кнопка «Скачать» (есть у каждого блока; при отсутствии имени используется `code.<расширение по языку>`, по умолчанию `code.txt`); код — Flickable с построчным рендером `code-lines`: один Text на строку (моноширинный; цвет строки по kind: 1=ключевое слово, 2=строка, 3=комментарий, 4=число, иначе обычный текст); область кода ограничена 560px (длинные строки — горизонтальный скролл), кнопки в шапке компактные (`horizontal-stretch: 0`) |
| 980–1042 | `TypingBubble` | Анимированный индикатор генерации ответа |
| 1044–1204 | `ChatBubble` | Пузырь сообщения: пользователь — медный градиент справа, нейросеть — карточка слева; рендерит блоки (текст, заголовки, код) — полный ответ модели сохраняется; текст ограничен `max-width: 520px` (пузырь по ширине контента, не на всю строку); панель агента под ответом — свёрнутая строка «Ran N commands» (`agent-status`, TouchArea `agent-head`), кнопка «■ Остановить» при `agent-running`, развёрнутый лог (`if root.agent-open`, Flickable, моноширинный, цвет по kind строки `AgentLogLine`); callback `stop-agent` |
| 1206–1453 | `WelcomeView` | Центральный экран: welcome-блок (логотип, приветствие, 2 карточки) показывается только при пустой истории; ниже — история чата (Flickable, ряды пузырей с `vertical-stretch: 0` + нижний заполнитель `vertical-stretch: 1` — пузыри по высоте повторяют содержимое, не растягиваются), поле ввода внизу (скрепка, модель-чип, отправка) |
| 1455–1486 | `ToggleSwitch` | Переключатель вкл/выкл (настройки: промпты, поведение) |
| 1488–1545 | `RadioOption` | Строка-радио с точкой-индикатором (тема, язык) |
| 1547–1577 | `NavItem` | Элемент меню навигации настроек: заголовок + подчёркивание при активной странице |
| 1579–2436 | `SettingsView` | Настройки со страницами по `page`: `theme` (Тема оформления — Тёмная/Светлая), `lang` (Язык интерфейса — Русский/English), `behavior` (Поведение приложения — автопрокрутка, открывать последний чат), `prompt` (Системный промпт — общий промпт с вкл/выкл + сохранением и персональные промпты по моделям), `models` (Модели — карточки «Подключение» (вручную: Название, Адрес, API-ключ, Folder ID (Yandex Cloud), Мощность, «Добавить») и «Автоподключение» (бейдж «авто»: сервер + ключ + Folder ID (Yandex Cloud) + «Загрузить список моделей»), ниже список подключённых моделей с мощностью и удалением); свойства и колбэки синхронизируются с Rust |
| 2438+ | `AppWindow` | Корень: сайдбар в двух режимах — чаты (вкладки, «+ Новый чат», список чатов, «Настройки») или меню настроек («‹ К чатам», разделы «Общее» и «Модели» с NavItem, `settings-open`/`settings-page`); центральная область (`wv := WelcomeView` + SettingsView по `settings-open`); свойства чата (высоты истории для автоскролла), колбэки агента и настроек |

## Ключевые данные и файлы во время выполнения

- `~/.local/share/vireon/sessions.json` — все чаты + активный индекс (персистентность)
- `~/.local/share/vireon/settings.json` — настройки: тема, язык, поведение, системные промпты (общий + по моделям)
- `~/.local/share/vireon/agent/task-<unix_secs>/` — рабочие папки AI-агента: файлы задачи + изолированное `.venv`
- `$HOME/Downloads` (или `Загрузки`) — папка скачивания файлов по умолчанию
- Диалоги: `zenity` → `kdialog` → автофолбэк (без GUI-зависимостей в Rust)

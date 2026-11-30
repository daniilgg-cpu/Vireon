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
│   └── main.rs           # Вся логика на Rust (~1600 строк): сеть, markdown, чаты, файлы, AI-агент в чате
└── ui/
    └── app-window.slint  # Весь интерфейс (~1900 строк): тема, компоненты, экраны
```

Других исходных файлов нет: весь Rust — в одном `main.rs`, вся разметка — в одном `app-window.slint`.

## src/main.rs — за что отвечает каждая часть

| Строки (примерно) | Что | Назначение |
|---|---|---|
| 1–9 | Импорты | `slint` (ComponentHandle, Model, ModelRc, VecModel), `PathBuf`, `Command`, `Rc`, `Arc/Mutex`, `thread`, `Duration` |
| 12–16 | `struct ModelCfg` | Конфиг модели для запроса: name, url, key |
| 18–31 | `normalize_endpoint` | Приводит любой адрес к `…/v1/chat/completions` (понимает `https://api.groq.com/openai/v1`, `…/v1`, `…/chat/completions`) |
| 33–49 | `normalize_models_endpoint` | Приводит адрес к `…/v1/models` |
| 51–85 | `request_chat` | POST на `/v1/chat/completions` через `ureq`, Bearer-ключ, парсинг `choices[0].message.content` (OpenAI-совместимый формат) |
| 87–146 | `fetch_models` | GET `…/v1/models`, парсинг `data[].id` — автозагрузка списка моделей провайдера |
| 148–201 | `inline_clean`, `flush_para`, `push_text_blocks` | Разбор Markdown-текста на блоки: параграфы (kind 0), заголовки `#` (kind 2), inline-элементы (kind 3) |
| 203–230 | `looks_like_filename` | Белый список ~60 расширений (py, rs, html, toml…); решает, является ли токен именем файла |
| 232–258 | `fence_parts` | Разбор info-строки fence: ```` ```python main.py ```` и ```` ```python:main.py ```` → (язык, имя файла) |
| 260–279 | `comment_filename` | Имя файла из первой строки-комментария кода: `# main.py`, `// index.html`, `<!-- x.html -->`, `/* app.css */` |
| 281–320 | `parse_markdown` | Главный парсер ответа: split по ` ``` `, код-блоки (kind 1) с языком/именем файла, текст — через `push_text_blocks`; учитывает имя файла из строки перед блоком (`trailing_filename`) |
| 322–337 | `trailing_filename` | Имя файла из последней непустой строки текста перед код-блоком: `**main.py**`, `main.py:`, `` `main.py` `` |
| 339–379 | `default_filename` | Имя `code.<расширение>` по языку блока (python→py, rust→rs, …, неизвестный → txt); вызывается из `parse_markdown`, когда у код-блока нет имени |
| 381–388 | `sanitize_filename` | Очистка имени файла от управляющих символов и `/` `\` |
| 390–406 | `downloads_dir` | Папка сохранения: `$HOME/Downloads` или `$HOME/Загрузки`, иначе создание `$HOME/Downloads` |
| 408–463 | `ask_save_path` | Системный диалог сохранения: `zenity --file-selection --save` → `kdialog --getsavefilename` → фолбэк в Downloads с автодедупликацией имён `file (1).ext` |
| 465–469 | `struct ChatSession` | Сессия чата: `title: String`, `messages: Vec<(role, markdown)>` |
| 471–476 | `sessions_file` | Путь `$HOME/.local/share/vireon/sessions.json` (+ `create_dir_all`) |
| 478–497 | `save_sessions` | Сохранение всех чатов: `{"active": N, "chats": [{"title", "messages": [["user","…"], …]}]}` |
| 499–538 | `load_sessions` | Загрузка sessions.json при старте; при любой ошибке — пустой список |
| 540–548 | `chat_title_from` | Автозаголовок чата: схлопывание пробелов, первые 40 символов + `…` |
| 550–572 | `load_chat_into_ui` | Заполняет историю чата в UI. ВАЖНО: не подменяет модель, а через `downcast_ref::<VecModel<ChatMsg>>` + `set_vec` обновляет существующую (иначе сообщения перестают отображаться — модель, захваченная в `on_send_message`, «отсоединяется») |
| 574–583 | `refresh_chat_list` | Перестраивает список чатов в сайдбаре (`VecModel<ChatSessionInfo>`) + `set_active_chat` |
| 588–596 | `scroll_chat_to_bottom` | Автопрокрутка чата вниз: `content_y = (view - content).min(0)` |
| 596–1161 | **Секция AI-агента** | См. таблицу ниже |
| 1163+ | `main()` | Инициализация UI, загрузка сессий, все обработчики колбэков, состояние агента (cancel/child) |
| 1561–1626 | `mod agent_tests` | Юнит-тесты парсера ответа, whitelist install-команд, выбора entry-файла (`cargo test`) |

### Секция AI-агента в src/main.rs (строки 596–1161)

Агент встроен в обычный чат (принцип Mistral Vibe): отдельной вкладки нет, задача запускается автоматически, когда в ответе модели появляются код-блоки. Ход работы отображается в раскрывающейся панели непосредственно под ответом.

| Строки (примерно) | Что | Назначение |
|---|---|---|
| 588–613 | Константы, `AGENT_BUSY`, `agent_error_status` | `AGENT_MAX_ATTEMPTS=3`, `AGENT_RUN_TIMEOUT_SECS=120`, `AGENT_OUTPUT_TAIL=4000`; `AGENT_BUSY` — один запуск агента за раз; компактный статус ошибки для панели |
| 615–631 | `AGENT_CHAT_SUFFIX` | Суффикс к исходящему сообщению: формат ответа (код-блоки с именами файлов + блок ` ```install ` в конце); в sessions.json хранится оригинал |
| 633–656 | `agent_fix_prompt` | Промпт исправления: задача + текущие файлы + хвост вывода (последние 4000 символов) |
| 658–723 | `parse_agent_response` | Разбор ответа модели: код-блоки → файлы (имя из fence/строки перед блоком/`code.<ext>`, уникализация `main-2.py`), install-блоки и pip-строки → список команд установки |
| 725–745 | `agent_ext_of`, `agent_unique_name`, `agent_collect_install_line` | Расширение по языку, уникализация имён, распознавание pip-строк |
| 747–773 | `install_command_args` | Белый список install-команд: `pip install`, `pip3 install`, `python* -m pip install`; запрет `;|&><` `` ` `` `$` `\` и всего остального |
| 775–792 | `agent_tasks_root`, `agent_task_dir` | Рабочие папки: `~/.local/share/vireon/agent/task-<unix_secs>` — отдельная на задачу |
| 794–808 | `agent_entry_file` | Выбор точки входа: main.py → app.py → run.py → первый .py (точка расширения на другие языки) |
| 810–861 | `AgentUi` | Обёртка над строкой чата для фонового потока: поля `ui/row/active_chat`; `with_msg` → `invoke_from_event_loop` → guard активного чата → downcast `VecModel<ChatMsg>` → правка строки через `set_row_data`; `log(kind, …)` (0=этап, 1=инфо, 2=команда, 3=вывод, 4=ошибка, 5=файл, 6=успех) пишет в `msg.agent-log`, `status(текст, running)` — в `msg.agent-status`/`agent-running` |
| 863–881 | `agent_create_venv` | `python3 -m venv .venv` в папке задачи (изолированное окружение на задачу) |
| 883–922 | `agent_install` | Установка зависимостей: rewrite `pip` → `.venv/bin/pip`, `python -m pip` → `.venv/bin/python -m pip`; не-whitelist — блокировка с логом |
| 924–1020 | `agent_run` | Запуск `.venv/bin/python <entry>`: чтение stdout/stderr построчно в 2 потоках с логом, child в общем слоте (для «Остановить»), таймаут 120 с, cancel-флаг, возврат (код, вывод) |
| 1022–1160 | `agent_task_new` | Главный цикл чат-агента: первый ответ уже получен чатом; сохранение файлов → venv → установка → запуск; при ошибке — fix-запрос через `request_chat` той же модели, до 3 попыток; статусы панели: «Выполняю…» → «Ran N commands» / «Остановлено» / «Ошибка · …» |

### Обработчики колбэков в main()

| Колбэк | Что делает |
|---|---|
| `on_new_chat` | Новый пустой чат: push в sessions, активным делает последний, сброс generating/status/scroll, обновление UI и списка, сохранение на диск |
| `on_select_chat(index)` | Переключение на чат с проверкой границ; та же последовательность, что у new_chat |
| `on_add_model(name, url, key, power)` | Ручное добавление модели: валидация (имя+адрес, дубликаты), push в `VecModel<ModelInfo>`, выбор её в дропдауне |
| `on_set_model_power(index, power)` | Смена мощности подключённой модели (`downcast_ref::<VecModel<ModelInfo>>`) |
| `on_remove_model(index)` | Удаление модели; если удалили выбранную — сброс выбора |
| `on_download_file(filename, code)` | Скачивание файла из код-блока: `ask_save_path` → `std::fs::write` (содержимое без изменений); статус «Файл сохранён: …» |
| `on_refresh_models(url, key)` | Автозагрузка моделей провайдера (`fetch_models`), в отдельном потоке, мерж с ручными (без дубликатов), бейдж «авто» |
| `on_send_message(text)` | Отправка: заголовок чата из первого сообщения, push user-сообщения в sessions + UI, snapshot истории с суффиксом `AGENT_CHAT_SUFFIX` у последнего user-сообщения (в sessions хранится оригинал), запрос в фоне (`thread::spawn` + `invoke_from_event_loop`); ответ пишется в чат `send_idx`, а в UI — только если пользователь не переключил чат; если в ответе есть код-блоки и агент свободен (`AGENT_BUSY.swap`) — строке ответа задаётся статус «Выполняю…» и запускается `agent_task_new` в фоне |
| `on_agent_stop()` | Остановка агента (кнопка «■ Остановить» в панели под ответом): cancel-флаг + kill активного child-процесса из слота |

## ui/app-window.slint — за что отвечает каждая часть

| Строки (примерно) | Компонент | Назначение |
|---|---|---|
| 4–30 | Структуры | `ModelInfo {name, power, url, key, manual}`, `Block {kind, text, lang, filename}`, `AgentLogLine {kind, text}`, `ChatMsg {role, blocks, agent-log, agent-status, agent-running}`, `ChatSessionInfo {title}` |
| 33–50 | `global Theme` | Вся палитра (см. дата.md) |
| 52–149 | Иконки | `ChatIcon`, `ThreadsIcon`, `GearIcon`, `ClipIcon`, `SendIcon`, `ChevronIcon`, `DownloadIcon`, `XIcon`, `VMark` (логотип) — Path/Rectangle |
| 151–222 | `TabButton` | Вкладка меню; свойство `disabled` + бейдж «Скоро» для неактивных вкладок |
| 224–303 | `ModeCard` | Карточка выбора режима на welcome-экране |
| 305–337 | `IconButton` | Круглая кнопка-иконка (скрепка, отправка) |
| 339–377 | `FieldInput` | Однострочное поле ввода с плейсхолдером (формы настроек) |
| 379–408 | `CopperButton` | Медная градиентная кнопка («Подключить», «Добавить», отправка) |
| 410–523 | `DropdownChip` | Компактный выпадающий список (выбор модели в панели ввода); popup открывается ВВЕРХ |
| 525–684 | `ModelChip` | Чип выбранной модели в панели ввода |
| 686–702 | `PowerSelect` | Выбор мощности (Большая/Средняя/Маленькая) |
| 704–814 | `CodeBlock` | Блок кода: заголовок с языком/именем файла, кнопка «Копировать», кнопка «Скачать» (есть у каждого блока; при отсутствии имени используется `code.<расширение по языку>`, по умолчанию `code.txt`), моноширинный текст |
| 816–878 | `TypingBubble` | Анимированный индикатор генерации ответа |
| 880–1037 | `ChatBubble` | Пузырь сообщения: пользователь — медный градиент справа, нейросеть — карточка слева; рендерит блоки (текст, заголовки, код); панель агента под ответом — свёрнутая строка «Ran N commands» (`agent-status`, TouchArea `agent-head`), кнопка «■ Остановить» при `agent-running`, развёрнутый лог (`if root.agent-open`, Flickable, моноширинный, цвет по kind строки `AgentLogLine`); callback `stop-agent` |
| 1039–1284 | `WelcomeView` | Центральный экран: welcome-блок (логотип, приветствие, 2 карточки) показывается только при пустой истории; ниже — история чата (Flickable), поле ввода внизу (скрепка, модель-чип, отправка) |
| 1286–1627 | `SettingsView` | Настройки: секция «Модели» (шеврон), «Подключенные модели», форма подключения, список моделей с редактированием мощности и удалением; прокрутка через Flickable |
| 1629+ | `AppWindow` | Корень: сайдбар (логотип, вкладки «Чат»/«Многопоточность» (disabled, «Скоро»), «+ Новый чат», список чатов, «Настройки»), центральная область (`wv := WelcomeView` с `visible:`-переключателем + SettingsView), свойства чата (высоты истории для автоскролла), колбэк `agent-stop` |

## Ключевые данные и файлы во время выполнения

- `~/.local/share/vireon/sessions.json` — все чаты + активный индекс (персистентность)
- `~/.local/share/vireon/agent/task-<unix_secs>/` — рабочие папки AI-агента: файлы задачи + изолированное `.venv`
- `$HOME/Downloads` (или `Загрузки`) — папка скачивания файлов по умолчанию
- Диалоги: `zenity` → `kdialog` → автофолбэк (без GUI-зависимостей в Rust)

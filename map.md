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
│   └── main.rs           # Вся логика на Rust (~1700 строк): сеть, markdown, чаты, файлы, AI-агент
└── ui/
    └── app-window.slint  # Весь интерфейс (~2000 строк): тема, компоненты, экраны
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
| 585–595 | `scroll_chat_to_bottom` | Автопрокрутка чата вниз: `content_y = (view - content).min(0)` |
| 591–1231 | **Секция AI-агента** | См. таблицу ниже |
| 1233+ | `main()` | Инициализация UI, загрузка сессий, все обработчики колбэков, состояние агента |
| 1644–1710 | `mod agent_tests` | Юнит-тесты парсера ответа, whitelist install-команд, выбора entry-файла (`cargo test`) |

### Секция AI-агента в src/main.rs (строки 591–1231)

| Строки (примерно) | Что | Назначение |
|---|---|---|
| 591–600 | `AgentPlan`, константы | Результат разбора ответа: `files: Vec<(имя, код)>`, `install: Vec<String>`; `AGENT_MAX_ATTEMPTS=3`, `AGENT_RUN_TIMEOUT_SECS=120`, `AGENT_OUTPUT_TAIL=4000` |
| 602–648 | `agent_prompt`, `agent_fix_prompt` | Системные промпты: формат ответа (код-блоки с именем файла + блок ` ```install ` в конце), промпт исправления с хвостом вывода и текущими файлами |
| 650–715 | `parse_agent_response` | Разбор ответа модели: код-блоки → файлы (имя из fence/строки перед блоком/`code.<ext>`, уникализация `main-2.py`), install-блоки и pip-строки → список команд установки |
| 717–737 | `agent_ext_of`, `agent_unique_name`, `agent_collect_install_line` | Расширение по языку, уникализация имён, распознавание pip-строк |
| 739–765 | `install_command_args` | Белый список install-команд: `pip install`, `pip3 install`, `python* -m pip install`; запрет `;|&><` `` ` `` `$` `\` и всего остального |
| 767–784 | `agent_tasks_root`, `agent_task_dir` | Рабочие папки: `~/.local/share/vireon/agent/task-<unix_secs>` — отдельная на задачу |
| 786–821 | `agent_entry_file`, `agent_find_entry_in_dir` | Выбор точки входа: main.py → app.py → run.py → первый .py (точка расширения на другие языки) |
| 823–881 | `AgentUi` | Обёртка над UI для фонового потока: `log(kind, …)` (0=этап, 1=инфо, 2=команда, 3=вывод, 4=ошибка, 5=файл, 6=успех) + автоскролл, `stage`, `attempt`, `running`, `can_rerun` — всё через `invoke_from_event_loop` |
| 883–901 | `agent_create_venv` | `python3 -m venv .venv` в папке задачи (изолированное окружение на задачу) |
| 903–942 | `agent_install` | Установка зависимостей: rewrite `pip` → `.venv/bin/pip`, `python -m pip` → `.venv/bin/python -m pip`; не-whitelist — блокировка с логом |
| 944–1040 | `agent_run` | Запуск `.venv/bin/python <entry>`: чтение stdout/stderr построчно в 2 потоках с логом, child в общем слоте (для «Остановить»), таймаут 120 с, cancel-флаг, возврат (код, вывод) |
| 1042–1169 | `agent_task_new` | Главный цикл: запрос → разбор → сохранение файлов → venv → установка → запуск; при ошибке — fix-промпт с полным выводом, до 3 попыток; история исправлений в логе |
| 1171–1199 | `agent_task_rerun` | Повторный запуск из последней рабочей папки без обращения к модели |
| 1201–1231 | `AgentMode`, `agent_drive` | Диспетчер в фоновом потоке: `New(task)` / `Rerun`; running(true/false), ошибки → лог + stage «Ошибка» |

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
| `on_send_message(text)` | Отправка: заголовок чата из первого сообщения, push user-сообщения в sessions + UI, snapshot истории, запрос в фоне (`thread::spawn` + `invoke_from_event_loop`); ответ пишется в чат `send_idx`, а в UI — только если пользователь не переключил чат |
| `on_agent_start(task)` | Запуск AI-агента: guard `agent_running` + непустая задача, cfg из выбранной модели, очистка лога, сброс cancel/can_rerun, `agent_drive(New(task))` в фоне |
| `on_agent_stop()` | Остановка: cancel-флаг + kill активного child-процесса из слота |
| `on_agent_rerun()` | Повторный запуск: guard `can_rerun && !running`, очистка лога, сброс cancel, `agent_drive(Rerun)` без модели |

## ui/app-window.slint — за что отвечает каждая часть

| Строки (примерно) | Компонент | Назначение |
|---|---|---|
| 4–31 | Структуры | `ModelInfo {name, power, url, key, manual}`, `Block {kind, text, lang, filename}`, `ChatMsg {role, blocks}`, `ChatSessionInfo {title}`, `AgentLogLine {kind, text}` |
| 33–50 | `global Theme` | Вся палитра (см. дата.md) |
| 52–143 | Иконки | `ChatIcon`, `ThreadsIcon`, `GearIcon`, `ClipIcon`, `SendIcon`, `ChevronIcon`, `DownloadIcon`, `AgentIcon` (молния), `XIcon`, `VMark` (логотип) — Path/Rectangle |
| 158–236 | `TabButton` | Вкладка меню; свойство `disabled` + бейдж «Скоро» для неактивных вкладок |
| 238–317 | `ModeCard` | Карточка выбора режима на welcome-экране |
| 319–351 | `IconButton` | Круглая кнопка-иконка (скрепка, отправка) |
| 353–391 | `FieldInput` | Однострочное поле ввода с плейсхолдером (формы настроек) |
| 393–422 | `CopperButton` | Медная градиентная кнопка («Подключить», «Добавить», отправка) |
| 424–537 | `DropdownChip` | Компактный выпадающий список (выбор модели в панели ввода); popup открывается ВВЕРХ |
| 539–698 | `ModelChip` | Чип выбранной модели в панели ввода |
| 700–716 | `PowerSelect` | Выбор мощности (Большая/Средняя/Маленькая) |
| 718–828 | `CodeBlock` | Блок кода: заголовок с языком/именем файла, кнопка «Копировать», кнопка «Скачать» (есть у каждого блока; при отсутствии имени используется `code.<расширение по языку>`, по умолчанию `code.txt`), моноширинный текст |
| 830–892 | `TypingBubble` | Анимированный индикатор генерации ответа |
| 894–948 | `ChatBubble` | Пузырь сообщения: пользователь — медный градиент справа, нейросеть — карточка слева; рендерит блоки (текст, заголовки, код) |
| 950–1193 | `WelcomeView` | Центральный экран: welcome-блок (логотип, приветствие, 2 карточки) показывается только при пустой истории; ниже — история чата (Flickable), поле ввода внизу (скрепка, модель-чип, отправка) |
| 1195–1536 | `SettingsView` | Настройки: секция «Модели» (шеврон), «Подключенные модели», форма подключения, список моделей с редактированием мощности и удалением; прокрутка через Flickable |
| 1538–1715 | `AgentView` | Панель AI-агента: заголовок с этапом/попыткой, многострочный ввод задачи, кнопки «Запустить агент»/«Остановить»/«Повторить запуск», лог (Flickable, моноширинный, цвет по kind строки) |
| 1717+ | `AppWindow` | Корень: сайдбар (логотип, вкладки «Чат»/«Агент»/«Многопоточность» (disabled, «Скоро»), «+ Новый чат», список чатов, «Настройки»), центральная область (всегда созданный `av := AgentView` с `visible:`-переключателем + `wv`), свойства агента (stage/log/running/attempt/can_rerun + высоты лога для автоскролла), колбэки `agent-start/stop/rerun` |

## Ключевые данные и файлы во время выполнения

- `~/.local/share/vireon/sessions.json` — все чаты + активный индекс (персистентность)
- `~/.local/share/vireon/agent/task-<unix_secs>/` — рабочие папки AI-агента: файлы задачи + изолированное `.venv`
- `$HOME/Downloads` (или `Загрузки`) — папка скачивания файлов по умолчанию
- Диалоги: `zenity` → `kdialog` → автофолбэк (без GUI-зависимостей в Rust)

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
│   └── main.rs           # Вся логика на Rust (~2800 строк): сеть, markdown, чаты, файлы, AI-агент в чате
└── ui/
    └── app-window.slint  # Весь интерфейс (~3300 строк): тема, компоненты, экраны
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
| 283–324 | `parse_markdown` | Главный парсер ответа: split по ` ``` `, код-блоки (kind 1) с языком/именем файла, текст — через `push_text_blocks` (текст вокруг кода сохраняется); учитывает имя файла из строки перед блоком (`trailing_filename`); без имени — `default_filename(&lang)` (до замены пустого языка на «код») |
| 326–341 | `trailing_filename` | Имя файла из последней непустой строки текста перед код-блоком: `**main.py**`, `main.py:`, `` `main.py` `` |
| 343–383 | `default_filename` | Имя `code.<расширение>` по языку блока (python→py, rust→rs, …, неизвестный → txt); вызывается из `parse_markdown`, когда у код-блока нет имени |
| 385–392 | `sanitize_filename` | Очистка имени файла от управляющих символов и `/` `\` |
| 394–410 | `downloads_dir` | Папка сохранения: `$HOME/Downloads` или `$HOME/Загрузки`, иначе создание `$HOME/Downloads` |
| 412–441 | `ask_dir_path` | Системный диалог выбора папки (проекты): `zenity --file-selection --directory` → `kdialog --getexistingdirectory`; возвращает `Option<PathBuf>` |
| 443–498 | `ask_save_path` | Системный диалог сохранения: `zenity --file-selection --save` → `kdialog --getsavefilename` → фолбэк в Downloads с автодедупликацией имён `file (1).ext` |
| 501–506 | `struct ChatSession` | Сессия чата: `title: String`, `messages: Vec<(role, markdown)>`, `project: String` (пусто = обычный чат) |
| 508–514 | `struct Project` | Проект: `name`, `description`, `instructions` (проектный системный промпт), `folder` (рабочая директория, может быть пустой), `expanded` (раскрыт в сайдбаре) |
| 516–521 | `sessions_file` | Путь `$HOME/.local/share/vireon/sessions.json` (+ `create_dir_all`) |
| 523–555 | `save_sessions(sessions, projects, active)` | Сохранение чатов + проектов: `{"active": N, "projects": [{"name","description","instructions","folder","expanded"}], "chats": [{"title", "project", "messages": …}]}` |
| 557–615 | `load_sessions()` | Загрузка sessions.json при старте → `(Vec<ChatSession>, Vec<Project>, usize)`; обратная совместимость со старым форматом (без проектов); при любой ошибке — пустые списки |
| 617–625 | `chat_title_from` | Автозаголовок чата: схлопывание пробелов, первые 40 символов + `…` |
| 627–653 | `load_chat_into_ui` | Заполняет историю чата в UI. ВАЖНО: не подменяет модель, а через `downcast_ref::<VecModel<ChatMsg>>` + `set_vec` обновляет существующую (иначе сообщения перестают отображаться — модель, захваченная в `on_send_message`, «отсоединяется»); код-блоки получают подсветку `highlight_code` |
| 655–705 | `refresh_sidebar(ui, projects, sessions, active)` | Перестраивает плоскую модель сайдбара `VecModel<SidebarItem>`: kind 0 = заголовок проекта (активен, если активный чат принадлежит проекту), kind 1 = чат проекта (виден только при `expanded`), kind 2 = обычный чат, kind 3 = заголовок раздела «Чаты»; + `set_active_chat` |
| 707–719 | `merge_system_prompts(&[Option<String>])` | Объединение системных промптов (проектные инструкции + промпт модели/общий): трим, фильтр пустых, join `\n\n` |
| 721–727 | `scroll_chat_to_bottom` | Автопрокрутка чата вниз: `content_y = (view - content).min(0)` |
| 729–753 | Константы, локализация | `AGENT_MAX_ATTEMPTS`, `AGENT_RUN_TIMEOUT_SECS`, `AGENT_GUI_STOP_SECS`, `AGENT_OUTPUT_TAIL`, `AGENT_BUSY`, `LANG_EN`; `trs(ru, en)` / `trf(ru, en, args)` — строки интерфейса по языку из настроек |
| 755–795 | `PromptEntry`, `StoredModel`, `AppSettings` | Настройки: тема, язык, поведение, системные промпты (`sys_default` + `model_prompts` по имени модели), подключённые модели (`models: Vec<StoredModel>`); сериализуются в settings.json |
| 797–925 | `settings_file`, `save_settings`, `load_prompt`, `load_settings`, `sync_models_settings` | Персистентность `$HOME/.local/share/vireon/settings.json` (включая список моделей); при отсутствии/ошибке — значения по умолчанию; `sync_models_settings` переносит `VecModel<ModelInfo>` в `AppSettings.models` перед сохранением |
| 927–950 | `system_prompt_for`, `with_system_prompt` | Выбор промпта (свой для модели → общий, если включён); `with_system_prompt` добавляет сообщение с ролью `system` в начало истории запроса |
| 952–1063 | `apply_theme` | Применение темы к `global Theme`: тёмная (значения по умолчанию в .slint) и светлая палитры — базовые цвета, градиенты, кнопки, код, режимы |
| 1065–1185 | Подсветка синтаксиса | `code_keyword` (белый список ключевых слов C-подобных/Python/Rust/JS), `highlight_line` (строки/комментарии/числа, спаны kind 1–4), `highlight_code` (построчно собирает `CodeLine {text, kind}` — kind не 0, только если строка целиком один спан: комментарий/строка/число), `empty_code_lines` |
| 1202–1861 | **Секция AI-агента** | См. таблицу ниже |
| 1863–2620 | `main()` | Инициализация UI, загрузка сессий, настроек и моделей, применение темы/языка, все обработчики колбэков, состояние агента (cancel/child) |
| 2622–2787 | `mod agent_tests` | Юнит-тесты парсера ответа, whitelist install-команд, выбора entry-файла, подсветки кода, настроек промптов (`cargo test`) |

### Секция AI-агента в src/main.rs (строки 1202–1861)

Агент встроен в обычный чат (принцип Mistral Vibe): отдельной вкладки нет, задача запускается автоматически, когда в ответе модели появляются код-блоки. Ход работы отображается в раскрывающейся панели непосредственно под ответом.

| Строки (примерно) | Что | Назначение |
|---|---|---|
| 1202–1213 | `agent_error_status`, `AgentPlan` | Компактный статус ошибки для панели; план агента: файлы + install-команды |
| 1215–1231 | `AGENT_CHAT_SUFFIX` | Суффикс к исходящему сообщению: формат ответа (код-блоки с именами файлов + блок ` ```install ` в конце); добавляется только к задачам на код (см. `looks_like_code_task`); в sessions.json хранится оригинал |
| 1233–1250 | `is_display_error` | Детект display-ошибок в выводе (TclError, qt.qpa.plugin, «no display», «cannot open display»…) — GUI-сбой из-за подавления дисплея не считается ошибкой кода |
| 1252–1262 | `looks_like_code_task` | Эвристика «задача на код?»: ключевые слова (напиши/создай/программа/скрипт/код, write/create/build…); решает, добавлять ли `AGENT_CHAT_SUFFIX` и запускать ли агента |
| 1264–1287 | `agent_fix_prompt` | Промпт исправления: задача + текущие файлы + хвост вывода (последние 4000 символов) |
| 1289–1354 | `parse_agent_response` | Разбор ответа модели: код-блоки → файлы (имя из fence/строки перед блоком/`code.<ext>`, уникализация `main-2.py`), install-блоки и pip-строки → список команд установки |
| 1356–1428 | `agent_ext_of`, `agent_unique_name`, `agent_collect_install_line`, `install_command_args` | Расширение по языку, уникализация имён, распознавание pip-строк; белый список install-команд: `pip install`, `pip3 install`, `python* -m pip install`; запрет `;|&><` `` ` `` `$` `\` и всего остального |
| 1406–1446 | `agent_tasks_root`, `agent_task_dir(base)`, `agent_entry_file` | Рабочие папки: для чата проекта — `<папка проекта>/vireon-task-<unix_secs>`, без проекта — `~/.local/share/vireon/agent/task-<unix_secs>`; выбор точки входа: main.py → app.py → run.py → первый .py (расширение на другие языки) |
| 1448–1497 | `AgentUi` | Обёртка над строкой чата для фонового потока: поля `ui/row/active_chat`; `with_msg` → `invoke_from_event_loop` → guard активного чата → downcast `VecModel<ChatMsg>` → правка строки через `set_row_data`; `log(kind, …)` (0=этап, 1=инфо, 2=команда, 3=вывод, 4=ошибка, 5=файл, 6=успех) пишет в `msg.agent-log`, `status(текст, running)` — в `msg.agent-status`/`agent-running` |
| 1499–1518 | `agent_create_venv` | `python3 -m venv .venv` в папке задачи (изолированное окружение на задачу) |
| 1520–1564 | `agent_install` | Установка зависимостей: rewrite `pip` → `.venv/bin/pip`, `python -m pip` → `.venv/bin/python -m pip`; не-whitelist — блокировка с логом |
| 1566–1706 | `agent_run` | Headless-запуск `.venv/bin/python <entry>`: child без дисплея (`DISPLAY`/`WAYLAND_DISPLAY` пустые, `SDL_VIDEODRIVER=dummy`) — окна приложений не показываются пользователю; чтение stdout/stderr построчно в 2 потоках с логом (флаг `err_seen` при stderr); авто-остановка через `AGENT_GUI_STOP_SECS` = 3 с, если ошибок нет (возврат кода 0); display-ошибка при ненулевом коде — тоже успех (`is_display_error`); таймаут 120 с, cancel-флаг, возврат (код, вывод) |
| 1708–1861 | `agent_task_new(…, base_dir)` | Главный цикл чат-агента: первый ответ уже получен чатом; системный промпт (`sys_prompt`) добавляется к fix-запросам через `with_system_prompt`, инструкции агента (`AGENT_CHAT_SUFFIX`) не перезаписываются; сохранение файлов → venv → установка → запуск; при ошибке — fix-запрос через `request_chat` той же модели, до 3 попыток; статусы панели: «Выполняю…» → «Ran N commands» / «Остановлено» / «Ошибка · …» |

### Обработчики колбэков в main()

| Колбэк | Что делает |
|---|---|
| `on_new_chat` | Новый пустой обычный чат (`project: ""`): push в sessions, активным делает последний, сброс generating/status/scroll, `refresh_sidebar` + сохранение на диск |
| `on_sidebar_click(kind, index)` | Клик по строке сайдбара: kind 0 — сворачивание/разворачивание проекта (`expanded`, refresh + save); kind 1/2 — переключение на чат по глобальному индексу сессии (load_chat_into_ui + refresh + save) |
| `on_new_project_chat(project_index)` | Новый чат внутри проекта: проект раскрывается, push `ChatSession { project: <имя> }`, чат выбирается, UI и диск обновляются |
| `on_add_model(name, url, key, power)` | Ручное добавление модели: валидация (имя+адрес, дубликаты), push в `VecModel<ModelInfo>`, выбор её в дропдауне; сохранение списка в settings.json (`sync_models_settings`) |
| `on_set_model_power(index, power)` | Смена мощности подключённой модели (`downcast_ref::<VecModel<ModelInfo>>`); сохранение в settings.json |
| `on_remove_model(index)` | Удаление модели; если удалили выбранную — сброс выбора; сохранение в settings.json |
| `on_download_file(filename, code)` | Скачивание файла из код-блока: `ask_save_path` → `std::fs::write` (содержимое без изменений); статус «Файл сохранён: …» |
| `on_refresh_models(url, key)` | Автозагрузка моделей провайдера (`fetch_models`), в отдельном потоке, мерж с ручными (без дубликатов), бейдж «авто»; сохранение списка в settings.json |
| `on_send_message(text)` | Отправка: заголовок чата из первого сообщения, push user-сообщения в sessions + UI, snapshot истории; промпт = объединение `merge_system_prompts` проектных инструкций и промпта модели/общего; агент получает `base_dir` = папка проекта (рабочие папки задач создаются внутри неё); суффикс `AGENT_CHAT_SUFFIX` у последнего user-сообщения — только если `looks_like_code_task` (в sessions хранится оригинал), запрос в фоне (`thread::spawn` + `invoke_from_event_loop`); ответ пишется в чат `send_idx`, а в UI — только если пользователь не переключил чат; если запрос — задача на код (`looks_like_code_task`), в ответе есть код-блоки и агент свободен (`AGENT_BUSY.swap`) — строке ответа задаётся статус «Выполняю…» и запускается `agent_task_new` в фоне |
| `on_agent_stop()` | Остановка агента (кнопка «■ Остановить» в панели под ответом): cancel-флаг + kill активного child-процесса из слота |
| `on_theme_changed(dark)` | Смена темы: `apply_theme` + сохранение в settings.json |
| `on_lang_changed(en)` | Смена языка интерфейса: `LANG_EN` + перезагрузка окна с новыми строками (`trs`/`trf` и `L10n.tr`) + сохранение |
| `on_opts_changed(scroll, open_last)` | Поведение приложения (автопрокрутка, открывать последний чат) + сохранение |
| `on_save_default_prompt(text, on)` | Сохранение/включение общего системного промпта + сохранение в settings.json |
| `on_select_prompt_model(name)` | Выбор модели в разделе «Системный промпт»: загрузка её промпта в редактор |
| `on_save_model_prompt(name, text, on)` | Сохранение/включение персонального промпта модели + сохранение; удаление модели также чистит её промпт |
| `on_pick_project_folder()` | Системный диалог выбора папки (`ask_dir_path`); возвращает путь строкой (пусто = отмена) |
| `on_wizard_advance()` | Мастер создания проекта: шаг 0 — валидация названия (не пусто, уникально); шаг 1 → 2; шаг 2 — проверка папки (пусто допустимо, иначе `is_dir()`) → создание `Project` (expanded) + первого чата проекта, выбор чата, refresh_sidebar, save, закрытие и сброс мастера |
| `on_open_settings()` / `on_back_to_chats()` | Переход в настройки (сайдбар заменяется меню навигации) и возврат к чатам |

## ui/app-window.slint — за что отвечает каждая часть

| Строки (примерно) | Компонент | Назначение |
|---|---|---|
| 4–46 | Структуры | `ModelInfo {name, power, url, key, manual}`, `CodeSpan {text, kind}`, `CodeLine {text, kind}`, `Block {kind, text, lang, filename, code-lines}`, `AgentLogLine {kind, text}`, `ChatMsg {role, blocks, agent-log, agent-status, agent-running}`, `SidebarItem {kind, title, index, active}` — плоская строка сайдбара (kind: 0=проект, 1=чат проекта, 2=обычный чат, 3=заголовок «Чаты») |
| 48–102 | `global Theme` | Вся палитра токенами (см. дата.md): базовые цвета, градиенты, кнопки, код (`code-keyword`, `code-string`, `code-number`), режимы (`mode-grad-1/2`, `mode-border`); тёмные значения — по умолчанию, светлые применяются из `apply_theme` |
| 107–204 | `global L10n` | Локализация интерфейса: `tr(s)` — словарь «русский → английский», включается `lang-en` (заполняется из настроек) |
| 185–279 | Иконки | `ChatIcon`, `ThreadsIcon`, `GearIcon`, `ClipIcon`, `SendIcon`, `ChevronIcon`, `DownloadIcon`, `XIcon`, `VMark` (логотип) — Path/Rectangle |
| 281–352 | `TabButton` | Вкладка меню; свойство `disabled` + бейдж «Скоро» для неактивных вкладок |
| 354–433 | `ModeCard` | Карточка выбора режима на welcome-экране |
| 435–467 | `IconButton` | Круглая кнопка-иконка (скрепка, отправка) |
| 490–526 | `FieldInput` | Однострочное поле ввода с плейсхолдером (формы настроек) |
| 528–562 | `WizardArea` | Многострочное поле мастера проекта: фиксированная высота (`area-height`), TextInput с `wrap: word-wrap`, плейсхолдер |
| 564–593 | `CopperButton` | Медная градиентная кнопка («Подключить», «Добавить», отправка) |
| 595–708 | `DropdownChip` | Компактный выпадающий список (выбор модели в панели ввода); popup открывается ВВЕРХ |
| 710–869 | `ModelChip` | Чип выбранной модели в панели ввода |
| 871–887 | `PowerSelect` | Выбор мощности (Большая/Средняя/Маленькая) |
| 889–1031 | `CodeBlock` | Блок кода: заголовок с языком/именем файла, кнопка «Копировать», кнопка «Скачать» (есть у каждого блока; при отсутствии имени используется `code.<расширение по языку>`, по умолчанию `code.txt`); код — Flickable с построчным рендером `code-lines`: один Text на строку (моноширинный; цвет строки по kind: 1=ключевое слово, 2=строка, 3=комментарий, 4=число, иначе обычный текст); область кода ограничена 560px (длинные строки — горизонтальный скролл), кнопки в шапке компактные (`horizontal-stretch: 0`) |
| 1033–1095 | `TypingBubble` | Анимированный индикатор генерации ответа |
| 1097–1257 | `ChatBubble` | Пузырь сообщения: пользователь — медный градиент справа, нейросеть — карточка слева; рендерит блоки (текст, заголовки, код) — полный ответ модели сохраняется; текст ограничен `max-width: 520px` (пузырь по ширине контента, не на всю строку); панель агента под ответом — свёрнутая строка «Ran N commands» (`agent-status`, TouchArea `agent-head`), кнопка «■ Остановить» при `agent-running`, развёрнутый лог (`if root.agent-open`, Flickable, моноширинный, цвет по kind строки `AgentLogLine`); callback `stop-agent` |
| 1259–1506 | `WelcomeView` | Центральный экран: welcome-блок (логотип, приветствие, 2 карточки) показывается только при пустой истории; ниже — история чата (Flickable, ряды пузырей с `vertical-stretch: 0` + нижний заполнитель `vertical-stretch: 1` — пузыри по высоте повторяют содержимое, не растягиваются), поле ввода внизу (скрепка, модель-чип, отправка) |
| 1508–1539 | `ToggleSwitch` | Переключатель вкл/выкл (настройки: промпты, поведение) |
| 1541–1598 | `RadioOption` | Строка-радио с точкой-индикатором (тема, язык) |
| 1600–1630 | `NavItem` | Элемент меню навигации настроек: заголовок + подчёркивание при активной странице |
| 1632–2478 | `SettingsView` | Настройки со страницами по `page`: `theme` (Тема оформления — Тёмная/Светлая), `lang` (Язык интерфейса — Русский/English), `behavior` (Поведение приложения — автопрокрутка, открывать последний чат), `prompt` (Системный промпт — общий промпт с вкл/выкл + сохранением и персональные промпты по моделям), `models` (Модели — карточки «Подключение» (вручную: Название, Адрес, API-ключ, Мощность, «Добавить») и «Автоподключение» (бейдж «авто»: сервер + ключ + «Загрузить список моделей»), ниже список подключённых моделей с мощностью и удалением); свойства и колбэки синхронизируются с Rust |
| 2480+ | `AppWindow` | Корень: сайдбар в двух режимах — чаты/проекты (вкладки «Чат/Многопоточность», раздел «Проекты» с «+» по ховеру (открывает мастер), плоский список `sidebar-items` в Flickable: заголовки проектов с иконкой папки и «+» для чата проекта (kind 0), чаты проектов с отступом (kind 1), обычные чаты (kind 2), заголовок «Чаты» с «+» (kind 3), «Настройки») или меню настроек («‹ К чатам», разделы «Общее» и «Модели» с NavItem, `settings-open`/`settings-page`); центральная область (`wv := WelcomeView` + SettingsView по `settings-open`); модальный мастер создания проекта (3012+, 3 шага: название+описание → инструкции → папка; свойства `wizard-*`, колбэки `wizard-advance`/`pick-project-folder`); свойства чата, колбэки агента и настроек |

## Ключевые данные и файлы во время выполнения

- `~/.local/share/vireon/sessions.json` — все чаты + проекты + активный индекс (персистентность)
- `~/.local/share/vireon/settings.json` — настройки: тема, язык, поведение, системные промпты (общий + по моделям)
- `~/.local/share/vireon/agent/task-<unix_secs>/` (без проекта) или `<папка проекта>/vireon-task-<unix_secs>/` — рабочие папки AI-агента: файлы задачи + изолированное `.venv`
- `$HOME/Downloads` (или `Загрузки`) — папка скачивания файлов по умолчанию
- Диалоги: `zenity` → `kdialog` → автофолбэк (без GUI-зависимостей в Rust)

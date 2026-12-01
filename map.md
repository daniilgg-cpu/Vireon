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
├── prompts/              # Системные промпты, вшитые в бинарник
│   ├── assistant.md      # Системный промпт раздела «Ассистент» (include_str! в main.rs)
│   └── group.md          # Системные инструкции группового чата (include_str! в main.rs)
├── map.md                # Этот файл — карта проекта
├── дата.md               # Полная база знаний о проекте (палитра, архитектура, API)
├── src/
│   └── main.rs           # Вся логика на Rust (~4960 строк): сеть, markdown, чаты, группы, файлы
└── ui/
    └── app-window.slint  # Весь интерфейс (~4730 строк): тема, компоненты, экраны
```

Кроме них, все исходники — в двух файлах: весь Rust — в одном `main.rs`, вся разметка — в одном `app-window.slint`.
AI-агент удалён из кода (был встроен в обычный чат): остались обычный чат, проекты, группы и настройки.
Групповой чат — отдельный Group Chat Manager в main.rs: несколько моделей в одном чате,
упоминания `@Имя`/`@all`, сигнал молчания `<NO_RESPONSE>`, лимит обсуждения (10 сообщений подряд).

## src/main.rs — за что отвечает каждая часть

| Строки (примерно) | Что | Назначение |
|---|---|---|
| 1–9 | Импорты | `slint` (ComponentHandle, Model, ModelRc, VecModel), `PathBuf`, `Command`, `Rc`, `Arc/Mutex`, `thread`, `Duration` |
| 13–43 | `struct ModelCfg` + `from_info` | Конфиг модели для запроса: name, url, key, `keys: Vec<String>` (все API-ключи), `key_idx` (активный); `ModelCfg::from_info(&ModelInfo)` строит конфиг на UI-потоке с активным ключом (clamp индекса, фолбэк на `key` при пустом списке) |
| 44–57 | `normalize_endpoint` | Приводит любой адрес к `…/v1/chat/completions` (понимает `https://api.groq.com/openai/v1`, `…/v1`, `…/chat/completions`) |
| 59–75 | `normalize_models_endpoint` | Приводит адрес к `…/v1/models` |
| 77–90 | `GEN_TEMPERATURE`, `GEN_HASHING`, `gen_temperature`, `set_gen_options` | Глобальные настройки генерации (температура f32 в битах + флаг кэша) — читаются из `request_chat` на любых потоках |
| 92–124 | `chat_request_body`, `request_error` | Тело запроса (`stream`, `temperature` при > 0) и единый формат ошибок сети |
| 126–158 | `request_chat` | POST на `/v1/chat/completions` через `ureq`, Bearer-ключ, кэш-проверка при включённом хешировании, парсинг `choices[0].message.content` (OpenAI-совместимый формат) |
| 160–230 | `request_chat_stream` | Потоковая печать (SSE `data:`-чанки): накапливает текст в `Arc<Mutex<String>>`, каждый чанк → `invoke_from_event_loop` → push/set_row_data последнего `ChatMsg` (только если активен тот же чат) |
| 232–341 | `rotate_step`, `request_chat_keys`, `request_chat_stream_keys`, `persist_active_key` | Ротация API-ключей: цикл по всем ключам модели, `rotate_step` — следующий по кругу; `on_switch(idx, key)` вызывается перед каждой не-оригинальной попыткой; `persist_active_key` сохраняет активный ключ в строку модели (invoke_from_event_loop) и settings.json; стриминг — без ретрая, если уже есть частичный текст |
| 343–402 | `fetch_models` | GET `…/v1/models`, парсинг `data[].id` — автозагрузка списка моделей провайдера |
| 404–459 | `inline_clean`, `flush_para`, `push_text_blocks` | Разбор Markdown-текста на блоки: параграфы (kind 0), заголовки `#` (kind 2), inline-элементы (kind 3) |
| 461–488 | `looks_like_filename` | Белый список ~60 расширений (py, rs, html, toml…); решает, является ли токен именем файла |
| 490–516 | `fence_parts` | Разбор info-строки fence: ```` ```python main.py ```` и ```` ```python:main.py ```` → (язык, имя файла) |
| 518–537 | `comment_filename` | Имя файла из первой строки-комментария кода: `# main.py`, `// index.html`, `<!-- x.html -->`, `/* app.css */` |
| 539–580 | `parse_markdown` | Главный парсер ответа: split по ` ``` `, код-блоки (kind 1) с языком/именем файла, текст — через `push_text_blocks` (текст вокруг кода сохраняется); учитывает имя файла из строки перед блоком (`trailing_filename`); без имени — `default_filename(&lang)` (до замены пустого языка на «код») |
| 582–597 | `trailing_filename` | Имя файла из последней непустой строки текста перед код-блоком: `**main.py**`, `main.py:`, `` `main.py` `` |
| 599–639 | `default_filename` | Имя `code.<расширение>` по языку блока (python→py, rust→rs, …, неизвестный → txt); вызывается из `parse_markdown`, когда у код-блока нет имени |
| 641–648 | `sanitize_filename` | Очистка имени файла от управляющих символов и `/` `\` |
| 650–666 | `downloads_dir` | Папка сохранения: `$HOME/Downloads` или `$HOME/Загрузки`, иначе создание `$HOME/Downloads` |
| 668–697 | `ask_dir_path` | Системный диалог выбора папки (проекты): `zenity --file-selection --directory` → `kdialog --getexistingdirectory`; возвращает `Option<PathBuf>` |
| 699–758 | `ask_save_path` | Системный диалог сохранения: `zenity --file-selection --save` → `kdialog --getsavefilename` → фолбэк в Downloads с автодедупликацией имён `file (1).ext` |
| 1189–1194 | `struct ChatSession` | Сессия чата: `title: String`, `messages: Vec<(role, markdown)>`, `project: String` (пусто = обычный чат, `__assistant__` = системный чат ассистента) |
| 1196–1202 | `struct Project` | Проект: `name`, `description`, `instructions` (проектный системный промпт), `folder` (рабочая директория, может быть пустой), `expanded` (раскрыт в сайдбаре) |
| 1204–1209 | `sessions_file` | Путь `$HOME/.local/share/vireon/sessions.json` (+ `create_dir_all`) |
| 1211–1243 | `save_sessions(sessions, projects, active)` | Сохранение чатов + проектов: `{"active": N, "projects": [{"name","description","instructions","folder","expanded"}], "chats": [{"title", "project", "messages": …}]}` |
| 1245–1303 | `load_sessions()` | Загрузка sessions.json при старте → `(Vec<ChatSession>, Vec<Project>, usize)`; обратная совместимость со старым форматом (без проектов); при любой ошибке — пустые списки |
| 1305–1313 | `chat_title_from` | Автозаголовок чата: схлопывание пробелов, первые 40 символов + `…` |
| 1315–1338 | `load_chat_into_ui` | Заполняет историю чата в UI. ВАЖНО: не подменяет модель, а через `downcast_ref::<VecModel<ChatMsg>>` + `set_vec` обновляет существующую (иначе сообщения перестают отображаться — модель, захваченная в `on_send_message`, «отсоединяется»); код-блоки получают подсветку `highlight_code` |
| 1370–1457 | `refresh_sidebar(ui, projects, sessions, active, groups, active_group, group_mode)` | Перестраивает плоскую модель сайдбара `VecModel<SidebarItem>`; чат ассистента в модель не входит — его индекс/активность пишутся в свойства `assistant-index`/`assistant-active` (сессии с `project == "__assistant__"`); далее kind 0 = заголовок проекта (активен, если активный чат принадлежит проекту), kind 1 = чат проекта (виден только при `expanded`), kind 2 = обычный чат, kind 3 = заголовок раздела «Чаты», kind 6 = заголовок «Группы», kind 7 = группа (активна при group_mode); + `set_active_chat`; читает `feat-projects`/`feat-groups` с UI и скрывает проекты (kind 0/1) и группы (kind 6/7), когда функции отключены |
| 1459–1503 | `enforce_features(ui, sessions, active)` | Если активный чат принадлежит отключённой функции (проект/ассистент) — переключает на первый обычный чат (или создаёт новый) |
| 1340–1368 | `is_local_url(url)` | Определяет «локальность» модели по адресу: `localhost`, `127.*`, `::1`, IPv6 ULA/link-local, частные диапазоны `10.*`, `192.168.*`, `172.16–31.*`, домены без точки и `.local`/`.lan` → true; используется для бейджа «локальная/облачная» |
| 761–1187 | Групповой чат: данные и утилиты | `GROUP_SILENCE_MARK` = `<NO_RESPONSE>`, `GROUP_MAX_AUTO` = 10 (лимит обсуждения, один конст на всё приложение), `GROUP_PROMPT` = include_str prompts/group.md; структуры `GroupMember` (id, name, model, prompt, color, local), `GroupMsgData` (author, name, text, ts, err, mentions, private_to, offer, likes, dislikes), `GroupChat` (id, name, prompt, members, messages); `friendly_model_name` (сырой id модели → читаемое имя: срез `models/`, суффиксов `-latest`/`:latest`, разбивка по `-_.:`, капитализация), `GroupCommand` + `parse_group_command` (Normal / Private {target, body} / Offer {body}, префиксы `/private`, `/offer` без учёта регистра), `parse_vote` (ответ голосования: `+`/`👍`/«лайк» → true, `-`/`👎`/«дизлайк» → false, иначе None), `is_silence` (распознаёт молчание, срезает кавычки/бэктики), `parse_mentions` (точное совпадение + префикс ≥3 символов, регистронезависимо, `@all`), `mentions_display`, `trailing_model_messages` (серия сообщений моделей после последнего пользовательского), `group_request_messages(msgs, self_id, self_name)` (история → запрос: своё = assistant, чужие = «Имя: текст», ошибки не передаются, личные сообщения видит только адресат, предложения помечаются «Предложение:»), `build_group_system_prompt` (промпт участника + GROUP_PROMPT + список участников + своё имя + упоминания + обязательность ответа + счётчик обсуждения), `build_group_vote_prompt` (голосование по предложению: строго один символ `+` или `-`); персистентность `groups.json`: `groups_file`, `build_groups_doc`, `parse_groups_doc`, `save_groups`, `load_groups` |
| 1505–2061 | Group Chat Manager (запросы через `request_chat_keys` — авторотация API-ключей участников) | `first_letter`, `load_group_into_ui` (группа → UI: история (каждое сообщение получает `blocks: parse_markdown(&text)` — абзацы, заголовки, код-блоки), участники со статусами, личные вопросы и голоса предложений), `group_set_status` (статус участника через invoke_from_event_loop: 0 подключена/1 думает/2 генерирует/3 неактивна/4 ошибка), `group_push_msg` (+ автоскролл; принимает Send-структуру `GroupMsgUi` (String-поля, без ModelRc) и строит `GroupMsg` с `blocks: parse_markdown` уже на UI-потоке внутри invoke_from_event_loop — `ModelRc` не Send, поэтому GroupMsg нельзя пересылать между потоками), `append_group_message` (+ save_groups), `group_run_round` (опрос участников по очереди: обязательные сначала; каждый вызов — request_chat; `<NO_RESPONSE>` = тишина; ошибки — сообщение err:true только у этого участника, группа продолжается), `group_run_offer_votes` (голосование по `/offer`: опрос всех участников строго `+`/`-`, счёт в последнее предложение в данных + group_update_last_offer), `group_update_last_offer` (лайки/дизлайки в строке предложения в UI), `group_manager_run` (внешний конечный автомат: каждая итерация читает последнее пользовательское сообщение; ветки `/offer` → голосование, `/private @Имя` → раунд только с адресатом, обычное → раунд 1 (упомянутые/@all обязательны) + цикл свободного обсуждения (стоп по флагу, лимиту GROUP_MAX_AUTO или раунду без ответов); после ветки — если последнее сообщение снова от пользователя (вставка во время обсуждения), цикл повторяется; в конце — сброс статусов и group-generating) |
| 2063–2075 | `merge_system_prompts(&[Option<String>])` | Объединение системных промптов (проектные инструкции + промпт модели/общий): трим, фильтр пустых, join `\n\n` |
| 2077–2084 | `scroll_chat_to_bottom` | Автопрокрутка чата вниз: `content_y = (view - content).min(0)` |
| 2086–2101 | Локализация | `LANG_EN`; `trs(ru, en)` / `trf(ru, en, args)` — строки интерфейса по языку из настроек |
| 2103–2159 | `PromptEntry`, `StoredModel`, `AppSettings` | Настройки: тема (`theme_id: i32`, 0–7; миграция со старого `theme_dark`), язык, поведение, функции (`feat_projects`/`feat_groups`/`feat_assistant`, по умолчанию true), генерация (`gen_temperature: f32` 0.7, `gen_streaming`, `gen_hashing`), модель ассистента (`assistant_model: String`), системные промпты (`sys_default` + `model_prompts` по имени модели), подключённые модели (`models: Vec<StoredModel>` — у каждой `keys: Vec<String>` и активный `key_index`); сериализуются в settings.json |
| 2161–2222 | `cache_file`, `cache_key`, `cache_lookup`, `cache_store` | Кэш ответов «хеширования»: `response_cache.json` (JSON-объект ключ → ответ, ёмкость 100; ключ = FNV-1a от модели, температуры и сообщений) |
| 2161–2441 | `settings_file`, `save_settings`, `load_prompt`, `load_settings`, `sync_models_settings`, `system_prompt_for`, `with_system_prompt` | Персистентность `$HOME/.local/share/vireon/settings.json` (включая список моделей); при отсутствии/ошибке — значения по умолчанию; `system_prompt_for` — промпт конкретной модели или общий; `with_system_prompt` подставляет system-сообщение в историю |
| 2443–2759 | `apply_theme` и палитры | 8 тем: `Palette` (все цветовые токены) + макрос `palette!` + `apply_palette` (set всех токенов Theme); палитры `theme_coffee_dark` (0, по умолчанию), `theme_coffee_light` (1), `theme_ocean` (2), `theme_emerald` (3), `theme_amethyst` (4), `theme_obsidian` (5), `theme_pearl` (6), `theme_sakura` (7); `apply_theme(ui, theme_id: i32)` выбирает палитру по id |
| 2761–2896 | Подсветка синтаксиса | `code_keyword`, `highlight_line`, `highlight_code` — построчная подсветка кода: ключевые слова (kind 1), строки (2), комментарии (3), числа (4) |
| 2898–4490 | `main()` | Инициализация UI, загрузка сессий, настроек и моделей, применение темы/языка, все обработчики колбэков; при старте создаёт (если нет) сессию ассистента (`project = "__assistant__"`, заголовок «Ассистент») и проставляет `assistant-model` (сохранённая или первая модель) |
| 4492–4957 | `mod tests` | Юнит-тесты парсера markdown, подсветки кода, настроек промптов, `is_local_url`, `model_cfg_uses_active_key` (активный ключ, clamp, `rotate_step`), roundtrip моделей с `keys`/`key_index` (`cargo test`) |

### Обработчики в main() (строки внутри main())

| Колбэк | Назначение |
|---|---|
| `on_new_chat()` (3025) | Новый обычный чат: push в sessions, активация, очистка UI |
| `on_sidebar_click(kind, index)` (3055) | kind 0 — свернуть/развернуть проект; kind 1/2 — переключение на чат по глобальному индексу sessions; kind 5 — чат ассистента (index приходит из свойства `assistant-index`) |
| `on_delete_chat(kind, index)` (3166) | Удаление чата из сайдбара (kind 1 = чат проекта, kind 2 = обычный; чат ассистента (kind 5) удалить нельзя; index — глобальный индекс в sessions): удаляет сессию, пересчитывает активный индекс (пустой список → новый пустой чат), перезагружает UI, обновляет сайдбар и сохраняет sessions.json |
| `on_new_project_chat(project_index)` (3223) | Новый чат внутри проекта: `project` = имя проекта, активация |
| `on_pick_project_folder()` (3281) | Диалог выбора папки проекта (`ask_dir_path`) |
| `on_wizard_advance()` (3285) | Шаги мастера создания проекта: валидация имени/папки → создание `Project`, новый чат проекта, закрытие мастера |
| `on_add_model` (3358) / `on_set_model_power` (3392) / `on_remove_model` (3418) | Управление списком моделей в настройках (+ сохранение) |
| `on_edit_model` (3451) / `on_save_model_edit` (3478) / `on_add_model_key` (3549) / `on_remove_model_key` (3574) / `on_change_model_key` (3609) | Карандашик у подключённой модели → диалог «Настройка модели»: имя, URL, список API-ключей (активный подсвечен точкой, добавление/удаление/правка); сохранение — валидация, переименование обновляет `selected_model`, `assistant_model`, ключ `model_prompts` и имена участников групп; активный ключ — `key_index` в settings.json |
| `on_download_file` (3640) | Сохранение код-блока в файл (`ask_save_path`) |
| `on_refresh_models(url, key)` (3661) | Автоподключение: `fetch_models` в фоне → заполнение списка моделей |
| `on_send_message(text)` (3761) | Отправка: заголовок чата из первого сообщения, push user-сообщения в sessions + UI, snapshot истории; для чата ассистента (`project == "__assistant__"`) модель берётся из `assistant_model` (фолбэк — выбранная), а системный промпт — из `ASSISTANT_PROMPT` (`include_str!("../prompts/assistant.md")`), без проектных инструкций и промптов моделей; иначе промпт = объединение `merge_system_prompts` проектных инструкций и промпта модели/общего; запрос в фоне (`thread::spawn` + `invoke_from_event_loop`); ответ пишется в чат `send_idx`, а в UI — только если пользователь не переключил чат; при включённой потоковой печати — `request_chat_stream` (чанки обновляют последнее сообщение, финальный push пропускается); запрос через `request_chat_stream_keys`/`request_chat_keys` — при ошибке генерации активный API-ключ модели переключается на следующий (`persist_active_key`) |
| `on_theme_changed` (3942) / `on_lang_changed` (3953) / `on_opts_changed` (3965) | Применение и сохранение темы/языка/поведения |
| `on_features_changed()` (3980) | Сохранение тумблеров «Функции» (Проекты/Группы/Ассистент); при выключенных Группах выходит из group-mode; `enforce_features` + `refresh_sidebar` |
| `on_chatgen_changed()` (4008) | Сохранение «Чат и генерация»: температура (парсинг текста, clamp 0.0–2.0, нормализация `is`→`.`), потоковая печать, хеширование; обновляет глобальные `GEN_TEMPERATURE`/`GEN_HASHING` |
| `on_assistant_model_changed(name)` (4024) | Сохранение выбранной «Модели Ассистента» из настроек в `AppSettings.assistant_model` |
| `on_save_default_prompt` (4031) / `on_select_prompt_model` (4042) / `on_save_model_prompt` (4060) | Системные промпты: общий и персональные по моделям |

| Групповые обработчики (4088–4490) | `on_open_group_wizard` (чек-лист моделей с префиллом имён), `on_group_toggle_model`, `on_group_nick_changed` (правка имени участника в мастере), `on_create_group` (валидация: имя и ≥2 участника; имена участников уникальны без учёта регистра; имя = nick, модель = сырой id), `on_delete_group`, `on_send_group_message` (разбор `/private`/`/offer`; если группа уже генерирует — сообщение добавляется в историю без запуска второго потока (вставка во время обсуждения), иначе запуск менеджера), `on_stop_group_discussion` (флаг остановки) |
## ui/app-window.slint — за что отвечает каждая часть

| Строки (примерно) | Что | Назначение |
|---|---|---|
| 1–44 | Тема и структуры | Токены `Theme` (палитра — см. дата.md); структуры `ModelInfo {name, power, url, key, keys, key-index, manual, local, prompt-set}` (`local` — бейдж «локальная/облачная»), `CodeSpan {text, kind}`, `CodeLine {text, kind}`, `Block {kind, text, lang, filename, code-lines}`, `ChatMsg {role, blocks}`, `SidebarItem {kind, title, index, active}` — плоская строка сайдбара (kind: 0=проект, 1=чат проекта, 2=обычный чат, 3=заголовок «Чаты»; чат ассистента в модели не хранится — отдельная строка над «Проектами») |
| 134–283 | `L10n` | Локализация RU/EN: чистая функция `tr(s)` с таблицей строк |
| 296–387 | Иконки (`ChatIcon`…`XIcon`, `PencilIcon`) | `ChatIcon`, `ThreadsIcon`, `GearIcon`, `ClipIcon`, `SendIcon`, `ChevronIcon`, `DownloadIcon`, `XIcon`, `PencilIcon` (карандашик — настройка модели) (stroke, viewBox 24) — Path |
| 389–400 | `VMark` | Логотип V |
| 402–473 | `TabButton` | Вкладка меню; свойство `disabled` + бейдж «Скоро» для неактивных вкладок |
| 475–554 | `ModeCard` | Карточка выбора режима на welcome-экране |
| 556–588 | `IconButton` | Круглая кнопка-иконка (скрепка, отправка) |
| 590–691 | `GroupAvatar`, `FieldInput`, `WizardArea` | Однострочное поле с плейсхолдером (формы настроек); многострочное поле мастера проекта |
| 693–722 | `CopperButton` | Медная градиентная кнопка («Подключить», «Добавить», отправка) |
| 724–837 | `DropdownChip` | Компактный выпадающий список (выбор модели в панели ввода); popup открывается ВВЕРХ |
| 839–998 | `ModelChip` | Чип выбранной модели: список подключённых моделей в popup + маркер текущей; используется в панели ввода и на странице «Ассистент» в настройках |
| 1000–1016 | `PowerSelect` | Выбор мощности (Большая/Средняя/Маленькая) |
| 1018–1160 | `CodeBlock` | Блок кода: заголовок с языком/именем файла, кнопка «Копировать», кнопка «Скачать» (есть у каждого блока; при отсутствии имени используется `code.<расширение по языку>`, по умолчанию `code.txt`); код — Flickable с построчным рендером `code-lines`: один Text на строку (моноширинный; цвет строки по kind: 1=ключевое слово, 2=строка, 3=комментарий, 4=число, иначе обычный текст); область кода ограничена 560px (длинные строки — горизонтальный скролл), кнопки в шапке компактные (`horizontal-stretch: 0`) |
| 1162–1224 | `TypingBubble` | Анимированный индикатор генерации ответа |
| 1226–1282 | `ChatBubble` | Пузырь сообщения: пользователь — медный градиент справа, нейросеть — карточка слева; рендерит блоки (текст, заголовки, код) — полный ответ модели сохраняется; текст ограничен `max-width: 520px` (пузырь по ширине контента, не на всю строку) |
| 1284–1529 | `WelcomeView` | Центральный экран: welcome-блок (логотип, приветствие, 2 карточки) показывается только при пустой истории; ниже — история чата (Flickable, ряды пузырей с `vertical-stretch: 0` + нижний заполнитель `vertical-stretch: 1` — пузыри по высоте повторяют содержимое, не растягиваются), поле ввода внизу (скрепка, модель-чип, отправка) |
| 1531–1653 | `ToggleSwitch`, `RadioOption`, `NavItem` | Переключатель вкл/выкл; строка-радио с точкой-индикатором; элемент меню навигации настроек |
| 1655–3085 | `SettingsView` | Настройки со страницами по `page`: `theme` (Тема оформления — 8 RadioOption: Кофейная тёмная/светлая, Океан, Изумруд, Аметист, Обсидиан, Жемчуг, Сакура; callback `theme-changed(int)`), `lang` (Язык интерфейса — Русский/English), `behavior` (Поведение приложения — автопрокрутка, открывать последний чат), `features` (Функции — тумблеры Проекты/Групповые чаты/Ассистент, callback `features-changed`), `chatgen` (Чат и генерация — температура (TextInput), потоковая печать, хеширование, callback `chatgen-changed`), `prompt` (Системный промпт — общий промпт с вкл/выкл + сохранением и персональные промпты по моделям), `models` (Модели — карточки «Подключение» (вручную: Название, Адрес, API-ключ, Мощность, «Добавить») и «Автоподключение» (бейдж «авто»: сервер + ключ + «Загрузить список моделей»), ниже список подключённых моделей: бейдж «локальная/облачная» по `m.local`, бейдж «авто», мощность, иконка-карандашик (`edit-model` → диалог «Настройка модели»: Название, Адрес URL/IP, API-ключи с точкой у активного и кнопкой «Добавить api-ключ», «Сохранить»; свойства `model-edit-*`, колбэки `save-model-edit`/`add-model-key`/`remove-model-key`/`change-model-key`), удаление), `assistant` (Ассистент — одна строка «Модель Ассистента» с выпадающим списком всех подключённых моделей через `ModelChip`); свойства и колбэки синхронизируются с Rust |
| 3087–3515 | `GroupView` | Экран группового чата: корень с отступами от левого меню (padding-left 18px); callbacks `send-group-message`, `stop-group-discussion`, `delete-group`, `download-request` + скрытый `copy-proxy` (TextInput для «Копировать» в код-блоках); верхняя панель (имя группы и «N участников» — по центру, кнопка «Удалить группу» справа), общая переписка (Flickable; сообщения с аватаром `GroupAvatar` (палитра 8 цветов, у пользователя серый -1), именем автора, чипом упоминаний «→ @…», строкой «🔒 Личный вопрос → @Имя» для личных сообщений, текстом, отрендеренным блоками `for b in gm.blocks` (абзацы и заголовки с max-width 520px, ошибки красным; код-блоки `CodeBlock` с подсветкой, «Копировать» и «Скачать» → root.download-file), голосами «👍 N / 👎 N» под текстом предложения (is-offer), пустое состояние с подсказками про @Имя/@all и команды /private и /offer), поле ввода с кнопками «Остановить» (при генерации) и «Отправить» (всегда видна — можно писать во время обсуждения), панель участников (190px: аватар, имя, модель, бейдж «локальная», статус: Подключена/Думает…/Генерирует ответ…/Неактивна/Ошибка подключения) |
| 3517–4731 | `AppWindow` | Корень: сайдбар в двух режимах — чаты/проекты (вкладки «Чат/Многопоточность», статическая строка чата «Ассистент» над разделом «Проекты» (вне плоского списка, `assistant-index`/`assistant-active`, клик = `sidebar-click(5, index)`, без кнопки удаления; скрывается при `feat-assistant == false`), раздел «Проекты» с «+» по ховеру (открывает мастер; скрывается при `feat-projects == false`), раздел «Проекты» с «+» по ховеру (открывает мастер), плоский список `sidebar-items` в Flickable: заголовки проектов с иконкой папки и «+» для чата проекта (kind 0), чаты проектов с отступом (kind 1) и кнопкой удаления «×» по ховеру, обычные чаты (kind 2) с кнопкой удаления, заголовок «Чаты» с «+» (kind 3), заголовок «Группы» с «+» (kind 6, открывает мастер группы), группы (kind 7, удаление «×»), «Настройки») или меню настроек («‹ К чатам», разделы «Общее» и «Модели» с NavItem, `settings-open`/`settings-page`); центральная область (`wv := WelcomeView` — скрыт при group-mode; `gv := GroupView` при group-mode; SettingsView по `settings-open`); свойства/колбэки групп: `group-mode`, `active-group-index`, `group-history` ([GroupMsg]), `group-members` ([GroupMemberInfo], статусы), `group-name`, `group-generating`, `group-check-models` ([GroupCheckModel]), `group-wizard-*`, колбэки `open-group-wizard`, `group-toggle-model`, `group-nick-changed`, `create-group`, `delete-group`, `send-group-message`, `stop-group-discussion`; модальный мастер создания группы (название, чек-лист моделей с полем «Имя в группе» для каждой выбранной (префилл из friendly_model_name, строка раскрывается при выборе), системный промпт группы, «Создать группу»); модальный мастер создания проекта (3 шага: название+описание → инструкции → папка; свойства `wizard-*`, колбэки `wizard-advance`/`pick-project-folder`); свойства чата, колбэки чата/удаления и настроек; свойства/колбэки ассистента (`assistant-model`, `assistant-model-changed`), в меню настроек раздел «Общее»: Тема/Язык/Поведение/Функции, раздел «Модели»: Чат и генерация/Подключённые/Системный промпт/Ассистент; свойства функций `feat-projects`/`feat-groups`/`feat-assistant` (видимость статических строк «Ассистент» и «Проекты» в сайдбаре) и генерации `gen-temperature-text`/`gen-streaming`/`gen-hashing`, callbacks `features-changed`/`chatgen-changed`; свойства диалога настройки модели `model-edit-open/index/name/url/keys/active/error` + колбэки `edit-model`/`save-model-edit`/`add-model-key`/`remove-model-key`/`change-model-key` |

## Ключевые данные и файлы во время выполнения

- `~/.local/share/vireon/sessions.json` — все чаты + проекты + активный индекс (персистентность)
- `~/.local/share/vireon/settings.json` — настройки: тема, язык, поведение, модель ассистента, системные промпты (общий + по моделям), подключённые модели (у каждой url, `keys` + активный `key_index`, мощность)
- `~/.local/share/vireon/response_cache.json` — кэш ответов «хеширования»: ключ (FNV-1a от модели, температуры и сообщений) → ответ, ёмкость 100 записей
- `~/.local/share/vireon/groups.json` — группы: id, название, промпт группы, участники (id, имя, модель, промпт, цвет, локальная), история сообщений (автор, имя, текст, время, err, упоминания)
- `prompts/assistant.md` (в репозитории) — системный промпт ассистента, вшивается в бинарник через `include_str!`
- `prompts/group.md` (в репозитории) — системные инструкции группового чата (роль участника, @упоминания, `<NO_RESPONSE>`), вшивается через `include_str!`
- `$HOME/Downloads` (или `Загрузки`) — папка скачивания файлов по умолчанию
- Диалоги: `zenity` → `kdialog` → автофолбэк (без GUI-зависимостей в Rust)

## Сборка и проверки

- `cargo run --release` — запуск (нужны `pkg-config` и `libfontconfig1-dev`)
- `cargo test` — юнит-тесты (парсер markdown, подсветка, настройки, `is_local_url`, упоминания, молчание `<NO_RESPONSE>`, roundtrip groups.json, счётчик серии, промпт группы, лимит 10, тело запроса с температурой, стабильность cache_key, модель: активный ключ и ротация (`model_cfg_uses_active_key`)

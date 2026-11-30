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
│   └── main.rs           # Вся логика на Rust (~880 строк): сеть, markdown, чаты, файлы
└── ui/
    └── app-window.slint  # Весь интерфейс (~1780 строк): тема, компоненты, экраны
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
| 281–317 | `parse_markdown` | Главный парсер ответа: split по ` ``` `, код-блоки (kind 1) с языком/именем файла, текст — через `push_text_blocks`; учитывает имя файла из строки перед блоком (`trailing_filename`) |
| 319–334 | `trailing_filename` | Имя файла из последней непустой строки текста перед код-блоком: `**main.py**`, `main.py:`, `` `main.py` `` |
| 336–343 | `sanitize_filename` | Очистка имени файла от управляющих символов и `/` `\` |
| 345–361 | `downloads_dir` | Папка сохранения: `$HOME/Downloads` или `$HOME/Загрузки`, иначе создание `$HOME/Downloads` |
| 363–419 | `ask_save_path` | Системный диалог сохранения: `zenity --file-selection --save` → `kdialog --getsavefilename` → фолбэк в Downloads с автодедупликацией имён `file (1).ext` |
| 421–424 | `struct ChatSession` | Сессия чата: `title: String`, `messages: Vec<(role, markdown)>` |
| 426–431 | `sessions_file` | Путь `$HOME/.local/share/vireon/sessions.json` (+ `create_dir_all`) |
| 433–452 | `save_sessions` | Сохранение всех чатов: `{"active": N, "chats": [{"title", "messages": [["user","…"], …]}]}` |
| 454–493 | `load_sessions` | Загрузка sessions.json при старте; при любой ошибке — пустой список |
| 495–503 | `chat_title_from` | Автозаголовок чата: схлопывание пробелов, первые 40 символов + `…` |
| 505–527 | `load_chat_into_ui` | Заполняет историю чата в UI. ВАЖНО: не подменяет модель, а через `downcast_ref::<VecModel<ChatMsg>>` + `set_vec` обновляет существующую (иначе сообщения перестают отображаться — модель, захваченная в `on_send_message`, «отсоединяется») |
| 529–538 | `refresh_chat_list` | Перестраивает список чатов в сайдбаре (`VecModel<ChatSessionInfo>`) + `set_active_chat` |
| 540–544 | `scroll_chat_to_bottom` | Автопрокрутка чата вниз: `content_y = (view - content).min(0)` |
| 546+ | `main()` | Инициализация UI, загрузка сессий, все обработчики колбэков |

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

## ui/app-window.slint — за что отвечает каждая часть

| Строки (примерно) | Компонент | Назначение |
|---|---|---|
| 4–26 | Структуры | `ModelInfo {name, power, url, key, manual}`, `Block {kind, text, lang, filename}`, `ChatMsg {role, blocks}`, `ChatSessionInfo {title}` |
| 28–45 | `global Theme` | Вся палитра (см. дата.md) |
| 47–128 | Иконки | `ChatIcon`, `ThreadsIcon`, `GearIcon`, `ClipIcon`, `SendIcon`, `ChevronIcon`, `DownloadIcon`, `XIcon`, `VMark` (логотип) — Path/Rectangle |
| 143–214 | `TabButton` | Вкладка меню; свойство `disabled` + бейдж «Скоро» для неактивных вкладок |
| 216–295 | `ModeCard` | Карточка выбора режима на welcome-экране |
| 297–329 | `IconButton` | Круглая кнопка-иконка (скрепка, отправка) |
| 331–369 | `FieldInput` | Однострочное поле ввода с плейсхолдером (формы настроек) |
| 371–400 | `CopperButton` | Медная градиентная кнопка («Подключить», «Добавить», отправка) |
| 402–515 | `DropdownChip` | Компактный выпадающий список (выбор модели в панели ввода); popup открывается ВВЕРХ |
| 517–676 | `ModelChip` | Чип выбранной модели в панели ввода |
| 678–694 | `PowerSelect` | Выбор мощности (Большая/Средняя/Маленькая) |
| 696–806 | `CodeBlock` | Блок кода: заголовок с языком/именем файла, кнопка «Копировать», кнопка «Скачать» (видна только при `filename != ""`), моноширинный текст |
| 808–870 | `TypingBubble` | Анимированный индикатор генерации ответа |
| 872–926 | `ChatBubble` | Пузырь сообщения: пользователь — медный градиент справа, нейросеть — карточка слева; рендерит блоки (текст, заголовки, код) |
| 928–1171 | `WelcomeView` | Центральный экран: welcome-блок (логотип, приветствие, 2 карточки) показывается только при пустой истории; ниже — история чата (Flickable), поле ввода внизу (скрепка, модель-чип, отправка) |
| 1173–1514 | `SettingsView` | Настройки: секция «Модели» (шеврон), «Подключенные модели», форма подключения, список моделей с редактированием мощности и удалением; прокрутка через Flickable |
| 1516+ | `AppWindow` | Корень: сайдбар (логотип, вкладки «Чат»/«Многопоточность» (disabled, «Скоро»), «+ Новый чат», список чатов, «Настройки»), центральная область, состояния |

## Ключевые данные и файлы во время выполнения

- `~/.local/share/vireon/sessions.json` — все чаты + активный индекс (персистентность)
- `$HOME/Downloads` (или `Загрузки`) — папка скачивания файлов по умолчанию
- Диалоги: `zenity` → `kdialog` → автофолбэк (без GUI-зависимостей в Rust)

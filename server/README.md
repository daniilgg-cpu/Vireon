# vireon-server — Vireon Ollama API

Headless-сервер для Ubuntu без графики: превращает установленный на сервере Ollama в API для приложений Vireon. Модели живут на сервере, клиенты (десктоп, телефон) просто подключаются и работают с ними — скачивать модели к себе не нужно.

## Возможности (MVP)

- Автосписок моделей сервера (`GET /api/tags`) — приложение подтягивает их само
- Установка модели на сервер (`POST /api/pull`) с живым прогрессом (NDJSON-стрим, как у ollama)
- Удаление модели (`DELETE /api/models/{name}`)
- Прозрачный прокси чата (`POST /v1/chat/completions`) — совместим с OpenAI-форматом, на котором уже работает Vireon
- Статус сервера и Ollama (`GET /health`)
- Доступ по токену (генерируется автоматически при первом запуске)

## Установка на сервер

```bash
# собрать (или взять готовый бинарь из релиза)
cargo build --release
scp target/release/vireon-server сервер:~/

# на сервере
sudo mv ~/vireon-server /usr/local/bin/
sudo useradd -r -s /usr/sbin/nologin vireon || true
sudo mkdir -p /home/vireon/.config/vireon-server
sudo chown -R vireon:vireon /home/vireon
```

### systemd

```bash
sudo cp vireon-server.service /etc/systemd/system/
sudo sed -i 's/^User=.*/User=vireon/' /etc/systemd/system/vireon-server.service
sudo systemctl daemon-reload
sudo systemctl enable --now vireon-server

# статус и логи
systemctl status vireon-server
journalctl -u vireon-server -f
```

Требуется, чтобы `ollama` был установлен и запущен (`systemctl enable --now ollama`). Если Ollama ещё не запущена, сервер отвечает понятной ошибкой и не падает.

## CLI сервера

```bash
vireon-server start   # запуск (для ручного теста; в бою — systemd)
vireon-server stop    # остановка (только для запуска через start)
vireon-server status  # статус сервера и Ollama
vireon-server token   # показать токен доступа
```

## Конфигурация

`~/.config/vireon-server/config.toml` (создаётся автоматически):

```toml
port = 11435
token = "автогенерируется"
ollama_url = "http://127.0.0.1:11434"
```

Всё то же задаётся переменными окружения: `VIREON_SERVER_PORT`, `VIREON_SERVER_TOKEN`, `VIREON_SERVER_OLLAMA_URL`.

## API

Все эндпоинты требуют заголовок `Authorization: Bearer <token>`.

| Метод | Путь | Описание |
|---|---|---|
| GET | `/health` | Статус: версия сервера и Ollama, аптайм, активные загрузки |
| GET | `/api/tags` | Модели сервера (формат ollama) |
| POST | `/api/pull` | `{"model": "qwen2.5"}` → NDJSON-стрим прогресса |
| GET | `/api/pull/status` | Активные и недавние загрузки |
| DELETE | `/api/models/{name}` | Удалить модель |
| GET | `/v1/models` | Список в OpenAI-формате |
| POST | `/v1/chat/completions` | Прокси чата (стрим и не-стрим) |

## Безопасность

- Сервер слушает `0.0.0.0`, но без токена ни один эндпоинт не отвечает
- Не выставляйте порт в интернет без reverse-proxy с HTTPS (nginx + certbot); по умолчанию используйте сервер в локальной сети или VPN (WireGuard/Tailscale)

## Дорожная карта

- [x] MVP: health, tags, pull (стрим), chat-прокси, токен, CLI, systemd
- [ ] Каталог моделей ollama.com на клиенте + окно установки в приложении
- [ ] Меню «Сервер» в Vireon (десктоп/мобильный/веб)
- [ ] show/ps из приложения, статистика
- [ ] CLI-клиент `vireon list` / `vireon pull`

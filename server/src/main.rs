mod api;
mod config;

use config::Config;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const USAGE: &str = r#"vireon-server — Vireon Ollama API

Команды:
  start   Запустить сервер (в фоне не уходит; для демона используйте systemd)
  stop    Остановить сервер, запущенный через `start`
  status  Статус сервера и Ollama
  token   Показать токен доступа (создаётся автоматически)
"#;

#[tokio::main]
async fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    match cmd.as_str() {
        "start" => start().await,
        "stop" => stop(),
        "status" => status().await,
        "token" => {
            let cfg = config::load_or_create();
            println!("{}", cfg.token);
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

async fn start() {
    let cfg = config::load_or_create();
    let state = api::AppState {
        cfg: Arc::new(cfg.clone()),
        http: reqwest::Client::new(),
        started: Arc::new(Instant::now()),
        pulls: Arc::new(Mutex::new(HashMap::new())),
    };
    let app = api::router(state);
    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], cfg.port));
    let _ = std::fs::write(config::pid_path(), std::process::id().to_string());
    println!(
        "Vireon Server v{} слушает {addr} (Ollama: {})",
        env!("CARGO_PKG_VERSION"),
        cfg.ollama_url
    );
    println!("Токен: {}", cfg.token);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Не удалось занять порт {}: {e}", cfg.port);
            std::process::exit(1);
        }
    };
    tokio::select! {
        r = axum::serve(listener, app) => {
            if let Err(e) = r {
                eprintln!("Ошибка сервера: {e}");
            }
        }
        _ = tokio::signal::ctrl_c() => {
            println!("Остановка...");
        }
    }
    let _ = std::fs::remove_file(config::pid_path());
}

fn stop() {
    let pid_path = config::pid_path();
    match std::fs::read_to_string(&pid_path) {
        Ok(text) => {
            let pid = text.trim().to_string();
            let r = std::process::Command::new("kill").arg(&pid).status();
            let _ = std::fs::remove_file(&pid_path);
            match r {
                Ok(_) => println!("Сервер остановлен (pid {pid})"),
                Err(e) => eprintln!("Не удалось отправить сигнал процессу {pid}: {e}"),
            }
        }
        Err(_) => eprintln!("PID-файл не найден — сервер не запущен через `start`"),
    }
}

async fn status() {
    let cfg: Config = config::load_or_create();
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{}/health", cfg.port);
    let resp = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(3))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .send()
        .await;
    match resp {
        Ok(r) => match r.json::<serde_json::Value>().await {
            Ok(v) => {
                println!("Сервер: онлайн (v{}, аптайм {} c)",
                    v.get("version").and_then(|x| x.as_str()).unwrap_or("?"),
                    v.get("uptime_secs").and_then(|x| x.as_u64()).unwrap_or(0));
                match v.get("ollama_version").and_then(|x| x.as_str()) {
                    Some(ver) => println!("Ollama: {ver}"),
                    None => println!("Ollama: НЕ ОТВЕЧАЕТ (запустите `ollama serve` или systemctl start ollama)"),
                }
                println!("Активных загрузок: {}", v.get("active_pulls").and_then(|x| x.as_u64()).unwrap_or(0));
            }
            Err(e) => eprintln!("Сервер ответил, но ответ нераспознан: {e}"),
        },
        Err(_) => println!("Сервер: офлайн (порт {} не отвечает)", cfg.port),
    }
}

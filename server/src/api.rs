use crate::config::Config;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{middleware, Json, Router};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub http: reqwest::Client,
    pub started: Arc<Instant>,
    pub pulls: Arc<Mutex<HashMap<String, PullState>>>,
}

#[derive(Clone, serde::Serialize)]
pub struct PullState {
    pub model: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed: Option<u64>,
    pub started_at: u64,
    pub done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/tags", get(tags))
        .route("/api/pull", post(pull))
        .route("/api/pull/status", get(pull_status))
        .route("/api/models/{name}", delete(delete_model))
        .route("/v1/models", get(v1_models))
        .route("/v1/chat/completions", post(v1_chat))
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .with_state(state)
}

async fn auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|v| v == format!("Bearer {}", state.cfg.token))
        .unwrap_or(false);
    if ok {
        next.run(req).await
    } else {
        (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"}))).into_response()
    }
}

fn ollama_error(e: reqwest::Error) -> Response {
    let msg = if e.is_connect() {
        "Ollama недоступен на сервере (проверьте, что ollama serve запущен)".to_string()
    } else {
        format!("Ошибка запроса к Ollama: {e}")
    };
    (StatusCode::BAD_GATEWAY, Json(json!({"error": msg}))).into_response()
}

async fn health(State(state): State<AppState>) -> Response {
    let version: Option<String> = match state
        .http
        .get(format!("{}/api/version", state.cfg.ollama_url))
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        Ok(r) => r
            .json::<Value>()
            .await
            .ok()
            .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(String::from)),
        Err(_) => None,
    };
    let models = state.pulls.lock().unwrap().len();
    let uptime = state.started.elapsed().as_secs();
    Json(json!({
        "ok": true,
        "server": "vireon-server",
        "version": env!("CARGO_PKG_VERSION"),
        "ollama_version": version,
        "ollama_url": state.cfg.ollama_url,
        "uptime_secs": uptime,
        "active_pulls": models,
    }))
    .into_response()
}

async fn tags(State(state): State<AppState>) -> Response {
    match state
        .http
        .get(format!("{}/api/tags", state.cfg.ollama_url))
        .send()
        .await
    {
        Ok(r) => match r.json::<Value>().await {
            Ok(v) => Json(v).into_response(),
            Err(e) => ollama_error(e),
        },
        Err(e) => ollama_error(e),
    }
}

#[derive(Deserialize)]
struct PullReq {
    model: String,
}

async fn pull(State(state): State<AppState>, Json(req): Json<PullReq>) -> Response {
    let model = req.model.trim().to_string();
    if model.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "empty model"}))).into_response();
    }
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    let http = state.http.clone();
    let base = state.cfg.ollama_url.clone();
    let pulls = state.pulls.clone();
    let started_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    pulls.lock().unwrap().insert(
        model.clone(),
        PullState {
            model: model.clone(),
            status: "starting".into(),
            total: None,
            completed: None,
            started_at,
            done: false,
            error: None,
        },
    );
    tokio::spawn(async move {
        let send = |tx: &mpsc::Sender<Result<Bytes, std::io::Error>>, line: &str| {
            let mut data = line.as_bytes().to_vec();
            data.push(b'\n');
            tx.try_send(Ok(Bytes::from(data))).ok();
        };
        let resp = http
            .post(format!("{base}/api/pull"))
            .json(&json!({"model": model, "stream": true}))
            .send()
            .await;
        let mut resp = match resp {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                let code = r.status();
                let body = r.text().await.unwrap_or_default();
                pulls.lock().unwrap().entry(model.clone()).and_modify(|s| {
                    s.done = true;
                    s.error = Some(format!("Ollama: {code} {body}"));
                });
                send(&tx, &json!({"error": format!("Ollama: {code} {body}")}).to_string());
                return;
            }
            Err(e) => {
                pulls.lock().unwrap().entry(model.clone()).and_modify(|s| {
                    s.done = true;
                    s.error = Some(e.to_string());
                });
                send(&tx, &json!({"error": e.to_string()}).to_string());
                return;
            }
        };
        let mut buf: Vec<u8> = Vec::new();
        while let Ok(Some(chunk)) = resp.chunk().await {
            buf.extend_from_slice(&chunk);
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line[..line.len() - 1]).to_string();
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    let mut st = pulls.lock().unwrap();
                    let entry = st.entry(model.clone()).or_insert_with(|| PullState {
                        model: model.clone(),
                        status: String::new(),
                        total: None,
                        completed: None,
                        started_at,
                        done: false,
                        error: None,
                    });
                    entry.status = v
                        .get("status")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string();
                    entry.total = v.get("total").and_then(|t| t.as_u64());
                    entry.completed = v.get("completed").and_then(|c| c.as_u64());
                    if let Some(err) = v.get("error") {
                        entry.done = true;
                        entry.error = Some(err.to_string());
                    }
                    if entry.status == "success" {
                        entry.done = true;
                    }
                }
                send(&tx, &line);
            }
        }
        pulls.lock().unwrap().entry(model.clone()).and_modify(|s| {
            s.done = true;
            if s.status.is_empty() {
                s.status = "success".into();
            }
        });
    });
    let stream = ReceiverStream::new(rx);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn pull_status(State(state): State<AppState>) -> Response {
    let pulls = state.pulls.lock().unwrap();
    let active: Vec<PullState> = pulls.values().filter(|p| !p.done).cloned().collect();
    let recent: Vec<PullState> = pulls.values().filter(|p| p.done).cloned().collect();
    drop(pulls);
    Json(json!({"active": active, "recent": recent})).into_response()
}

async fn delete_model(
    State(state): State<AppState>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    match state
        .http
        .delete(format!("{}/api/delete", state.cfg.ollama_url))
        .json(&json!({"name": name}))
        .send()
        .await
    {
        Ok(r) => {
            let status = r.status();
            let body = r.json::<Value>().await.unwrap_or_else(|_| json!({}));
            if status.is_success() {
                Json(body).into_response()
            } else {
                (StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY), Json(body))
                    .into_response()
            }
        }
        Err(e) => ollama_error(e),
    }
}

async fn v1_models(State(state): State<AppState>) -> Response {
    match state
        .http
        .get(format!("{}/v1/models", state.cfg.ollama_url))
        .send()
        .await
    {
        Ok(r) => match r.json::<Value>().await {
            Ok(v) => Json(v).into_response(),
            Err(e) => ollama_error(e),
        },
        Err(e) => ollama_error(e),
    }
}

async fn v1_chat(State(state): State<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, 64 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "bad body"}))).into_response()
        }
    };
    let mut out = state
        .http
        .post(format!("{}/v1/chat/completions", state.cfg.ollama_url))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(auth) = parts.headers.get(header::AUTHORIZATION) {
        out = out.header(header::AUTHORIZATION, auth);
    }
    let resp = match out.body(bytes).send().await {
        Ok(r) => r,
        Err(e) => return ollama_error(e),
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    if let Some(ct) = resp.headers().get(header::CONTENT_TYPE) {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    let stream = resp.bytes_stream();
    builder.body(Body::from_stream(stream)).unwrap()
}

fn _unused(_h: HeaderMap) {}

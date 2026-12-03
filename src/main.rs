slint::include_modules!();

#[cfg(target_arch = "wasm32")]
mod web;

use slint::{ComponentHandle, Model, ModelRc, VecModel};
#[cfg(not(target_arch = "wasm32"))]
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
#[cfg(not(target_arch = "wasm32"))]
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::thread;
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
fn spawn_bg(f: impl FnOnce() + Send + 'static) {
    thread::spawn(f);
}

#[cfg(target_arch = "wasm32")]
fn spawn_bg(f: impl FnOnce() + 'static) {
    wasm_bindgen_futures::spawn_local(async move { f(); });
}

#[derive(Clone)]
struct ModelCfg {
    name: String,
    id: String,
    url: String,
    key: String,
    keys: Vec<String>,
    key_idx: usize,
}

impl ModelCfg {
    fn from_info(m: &ModelInfo) -> Self {
        let keys: Vec<String> = m.keys.iter().map(|k| k.to_string()).collect();
        let id = {
            let s = m.id.trim();
            if s.is_empty() { m.name.to_string() } else { s.to_string() }
        };
        if keys.is_empty() {
            return Self {
                name: m.name.to_string(),
                id,
                url: m.url.to_string(),
                key: m.key.to_string(),
                keys,
                key_idx: 0,
            };
        }
        let idx = (m.key_index.max(0) as usize).min(keys.len() - 1);
        Self {
            name: m.name.to_string(),
            id,
            url: m.url.to_string(),
            key: keys[idx].clone(),
            keys,
            key_idx: idx,
        }
    }
}

fn normalize_endpoint(url: &str) -> String {
    let mut u = url.trim().to_string();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        u = format!("http://{u}");
    }
    let u = u.trim_end_matches('/').to_string();
    if u.ends_with("/chat/completions") {
        u
    } else if u.ends_with("/v1") {
        format!("{u}/chat/completions")
    } else {
        format!("{u}/v1/chat/completions")
    }
}

fn normalize_models_endpoint(url: &str) -> String {
    let mut u = url.trim().to_string();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        u = format!("http://{u}");
    }
    let mut u = u.trim_end_matches('/').to_string();
    if u.ends_with("/chat/completions") {
        u = u.trim_end_matches("/chat/completions").to_string();
    }
    if u.ends_with("/models") {
        u
    } else if u.ends_with("/v1") {
        format!("{u}/models")
    } else {
        format!("{u}/v1/models")
    }
}

static GEN_TEMPERATURE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static GEN_HASHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn gen_temperature() -> f32 {
    f32::from_bits(GEN_TEMPERATURE.load(std::sync::atomic::Ordering::SeqCst))
}

fn set_gen_options(temperature: f32, hashing: bool) {
    GEN_TEMPERATURE.store(
        temperature.to_bits(),
        std::sync::atomic::Ordering::SeqCst,
    );
    GEN_HASHING.store(hashing, std::sync::atomic::Ordering::SeqCst);
}

fn chat_request_body(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    stream: bool,
    images: &[(String, String)],
) -> serde_json::Value {
    let t = gen_temperature();
    let mut msgs_json: Vec<serde_json::Value> = messages
        .iter()
        .map(|(role, content)| serde_json::json!({"role": role, "content": content}))
        .collect();
    if !images.is_empty() {
        if let Some(last) = msgs_json.iter_mut().rev().find(|m| m["role"] == "user") {
            let text = last["content"].as_str().unwrap_or_default().to_string();
            let mut parts = vec![serde_json::json!({"type": "text", "text": text})];
            for (mime, b64) in images {
                parts.push(serde_json::json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{mime};base64,{b64}")}
                }));
            }
            last["content"] = serde_json::Value::Array(parts);
        }
    }
    let mut body = serde_json::json!({
        "model": cfg.id,
        "messages": msgs_json,
        "stream": stream
    });
    if t > 0.0 {
        body["temperature"] = serde_json::json!(t);
    }
    body
}

#[cfg(not(target_arch = "wasm32"))]
fn request_error(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => format!(
            "HTTP {code}: {}",
            r.into_string()
                .unwrap_or_default()
                .chars()
                .take(300)
                .collect::<String>()
        ),
        ureq::Error::Transport(t) => format!("Сеть: {t}"),
    }
}

fn request_chat(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    images: &[(String, String)],
) -> Result<String, String> {
    let hashing = GEN_HASHING.load(std::sync::atomic::Ordering::SeqCst);
    let key = if hashing && images.is_empty() {
        Some(cache_key(cfg, messages, gen_temperature()))
    } else {
        None
    };
    if let Some(k) = &key {
        if let Some(hit) = cache_lookup(k) {
            return Ok(hit);
        }
    }
    let body = serde_json::to_string(&chat_request_body(cfg, messages, false, images))
        .map_err(|e| e.to_string())?;
    let raw = http_post_json_text(&normalize_endpoint(&cfg.url), &cfg.key, &body)?;
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let answer = v["choices"][0]["message"]["content"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| "Неожиданный формат ответа".to_string())?;
    if let Some(k) = &key {
        cache_store(k, &answer);
    }
    Ok(answer)
}

#[cfg(not(target_arch = "wasm32"))]
fn http_post_json_text(url: &str, key: &str, body: &str) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(30))
        .build();
    let mut req = agent.post(url);
    if !key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", key));
    }
    req = req.set("Content-Type", "application/json");
    let resp = req.send_string(body).map_err(request_error)?;
    resp.into_string().map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
fn http_post_json_text(url: &str, key: &str, body: &str) -> Result<String, String> {
    web::http_sync("POST", url, Some(key), Some(body))
}

#[cfg(not(target_arch = "wasm32"))]
fn post_chat(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    stream: bool,
    images: &[(String, String)],
) -> Result<ureq::Response, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(30))
        .build();
    let mut req = agent.post(&normalize_endpoint(&cfg.url));
    if !cfg.key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", cfg.key));
    }
    req.send_json(chat_request_body(cfg, messages, stream, images))
        .map_err(request_error)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_sse_lines(
    reader: std::io::BufReader<impl std::io::Read>,
    acc: &std::sync::Mutex<String>,
    mut on_chunk: impl FnMut(),
) -> Result<(), String> {
    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;
        let line = line.trim();
        if !line.starts_with("data:") {
            continue;
        }
        let data = line[5..].trim();
        if data == "[DONE]" {
            break;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        let Some(chunk) = v["choices"][0]["delta"]["content"].as_str() else {
            continue;
        };
        if chunk.is_empty() {
            continue;
        }
        {
            let mut a = acc.lock().unwrap();
            a.push_str(chunk);
        }
        on_chunk();
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn request_chat_stream(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    images: &[(String, String)],
    acc: &std::sync::Mutex<String>,
    send_idx: usize,
    ui_weak: &slint::Weak<AppWindow>,
    rendered: &Arc<std::sync::atomic::AtomicBool>,
) -> Result<String, String> {
    let resp = post_chat(cfg, messages, true, images)?;
    let reader = std::io::BufReader::new(resp.into_reader());
    read_sse_lines(reader, acc, || {
        let full = acc.lock().unwrap().clone();
        let ui_w = ui_weak.clone();
        let rendered = rendered.clone();
        let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = ui_w.upgrade() else { return };
                if ui.get_active_chat() as usize != send_idx {
                    return;
                }
                let model = ui.get_chat_history();
                let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() else {
                    return;
                };
                let msg = ChatMsg {
                    role: "assistant".into(),
                    blocks: parse_markdown(&full),
                };
                if rendered.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    if let Some(last) = vm.row_count().checked_sub(1) {
                        vm.set_row_data(last, msg);
                    }
                } else {
                    vm.push(msg);
                }
            });
    })?;
    let answer = acc.lock().unwrap().clone();
    if answer.trim().is_empty() {
        return Err("Пустой ответ модели".to_string());
    }
    Ok(answer)
}

#[cfg(not(target_arch = "wasm32"))]
fn request_amp_stream(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    acc: &std::sync::Mutex<String>,
    ui_weak: &slint::Weak<AppWindow>,
    send_idx: usize,
    show: bool,
) -> Result<String, String> {
    let resp = post_chat(cfg, messages, true, &[])?;
    let reader = std::io::BufReader::new(resp.into_reader());
    read_sse_lines(reader, acc, || {
        if !show {
            return;
        }
        let full = acc.lock().unwrap().clone();
        let ui_w = ui_weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui_w.upgrade() else { return };
            if ui.get_active_chat() as usize != send_idx {
                return;
            }
            let model = ui.get_chat_history();
            let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() else {
                return;
            };
            let msg = ChatMsg {
                role: "user".into(),
                blocks: parse_markdown(&full),
            };
            let mut i = vm.row_count();
            while i > 0 {
                i -= 1;
                if let Some(m) = vm.row_data(i) {
                    if m.role == "user" {
                        vm.set_row_data(i, msg);
                        break;
                    }
                }
            }
        });
    })?;
    let answer = acc.lock().unwrap().clone();
    if answer.trim().is_empty() {
        return Err("Пустой ответ модели".to_string());
    }
    Ok(answer)
}

type KeySwitch<'a> = &'a mut dyn FnMut(usize, String);

fn rotate_step(keys_len: usize, current: usize) -> usize {
    if keys_len == 0 {
        0
    } else {
        (current + 1) % keys_len
    }
}

fn request_chat_keys(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    images: &[(String, String)],
    on_switch: KeySwitch,
) -> Result<String, String> {
    if cfg.keys.len() <= 1 {
        return request_chat(cfg, messages, images);
    }
    let start = cfg.key_idx.min(cfg.keys.len() - 1);
    let mut idx = start;
    let mut last_err = String::new();
    for _ in 0..cfg.keys.len() {
        if idx != cfg.key_idx {
            on_switch(idx, cfg.keys[idx].clone());
        }
        let mut c = cfg.clone();
        c.key_idx = idx;
        c.key = cfg.keys[idx].clone();
        match request_chat(&c, messages, images) {
            Ok(a) => return Ok(a),
            Err(e) => {
                last_err = e;
                idx = rotate_step(cfg.keys.len(), idx);
            }
        }
    }
    Err(last_err)
}

#[cfg(not(target_arch = "wasm32"))]
fn request_chat_stream_keys(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    images: &[(String, String)],
    acc: &std::sync::Mutex<String>,
    send_idx: usize,
    ui_weak: &slint::Weak<AppWindow>,
    rendered: &Arc<std::sync::atomic::AtomicBool>,
    on_switch: KeySwitch,
) -> Result<String, String> {
    if cfg.keys.len() <= 1 {
        return request_chat_stream(cfg, messages, images, acc, send_idx, ui_weak, rendered);
    }
    let start = cfg.key_idx.min(cfg.keys.len() - 1);
    let mut idx = start;
    let mut last_err = String::new();
    for _ in 0..cfg.keys.len() {
        if idx != cfg.key_idx {
            on_switch(idx, cfg.keys[idx].clone());
        }
        let mut c = cfg.clone();
        c.key_idx = idx;
        c.key = cfg.keys[idx].clone();
        match request_chat_stream(&c, messages, images, acc, send_idx, ui_weak, rendered) {
            Ok(a) => return Ok(a),
            Err(e) => {
                if !acc.lock().unwrap().trim().is_empty() {
                    return Err(e);
                }
                last_err = e;
                idx = rotate_step(cfg.keys.len(), idx);
            }
        }
    }
    Err(last_err)
}

#[cfg(target_arch = "wasm32")]
async fn request_chat_stream_wasm(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    images: &[(String, String)],
    acc: &Mutex<String>,
    send_idx: usize,
    ui_weak: &slint::Weak<AppWindow>,
    rendered: &Arc<AtomicBool>,
) -> Result<String, String> {
    let body = serde_json::to_string(&chat_request_body(cfg, messages, true, images))
        .map_err(|e| e.to_string())?;
    let url = normalize_endpoint(&cfg.url);
    let key = cfg.key.clone();
    web::http_sse(&url, &key, &body, &mut |data| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else {
            return;
        };
        let Some(chunk) = v["choices"][0]["delta"]["content"].as_str() else {
            return;
        };
        if chunk.is_empty() {
            return;
        }
        acc.lock().unwrap().push_str(chunk);
        let full = acc.lock().unwrap().clone();
        let ui_w = ui_weak.clone();
        let rendered = rendered.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui_w.upgrade() else {
                return;
            };
            if ui.get_active_chat() as usize != send_idx {
                return;
            }
            let model = ui.get_chat_history();
            let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() else {
                return;
            };
            let msg = ChatMsg {
                role: "assistant".into(),
                blocks: parse_markdown(&full),
            };
            if rendered.swap(true, Ordering::SeqCst) {
                if let Some(last) = vm.row_count().checked_sub(1) {
                    vm.set_row_data(last, msg);
                }
            } else {
                vm.push(msg);
            }
        });
    })
    .await?;
    let answer = acc.lock().unwrap().clone();
    if answer.trim().is_empty() {
        return Err("Пустой ответ модели".to_string());
    }
    Ok(answer)
}

#[cfg(target_arch = "wasm32")]
async fn request_chat_stream_keys_wasm(
    cfg: &ModelCfg,
    messages: &[(String, String)],
    images: &[(String, String)],
    acc: &Mutex<String>,
    send_idx: usize,
    ui_weak: &slint::Weak<AppWindow>,
    rendered: &Arc<AtomicBool>,
    on_switch: &mut dyn FnMut(usize, String),
) -> Result<String, String> {
    if cfg.keys.len() <= 1 {
        return request_chat_stream_wasm(cfg, messages, images, acc, send_idx, ui_weak, rendered)
            .await;
    }
    let start = cfg.key_idx.min(cfg.keys.len() - 1);
    let mut idx = start;
    let mut last_err = String::new();
    for _ in 0..cfg.keys.len() {
        if idx != cfg.key_idx {
            on_switch(idx, cfg.keys[idx].clone());
        }
        let mut c = cfg.clone();
        c.key_idx = idx;
        c.key = cfg.keys[idx].clone();
        match request_chat_stream_wasm(&c, messages, images, acc, send_idx, ui_weak, rendered).await
        {
            Ok(a) => return Ok(a),
            Err(e) => {
                if !acc.lock().unwrap().trim().is_empty() {
                    return Err(e);
                }
                last_err = e;
                idx = rotate_step(cfg.keys.len(), idx);
            }
        }
    }
    Err(last_err)
}

thread_local! {
    static KEY_TOAST_TIMER: std::cell::RefCell<Option<slint::Timer>> =
        std::cell::RefCell::new(None);
}

fn persist_active_key(
    ui_weak: &slint::Weak<AppWindow>,
    settings: &Arc<Mutex<AppSettings>>,
    name: &str,
    idx: usize,
    key: &str,
) {
    let name = name.to_string();
    let key = key.to_string();
    let settings = settings.clone();
    let ui_weak = ui_weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = ui_weak.upgrade() else {
            return;
        };
        let model_rc = ui.get_connected_models();
        let Some(vm) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>() else {
            return;
        };
        for i in 0..vm.row_count() {
            let Some(mut row) = vm.row_data(i) else {
                continue;
            };
            if row.name.as_str() == name {
                row.key_index = idx as i32;
                row.key = key.clone().into();
                vm.set_row_data(i, row);
                break;
            }
        }
        let mut st = settings.lock().unwrap();
        sync_models_settings(&vm, &mut st);
        save_settings(&st);
        drop(st);
        ui.set_key_toast_text(trf(
            "Ошибка генерации — переключён на другой API-ключ (№{})",
            "Generation error — switched to another API key (#{})",
            &[&(idx + 1)],
        ).into());
        ui.set_key_toast_visible(true);
        let ui2 = ui_weak.clone();
        KEY_TOAST_TIMER.with(|t| {
            let mut t = t.borrow_mut();
            let timer = t.get_or_insert_with(slint::Timer::default);
            timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_secs(4),
                move || {
                    if let Some(ui) = ui2.upgrade() {
                        ui.set_key_toast_visible(false);
                    }
                },
            );
        });
    });
}

fn parse_models_list(v: &serde_json::Value) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = Vec::new();
    if let Some(data) = v["data"].as_array() {
        for m in data {
            if let Some(id) = m["id"].as_str() {
                names.push(id.to_string());
            }
        }
    }
    if names.is_empty() {
        if let Some(data) = v["models"].as_array() {
            for m in data {
                if let Some(id) = m["name"].as_str() {
                    names.push(id.to_string());
                } else if let Some(id) = m["id"].as_str() {
                    names.push(id.to_string());
                } else if let Some(s) = m.as_str() {
                    names.push(s.to_string());
                }
            }
        } else if let Some(data) = v.as_array() {
            for m in data {
                if let Some(s) = m.as_str() {
                    names.push(s.to_string());
                } else if let Some(id) = m["id"].as_str() {
                    names.push(id.to_string());
                } else if let Some(n) = m["name"].as_str() {
                    names.push(n.to_string());
                }
            }
        }
    }
    if names.is_empty() {
        Err("Список моделей пуст или в неожиданном формате".to_string())
    } else {
        Ok(names)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_models(base: &str, key: &str) -> Result<Vec<String>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(10))
        .build();
    let url = normalize_models_endpoint(base);
    let mut req = agent.get(&url);
    if !key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {key}"));
    }
    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(code, r) => format!(
            "HTTP {code}: {}",
            r.into_string()
                .unwrap_or_default()
                .chars()
                .take(300)
                .collect::<String>()
        ),
        ureq::Error::Transport(t) => format!("Сеть: {t}"),
    })?;
    let v: serde_json::Value = resp.into_json().map_err(|e| e.to_string())?;
    parse_models_list(&v)
}

#[cfg(target_arch = "wasm32")]
fn fetch_models(base: &str, key: &str) -> Result<Vec<String>, String> {
    let url = normalize_models_endpoint(base);
    let text = web::http_sync("GET", &url, Some(key), None)?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    parse_models_list(&v)
}

fn inline_clean(s: &str) -> String {
    s.replace("**", "").replace('`', "").replace("__", "")
}

fn flush_para(para: &mut Vec<String>, out: &mut Vec<Block>) {
    if !para.is_empty() {
        out.push(Block {
            kind: 0,
            text: para.join("\n").into(),
            lang: "".into(),
            filename: "".into(),
            code_lines: empty_code_lines(),
        });
        para.clear();
    }
}

fn push_text_blocks(s: &str, out: &mut Vec<Block>) {
    let mut para: Vec<String> = Vec::new();
    for line in s.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_para(&mut para, out);
            continue;
        }
        if trimmed.starts_with("[📎 ") && trimmed.ends_with(']') {
            flush_para(&mut para, out);
            let inner = &trimmed["[📎 ".len()..trimmed.len() - 1];
            let (name, meta) = match inner.rfind(" (") {
                Some(pos) => (
                    inner[..pos].to_string(),
                    inner[pos + 2..].trim_end_matches(')').to_string(),
                ),
                None => (inner.to_string(), String::new()),
            };
            out.push(Block {
                kind: 4,
                text: name.into(),
                lang: "".into(),
                filename: meta.into(),
                code_lines: empty_code_lines(),
            });
            continue;
        }
        let after = trimmed.trim_start_matches('#');
        let hashes = trimmed.len() - after.len();
        if hashes >= 1 && hashes <= 6 && after.starts_with(' ') {
            flush_para(&mut para, out);
            out.push(Block {
                kind: 2,
                text: inline_clean(after.trim()).into(),
                lang: "".into(),
                filename: "".into(),
                code_lines: empty_code_lines(),
            });
            continue;
        }
        if trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ") {
            para.push(format!("•  {}", inline_clean(&trimmed[2..])));
            continue;
        }
        if let Some(pos) = trimmed.find(['.', ')']) {
            if pos > 0
                && pos <= 3
                && trimmed[..pos].chars().all(|c| c.is_ascii_digit())
                && trimmed[pos + 1..].starts_with(' ')
            {
                para.push(format!("•  {}", inline_clean(&trimmed[pos + 2..])));
                continue;
            }
        }
        para.push(inline_clean(trimmed));
    }
    flush_para(&mut para, out);
}

fn looks_like_filename(token: &str) -> bool {
    let t = token.trim_matches('"').trim_matches('\'');
    if t.is_empty() || t.len() > 100 {
        return false;
    }
    if t.contains('/') || t.contains('\\') || t.contains('<') {
        return false;
    }
    let Some(dot) = t.rfind('.') else {
        return false;
    };
    let (stem, ext) = t.split_at(dot);
    let ext = &ext[1..];
    !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 10
        && stem.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && [
            "py", "rs", "js", "ts", "jsx", "tsx", "html", "htm", "css", "scss", "json", "toml",
            "yaml", "yml", "xml", "md", "txt", "sh", "bash", "zsh", "c", "h", "cpp", "hpp",
            "cc", "cxx", "java", "kt", "kts", "go", "rb", "php", "sql", "ini", "cfg", "conf",
            "env", "csv", "svg", "vue", "svelte", "gradle", "properties", "bat", "cmd", "ps1",
            "pl", "lua", "r", "swift", "dart", "ex", "exs", "hs", "clj", "scala", "groovy",
            "cmake", "mk", "lock", "proto", "asm", "v", "sv", "f90", "pas", "cs", "fs",
        ]
        .contains(&ext.to_ascii_lowercase().as_str())
}

fn fence_parts(info: &str) -> (String, Option<String>) {
    let mut tokens = info.split_whitespace();
    let first = tokens.next().unwrap_or("").to_string();
    let mut lang = first.clone();
    let mut filename = None;
    if let Some((l, f)) = first.split_once(':') {
        if !l.is_empty()
            && l.chars().all(|c| c.is_ascii_alphanumeric())
            && looks_like_filename(f.trim_matches('"').trim_matches('\''))
        {
            lang = l.to_string();
            filename = Some(f.trim_matches('"').trim_matches('\'').to_string());
            return (lang, filename);
        }
    }
    for t in tokens {
        if looks_like_filename(t) {
            filename = Some(t.trim_matches('"').trim_matches('\'').to_string());
            break;
        }
    }
    if filename.is_none() && looks_like_filename(&first) {
        filename = Some(first.clone());
        lang = String::new();
    }
    (lang, filename)
}

fn comment_filename(code: &str) -> Option<String> {
    let first = code.lines().next()?.trim();
    let stripped = if let Some(s) = first.strip_prefix("<!--").and_then(|s| s.strip_suffix("-->")) {
        s
    } else if let Some(s) = first.strip_prefix("/*").and_then(|s| s.strip_suffix("*/")) {
        s
    } else if let Some(s) = first.strip_prefix("//") {
        s
    } else if let Some(s) = first.strip_prefix('#') {
        s
    } else {
        return None;
    };
    let token = stripped.trim().split_whitespace().next()?;
    if looks_like_filename(token) {
        Some(token.trim_matches('"').trim_matches('\'').to_string())
    } else {
        None
    }
}

fn parse_markdown(src: &str) -> ModelRc<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut trailing: Option<String> = None;
    for (i, seg) in src.split("```").enumerate() {
        if i % 2 == 1 {
            let mut lines = seg.splitn(2, '\n');
            let info = lines.next().unwrap_or("").trim().to_string();
            let code = lines.next().unwrap_or("").trim_end().to_string();
            let (mut lang, mut filename) = fence_parts(&info);
            if filename.is_none() {
                filename = comment_filename(&code);
            }
            if filename.is_none() {
                filename = trailing.take();
            } else {
                trailing = None;
            }
            if filename.is_none() {
                filename = Some(default_filename(&lang));
            }
            if filename.is_some() && lang.is_empty() {
                lang = "код".into();
            }
            let code_lines = highlight_code(&code, &lang);
            out.push(Block {
                kind: 1,
                text: code.into(),
                lang: lang.into(),
                filename: filename.unwrap_or_default().into(),
                code_lines: ModelRc::from(Rc::new(VecModel::from(code_lines))),
            });
        } else {
            trailing = if seg.trim().is_empty() {
                trailing
            } else {
                trailing_filename(seg)
            };
            push_text_blocks(seg, &mut out);
        }
    }
    ModelRc::from(Rc::new(VecModel::from(out)))
}

fn trailing_filename(text: &str) -> Option<String> {
    let last = text.lines().rev().find(|l| !l.trim().is_empty())?.trim();
    let t = last
        .trim_end_matches(':')
        .trim()
        .trim_start_matches('*')
        .trim_end_matches('*')
        .trim_matches('`')
        .trim()
        .to_string();
    if t.split_whitespace().count() == 1 && looks_like_filename(&t) {
        Some(t)
    } else {
        None
    }
}

fn default_filename(lang: &str) -> String {
    let ext = match lang.trim().to_ascii_lowercase().as_str() {
        "python" | "py" | "python3" => "py",
        "rust" | "rs" => "rs",
        "javascript" | "js" | "node" => "js",
        "typescript" | "ts" => "ts",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yml",
        "xml" => "xml",
        "markdown" | "md" => "md",
        "bash" | "sh" | "shell" | "zsh" => "sh",
        "powershell" | "ps1" => "ps1",
        "bat" | "cmd" => "bat",
        "c" => "c",
        "h" => "h",
        "cpp" | "c++" | "cc" | "cxx" => "cpp",
        "hpp" => "hpp",
        "java" => "java",
        "kotlin" | "kt" => "kt",
        "go" | "golang" => "go",
        "ruby" | "rb" => "rb",
        "php" => "php",
        "sql" => "sql",
        "swift" => "swift",
        "dart" => "dart",
        "lua" => "lua",
        "csharp" | "cs" | "c#" => "cs",
        "slint" => "slint",
        "ini" => "ini",
        "csv" => "csv",
        "svg" => "svg",
        "jsx" => "jsx",
        "tsx" => "tsx",
        _ => "txt",
    };
    format!("code.{ext}")
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .collect();
    cleaned.trim_matches('.').to_string()
}

#[cfg(not(target_arch = "wasm32"))]
fn downloads_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        for name in ["Downloads", "Загрузки"] {
            let dir = home.join(name);
            if dir.is_dir() {
                return dir;
            }
        }
        let dir = home.join("Downloads");
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
        return home;
    }
    PathBuf::from(".")
}

#[cfg(not(target_arch = "wasm32"))]
fn ask_dir_path() -> Option<PathBuf> {
    if let Ok(out) = Command::new("zenity")
        .args([
            "--file-selection",
            "--directory",
            "--title=Выбор папки проекта",
        ])
        .output()
    {
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(PathBuf::from(path));
            }
            return None;
        }
    }
    if let Ok(out) = Command::new("kdialog")
        .args(["--getexistingdirectory", std::env::var("HOME").unwrap_or_default().as_str()])
        .output()
    {
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(PathBuf::from(path));
            }
        }
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn ask_open_file_path() -> Option<PathBuf> {
    if let Ok(out) = Command::new("zenity")
        .args(["--file-selection", "--title=Прикрепить файл"])
        .output()
    {
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(PathBuf::from(path));
            }
            return None;
        }
    }
    if let Ok(out) = Command::new("kdialog")
        .args([
            "--getopenfilename",
            std::env::var("HOME").unwrap_or_default().as_str(),
        ])
        .output()
    {
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(PathBuf::from(path));
            }
        }
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn ask_save_path(fname: &str) -> Option<PathBuf> {
    let suggested = downloads_dir().join(fname);
    if let Ok(out) = Command::new("zenity")
        .args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            format!("--filename={}", suggested.display()).as_str(),
            "--title=Сохранить файл",
        ])
        .output()
    {
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(PathBuf::from(path));
            }
            return None;
        }
    }
    if let Ok(out) = Command::new("kdialog")
        .args([
            "--getsavefilename",
            suggested.display().to_string().as_str(),
            "*",
        ])
        .output()
    {
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(PathBuf::from(path));
            }
            return None;
        }
    }
    let mut target = downloads_dir().join(fname);
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = target
        .extension()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut n = 1;
    while target.exists() {
        target = if ext.is_empty() {
            downloads_dir().join(format!("{stem} ({n})"))
        } else {
            downloads_dir().join(format!("{stem} ({n}).{ext}"))
        };
        n += 1;
    }
    Some(target)
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn normalize_audio_endpoint(url: &str) -> String {
    let mut u = url.trim().to_string();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        u = format!("http://{u}");
    }
    let mut u = u.trim_end_matches('/').to_string();
    if u.ends_with("/chat/completions") {
        u = u.trim_end_matches("/chat/completions").to_string();
    }
    if u.ends_with("/audio/transcriptions") {
        u
    } else if u.ends_with("/v1") {
        format!("{u}/audio/transcriptions")
    } else {
        format!("{u}/v1/audio/transcriptions")
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn request_transcription(
    endpoint: &str,
    key: &str,
    stt_model: &str,
    wav_path: &std::path::Path,
) -> Result<String, String> {
    let data = std::fs::read(wav_path).map_err(|e| e.to_string())?;
    if data.is_empty() {
        return Err(trs("Пустая аудиозапись", "Empty audio recording"));
    }
    let boundary = "----VireonVoice7f3a9c2b";
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{}\r\n",
            stt_model.trim()
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let mut req = ureq::post(endpoint)
        .timeout(Duration::from_secs(120))
        .set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        );
    if !key.trim().is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", key.trim()));
    }
    let resp = req.send(&body[..]).map_err(|e| match e {
        ureq::Error::Status(code, resp) => {
            let text = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|doc| {
                    doc.get("error").map(|err| match err {
                        serde_json::Value::String(s) => s.clone(),
                        other => other
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .filter(|s| !s.is_empty())
                .unwrap_or(text);
            if msg.is_empty() {
                format!("HTTP {code}")
            } else {
                format!("HTTP {code}: {msg}")
            }
        }
        e => e.to_string(),
    })?;
    let text = resp.into_string().map_err(|e| e.to_string())?;
    let doc = serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|_| trs("Некорректный ответ сервера", "Invalid server response"))?;
    if let Some(err) = doc.get("error") {
        let msg = match err {
            serde_json::Value::String(s) => s.clone(),
            other => other
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .to_string(),
        };
        if !msg.is_empty() {
            return Err(msg);
        }
    }
    let out = doc
        .get("text")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if out.is_empty() {
        return Err(trs("Речь не распознана", "No speech recognized"));
    }
    Ok(out)
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn mono_resample(samples: &[f32], channels: usize, rate: u32) -> Vec<f32> {
    let channels = channels.max(1);
    let mono: Vec<f32> = samples
        .chunks(channels)
        .map(|ch| ch.iter().sum::<f32>() / channels as f32)
        .collect();
    if rate == 16000 || rate == 0 {
        return mono;
    }
    let step = rate as f32 / 16000.0;
    let mut out = Vec::new();
    let mut t = 0.0f32;
    while (t as usize) < mono.len() {
        let i = t as usize;
        let frac = t - i as f32;
        let a = mono[i];
        let b = mono.get(i + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
        t += step;
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn write_wav(path: &std::path::Path, samples: &[f32], rate: u32) -> std::io::Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut bytes: Vec<u8> = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, bytes)
}

#[cfg(all(feature = "local-whisper", not(target_arch = "wasm32")))]
const WHISPER_MODEL_URL: &str =
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";

#[cfg(all(feature = "local-whisper", not(target_arch = "wasm32")))]
fn whisper_model_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d).join("vireon"));
    }
    if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(h).join(".local/share/vireon"));
    }
    if let Some(a) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(a).join("vireon"));
    }
    None
}

#[cfg(any(not(feature = "local-whisper"), target_arch = "wasm32"))]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn ensure_whisper_model(_progress: &mut dyn FnMut(String)) -> Result<PathBuf, String> {
    Err(trs(
        "Локальное распознавание отключено в этой сборке",
        "Local transcription is disabled in this build",
    )
    .to_string())
}

#[cfg(all(feature = "local-whisper", not(target_arch = "wasm32")))]
fn ensure_whisper_model(progress: &mut dyn FnMut(String)) -> Result<PathBuf, String> {
    let dir = whisper_model_dir().ok_or_else(|| {
        trs(
            "Не найден каталог данных пользователя",
            "User data directory not found",
        )
        .to_string()
    })?;
    let path = dir.join("ggml-base.bin");
    if std::fs::metadata(&path)
        .map(|m| m.len() > 10_000_000)
        .unwrap_or(false)
    {
        return Ok(path);
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    progress(
        trs(
            "Скачивание модели распознавания (base, ~148 МБ)…",
            "Downloading the recognition model (base, ~148 MB)…",
        )
        .to_string(),
    );
    let tmp = dir.join("ggml-base.bin.part");
    let resp = ureq::get(WHISPER_MODEL_URL)
        .timeout(Duration::from_secs(600))
        .call()
        .map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    let mut next = 32u64;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                total += n as u64;
                if total >= next * 1024 * 1024 {
                    next += 32;
                    progress(format!(
                        "Скачивание модели… {} МБ",
                        total / 1024 / 1024
                    ));
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.to_string());
            }
        }
    }
    drop(file);
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(any(not(feature = "local-whisper"), target_arch = "wasm32"))]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn transcribe_local(_model_path: &std::path::Path, _samples: &[f32]) -> Result<String, String> {
    Err(trs(
        "Локальное распознавание отключено в этой сборке",
        "Local transcription is disabled in this build",
    )
    .to_string())
}

#[cfg(all(feature = "local-whisper", not(target_arch = "wasm32")))]
fn transcribe_local(model_path: &std::path::Path, samples: &[f32]) -> Result<String, String> {
    let ctx = whisper_rs::WhisperContext::new_with_params(
        model_path,
        whisper_rs::WhisperContextParameters::default(),
    )
    .map_err(|e| e.to_string())?;
    let mut state = ctx.create_state().map_err(|e| e.to_string())?;
    let mut params =
        whisper_rs::FullParams::new(whisper_rs::SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some("auto"));
    params.set_print_progress(false);
    params.set_print_special(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    state.full(params, samples).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for seg in state.as_iter() {
        if let Ok(t) = seg.to_str_lossy() {
            out.push_str(t.trim());
            out.push(' ');
        }
    }
    let out = out.trim().to_string();
    if out.is_empty() {
        return Err(trs("Речь не распознана", "No speech recognized").to_string());
    }
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
struct VoiceRec {
    stream: cpal::Stream,
    stop: Arc<AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
fn voice_state() -> &'static Mutex<Option<VoiceRec>> {
    static V: std::sync::OnceLock<Mutex<Option<VoiceRec>>> = std::sync::OnceLock::new();
    V.get_or_init(|| Mutex::new(None))
}

#[cfg(not(target_arch = "wasm32"))]
fn start_voice_recording() -> Result<(cpal::Stream, Arc<Mutex<Vec<f32>>>, u32, usize), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| trs("Микрофон не найден", "No microphone found").to_string())?;
    let config = device.default_input_config().map_err(|e| e.to_string())?;
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
    let err_fn = |_: cpal::Error| {};
    let format = config.sample_format();
    let stream_cfg: cpal::StreamConfig = config.into();
    let stream = match format {
        cpal::SampleFormat::F32 => {
            let buf = samples.clone();
            device.build_input_stream(
                stream_cfg.clone(),
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    buf.lock().unwrap().extend_from_slice(data);
                },
                err_fn,
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let buf = samples.clone();
            device.build_input_stream(
                stream_cfg.clone(),
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    buf.lock().unwrap().extend(data.iter().map(|&v| v as f32 / 32768.0));
                },
                err_fn,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let buf = samples.clone();
            device.build_input_stream(
                stream_cfg.clone(),
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    buf.lock()
                        .unwrap()
                        .extend(data.iter().map(|&v| (v as f32 - 32768.0) / 32768.0));
                },
                err_fn,
                None,
            )
        }
        other => return Err(format!("{other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, samples, rate, channels))
}

#[cfg(not(target_arch = "wasm32"))]
fn ask_open_paths() -> Vec<PathBuf> {
    if let Ok(out) = Command::new("zenity")
        .args([
            "--file-selection",
            "--multiple",
            "--separator=|",
            "--title=Выбрать файлы",
        ])
        .output()
    {
        if out.status.success() {
            let paths = String::from_utf8_lossy(&out.stdout).trim().to_string();
            return paths
                .split('|')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect();
        }
        return Vec::new();
    }
    if let Ok(out) = Command::new("kdialog")
        .args(["--getopenfilename", ".", "*", "--multiple", "--separate-output"])
        .output()
    {
        if out.status.success() {
            return String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect();
        }
    }
    Vec::new()
}

struct AttachedFile {
    name: String,
    meta: String,
    text: Option<String>,
    mime: Option<String>,
    data: Vec<u8>,
}

fn attachments() -> &'static Mutex<Vec<AttachedFile>> {
    static V: std::sync::OnceLock<Mutex<Vec<AttachedFile>>> = std::sync::OnceLock::new();
    V.get_or_init(|| Mutex::new(Vec::new()))
}

fn refresh_attachments(ui: &AppWindow) {
    let items: Vec<AttachInfo> = attachments()
        .lock()
        .unwrap()
        .iter()
        .map(|f| AttachInfo {
            name: f.name.clone().into(),
            meta: f.meta.clone().into(),
        })
        .collect();
    ui.set_attachments(ModelRc::from(Rc::new(VecModel::from(items))));
}

fn human_size(len: u64) -> String {
    let kb = (len / 1024).max(1);
    if kb >= 1024 {
        let mb = format!("{:.1}", kb as f64 / 1024.0).replace('.', ",");
        trf("{} МБ", "{} MB", &[&mb])
    } else {
        trf("{} КБ", "{} KB", &[&kb])
    }
}

fn is_image_ext(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn inject_attachments(msgs: &mut [(String, String)], texts: &[String]) {
    if texts.is_empty() {
        return;
    }
    if let Some(pos) = msgs.iter().rposition(|(r, _)| r == "user") {
        let extra = texts
            .iter()
            .map(|t| format!("\n\n{t}"))
            .collect::<String>();
        msgs[pos].1.push_str(&extra);
    }
}

const ASSISTANT_MARK: &str = "__assistant__";
const ASSISTANT_TITLE: &str = "Ассистент";
const ASSISTANT_PROMPT: &str = include_str!("../prompts/assistant.md");
const AMP_PROMPT: &str = include_str!("../prompts/amplifier.md");

const GROUP_SILENCE_MARK: &str = "<NO_RESPONSE>";
const GROUP_MAX_AUTO: usize = 10;
const GROUP_PROMPT: &str = include_str!("../prompts/group.md");

#[derive(Clone)]
struct GroupMember {
    id: String,
    name: String,
    model: String,
    prompt: String,
    color: usize,
    local: bool,
}

#[derive(Clone, Default)]
struct GroupMsgData {
    author: String,
    name: String,
    text: String,
    ts: u64,
    err: bool,
    mentions: String,
    private_to: String,
    offer: bool,
    likes: i32,
    dislikes: i32,
}

#[derive(Clone)]
struct GroupChat {
    id: String,
    name: String,
    prompt: String,
    members: Vec<GroupMember>,
    messages: Vec<GroupMsgData>,
}

#[derive(Clone)]
struct CompareChat {
    id: String,
    title: String,
    prompt: String,
    models: Vec<String>,
    answers: Vec<(String, i32, String)>,
    verdict: i32,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn group_uid(prefix: &str) -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{prefix}{n:x}")
}

fn friendly_model_name(model: &str) -> String {
    let s = model.rsplit('/').next().unwrap_or(model);
    let s = s.strip_suffix("-latest").or_else(|| s.strip_suffix(":latest")).unwrap_or(s);
    let mut out = String::new();
    for part in s
        .split(|c: char| c == '-' || c == '_' || c == '.' || c == ':')
        .filter(|p| !p.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut cs = part.chars();
        if let Some(f) = cs.next() {
            out.extend(f.to_uppercase());
            out.push_str(cs.as_str());
        }
    }
    if out.trim().is_empty() {
        model.to_string()
    } else {
        out
    }
}

enum GroupCommand {
    Normal,
    Private {
        target: String,
        body: String,
    },
    Offer {
        body: String,
    },
}

fn parse_group_command(raw: &str) -> GroupCommand {
    let t = raw.trim();
    let lower = t.to_lowercase();
    if lower == "/private" || lower.starts_with("/private ") {
        let rest = t["/private".len()..].trim();
        let mut target = String::new();
        let mut body_parts: Vec<&str> = Vec::new();
        let mut found = false;
        for token in rest.split_whitespace() {
            if !found && token.starts_with('@') && token.len() > 1 {
                let cleaned = token[1..]
                    .trim_matches(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'));
                if !cleaned.is_empty() {
                    target = cleaned.to_string();
                    found = true;
                    continue;
                }
            }
            body_parts.push(token);
        }
        let body = if found {
            body_parts.join(" ")
        } else {
            rest.to_string()
        };
        return GroupCommand::Private { target, body };
    }
    if lower == "/offer" || lower.starts_with("/offer ") {
        let rest = t["/offer".len()..].trim();
        return GroupCommand::Offer {
            body: rest.to_string(),
        };
    }
    GroupCommand::Normal
}

fn parse_vote(answer: &str) -> Option<bool> {
    let t = answer.trim().trim_matches('`').trim_matches('"').trim();
    let first = t.chars().next()?;
    match first {
        '+' => Some(true),
        '-' => Some(false),
        _ => {
            let l = t.to_lowercase();
            if l.starts_with("дизлайк") || l.starts_with("dislike") || l.starts_with('👎') {
                Some(false)
            } else if l.starts_with("лайк") || l.starts_with("like") || l.starts_with('👍') {
                Some(true)
            } else {
                None
            }
        }
    }
}

fn is_silence(text: &str) -> bool {
    let t = text
        .trim()
        .trim_matches('`')
        .trim()
        .trim_matches('"')
        .trim();
    t == GROUP_SILENCE_MARK
}

struct Mentions {
    indices: Vec<usize>,
    all: bool,
    names: Vec<String>,
}

fn parse_mentions(text: &str, members: &[GroupMember]) -> Mentions {
    let lower: Vec<(usize, String)> = members
        .iter()
        .enumerate()
        .map(|(i, m)| (i, m.name.to_lowercase()))
        .collect();
    let mut all = false;
    let mut indices: Vec<usize> = Vec::new();
    for token in text.split_whitespace() {
        let Some(rest) = token.strip_prefix('@') else {
            continue;
        };
        let cleaned = rest.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'));
        if cleaned.is_empty() {
            continue;
        }
        let rl = cleaned.to_lowercase();
        if rl == "all" {
            all = true;
            continue;
        }
        let mut best: Option<usize> = None;
        for (i, name) in &lower {
            if *name == rl {
                best = Some(*i);
                break;
            }
            if best.is_none() && rl.len() >= 3 && name.starts_with(&rl) {
                best = Some(*i);
            }
        }
        if let Some(i) = best {
            if !indices.contains(&i) {
                indices.push(i);
            }
        }
    }
    indices.sort_unstable();
    let names = indices.iter().map(|&i| members[i].name.clone()).collect();
    Mentions {
        indices,
        all,
        names,
    }
}

fn mentions_display(text: &str, members: &[GroupMember]) -> String {
    let m = parse_mentions(text, members);
    if m.all {
        "@all".to_string()
    } else {
        m.names
            .iter()
            .map(|n| format!("@{n}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn trailing_model_messages(msgs: &[GroupMsgData]) -> usize {
    msgs.iter()
        .rev()
        .take_while(|m| m.author != "user" && !m.err)
        .count()
}

fn group_request_messages(
    msgs: &[GroupMsgData],
    self_id: &str,
    self_name: &str,
) -> Vec<(String, String)> {
    msgs.iter()
        .filter(|m| !m.err && !m.text.trim().is_empty())
        .filter(|m| m.private_to.is_empty() || m.private_to == self_name)
        .map(|m| {
            let text = if m.offer {
                format!("Предложение: {}", m.text)
            } else {
                m.text.clone()
            };
            if m.author == "user" {
                ("user".to_string(), text)
            } else if m.author == self_id {
                ("assistant".to_string(), text)
            } else {
                ("user".to_string(), format!("{}: {}", m.name, text))
            }
        })
        .collect()
}

fn build_group_vote_prompt(g: &GroupChat, member: &GroupMember) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !member.prompt.trim().is_empty() {
        parts.push(member.prompt.trim().to_string());
    }
    parts.push(format!(
        "Ты участник группового чата «{}». Твоё имя в группе: {}.",
        g.name, member.name
    ));
    if !g.prompt.trim().is_empty() {
        parts.push(format!("Общая тема группы: {}", g.prompt.trim()));
    }
    parts.push(
        "Пользователь предложил идею командой /offer. Оцени её: ответь ровно одним символом '+' (согласен с предложением) или '-' (не согласен или предложение нужно обсудить). Никакого другого текста в ответе быть не должно.".to_string(),
    );
    parts.join("\n\n")
}

fn build_group_system_prompt(
    g: &GroupChat,
    member: &GroupMember,
    mention_disp: &str,
    required: bool,
    since_user: usize,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !member.prompt.trim().is_empty() {
        parts.push(member.prompt.trim().to_string());
    }
    parts.push(GROUP_PROMPT.to_string());
    let mut participants = String::from("Участники группы:\n");
    for m in &g.members {
        let mark = if m.id == member.id { " — это ты" } else { "" };
        participants.push_str(&format!("- {} (модель: {}){}\n", m.name, m.model, mark));
    }
    parts.push(participants);
    parts.push(format!("Твоё имя в группе: {}.", member.name));
    parts.push(format!("Название группы: «{}».", g.name));
    if !g.prompt.trim().is_empty() {
        parts.push(format!(
            "Системный промпт группы (общие правила команды): {}",
            g.prompt.trim()
        ));
    }
    if mention_disp.is_empty() {
        parts.push("Последнее сообщение пользователя не содержит упоминаний.".to_string());
    } else {
        parts.push(format!(
            "Последнее сообщение пользователя содержит упоминания: {mention_disp}."
        ));
    }
    if required {
        parts.push(
            "Ты обязан ответить на последнее сообщение — молчание в этом случае запрещено."
                .to_string(),
        );
    } else {
        parts.push(format!(
            "Ты можешь ответить или промолчать: для молчания верни в точности только {GROUP_SILENCE_MARK}."
        ));
    }
    if since_user > 0 {
        parts.push(format!(
            "В текущем обсуждении уже {} сообщений моделей без пользователя (лимит {}).",
            since_user, GROUP_MAX_AUTO
        ));
    }
    parts.join("\n\n")
}

#[cfg(not(target_arch = "wasm32"))]
fn data_file(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let dir = PathBuf::from(home).join(".local/share/vireon");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(name))
}

#[cfg(target_arch = "wasm32")]
fn data_file(name: &str) -> Option<PathBuf> {
    Some(PathBuf::from(name))
}

#[cfg(not(target_arch = "wasm32"))]
fn store_read(path: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

#[cfg(target_arch = "wasm32")]
fn store_read(path: &std::path::Path) -> Option<String> {
    web::storage_get(&format!("vireon:{}", path.to_string_lossy()))
}

#[cfg(not(target_arch = "wasm32"))]
fn store_write(path: &std::path::Path, data: &str) -> std::io::Result<()> {
    std::fs::write(path, data)
}

#[cfg(target_arch = "wasm32")]
fn store_write(path: &std::path::Path, data: &str) -> std::io::Result<()> {
    web::storage_set(&format!("vireon:{}", path.to_string_lossy()), data);
    Ok(())
}

fn groups_file() -> Option<PathBuf> {
    data_file("groups.json")
}

fn build_groups_doc(groups: &[GroupChat]) -> serde_json::Value {
    serde_json::json!({
        "groups": groups
            .iter()
            .map(|g| serde_json::json!({
                "id": g.id,
                "name": g.name,
                "prompt": g.prompt,
                "members": g.members.iter().map(|m| serde_json::json!({
                    "id": m.id,
                    "name": m.name,
                    "model": m.model,
                    "prompt": m.prompt,
                    "color": m.color,
                    "local": m.local,
                })).collect::<Vec<serde_json::Value>>(),
                "messages": g.messages.iter().map(|m| serde_json::json!({
                    "author": m.author,
                    "name": m.name,
                    "text": m.text,
                    "ts": m.ts,
                    "err": m.err,
                    "mentions": m.mentions,
                    "private_to": m.private_to,
                    "offer": m.offer,
                    "likes": m.likes,
                    "dislikes": m.dislikes,
                })).collect::<Vec<serde_json::Value>>(),
            }))
            .collect::<Vec<serde_json::Value>>()
    })
}

fn parse_groups_doc(doc: &serde_json::Value) -> Vec<GroupChat> {
    let empty: Vec<serde_json::Value> = Vec::new();
    let mut out = Vec::new();
    for g in doc.get("groups").and_then(|g| g.as_array()).unwrap_or(&empty) {
        let name = g.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if name.is_empty() {
            continue;
        }
        let mut members = Vec::new();
        for m in g.get("members").and_then(|m| m.as_array()).unwrap_or(&empty) {
            let mname = m.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if mname.is_empty() {
                continue;
            }
            members.push(GroupMember {
                id: m.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                name: mname,
                model: m.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                prompt: m.get("prompt").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                color: m.get("color").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                local: m.get("local").and_then(|v| v.as_bool()).unwrap_or(false),
            });
        }
        let mut messages = Vec::new();
        for m in g.get("messages").and_then(|m| m.as_array()).unwrap_or(&empty) {
            messages.push(GroupMsgData {
                author: m.get("author").and_then(|v| v.as_str()).unwrap_or("user").to_string(),
                name: m.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                text: m.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                ts: m.get("ts").and_then(|v| v.as_u64()).unwrap_or(0),
                err: m.get("err").and_then(|v| v.as_bool()).unwrap_or(false),
                mentions: m.get("mentions").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                private_to: m.get("private_to").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                offer: m.get("offer").and_then(|v| v.as_bool()).unwrap_or(false),
                likes: m.get("likes").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                dislikes: m.get("dislikes").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
            });
        }
        out.push(GroupChat {
            id: g.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            name,
            prompt: g.get("prompt").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            members,
            messages,
        });
    }
    out
}

fn save_groups(groups: &[GroupChat]) {
    let Some(path) = groups_file() else {
        return;
    };
    let _ = store_write(&path, &build_groups_doc(groups).to_string());
}

fn load_groups() -> Vec<GroupChat> {
    let Some(path) = groups_file() else {
        return Vec::new();
    };
    let Some(text) = store_read(&path) else {
        return Vec::new();
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    parse_groups_doc(&doc)
}

fn compares_file() -> Option<PathBuf> {
    data_file("compares.json")
}

fn build_compares_doc(chats: &[CompareChat]) -> serde_json::Value {
    serde_json::json!({
        "compares": chats
            .iter()
            .map(|c| serde_json::json!({
                "id": c.id,
                "title": c.title,
                "prompt": c.prompt,
                "models": c.models,
                "answers": c.answers.iter().map(|a| serde_json::json!({
                    "model": a.0,
                    "status": a.1,
                    "text": a.2,
                })).collect::<Vec<serde_json::Value>>(),
                "verdict": c.verdict,
            }))
            .collect::<Vec<serde_json::Value>>()
    })
}

fn parse_compares_doc(doc: &serde_json::Value) -> Vec<CompareChat> {
    let empty: Vec<serde_json::Value> = Vec::new();
    let mut out = Vec::new();
    for c in doc.get("compares").and_then(|c| c.as_array()).unwrap_or(&empty) {
        let mut answers = Vec::new();
        for a in c.get("answers").and_then(|a| a.as_array()).unwrap_or(&empty) {
            let model = a.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if model.is_empty() {
                continue;
            }
            answers.push((
                model,
                a.get("status").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                a.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            ));
        }
        let models: Vec<String> = c
            .get("models")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        out.push(CompareChat {
            id: c.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            title: c.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            prompt: c.get("prompt").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            models,
            answers,
            verdict: c.get("verdict").and_then(|v| v.as_i64()).unwrap_or(-1) as i32,
        });
    }
    out
}

fn save_compares(chats: &[CompareChat]) {
    let Some(path) = compares_file() else {
        return;
    };
    let _ = store_write(&path, &build_compares_doc(chats).to_string());
}

fn load_compares() -> Vec<CompareChat> {
    let Some(path) = compares_file() else {
        return Vec::new();
    };
    let Some(text) = store_read(&path) else {
        return Vec::new();
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    parse_compares_doc(&doc)
}

#[derive(Clone)]
struct ChatSession {
    title: String,
    messages: Vec<(String, String)>,
    project: String,
}

#[derive(Clone)]
struct Project {
    name: String,
    description: String,
    instructions: String,
    folder: String,
    expanded: bool,
}

fn sessions_file() -> Option<PathBuf> {
    data_file("sessions.json")
}

fn save_sessions(sessions: &[ChatSession], projects: &[Project], active: usize) {
    let Some(path) = sessions_file() else {
        return;
    };
    let chats: Vec<serde_json::Value> = sessions
        .iter()
        .map(|s| {
            serde_json::json!({
                "title": s.title,
                "project": s.project,
                "messages": s
                    .messages
                    .iter()
                    .map(|(r, m)| serde_json::json!([r, m]))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let projs: Vec<serde_json::Value> = projects
        .iter()
        .map(|p| {
            serde_json::json!({
                "name": p.name,
                "description": p.description,
                "instructions": p.instructions,
                "folder": p.folder,
                "expanded": p.expanded,
            })
        })
        .collect();
    let doc = serde_json::json!({ "active": active, "projects": projs, "chats": chats });
    let _ = store_write(&path, &doc.to_string());
}

fn load_sessions() -> (Vec<ChatSession>, Vec<Project>, usize) {
    let empty: Vec<serde_json::Value> = Vec::new();
    let Some(path) = sessions_file() else {
        return (Vec::new(), Vec::new(), 0);
    };
    let Some(text) = store_read(&path) else {
        return (Vec::new(), Vec::new(), 0);
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        return (Vec::new(), Vec::new(), 0);
    };
    let mut out = Vec::new();
    for chat in doc.get("chats").and_then(|c| c.as_array()).unwrap_or(&empty) {
        let title = chat
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        let project = chat
            .get("project")
            .and_then(|p| p.as_str())
            .unwrap_or("")
            .to_string();
        let mut messages = Vec::new();
        for msg in chat
            .get("messages")
            .and_then(|m| m.as_array())
            .unwrap_or(&empty)
        {
            let Some(pair) = msg.as_array() else {
                continue;
            };
            if pair.len() != 2 {
                continue;
            }
            messages.push((
                pair[0].as_str().unwrap_or("user").to_string(),
                pair[1].as_str().unwrap_or("").to_string(),
            ));
        }
        out.push(ChatSession { title, messages, project });
    }
    let mut projects = Vec::new();
    for pr in doc.get("projects").and_then(|p| p.as_array()).unwrap_or(&empty) {
        let name = pr.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if name.is_empty() {
            continue;
        }
        projects.push(Project {
            name,
            description: pr.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            instructions: pr.get("instructions").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            folder: pr.get("folder").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            expanded: pr.get("expanded").and_then(|v| v.as_bool()).unwrap_or(false),
        });
    }
    let active = doc.get("active").and_then(|a| a.as_u64()).unwrap_or(0) as usize;
    (out, projects, active)
}

fn chat_title_from(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = joined.chars().collect();
    if chars.len() > 40 {
        format!("{}…", chars[..40].iter().collect::<String>())
    } else {
        joined
    }
}

fn load_chat_into_ui(ui: &AppWindow, s: &ChatSession) {
    let msgs: Vec<ChatMsg> = s
        .messages
        .iter()
        .map(|(role, content)| ChatMsg {
            role: role.clone().into(),
            blocks: if role == "user" {
                ModelRc::from(Rc::new(VecModel::from(vec![Block {
                    kind: 0,
                    text: content.clone().into(),
                    lang: "".into(),
                    filename: "".into(),
                    code_lines: empty_code_lines(),
                }])))
            } else {
                parse_markdown(content)
            },
        })
        .collect();
    let model = ui.get_chat_history();
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() {
        vm.set_vec(msgs);
    }
}

fn is_local_url(url: &str) -> bool {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next().unwrap_or(stripped)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if host == "::1" || !host.contains(['.', ':']) {
        return true;
    }
    if host.contains(':') {
        return host.starts_with("fe80") || host.starts_with("fc") || host.starts_with("fd");
    }
    let octets: Vec<Option<u8>> = host.split('.').map(|p| p.parse().ok()).collect();
    if octets.len() == 4 && octets.iter().all(|o| o.is_some()) {
        let o: Vec<u8> = octets.into_iter().flatten().collect();
        return o[0] == 127
            || o[0] == 10
            || (o[0] == 192 && o[1] == 168)
            || (o[0] == 172 && (16..=31).contains(&o[1]));
    }
    host.ends_with(".local") || host.ends_with(".lan")
}

fn refresh_sidebar(
    ui: &AppWindow,
    projects: &[Project],
    sessions: &[ChatSession],
    active_chat: usize,
    groups: &[GroupChat],
    active_group: i32,
    group_mode: bool,
) {
    let mut items: Vec<SidebarItem> = Vec::new();
    let compare_mode = ui.get_compare_mode();
    // Системный чат «Ассистент» — вне плоского списка, над разделом «Проекты»
    let mut assistant_index: i32 = -1;
    let mut assistant_active = false;
    for (si, s) in sessions.iter().enumerate() {
        if s.project == ASSISTANT_MARK {
            assistant_index = si as i32;
            assistant_active = si == active_chat && !compare_mode;
            break;
        }
    }
    ui.set_assistant_index(assistant_index);
    ui.set_assistant_active(assistant_active);
    let feat_projects = ui.get_feat_projects();
    let feat_groups = ui.get_feat_groups();
    for (pi, p) in projects.iter().enumerate() {
        if !feat_projects {
            break;
        }
        let proj_active = !compare_mode
            && sessions
                .get(active_chat)
                .map(|s| s.project == p.name)
                .unwrap_or(false);
        items.push(SidebarItem {
            kind: 0,
            title: p.name.clone().into(),
            index: pi as i32,
            active: proj_active.into(),
        });
        if p.expanded {
            for (si, s) in sessions.iter().enumerate() {
                if s.project == p.name {
                    items.push(SidebarItem {
                        kind: 1,
                        title: s.title.clone().into(),
                        index: si as i32,
                        active: (si == active_chat && !compare_mode).into(),
                    });
                }
            }
        }
    }
    // Заголовок раздела обычных чатов
    items.push(SidebarItem {
        kind: 3,
        title: "Чаты".into(),
        index: -1,
        active: false.into(),
    });
    for (si, s) in sessions.iter().enumerate() {
        if s.project.is_empty() {
            items.push(SidebarItem {
                kind: 2,
                title: s.title.clone().into(),
                index: si as i32,
                active: (si == active_chat && !compare_mode).into(),
            });
        }
    }
    // Секция групповых чатов
    if feat_groups {
        items.push(SidebarItem {
        kind: 6,
        title: "Группы".into(),
        index: -1,
        active: false.into(),
    });
        for (gi, g) in groups.iter().enumerate() {
            items.push(SidebarItem {
                kind: 7,
                title: g.name.clone().into(),
                index: gi as i32,
                active: (group_mode && gi as i32 == active_group).into(),
            });
        }
    }
    ui.set_sidebar_items(ModelRc::from(Rc::new(VecModel::from(items))));
    ui.set_active_chat(active_chat as i32);
}

fn enforce_features(
    ui: &AppWindow,
    sessions: &Arc<Mutex<Vec<ChatSession>>>,
    active: &std::cell::Cell<usize>,
) {
    let feat_projects = ui.get_feat_projects();
    let feat_assistant = ui.get_feat_assistant();
    let idx = active.get();
    let blocked = {
        let st = sessions.lock().unwrap();
        match st.get(idx) {
            Some(s) => {
                (s.project == ASSISTANT_MARK && !feat_assistant)
                    || (!s.project.is_empty()
                        && s.project != ASSISTANT_MARK
                        && !feat_projects)
            }
            None => false,
        }
    };
    if !blocked {
        return;
    }
    let target = {
        let mut st = sessions.lock().unwrap();
        let mut found = None;
        for (i, s) in st.iter().enumerate() {
            if s.project.is_empty() {
                found = Some(i);
                break;
            }
        }
        found.unwrap_or_else(|| {
            st.push(ChatSession {
                title: String::new(),
                messages: Vec::new(),
                project: String::new(),
            });
            st.len() - 1
        })
    };
    active.set(target);
    let cur = sessions.lock().unwrap()[target].clone();
    load_chat_into_ui(ui, &cur);
}

fn first_letter(name: &str) -> String {
    name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".to_string())
}

fn load_group_into_ui(ui: &AppWindow, g: &GroupChat) {
    ui.set_group_name(g.name.clone().into());
    let msgs: Vec<GroupMsg> = g
        .messages
        .iter()
        .map(|m| GroupMsg {
            name: if m.author == "user" {
                trs("Вы", "You").into()
            } else {
                m.name.clone().into()
            },
            letter: if m.author == "user" {
                first_letter(&trs("Вы", "You"))
            } else {
                first_letter(&m.name)
            }.into(),
            color: if m.author == "user" { -1 } else {
                g.members
                    .iter()
                    .find(|mem| mem.id == m.author)
                    .map(|mem| mem.color as i32)
                    .unwrap_or(0)
            },
            text: m.text.clone().into(),
            blocks: parse_markdown(&m.text),
            is_user: m.author == "user",
            err: m.err,
            mentions: m.mentions.clone().into(),
            private_to: m.private_to.clone().into(),
            is_offer: m.offer,
            likes: m.likes,
            dislikes: m.dislikes,
        })
        .collect();
    let model = ui.get_group_history();
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<GroupMsg>>() {
        vm.set_vec(msgs);
    }
    let members: Vec<GroupMemberInfo> = g
        .members
        .iter()
        .map(|m| GroupMemberInfo {
            id: m.id.clone().into(),
            name: m.name.clone().into(),
            letter: first_letter(&m.name).into(),
            model: m.model.clone().into(),
            local: m.local,
            color: m.color as i32,
            status: 0,
        })
        .collect();
    ui.set_group_members(ModelRc::from(Rc::new(VecModel::from(members))));
    ui.set_group_content_y(0.0);
}

fn group_set_status(ui_weak: &slint::Weak<AppWindow>, member_id: &str, status: i32) {
    let ui_weak = ui_weak.clone();
    let member_id = member_id.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let model = ui.get_group_members();
            if let Some(vm) = model.as_any().downcast_ref::<VecModel<GroupMemberInfo>>() {
                for i in 0..vm.row_count() {
                    if let Some(mut row) = vm.row_data(i) {
                        if row.id == member_id {
                            row.status = status;
                            vm.set_row_data(i, row);
                            break;
                        }
                    }
                }
            }
        }
    });
}

struct GroupMsgUi {
    name: String,
    letter: String,
    color: i32,
    text: String,
    is_user: bool,
    err: bool,
    mentions: String,
    private_to: String,
    is_offer: bool,
    likes: i32,
    dislikes: i32,
}

fn group_push_msg(ui_weak: &slint::Weak<AppWindow>, msg: GroupMsgUi) {
    let ui_weak = ui_weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let item = GroupMsg {
                name: msg.name.into(),
                letter: msg.letter.into(),
                color: msg.color,
                text: msg.text.clone().into(),
                blocks: parse_markdown(&msg.text),
                is_user: msg.is_user,
                err: msg.err,
                mentions: msg.mentions.into(),
                private_to: msg.private_to.into(),
                is_offer: msg.is_offer,
                likes: msg.likes,
                dislikes: msg.dislikes,
            };
            let model = ui.get_group_history();
            if let Some(vm) = model.as_any().downcast_ref::<VecModel<GroupMsg>>() {
                vm.push(item);
            }
            let ui_weak_s = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(50), move || {
                if let Some(ui) = ui_weak_s.upgrade() {
                    if ui.get_opt_auto_scroll() {
                        let view = ui.get_group_view_height();
                        let content = ui.get_group_content_height();
                        ui.set_group_content_y((view - content).min(0.0));
                    }
                }
            });
        }
    });
}

fn append_group_message(
    groups: &Arc<Mutex<Vec<GroupChat>>>,
    gi: usize,
    msg: GroupMsgData,
) {
    let mut gs = groups.lock().unwrap();
    if let Some(g) = gs.get_mut(gi) {
        g.messages.push(msg);
    }
    save_groups(&gs);
}

fn group_run_round(
    groups: &Arc<Mutex<Vec<GroupChat>>>,
    gi: usize,
    members: &[GroupMember],
    order: &[usize],
    cfgs: &std::collections::HashMap<String, ModelCfg>,
    stop: &std::sync::atomic::AtomicBool,
    ui_weak: &slint::Weak<AppWindow>,
    settings: &Arc<Mutex<AppSettings>>,
    mention_disp: &str,
    is_required: &dyn Fn(usize) -> bool,
) -> usize {
    let mut replies = 0usize;
    for &mi in order {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let member = &members[mi];
        let Some(cfg) = cfgs.get(&member.model) else {
            let err_text = trs(
                "Модель не подключена — добавьте её в настройках",
                "Model is not connected — add it in Settings",
            );
            append_group_message(
                groups,
                gi,
                GroupMsgData {
                    author: member.id.clone(),
                    name: member.name.clone(),
                    text: err_text.clone(),
                    ts: now_secs(),
                    err: true,
                    ..Default::default()
                },
            );
            group_push_msg(
                ui_weak,
                GroupMsgUi {
                    name: member.name.clone(),
                    letter: first_letter(&member.name),
                    color: member.color as i32,
                    text: err_text,
                    is_user: false,
                    err: true,
                    mentions: "".into(),
                    private_to: "".into(),
                    is_offer: false,
                    likes: 0,
                    dislikes: 0,
                },
            );
            group_set_status(ui_weak, &member.id, 4);
            continue;
        };
        group_set_status(ui_weak, &member.id, 1);
        let (history_snapshot, sys_prompt) = {
            let gs = groups.lock().unwrap();
            let Some(g) = gs.get(gi) else {
                return replies;
            };
            let hist = group_request_messages(&g.messages, &member.id, &member.name);
            let sys = build_group_system_prompt(
                g,
                member,
                mention_disp,
                is_required(mi),
                trailing_model_messages(&g.messages),
            );
            (hist, sys)
        };
        group_set_status(ui_weak, &member.id, 2);
        let ui_weak_keys = ui_weak.clone();
        let settings_keys = settings.clone();
        let model_name = member.model.clone();
        let mut on_switch = |idx: usize, key: String| {
            persist_active_key(&ui_weak_keys, &settings_keys, &model_name, idx, &key);
        };
        let result = request_chat_keys(
            cfg,
            &with_system_prompt(&history_snapshot, Some(&sys_prompt)),
            &[],
            &mut on_switch,
        );
        match result {
            Ok(answer) => {
                let answer_clean = answer.trim().to_string();
                if answer_clean.is_empty() || is_silence(&answer_clean) {
                    group_set_status(ui_weak, &member.id, 0);
                    continue;
                }
                let mentions_in = mentions_display(&answer_clean, members);
                append_group_message(
                    groups,
                    gi,
                    GroupMsgData {
                        author: member.id.clone(),
                        name: member.name.clone(),
                        text: answer_clean.clone(),
                        ts: now_secs(),
                        err: false,
                        mentions: mentions_in.clone(),
                        ..Default::default()
                    },
                );
                group_push_msg(
                    ui_weak,
                    GroupMsgUi {
                        name: member.name.clone(),
                        letter: first_letter(&member.name),
                        color: member.color as i32,
                        text: answer_clean,
                        is_user: false,
                        err: false,
                        mentions: mentions_in,
                        private_to: "".into(),
                        is_offer: false,
                        likes: 0,
                        dislikes: 0,
                    },
                );
                group_set_status(ui_weak, &member.id, 0);
                replies += 1;
            }
            Err(e) => {
                let err_text = trf("Ошибка: {}", "Error: {}", &[&e]);
                append_group_message(
                    groups,
                    gi,
                    GroupMsgData {
                        author: member.id.clone(),
                        name: member.name.clone(),
                        text: err_text.clone(),
                        ts: now_secs(),
                        err: true,
                        ..Default::default()
                    },
                );
                group_push_msg(
                    ui_weak,
                    GroupMsgUi {
                        name: member.name.clone(),
                        letter: first_letter(&member.name),
                        color: member.color as i32,
                        text: err_text,
                        is_user: false,
                        err: true,
                        mentions: "".into(),
                        private_to: "".into(),
                        is_offer: false,
                        likes: 0,
                        dislikes: 0,
                    },
                );
                group_set_status(ui_weak, &member.id, 4);
            }
        }
    }
    replies
}

fn group_run_offer_votes(
    groups: &Arc<Mutex<Vec<GroupChat>>>,
    gi: usize,
    members: &[GroupMember],
    cfgs: &std::collections::HashMap<String, ModelCfg>,
    stop: &std::sync::atomic::AtomicBool,
    ui_weak: &slint::Weak<AppWindow>,
    settings: &Arc<Mutex<AppSettings>>,
) {
    let mut likes = 0i32;
    let mut dislikes = 0i32;
    for member in members {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let Some(cfg) = cfgs.get(&member.model) else {
            group_set_status(ui_weak, &member.id, 4);
            continue;
        };
        group_set_status(ui_weak, &member.id, 1);
        let (hist, sys) = {
            let gs = groups.lock().unwrap();
            let Some(g) = gs.get(gi) else {
                return;
            };
            let hist = group_request_messages(&g.messages, &member.id, &member.name);
            let sys = build_group_vote_prompt(g, member);
            (hist, sys)
        };
        group_set_status(ui_weak, &member.id, 2);
        let ui_weak_keys = ui_weak.clone();
        let settings_keys = settings.clone();
        let model_name = member.model.clone();
        let mut on_switch = |idx: usize, key: String| {
            persist_active_key(&ui_weak_keys, &settings_keys, &model_name, idx, &key);
        };
        if let Ok(answer) = request_chat_keys(
            cfg,
            &with_system_prompt(&hist, Some(&sys)),
            &[],
            &mut on_switch,
        ) {
            match parse_vote(&answer) {
                Some(true) => likes += 1,
                Some(false) => dislikes += 1,
                None => {}
            }
        }
        group_set_status(ui_weak, &member.id, 0);
    }
    {
        let mut gs = groups.lock().unwrap();
        if let Some(g) = gs.get_mut(gi) {
            for m in g.messages.iter_mut().rev() {
                if m.offer {
                    m.likes = likes;
                    m.dislikes = dislikes;
                    break;
                }
            }
        }
        save_groups(&gs);
    }
    group_update_last_offer(ui_weak, likes, dislikes);
}

fn group_update_last_offer(ui_weak: &slint::Weak<AppWindow>, likes: i32, dislikes: i32) {
    let ui_weak = ui_weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let model = ui.get_group_history();
            if let Some(vm) = model.as_any().downcast_ref::<VecModel<GroupMsg>>() {
                for i in (0..vm.row_count()).rev() {
                    if let Some(mut row) = vm.row_data(i) {
                        if row.is_offer {
                            row.likes = likes;
                            row.dislikes = dislikes;
                            vm.set_row_data(i, row);
                            break;
                        }
                    }
                }
            }
        }
    });
}

fn group_manager_run(
    groups: Arc<Mutex<Vec<GroupChat>>>,
    gi: usize,
    cfgs: std::collections::HashMap<String, ModelCfg>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    ui_weak: slint::Weak<AppWindow>,
    settings: Arc<Mutex<AppSettings>>,
) {
    let members = {
        let gs = groups.lock().unwrap();
        match gs.get(gi) {
            Some(g) => g.members.clone(),
            None => return,
        }
    };
    if members.is_empty() {
        return;
    }
    let order_all: Vec<usize> = (0..members.len()).collect();

    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let last_user = {
            let gs = groups.lock().unwrap();
            gs.get(gi).and_then(|g| {
                g.messages
                    .iter()
                    .rev()
                    .find(|m| m.author == "user" && !m.err)
                    .cloned()
            })
        };
        let Some(last_user) = last_user else {
            break;
        };

        if last_user.offer {
            group_run_offer_votes(&groups, gi, &members, &cfgs, &stop, &ui_weak, &settings);
        } else if !last_user.private_to.is_empty() {
            if let Some(mi) = members
                .iter()
                .position(|m| m.name == last_user.private_to)
            {
                group_run_round(
                    &groups,
                    gi,
                    &members,
                    &[mi],
                    &cfgs,
                    &stop,
                    &ui_weak,
                    &settings,
                    &last_user.mentions,
                    &|_| true,
                );
            }
        } else {
            let (mention_indices, all_flag) = {
                let parsed = parse_mentions(&last_user.text, &members);
                (parsed.indices, parsed.all)
            };
            let is_required = |mi: usize| all_flag || mention_indices.contains(&mi);
            let mut order: Vec<usize> = Vec::new();
            if all_flag {
                order.extend(0..members.len());
            } else {
                order.extend(mention_indices.iter().copied());
                for i in 0..members.len() {
                    if !order.contains(&i) {
                        order.push(i);
                    }
                }
            }
            group_run_round(
                &groups,
                gi,
                &members,
                &order,
                &cfgs,
                &stop,
                &ui_weak,
                &settings,
                &last_user.mentions,
                &is_required,
            );

            loop {
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let since_user = {
                    let gs = groups.lock().unwrap();
                    match gs.get(gi) {
                        Some(g) => trailing_model_messages(&g.messages),
                        None => break,
                    }
                };
                if since_user >= GROUP_MAX_AUTO {
                    break;
                }
                let (disp, is_plain) = {
                    let gs = groups.lock().unwrap();
                    match gs.get(gi) {
                        Some(g) => match g
                            .messages
                            .iter()
                            .rev()
                            .find(|m| m.author == "user" && !m.err)
                        {
                            Some(m) if m.private_to.is_empty() && !m.offer => {
                                (m.mentions.clone(), true)
                            }
                            _ => (String::new(), false),
                        },
                        None => (String::new(), false),
                    }
                };
                if !is_plain {
                    break;
                }
                let replies = group_run_round(
                    &groups,
                    gi,
                    &members,
                    &order_all,
                    &cfgs,
                    &stop,
                    &ui_weak,
                    &settings,
                    &disp,
                    &|_| false,
                );
                if replies == 0 {
                    break;
                }
            }
        }

        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let last_is_user = {
            let gs = groups.lock().unwrap();
            gs.get(gi)
                .and_then(|g| {
                    g.messages
                        .iter()
                        .rev()
                        .find(|m| !m.err)
                        .map(|m| m.author == "user")
                })
                .unwrap_or(false)
        };
        if !last_is_user {
            break;
        }
    }

    for m in &members {
        group_set_status(&ui_weak, &m.id, 0);
    }
    let ui_weak2 = ui_weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_weak2.upgrade() {
            ui.set_group_generating(false);
        }
    });
}

fn merge_system_prompts(parts: &[Option<String>]) -> Option<String> {
    let joined: Vec<String> = parts
        .iter()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if joined.is_empty() {
        None
    } else {
        Some(joined.join("\n\n"))
    }
}

fn scroll_chat_to_bottom(ui: &AppWindow) {
    let view = ui.get_chat_view_height();
    let content = ui.get_chat_content_height();
    ui.set_chat_content_y((view - content).min(0.0));
}


static LANG_EN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn trs(ru: &str, en: &str) -> String {
    if LANG_EN.load(std::sync::atomic::Ordering::Relaxed) {
        en.to_string()
    } else {
        ru.to_string()
    }
}

fn trf(ru: &str, en: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = trs(ru, en);
    for a in args {
        out = out.replacen("{}", &a.to_string(), 1);
    }
    out
}

#[derive(Clone)]
struct PromptEntry {
    enabled: bool,
    text: String,
}

#[derive(Clone)]
struct StoredModel {
    name: String,
    id: String,
    url: String,
    key: String,
    keys: Vec<String>,
    key_index: usize,
    power: String,
    manual: bool,
}

#[derive(Clone)]
struct AppSettings {
    theme_id: i32,
    lang_en: bool,
    auto_scroll: bool,
    open_last_chat: bool,
    feat_projects: bool,
    feat_groups: bool,
    feat_assistant: bool,
    feat_compare: bool,
    gen_temperature: f32,
    gen_streaming: bool,
    gen_hashing: bool,
    assistant_model: String,
    amp_enabled: bool,
    amp_model: String,
    amp_prompt: String,
    amp_visible: bool,
    amp_streaming: bool,
    voice_model: String,
    sys_default: PromptEntry,
    model_prompts: std::collections::BTreeMap<String, PromptEntry>,
    models: Vec<StoredModel>,
    favorites: Vec<String>,
    ratings: std::collections::BTreeMap<String, i32>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme_id: 0,
            lang_en: false,
            auto_scroll: true,
            open_last_chat: true,
            feat_projects: true,
            feat_groups: true,
            feat_assistant: true,
            feat_compare: true,
            gen_temperature: 0.7,
            gen_streaming: false,
            gen_hashing: false,
            assistant_model: String::new(),
            amp_enabled: false,
            amp_model: String::new(),
            amp_prompt: AMP_PROMPT.to_string(),
            amp_visible: false,
            amp_streaming: false,
            voice_model: "whisper-1".to_string(),
            sys_default: PromptEntry {
                enabled: false,
                text: String::new(),
            },
            model_prompts: std::collections::BTreeMap::new(),
            models: Vec::new(),
            favorites: Vec::new(),
            ratings: std::collections::BTreeMap::new(),
        }
    }
}

fn settings_file() -> Option<PathBuf> {
    data_file("settings.json")
}

fn cache_file() -> Option<PathBuf> {
    data_file("response_cache.json")
}

fn cache_key(cfg: &ModelCfg, messages: &[(String, String)], temperature: f32) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    feed(cfg.name.as_bytes());
    feed(&temperature.to_bits().to_le_bytes());
    for (role, content) in messages {
        feed(role.as_bytes());
        feed(b"\x1f");
        feed(content.as_bytes());
        feed(b"\x1e");
    }
    format!("{h:016x}")
}

fn cache_lookup(key: &str) -> Option<String> {
    let path = cache_file()?;
    let text = store_read(&path)?;
    let doc = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    doc.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn cache_store(key: &str, answer: &str) {
    let Some(path) = cache_file() else {
        return;
    };
    let mut doc = store_read(&path)
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&t).ok())
        .unwrap_or_default();
    while doc.len() >= 100 {
        let Some(first) = doc.keys().next().cloned() else {
            break;
        };
        doc.remove(&first);
    }
    doc.insert(
        key.to_string(),
        serde_json::Value::String(answer.to_string()),
    );
    let _ = store_write(&path, &serde_json::Value::Object(doc).to_string());
}

fn empty_blocks() -> ModelRc<Block> {
    ModelRc::from(Rc::new(VecModel::from(Vec::<Block>::new())))
}

fn sync_compare_models(ui: &AppWindow, models: &VecModel<ModelInfo>) {
    let rc = ui.get_compare_models();
    let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
        return;
    };
    let mut rows: Vec<CompareModel> = vm.iter().collect();
    rows.retain(|r| models.iter().any(|m| m.name == r.name));
    for m in models.iter() {
        if !rows.iter().any(|r| r.name == m.name) {
            rows.push(CompareModel {
                name: m.name.clone(),
                local: m.local,
                selected: false,
                status: 0,
                text: "".into(),
                blocks: empty_blocks(),
            });
        }
    }
    let count = rows.iter().filter(|r| r.selected).count();
    vm.set_vec(rows);
    ui.set_compare_selected_count(count as i32);
    update_compare_slots(ui);
}

fn compare_title_from(prompt: &str) -> String {
    let mut t = prompt.lines().next().unwrap_or("").trim().to_string();
    if t.chars().count() > 40 {
        t = t.chars().take(40).collect::<String>() + "…";
    }
    t
}

fn update_compare_slots(ui: &AppWindow) {
    let rc = ui.get_compare_models();
    let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
        return;
    };
    let names: Vec<String> = vm
        .iter()
        .filter(|r| r.selected)
        .map(|r| r.name.to_string())
        .collect();
    ui.set_compare_slot0(names.first().cloned().unwrap_or_default().into());
    ui.set_compare_slot1(names.get(1).cloned().unwrap_or_default().into());
}

fn reorder_compare_models(ui: &AppWindow) {
    let rc = ui.get_compare_models();
    let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
        return;
    };
    let rows: Vec<CompareModel> = vm.iter().collect();
    if rows.is_empty() {
        return;
    }
    let slot0 = ui.get_compare_slot0().to_string();
    let slot1 = ui.get_compare_slot1().to_string();
    let take =
        |name: &str, rest: &mut Vec<CompareModel>| -> Option<CompareModel> {
            if name.is_empty() {
                return None;
            }
            rest.iter()
                .position(|r| r.name == name)
                .map(|pos| rest.remove(pos))
        };
    let mut ordered: Vec<CompareModel> = Vec::with_capacity(rows.len());
    let mut rest = rows;
    if let Some(r) = take(&slot0, &mut rest) {
        ordered.push(r);
    }
    if let Some(r) = take(&slot1, &mut rest) {
        ordered.push(r);
    }
    ordered.extend(rest);
    let same = ordered.len() == vm.row_count()
        && ordered
            .iter()
            .zip(vm.iter())
            .all(|(a, b)| a.name == b.name);
    if !same {
        vm.set_vec(ordered);
    }
}

fn capture_compare_ui(ui: &AppWindow) -> (String, Vec<(String, i32, String)>) {
    let rc = ui.get_compare_models();
    let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
        return (String::new(), Vec::new());
    };
    let mut answers = Vec::new();
    for r in vm.iter() {
        if !r.selected {
            continue;
        }
        let status = if r.status == 1 { 0 } else { r.status };
        answers.push((r.name.to_string(), status, r.text.to_string()));
    }
    (ui.get_compare_prompt().to_string(), answers)
}

fn store_compare_state(chat: &mut CompareChat, ui: &AppWindow) {
    let (prompt, answers) = capture_compare_ui(ui);
    chat.prompt = prompt.clone();
    chat.answers = answers;
    chat.models = chat.answers.iter().map(|a| a.0.clone()).collect();
    if chat.title.is_empty() {
        let t = compare_title_from(&prompt);
        if !t.is_empty() {
            chat.title = t;
        }
    }
}

fn compare_all_answered(ui: &AppWindow) -> bool {
    let rc = ui.get_compare_models();
    let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
        return false;
    };
    let mut any = false;
    for i in 0..vm.row_count() {
        if let Some(row) = vm.row_data(i) {
            if !row.selected {
                continue;
            }
            any = true;
            if row.status != 2 && row.status != 3 {
                return false;
            }
        }
    }
    any
}

fn load_compare_into_ui(ui: &AppWindow, chat: &CompareChat, models: &VecModel<ModelInfo>) {
    sync_compare_models(ui, models);
    let rc = ui.get_compare_models();
    let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
        return;
    };
    for i in 0..vm.row_count() {
        if let Some(mut row) = vm.row_data(i) {
            let name = row.name.to_string();
            row.selected = chat.models.iter().any(|m| m == &name);
            match chat.answers.iter().find(|a| a.0 == name) {
                Some((_, status, text)) => {
                    row.status = *status;
                    row.text = text.clone().into();
                    row.blocks = if text.trim().is_empty() {
                        empty_blocks()
                    } else {
                        parse_markdown(text)
                    };
                }
                None => {
                    row.status = 0;
                    row.text = "".into();
                    row.blocks = empty_blocks();
                }
            }
            vm.set_row_data(i, row);
        }
    }
    ui.set_compare_prompt(chat.prompt.clone().into());
    ui.set_compare_verdict(chat.verdict);
    let count = vm.iter().filter(|r| r.selected).count();
    ui.set_compare_selected_count(count as i32);
    let slot0 = chat.models.first().cloned().unwrap_or_default();
    let slot1 = chat.models.get(1).cloned().unwrap_or_default();
    ui.set_compare_slot0(slot0.into());
    ui.set_compare_slot1(slot1.into());
    reorder_compare_models(ui);
    let answered = !chat.answers.is_empty()
        && chat.answers.iter().all(|a| a.1 == 2 || a.1 == 3)
        && chat.models.iter().all(|m| {
            chat.answers
                .iter()
                .any(|a| &a.0 == m && (a.1 == 2 || a.1 == 3))
        });
    ui.set_compare_answered(answered);
}

fn refresh_compare_list(ui: &AppWindow, chats: &[CompareChat]) {
    let rows: Vec<SidebarItem> = chats
        .iter()
        .enumerate()
        .map(|(i, c)| SidebarItem {
            kind: 9,
            title: c.title.clone().into(),
            index: i as i32,
            active: false.into(),
        })
        .collect();
    ui.set_compare_chats(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn reset_compare_view(ui: &AppWindow) {
    let rc = ui.get_compare_models();
    if let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() {
        for i in 0..vm.row_count() {
            if let Some(mut row) = vm.row_data(i) {
                row.selected = false;
                row.status = 0;
                row.text = "".into();
                row.blocks = empty_blocks();
                vm.set_row_data(i, row);
            }
        }
    }
    ui.set_compare_prompt("".into());
    ui.set_compare_selected_count(0);
    ui.set_compare_verdict(-1);
    ui.set_compare_answered(false);
    update_compare_slots(ui);
}

fn sort_models_by_favorite(models: &VecModel<ModelInfo>) {
    let rows: Vec<ModelInfo> = models.iter().collect();
    let sorted = rows.windows(2).all(|w| w[0].favorite || !w[1].favorite);
    if sorted {
        return;
    }
    let mut rows = rows;
    rows.sort_by_key(|m| !m.favorite);
    models.set_vec(rows);
}

fn refresh_ratings(ui: &AppWindow, models: &VecModel<ModelInfo>, settings: &AppSettings) {
    let mut rows: Vec<RatingEntry> = models
        .iter()
        .map(|m| RatingEntry {
            name: m.name.clone(),
            rating: settings.ratings.get(m.name.as_str()).copied().unwrap_or(0),
        })
        .collect();
    rows.sort_by(|a, b| b.rating.cmp(&a.rating));
    ui.set_rating_list(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn refresh_favorites(ui: &AppWindow, models: &VecModel<ModelInfo>, settings: &AppSettings) {
    let known: Vec<String> = models.iter().map(|m| m.name.to_string()).collect();
    let rows: Vec<slint::SharedString> = settings
        .favorites
        .iter()
        .filter(|n| known.iter().any(|k| k == *n))
        .map(|n| n.clone().into())
        .collect();
    ui.set_favorite_models(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn save_settings(s: &AppSettings) {
    let Some(path) = settings_file() else {
        return;
    };
    let prompts = |m: &PromptEntry| serde_json::json!({ "enabled": m.enabled, "text": m.text });
    let doc = serde_json::json!({
        "theme_id": s.theme_id,
        "lang_en": s.lang_en,
        "auto_scroll": s.auto_scroll,
        "open_last_chat": s.open_last_chat,
        "feat_projects": s.feat_projects,
        "feat_groups": s.feat_groups,
        "feat_assistant": s.feat_assistant,
        "feat_compare": s.feat_compare,
        "gen_temperature": s.gen_temperature,
        "gen_streaming": s.gen_streaming,
        "gen_hashing": s.gen_hashing,
        "assistant_model": s.assistant_model,
        "amp_enabled": s.amp_enabled,
        "amp_model": s.amp_model,
        "amp_prompt": s.amp_prompt,
        "amp_visible": s.amp_visible,
        "amp_streaming": s.amp_streaming,
        "voice_model": s.voice_model,
        "sys_default": prompts(&s.sys_default),
        "model_prompts": s
            .model_prompts
            .iter()
            .map(|(k, v)| (k.clone(), prompts(v)))
            .collect::<serde_json::Map<String, serde_json::Value>>(),
        "models": s
            .models
            .iter()
            .map(|m| serde_json::json!({
                "name": m.name,
                "id": m.id,
                "url": m.url,
                "key": m.key,
                "keys": m.keys,
                "key_index": m.key_index,
                "power": m.power,
                "manual": m.manual,
            }))
            .collect::<Vec<serde_json::Value>>(),
        "favorites": s.favorites,
        "ratings": s.ratings,
    });
    let _ = store_write(&path, &doc.to_string());
}

fn load_prompt(v: Option<&serde_json::Value>) -> PromptEntry {
    match v {
        Some(v) => PromptEntry {
            enabled: v.get("enabled").and_then(|e| e.as_bool()).unwrap_or(false),
            text: v
                .get("text")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string(),
        },
        None => PromptEntry {
            enabled: false,
            text: String::new(),
        },
    }
}

fn load_settings() -> AppSettings {
    let Some(path) = settings_file() else {
        return AppSettings::default();
    };
    let Some(text) = store_read(&path) else {
        return AppSettings::default();
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        return AppSettings::default();
    };
    let mut prompts = std::collections::BTreeMap::new();
    if let Some(map) = doc.get("model_prompts").and_then(|m| m.as_object()) {
        for (k, v) in map {
            prompts.insert(k.clone(), load_prompt(Some(v)));
        }
    }
    let mut models = Vec::new();
    if let Some(arr) = doc.get("models").and_then(|m| m.as_array()) {
        for m in arr {
            let name = m
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                continue;
            }
            let key = m
                .get("key")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut keys: Vec<String> = m
                .get("keys")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|k| k.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            if keys.is_empty() && !key.is_empty() {
                keys.push(key.clone());
            }
            let id = m
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| name.clone());
            models.push(StoredModel {
                name,
                id,
                url: m
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                key,
                keys,
                key_index: m
                    .get("key_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    .max(0) as usize,
                power: m
                    .get("power")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Средняя")
                    .to_string(),
                manual: m.get("manual").and_then(|v| v.as_bool()).unwrap_or(true),
            });
        }
    }
    AppSettings {
        theme_id: doc
            .get("theme_id")
            .and_then(|t| t.as_i64())
            .map(|v| if v == 7 {
                3
            } else if v == 6 {
                1
            } else if v == 1 {
                2
            } else {
                0
            })
            .unwrap_or_else(|| {
                if doc.get("theme_dark").and_then(|t| t.as_bool()).unwrap_or(true) {
                    0
                } else {
                    1
                }
            }),
        lang_en: doc.get("lang_en").and_then(|t| t.as_bool()).unwrap_or(false),
        auto_scroll: doc.get("auto_scroll").and_then(|t| t.as_bool()).unwrap_or(true),
        open_last_chat: doc
            .get("open_last_chat")
            .and_then(|t| t.as_bool())
            .unwrap_or(true),
        feat_projects: doc
            .get("feat_projects")
            .and_then(|t| t.as_bool())
            .unwrap_or(true),
        feat_groups: doc
            .get("feat_groups")
            .and_then(|t| t.as_bool())
            .unwrap_or(true),
        feat_assistant: doc
            .get("feat_assistant")
            .and_then(|t| t.as_bool())
            .unwrap_or(true),
        feat_compare: doc
            .get("feat_compare")
            .and_then(|t| t.as_bool())
            .unwrap_or(true),
        gen_temperature: doc
            .get("gen_temperature")
            .and_then(|t| t.as_f64())
            .map(|v| (v as f32).clamp(0.0, 2.0))
            .unwrap_or(0.7),
        gen_streaming: doc
            .get("gen_streaming")
            .and_then(|t| t.as_bool())
            .unwrap_or(false),
        gen_hashing: doc
            .get("gen_hashing")
            .and_then(|t| t.as_bool())
            .unwrap_or(false),
        assistant_model: doc
            .get("assistant_model")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        amp_enabled: doc.get("amp_enabled").and_then(|t| t.as_bool()).unwrap_or(false),
        amp_model: doc
            .get("amp_model")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        amp_prompt: {
            let p = doc
                .get("amp_prompt")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if p.is_empty() {
                AMP_PROMPT.to_string()
            } else {
                p
            }
        },
        amp_visible: doc.get("amp_visible").and_then(|t| t.as_bool()).unwrap_or(false),
        amp_streaming: doc.get("amp_streaming").and_then(|t| t.as_bool()).unwrap_or(false),
        voice_model: {
            let m = doc
                .get("voice_model")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if m.is_empty() {
                "whisper-1".to_string()
            } else {
                m
            }
        },
        sys_default: load_prompt(doc.get("sys_default")),
        model_prompts: prompts,
        models,
        favorites: doc
            .get("favorites")
            .and_then(|t| t.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        ratings: doc
            .get("ratings")
            .and_then(|t| t.as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_i64().map(|n| (k.clone(), n as i32)))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn sync_models_settings(vec_model: &VecModel<ModelInfo>, s: &mut AppSettings) {
    s.models = vec_model
        .iter()
        .map(|m| StoredModel {
            name: m.name.to_string(),
            id: m.id.to_string(),
            url: m.url.to_string(),
            key: m.key.to_string(),
            keys: m.keys.iter().map(|k| k.to_string()).collect(),
            key_index: m.key_index.max(0) as usize,
            power: m.power.to_string(),
            manual: m.manual,
        })
        .collect();
}

fn system_prompt_for(s: &AppSettings, model: &str) -> Option<String> {
    if let Some(p) = s.model_prompts.get(model) {
        if p.enabled && !p.text.trim().is_empty() {
            return Some(p.text.trim().to_string());
        }
    }
    let d = &s.sys_default;
    if d.enabled && !d.text.trim().is_empty() {
        Some(d.text.trim().to_string())
    } else {
        None
    }
}

fn with_system_prompt(history: &[(String, String)], sys: Option<&str>) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(history.len() + 1);
    if let Some(sp) = sys {
        if !sp.is_empty() {
            out.push(("system".to_string(), sp.to_string()));
        }
    }
    out.extend(history.iter().cloned());
    out
}

fn assistant_snapshot(s: &AppSettings) -> String {
    let mut out = String::new();
    out.push_str("## Текущие настройки Vireon\n\n");
    out.push_str(&format!(
        "- Тема: №{}; Язык интерфейса: {};\n", 
        s.theme_id,
        if s.lang_en { "английский" } else { "русский" }
    ));
    out.push_str(&format!(
        "- Функции: Проекты — {}, Групповые чаты — {}, Ассистент — {}, Сравнение моделей — {};\n",
        on_off(s.feat_projects),
        on_off(s.feat_groups),
        on_off(s.feat_assistant),
        on_off(s.feat_compare)
    ));
    out.push_str(&format!(
        "- Генерация: температура {}, потоковая печать — {}, хеширование — {};\n",
        s.gen_temperature,
        on_off(s.gen_streaming),
        on_off(s.gen_hashing)
    ));
    if s.models.is_empty() {
        out.push_str("- Подключённые модели: нет.\n");
    } else {
        out.push_str(&format!(
            "- Подключённые модели ({}):\n",
            s.models.len()
        ));
        for m in &s.models {
            out.push_str(&format!(
                "  - {} (ID: `{}`) — {}, адрес {}, мощность «{}», API-ключей: {};\n",
                m.name,
                m.id,
                if is_local_url(&m.url) { "локальная" } else { "облачная" },
                m.url,
                m.power,
                m.keys.len()
            ));
        }
    }
    out.push_str(&format!(
        "- Модель ассистента: {};\n",
        if s.assistant_model.is_empty() { "(не выбрана)" } else { &s.assistant_model }
    ));
    if s.amp_enabled {
        out.push_str(&format!(
            "- Усилитель промптов: включён, модель {};\n",
            if s.amp_model.is_empty() { "(не выбрана)" } else { &s.amp_model }
        ));
    } else {
        out.push_str("- Усилитель промптов: выключен.\n");
    }
    out.push_str("\nДанные хранятся в ~/.local/share/vireon/ (settings.json, sessions.json, groups.json, response_cache.json).\n");
    out
}

fn on_off(v: bool) -> &'static str {
    if v { "вкл" } else { "выкл" }
}


struct Palette {
    bg: slint::Color,
    surface: slint::Color,
    card: slint::Color,
    card_hover: slint::Color,
    stroke: slint::Color,
    stroke_soft: slint::Color,
    copper: slint::Color,
    copper_deep: slint::Color,
    copper_light: slint::Color,
    text: slint::Color,
    text_dim: slint::Color,
    text_faint: slint::Color,
    error: slint::Color,
    bg_grad_1: slint::Color,
    bg_grad_2: slint::Color,
    bg_grad_3: slint::Color,
    side_grad_1: slint::Color,
    side_grad_2: slint::Color,
    menu_bg: slint::Color,
    menu_border: slint::Color,
    hover_bg: slint::Color,
    chip_bg: slint::Color,
    chip_hover: slint::Color,
    code_bg: slint::Color,
    row_bg: slint::Color,
    row_hover: slint::Color,
    row_active: slint::Color,
    input_grad_1: slint::Color,
    input_grad_2: slint::Color,
    badge_bg: slint::Color,
    del_hover_bg: slint::Color,
    btn_grad_1: slint::Color,
    btn_grad_2: slint::Color,
    btn_grad_hover_1: slint::Color,
    btn_grad_hover_2: slint::Color,
    user_grad_1: slint::Color,
    user_grad_2: slint::Color,
    user_border: slint::Color,
    user_text: slint::Color,
    logo_grad_1: slint::Color,
    logo_grad_2: slint::Color,
    welcome_grad_1: slint::Color,
    welcome_grad_2: slint::Color,
    welcome_grad_3: slint::Color,
    copper_btn_text: slint::Color,
    mode_grad_1: slint::Color,
    mode_grad_2: slint::Color,
    mode_border: slint::Color,
    code_keyword: slint::Color,
    code_string: slint::Color,
    code_number: slint::Color,
    glow: slint::Color,
    glow_soft: slint::Color,
    glow_ring: slint::Color,
    glow_ring_0: slint::Color,
}

macro_rules! palette {
    ($($field:ident : ($($ch:expr),*)),+ $(,)?) => {
        Palette {
            $($field: slint::Color::from_argb_u8($($ch),*)),+
        }
    };
}

fn apply_palette(th: &Theme, p: &Palette) {
    th.set_bg(p.bg);
    th.set_surface(p.surface);
    th.set_card(p.card);
    th.set_card_hover(p.card_hover);
    th.set_stroke(p.stroke);
    th.set_stroke_soft(p.stroke_soft);
    th.set_copper(p.copper);
    th.set_copper_deep(p.copper_deep);
    th.set_copper_light(p.copper_light);
    th.set_text(p.text);
    th.set_text_dim(p.text_dim);
    th.set_text_faint(p.text_faint);
    th.set_error(p.error);
    th.set_bg_grad_1(p.bg_grad_1);
    th.set_bg_grad_2(p.bg_grad_2);
    th.set_bg_grad_3(p.bg_grad_3);
    th.set_side_grad_1(p.side_grad_1);
    th.set_side_grad_2(p.side_grad_2);
    th.set_menu_bg(p.menu_bg);
    th.set_menu_border(p.menu_border);
    th.set_hover_bg(p.hover_bg);
    th.set_chip_bg(p.chip_bg);
    th.set_chip_hover(p.chip_hover);
    th.set_code_bg(p.code_bg);
    th.set_row_bg(p.row_bg);
    th.set_row_hover(p.row_hover);
    th.set_row_active(p.row_active);
    th.set_input_grad_1(p.input_grad_1);
    th.set_input_grad_2(p.input_grad_2);
    th.set_badge_bg(p.badge_bg);
    th.set_del_hover_bg(p.del_hover_bg);
    th.set_btn_grad_1(p.btn_grad_1);
    th.set_btn_grad_2(p.btn_grad_2);
    th.set_btn_grad_hover_1(p.btn_grad_hover_1);
    th.set_btn_grad_hover_2(p.btn_grad_hover_2);
    th.set_user_grad_1(p.user_grad_1);
    th.set_user_grad_2(p.user_grad_2);
    th.set_user_border(p.user_border);
    th.set_user_text(p.user_text);
    th.set_logo_grad_1(p.logo_grad_1);
    th.set_logo_grad_2(p.logo_grad_2);
    th.set_welcome_grad_1(p.welcome_grad_1);
    th.set_welcome_grad_2(p.welcome_grad_2);
    th.set_welcome_grad_3(p.welcome_grad_3);
    th.set_copper_btn_text(p.copper_btn_text);
    th.set_mode_grad_1(p.mode_grad_1);
    th.set_mode_grad_2(p.mode_grad_2);
    th.set_mode_border(p.mode_border);
    th.set_code_keyword(p.code_keyword);
    th.set_code_string(p.code_string);
    th.set_code_number(p.code_number);
    th.set_glow(p.glow);
    th.set_glow_soft(p.glow_soft);
    th.set_glow_ring(p.glow_ring);
    th.set_glow_ring_0(p.glow_ring_0);
}

fn theme_pearl() -> Palette {
    palette! {
        bg: (0xFF,0x0d,0x12,0x1a), surface: (0xFF,0x11,0x17,0x21), card: (0xFF,0x16,0x1e,0x2b),
        card_hover: (0xFF,0x1c,0x26,0x35), stroke: (0xFF,0x2e,0x3d,0x52), stroke_soft: (0xFF,0x22,0x2e,0x40),
        copper: (0xFF,0x5f,0x9f,0xd9), copper_deep: (0xFF,0x2f,0x6e,0xa0), copper_light: (0xFF,0x9f,0xc8,0xe8),
        text: (0xFF,0xe4,0xec,0xf4), text_dim: (0xFF,0x93,0xa5,0xb8), text_faint: (0xFF,0x62,0x74,0x88),
        error: (0xFF,0xe0,0x76,0x6a), bg_grad_1: (0xFF,0x12,0x19,0x24), bg_grad_2: (0xFF,0x0d,0x12,0x1a),
        bg_grad_3: (0xFF,0x08,0x0c,0x12), side_grad_1: (0xFF,0x13,0x1a,0x26), side_grad_2: (0xFF,0x0f,0x15,0x1f),
        menu_bg: (0xFF,0x0c,0x11,0x19), menu_border: (0xFF,0x24,0x30,0x42), hover_bg: (0xFF,0x24,0x30,0x42),
        chip_bg: (0xFF,0x18,0x22,0x30), chip_hover: (0xFF,0x22,0x2f,0x42), code_bg: (0xFF,0x0a,0x0f,0x17),
        row_bg: (0xFF,0x11,0x18,0x24), row_hover: (0xFF,0x18,0x22,0x30), row_active: (0xFF,0x20,0x2c,0x3e),
        input_grad_1: (0xFF,0x17,0x20,0x2d), input_grad_2: (0xFF,0x12,0x19,0x24), badge_bg: (0x88,0x22,0x2f,0x42),
        del_hover_bg: (0xFF,0x3a,0x20,0x26), btn_grad_1: (0xFF,0x4f,0x9f,0xd9), btn_grad_2: (0xFF,0x2a,0x6c,0xa8),
        btn_grad_hover_1: (0xFF,0x5f,0xae,0xe8), btn_grad_hover_2: (0xFF,0x3a,0x7c,0xbc),
        user_grad_1: (0xFF,0x2e,0x5f,0x9a), user_grad_2: (0xFF,0x27,0x50,0x84), user_border: (0xFF,0x3a,0x72,0xb4),
        user_text: (0xFF,0xe6,0xf4,0xff), logo_grad_1: (0xFF,0x9f,0xc8,0xe8), logo_grad_2: (0xFF,0x4f,0x8f,0xc8),
        welcome_grad_1: (0xFF,0x9f,0xc8,0xe8), welcome_grad_2: (0xFF,0x5f,0x9f,0xd9), welcome_grad_3: (0xFF,0x3a,0x7c,0xbc),
        copper_btn_text: (0xFF,0xf2,0xfa,0xff), mode_grad_1: (0xFF,0x20,0x2a,0x3c), mode_grad_2: (0xFF,0x18,0x21,0x2e),
        mode_border: (0xFF,0x2e,0x3d,0x52), code_keyword: (0xFF,0x9f,0xc8,0xe8), code_string: (0xFF,0xa9,0xc1,0x78),
        code_number: (0xFF,0xe8,0xc0,0x7a),
        glow: (0x52,0x5f,0x9f,0xd9), glow_soft: (0x1a,0x5f,0x9f,0xd9),
        glow_ring: (0x38,0x5f,0x9f,0xd9), glow_ring_0: (0x00,0x5f,0x9f,0xd9)
    }
}

fn theme_pearl_light() -> Palette {
    palette! {
        bg: (0xFF,0xe8,0xed,0xf2), surface: (0xFF,0xec,0xf1,0xf5), card: (0xFF,0xf7,0xfa,0xfc),
        card_hover: (0xFF,0xea,0xef,0xf4), stroke: (0xFF,0xb3,0xc2,0xcf), stroke_soft: (0xFF,0xcd,0xd8,0xe0),
        copper: (0xFF,0x2f,0x7f,0xb8), copper_deep: (0xFF,0x25,0x6a,0x99), copper_light: (0xFF,0x25,0x6a,0x99),
        text: (0xFF,0x1e,0x2a,0x35), text_dim: (0xFF,0x55,0x67,0x7a), text_faint: (0xFF,0x82,0x92,0xa2),
        error: (0xFF,0xc2,0x54,0x3c), bg_grad_1: (0xFF,0xee,0xf2,0xf7), bg_grad_2: (0xFF,0xe8,0xed,0xf2),
        bg_grad_3: (0xFF,0xdf,0xe6,0xed), side_grad_1: (0xFF,0xf7,0xfa,0xfc), side_grad_2: (0xFF,0xee,0xf2,0xf7),
        menu_bg: (0xFF,0xdd,0xe5,0xec), menu_border: (0xFF,0xc5,0xd1,0xdb), hover_bg: (0xFF,0xd5,0xdf,0xe8),
        chip_bg: (0xFF,0xe2,0xea,0xf1), chip_hover: (0xFF,0xd3,0xde,0xe8), code_bg: (0xFF,0xf9,0xfb,0xfd),
        row_bg: (0xFF,0xe9,0xee,0xf4), row_hover: (0xFF,0xe0,0xe8,0xef), row_active: (0xFF,0xdf,0xe9,0xf2),
        input_grad_1: (0xFF,0xee,0xf2,0xf6), input_grad_2: (0xFF,0xe7,0xed,0xf2), badge_bg: (0xaa,0xaa,0xc3,0xd8),
        del_hover_bg: (0xFF,0xec,0xc8,0xc0), btn_grad_1: (0xFF,0x3f,0x93,0xcc), btn_grad_2: (0xFF,0x28,0x67,0x9c),
        btn_grad_hover_1: (0xFF,0x4f,0xa3,0xdc), btn_grad_hover_2: (0xFF,0x2f,0x76,0xac),
        user_grad_1: (0xFF,0x28,0x67,0x9c), user_grad_2: (0xFF,0x22,0x5a,0x88), user_border: (0xFF,0x2f,0x7f,0xb8),
        user_text: (0xFF,0xff,0xff,0xff), logo_grad_1: (0xFF,0x2f,0x7f,0xb8), logo_grad_2: (0xFF,0x1f,0x54,0x80),
        welcome_grad_1: (0xFF,0x2f,0x7f,0xb8), welcome_grad_2: (0xFF,0x28,0x67,0x9c), welcome_grad_3: (0xFF,0x1f,0x54,0x80),
        copper_btn_text: (0xFF,0xff,0xff,0xff), mode_grad_1: (0xFF,0xe6,0xec,0xf2), mode_grad_2: (0xFF,0xdb,0xe3,0xea),
        mode_border: (0xFF,0xc0,0xcd,0xd8), code_keyword: (0xFF,0x2f,0x7f,0xb8), code_string: (0xFF,0x5c,0x7a,0x3f),
        code_number: (0xFF,0x8a,0x63,0x20),
        glow: (0x52,0x2f,0x7f,0xb8), glow_soft: (0x1a,0x2f,0x7f,0xb8),
        glow_ring: (0x38,0x2f,0x7f,0xb8), glow_ring_0: (0x00,0x2f,0x7f,0xb8)
    }
}

fn theme_sakura() -> Palette {
    palette! {
        bg: (0xFF,0x1a,0x0f,0x15), surface: (0xFF,0x20,0x13,0x1a), card: (0xFF,0x28,0x18,0x20),
        card_hover: (0xFF,0x33,0x1f,0x2a), stroke: (0xFF,0x52,0x32,0x42), stroke_soft: (0xFF,0x3c,0x24,0x31),
        copper: (0xFF,0xe0,0x8b,0xb0), copper_deep: (0xFF,0xb0,0x4a,0x74), copper_light: (0xFF,0xf0,0xa8,0xc6),
        text: (0xFF,0xf5,0xe0,0xe8), text_dim: (0xFF,0xc0,0x9a,0xab), text_faint: (0xFF,0x8a,0x66,0x77),
        error: (0xFF,0xe0,0x7a,0x6a), bg_grad_1: (0xFF,0x21,0x13,0x1b), bg_grad_2: (0xFF,0x1a,0x0f,0x15),
        bg_grad_3: (0xFF,0x12,0x09,0x0e), side_grad_1: (0xFF,0x23,0x15,0x1d), side_grad_2: (0xFF,0x1c,0x11,0x17),
        menu_bg: (0xFF,0x17,0x0d,0x12), menu_border: (0xFF,0x3e,0x26,0x31), hover_bg: (0xFF,0x3e,0x26,0x31),
        chip_bg: (0xFF,0x2b,0x1a,0x22), chip_hover: (0xFF,0x3c,0x24,0x2e), code_bg: (0xFF,0x14,0x0b,0x10),
        row_bg: (0xFF,0x21,0x14,0x1a), row_hover: (0xFF,0x2c,0x1b,0x23), row_active: (0xFF,0x3a,0x23,0x2e),
        input_grad_1: (0xFF,0x2a,0x19,0x21), input_grad_2: (0xFF,0x21,0x13,0x1a), badge_bg: (0x88,0x3c,0x24,0x2e),
        del_hover_bg: (0xFF,0x3a,0x1d,0x24), btn_grad_1: (0xFF,0xe0,0x8b,0xb0), btn_grad_2: (0xFF,0xb4,0x50,0x7c),
        btn_grad_hover_1: (0xFF,0xf0,0x9b,0xc0), btn_grad_hover_2: (0xFF,0xc4,0x60,0x8c),
        user_grad_1: (0xFF,0xb4,0x50,0x7c), user_grad_2: (0xFF,0x9c,0x3f,0x64), user_border: (0xFF,0xd4,0x6a,0x94),
        user_text: (0xFF,0xff,0xf0,0xf6), logo_grad_1: (0xFF,0xf0,0xa8,0xc6), logo_grad_2: (0xFF,0xd4,0x70,0x9a),
        welcome_grad_1: (0xFF,0xf0,0xa8,0xc6), welcome_grad_2: (0xFF,0xe0,0x8b,0xb0), welcome_grad_3: (0xFF,0xc4,0x60,0x8c),
        copper_btn_text: (0xFF,0xff,0xf4,0xf8), mode_grad_1: (0xFF,0x3a,0x24,0x2e), mode_grad_2: (0xFF,0x2b,0x1a,0x22),
        mode_border: (0xFF,0x52,0x32,0x42), code_keyword: (0xFF,0xf0,0xa8,0xc6), code_string: (0xFF,0xa9,0xc1,0x78),
        code_number: (0xFF,0xe8,0xc0,0x7a),
        glow: (0x52,0xe0,0x8b,0xb0), glow_soft: (0x1a,0xe0,0x8b,0xb0),
        glow_ring: (0x38,0xe0,0x8b,0xb0), glow_ring_0: (0x00,0xe0,0x8b,0xb0)
    }
}

fn theme_sakura_light() -> Palette {
    palette! {
        bg: (0xFF,0xf7,0xed,0xf0), surface: (0xFF,0xf9,0xf0,0xf3), card: (0xFF,0xfd,0xf6,0xf8),
        card_hover: (0xFF,0xf5,0xe8,0xec), stroke: (0xFF,0xd4,0xb3,0xbf), stroke_soft: (0xFF,0xe6,0xcc,0xd4),
        copper: (0xFF,0xc2,0x57,0x7f), copper_deep: (0xFF,0xa8,0x44,0x6a), copper_light: (0xFF,0xa8,0x44,0x6a),
        text: (0xFF,0x3a,0x25,0x30), text_dim: (0xFF,0x8a,0x63,0x73), text_faint: (0xFF,0xab,0x8a,0x98),
        error: (0xFF,0xc2,0x54,0x3c), bg_grad_1: (0xFF,0xfa,0xf0,0xf3), bg_grad_2: (0xFF,0xf7,0xed,0xf0),
        bg_grad_3: (0xFF,0xf2,0xe2,0xe8), side_grad_1: (0xFF,0xfd,0xf6,0xf8), side_grad_2: (0xFF,0xf9,0xf0,0xf3),
        menu_bg: (0xFF,0xf0,0xdd,0xe4), menu_border: (0xFF,0xe0,0xc2,0xcc), hover_bg: (0xFF,0xec,0xd4,0xdd),
        chip_bg: (0xFF,0xf6,0xe4,0xea), chip_hover: (0xFF,0xee,0xd5,0xde), code_bg: (0xFF,0xfd,0xf8,0xfa),
        row_bg: (0xFF,0xf6,0xe8,0xed), row_hover: (0xFF,0xf0,0xdd,0xe5), row_active: (0xFF,0xf5,0xdf,0xe7),
        input_grad_1: (0xFF,0xf7,0xee,0xf1), input_grad_2: (0xFF,0xf2,0xe7,0xeb), badge_bg: (0xaa,0xd8,0xaa,0xbc),
        del_hover_bg: (0xFF,0xec,0xc0,0xc8), btn_grad_1: (0xFF,0xd4,0x70,0x9a), btn_grad_2: (0xFF,0xb0,0x4a,0x74),
        btn_grad_hover_1: (0xFF,0xe0,0x80,0xaa), btn_grad_hover_2: (0xFF,0xc0,0x5a,0x84),
        user_grad_1: (0xFF,0xb0,0x4a,0x74), user_grad_2: (0xFF,0x9c,0x3f,0x64), user_border: (0xFF,0xc2,0x57,0x7f),
        user_text: (0xFF,0xff,0xf2,0xf6), logo_grad_1: (0xFF,0xc2,0x57,0x7f), logo_grad_2: (0xFF,0x9c,0x3f,0x64),
        welcome_grad_1: (0xFF,0xc2,0x57,0x7f), welcome_grad_2: (0xFF,0xb0,0x4a,0x74), welcome_grad_3: (0xFF,0x9c,0x3f,0x64),
        copper_btn_text: (0xFF,0xff,0xf8,0xfa), mode_grad_1: (0xFF,0xf6,0xe4,0xea), mode_grad_2: (0xFF,0xee,0xd6,0xde),
        mode_border: (0xFF,0xdc,0xc0,0xcb), code_keyword: (0xFF,0xc2,0x57,0x7f), code_string: (0xFF,0x5c,0x7a,0x3f),
        code_number: (0xFF,0x8a,0x63,0x20),
        glow: (0x52,0xc2,0x57,0x7f), glow_soft: (0x1a,0xc2,0x57,0x7f),
        glow_ring: (0x38,0xc2,0x57,0x7f), glow_ring_0: (0x00,0xc2,0x57,0x7f)
    }
}

fn apply_theme(ui: &AppWindow, theme_id: i32) {
    let th = ui.global::<Theme>();
    let p = match theme_id {
        1 => theme_pearl_light(),
        2 => theme_sakura(),
        3 => theme_sakura_light(),
        _ => theme_pearl(),
    };
    apply_palette(&th, &p);
}


// ---------- Подсветка синтаксиса кода ----------

fn code_keyword(w: &str) -> bool {
    matches!(
        w,
        "fn" | "let" | "mut" | "pub" | "use" | "mod" | "struct" | "enum" | "impl" | "trait"
            | "const" | "static" | "match" | "if" | "else" | "for" | "while" | "loop" | "return"
            | "break" | "continue" | "def" | "class" | "lambda" | "import" | "from" | "as"
            | "pass" | "with" | "try" | "except" | "finally" | "raise" | "yield" | "async"
            | "await" | "function" | "var" | "new" | "extends" | "implements" | "package"
            | "interface" | "type" | "export" | "default" | "true" | "false" | "True" | "False"
            | "None" | "null" | "nil" | "void" | "int" | "float" | "double" | "bool" | "string"
            | "str" | "print" | "echo" | "end" | "do" | "then" | "elif" | "elseif" | "switch"
            | "case" | "in" | "of" | "not" | "and" | "or" | "is" | "self" | "this" | "super"
            | "public" | "private" | "protected" | "virtual" | "override" | "namespace"
            | "using" | "template" | "typedef" | "unsafe" | "move" | "where" | "val" | "fun"
            | "func" | "when" | "select" | "insert" | "update" | "delete"
    )
}

fn highlight_line(
    line: &str,
    hash_cmt: bool,
    dash_cmt: bool,
    angle_cmt: bool,
) -> Vec<CodeSpan> {
    let t = line.trim_start();
    let comment_line = (hash_cmt && t.starts_with('#'))
        || (dash_cmt && t.starts_with("--"))
        || (!hash_cmt && !dash_cmt && !angle_cmt && t.starts_with("//"))
        || (angle_cmt && t.starts_with("<!--"));
    if comment_line {
        return vec![CodeSpan {
            text: line.into(),
            kind: 3,
        }];
    }
    let chars: Vec<char> = line.chars().collect();
    let mut spans: Vec<CodeSpan> = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    let mut in_str: Option<char> = None;
    macro_rules! flush {
        ($kind:expr) => {
            if !buf.is_empty() {
                spans.push(CodeSpan {
                    text: buf.clone().into(),
                    kind: $kind,
                });
                buf.clear();
            }
        };
    }
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = in_str {
            buf.push(c);
            if c == q {
                in_str = None;
                flush!(2);
            }
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            flush!(0);
            in_str = Some(c);
            buf.push(c);
            i += 1;
            continue;
        }
        if (hash_cmt && c == '#')
            || (dash_cmt && c == '-' && chars.get(i + 1) == Some(&'-'))
            || (!hash_cmt && c == '/' && chars.get(i + 1) == Some(&'/'))
        {
            flush!(0);
            let rest: String = chars[i..].iter().collect();
            spans.push(CodeSpan {
                text: rest.into(),
                kind: 3,
            });
            return spans;
        }
        if c.is_alphanumeric() || c == '_' {
            flush!(0);
            let mut j = i;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                buf.push(chars[j]);
                j += 1;
            }
            let w = buf.clone();
            let kind = if code_keyword(&w) {
                1
            } else if !w.is_empty()
                && w.contains(|ch: char| ch.is_ascii_digit())
                && w.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
            {
                4
            } else {
                0
            };
            flush!(kind);
            i = j;
            continue;
        }
        buf.push(c);
        i += 1;
    }
    flush!(if in_str.is_some() { 2 } else { 0 });
    spans
}

fn highlight_code(code: &str, lang: &str) -> Vec<CodeLine> {
    let l = lang.trim().to_ascii_lowercase();
    let hash_cmt = matches!(
        l.as_str(),
        "python" | "py" | "python3" | "sh" | "bash" | "shell" | "zsh" | "ruby" | "rb" | "yaml"
            | "yml" | "toml" | "ini" | "cfg" | "conf" | "powershell" | "ps1" | "perl" | "pl"
            | "r" | "cmake"
    );
    let dash_cmt = l == "sql";
    let angle_cmt = matches!(
        l.as_str(),
        "html" | "htm" | "xml" | "svg" | "vue" | "svelte" | "md" | "markdown"
    );
    let mut out: Vec<CodeLine> = Vec::new();
    for line in code.split('\n') {
        let spans = highlight_line(line, hash_cmt, dash_cmt, angle_cmt);
        let kind = if spans.len() == 1 { spans[0].kind } else { 0 };
        let text: String = spans.iter().map(|s| s.text.as_str()).collect();
        out.push(CodeLine { text: text.into(), kind });
    }
    out
}

fn empty_code_lines() -> ModelRc<CodeLine> {
    ModelRc::from(Rc::new(VecModel::from(Vec::<CodeLine>::new())))
}

fn user_msg_blocks(text: &str, files: &[AttachedFile]) -> ModelRc<Block> {
    let mut blocks: Vec<Block> = files
        .iter()
        .map(|f| Block {
            kind: 4,
            text: f.name.clone().into(),
            lang: "".into(),
            filename: f.meta.clone().into(),
            code_lines: empty_code_lines(),
        })
        .collect();
    if !text.trim().is_empty() {
        blocks.push(Block {
            kind: 0,
            text: text.into(),
            lang: "".into(),
            filename: "".into(),
            code_lines: empty_code_lines(),
        });
    }
    ModelRc::from(Rc::new(VecModel::from(blocks)))
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;

    let models = Rc::new(VecModel::<ModelInfo>::default());
    ui.set_connected_models(ModelRc::from(models.clone()));
    let chat = Rc::new(VecModel::<ChatMsg>::default());
    ui.set_chat_history(ModelRc::from(chat.clone()));

    let loaded_groups = load_groups();
    let groups = Arc::new(Mutex::new(loaded_groups));
    let active_group = Rc::new(std::cell::Cell::new(-1i32));
    let compares = Arc::new(Mutex::new(load_compares()));
    let active_compare = Rc::new(std::cell::Cell::new(-1i32));
    let group_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let group_chat_model = Rc::new(VecModel::<GroupMsg>::default());
    ui.set_group_history(ModelRc::from(group_chat_model.clone()));
    let group_members_model = Rc::new(VecModel::<GroupMemberInfo>::default());
    ui.set_group_members(ModelRc::from(group_members_model.clone()));
    let group_check_model = Rc::new(VecModel::<GroupCheckModel>::default());
    ui.set_group_check_models(ModelRc::from(group_check_model.clone()));

    let (loaded_sessions, loaded_projects, loaded_active) = load_sessions();
    let sessions = Arc::new(Mutex::new(if loaded_sessions.is_empty() {
        vec![ChatSession {
            title: String::new(),
            messages: Vec::new(),
            project: String::new(),
        }]
    } else {
        loaded_sessions
    }));
    {
        let mut st = sessions.lock().unwrap();
        if !st.iter().any(|s| s.project == ASSISTANT_MARK) {
            st.push(ChatSession {
                title: ASSISTANT_TITLE.to_string(),
                messages: Vec::new(),
                project: ASSISTANT_MARK.to_string(),
            });
        }
    }
    let projects = Arc::new(Mutex::new(loaded_projects));
    let active = Rc::new(std::cell::Cell::new(
        loaded_active.min(sessions.lock().unwrap().len() - 1),
    ));
    {
        let cur = sessions.lock().unwrap()[active.get()].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_sidebar(&ui, &projects.lock().unwrap(), &sessions.lock().unwrap(), active.get(), &groups.lock().unwrap(), -1, false);
    }

    let app_settings = Arc::new(Mutex::new(load_settings()));
    {
        let s = app_settings.lock().unwrap().clone();
        LANG_EN.store(s.lang_en, std::sync::atomic::Ordering::SeqCst);
        apply_theme(&ui, s.theme_id);
        ui.global::<L10n>().set_en(s.lang_en);
        ui.set_theme_id(s.theme_id);
        ui.set_lang_en(s.lang_en);
        ui.set_opt_auto_scroll(s.auto_scroll);
        ui.set_opt_open_last(s.open_last_chat);
        ui.set_feat_projects(s.feat_projects);
        ui.set_feat_groups(s.feat_groups);
        ui.set_feat_assistant(s.feat_assistant);
        ui.set_feat_compare(s.feat_compare);
        ui.set_gen_temperature_text(format!("{}", s.gen_temperature).into());
        ui.set_gen_streaming(s.gen_streaming);
        ui.set_gen_hashing(s.gen_hashing);
        set_gen_options(s.gen_temperature, s.gen_hashing);
        ui.set_sys_prompt_default(s.sys_default.text.clone().into());
        ui.set_sys_prompt_default_on(s.sys_default.enabled);
        for m in &s.models {
            models.push(ModelInfo {
                name: m.name.clone().into(),
                id: m.id.clone().into(),
                power: m.power.clone().into(),
                url: m.url.clone().into(),
                key: m.key.clone().into(),
                keys: ModelRc::from(Rc::new(VecModel::from(
                    m.keys.iter().map(|k| k.clone().into()).collect::<Vec<slint::SharedString>>(),
                ))),
                key_index: m.key_index as i32,
                manual: m.manual,
                local: is_local_url(&m.url),
                prompt_set: s
                    .model_prompts
                    .get(&m.name)
                    .map(|p| p.enabled && !p.text.trim().is_empty())
                    .unwrap_or(false),
                favorite: s.favorites.iter().any(|f| f == &m.name),
            });
        }
        sort_models_by_favorite(&models);
        if let Some(first) = models.iter().next() {
            ui.set_selected_model(first.name.clone());
        }
        if s.assistant_model.is_empty() {
            if let Some(first) = models.iter().next() {
                ui.set_assistant_model(first.name.clone());
            }
        } else {
            ui.set_assistant_model(s.assistant_model.clone().into());
        }
        ui.set_amp_enabled(s.amp_enabled);
        if s.amp_model.is_empty() {
            if let Some(first) = models.iter().next() {
                ui.set_amp_model(first.name.clone());
            }
        } else {
            ui.set_amp_model(s.amp_model.clone().into());
        }
        ui.set_amp_prompt(s.amp_prompt.clone().into());
        ui.set_amp_visible(s.amp_visible);
        ui.set_amp_stream(s.amp_streaming);
        ui.set_voice_model(s.voice_model.clone().into());
        refresh_favorites(&ui, &models, &s);
        refresh_ratings(&ui, &models, &s);
        ui.set_compare_models(ModelRc::from(Rc::new(VecModel::<CompareModel>::default())));
    }
    if !ui.get_opt_open_last() {
        sessions.lock().unwrap().push(ChatSession {
            title: String::new(),
            messages: Vec::new(),
            project: String::new(),
        });
        let idx = sessions.lock().unwrap().len() - 1;
        active.set(idx);
        load_chat_into_ui(&ui, &sessions.lock().unwrap()[idx].clone());
        refresh_sidebar(&ui, &projects.lock().unwrap(), &sessions.lock().unwrap(), idx, &groups.lock().unwrap(), -1, false);
        save_sessions(&sessions.lock().unwrap(), &projects.lock().unwrap(), idx);
    }
    enforce_features(&ui, &sessions, &active);
    refresh_sidebar(
        &ui,
        &projects.lock().unwrap(),
        &sessions.lock().unwrap(),
        active.get(),
        &groups.lock().unwrap(),
        ui.get_active_group_index(),
        ui.get_group_mode(),
    );
    refresh_compare_list(&ui, &compares.lock().unwrap());

    let ui_weak = ui.as_weak();
    let sessions_new = sessions.clone();
    let projects_new = projects.clone();
    let active_new = active.clone();
    let groups_new = groups.clone();
    let active_group_new = active_group.clone();
    ui.on_new_chat(move || {
        let ui = ui_weak.upgrade().unwrap();
        active_group_new.set(-1);
        ui.set_group_mode(false);
        ui.set_compare_mode(false);
        ui.set_active_group_index(-1);
        sessions_new.lock().unwrap().push(ChatSession {
            title: String::new(),
            messages: Vec::new(),
            project: String::new(),
        });
        let idx = sessions_new.lock().unwrap().len() - 1;
        active_new.set(idx);
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        let cur = sessions_new.lock().unwrap()[idx].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_sidebar(&ui, &projects_new.lock().unwrap(), &sessions_new.lock().unwrap(), idx, &groups_new.lock().unwrap(), -1, false);
        save_sessions(&sessions_new.lock().unwrap(), &projects_new.lock().unwrap(), idx);
    });

    let ui_weak = ui.as_weak();
    let sessions_sel = sessions.clone();
    let projects_sel = projects.clone();
    let active_sel = active.clone();
    let groups_sel = groups.clone();
    let active_group_sel = active_group.clone();
    let groups_click = groups.clone();
    let active_group_click = active_group.clone();
    let models_click = models.clone();
    let compares_click = compares.clone();
    let active_compare_click = active_compare.clone();
    ui.on_sidebar_click(move |kind, index| {
        if kind == 6 {
            let ui = ui_weak.upgrade().unwrap();
            let rows: Vec<GroupCheckModel> = models_click
                .iter()
                .map(|m| GroupCheckModel {
                    name: m.name.clone(),
                    nick: friendly_model_name(&m.name).into(),
                    local: m.local,
                    checked: false,
                })
                .collect();
            ui.set_group_check_models(ModelRc::from(Rc::new(VecModel::from(rows))));
            ui.set_group_wizard_name("".into());
            ui.set_group_wizard_prompt("".into());
            ui.set_group_wizard_error("".into());
            ui.set_group_wizard_open(true);
            return;
        }
        if kind == 7 {
            if index < 0 {
                return;
            }
            let index = index as usize;
            let g = {
                let gs = groups_click.lock().unwrap();
                gs.get(index).cloned()
            };
            let Some(g) = g else { return };
            let ui = ui_weak.upgrade().unwrap();
            active_group_click.set(index as i32);
            ui.set_group_mode(true);
            ui.set_compare_mode(false);
            ui.set_active_group_index(index as i32);
            load_group_into_ui(&ui, &g);
            refresh_sidebar(
                &ui,
                &projects_sel.lock().unwrap(),
                &sessions_sel.lock().unwrap(),
                active_sel.get(),
                &groups_click.lock().unwrap(),
                index as i32,
                true,
            );
            return;
        }
        if kind == 8 || kind == 9 {
            let ui = ui_weak.upgrade().unwrap();
            sync_compare_models(&ui, &models_click);
            let target = {
                let mut cs = compares_click.lock().unwrap();
                let ai = active_compare_click.get();
                if ai >= 0 {
                    if let Some(chat) = cs.get_mut(ai as usize) {
                        store_compare_state(chat, &ui);
                    }
                }
                let target = if kind == 8 {
                    let (prompt, answers) = capture_compare_ui(&ui);
                    let selected: Vec<String> = answers.iter().map(|a| a.0.clone()).collect();
                    cs.push(CompareChat {
                        id: group_uid("c"),
                        title: String::new(),
                        prompt,
                        models: selected,
                        answers,
                        verdict: -1,
                    });
                    cs.len() - 1
                } else {
                    if index < 0 || index as usize >= cs.len() {
                        return;
                    }
                    index as usize
                };
                active_compare_click.set(target as i32);
                ui.set_active_compare_index(target as i32);
                save_compares(&cs);
                refresh_compare_list(&ui, &cs);
                target
            };
            let chat = compares_click.lock().unwrap()[target].clone();
            load_compare_into_ui(&ui, &chat, &models_click);
            ui.set_compare_mode(true);
            ui.set_group_mode(false);
            ui.set_active_group_index(-1);
            active_group_sel.set(-1);
            refresh_sidebar(
                &ui,
                &projects_sel.lock().unwrap(),
                &sessions_sel.lock().unwrap(),
                active_sel.get(),
                &groups_click.lock().unwrap(),
                -1,
                false,
            );
            return;
        }
        if index < 0 {
            return;
        }
        let index = index as usize;
        if kind == 0 {
            {
                let mut st = projects_sel.lock().unwrap();
                if let Some(p) = st.get_mut(index) {
                    p.expanded = !p.expanded;
                }
            }
            let ui = ui_weak.upgrade().unwrap();
            refresh_sidebar(
                &ui,
                &projects_sel.lock().unwrap(),
                &sessions_sel.lock().unwrap(),
                active_sel.get(),
                &groups_sel.lock().unwrap(),
                active_group_sel.get(),
                ui.get_group_mode(),
            );
            save_sessions(
                &sessions_sel.lock().unwrap(),
                &projects_sel.lock().unwrap(),
                active_sel.get(),
            );
            return;
        }
        if kind != 1 && kind != 2 && kind != 5 {
            return;
        }
        if index >= sessions_sel.lock().unwrap().len() {
            return;
        }
        let ui = ui_weak.upgrade().unwrap();
        active_group_sel.set(-1);
        ui.set_group_mode(false);
        ui.set_compare_mode(false);
        ui.set_active_group_index(-1);
        active_sel.set(index);
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        let cur = sessions_sel.lock().unwrap()[index].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_sidebar(
            &ui,
            &projects_sel.lock().unwrap(),
            &sessions_sel.lock().unwrap(),
            index,
            &groups_sel.lock().unwrap(),
            -1,
            false,
        );
        save_sessions(
            &sessions_sel.lock().unwrap(),
            &projects_sel.lock().unwrap(),
            index,
        );
    });

    let sessions_del = sessions.clone();
    let projects_del = projects.clone();
    let active_del = active.clone();
    let groups_del = groups.clone();
    let active_group_del = active_group.clone();
    let ui_weak_del = ui.as_weak();
    ui.on_delete_chat(move |kind, index| {
        if (kind != 1 && kind != 2) || index < 0 {
            return;
        }
        let index = index as usize;
        let mut st = sessions_del.lock().unwrap();
        if index >= st.len() {
            return;
        }
        st.remove(index);
        let new_active = if st.is_empty() {
            st.push(ChatSession {
                title: String::new(),
                messages: Vec::new(),
                project: String::new(),
            });
            0
        } else if index == active_del.get() {
            index.min(st.len() - 1)
        } else if active_del.get() > index {
            active_del.get() - 1
        } else {
            active_del.get()
        };
        drop(st);
        active_del.set(new_active);
        let ui = ui_weak_del.upgrade().unwrap();
        active_group_del.set(-1);
        ui.set_group_mode(false);
        ui.set_active_group_index(-1);
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        let cur = sessions_del.lock().unwrap()[new_active].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_sidebar(
            &ui,
            &projects_del.lock().unwrap(),
            &sessions_del.lock().unwrap(),
            new_active,
            &groups_del.lock().unwrap(),
            -1,
            false,
        );
        save_sessions(
            &sessions_del.lock().unwrap(),
            &projects_del.lock().unwrap(),
            new_active,
        );
    });

    let ui_weak = ui.as_weak();
    let sessions_pdel = sessions.clone();
    let projects_pdel = projects.clone();
    let active_pdel = active.clone();
    let groups_pdel = groups.clone();
    let active_group_pdel = active_group.clone();
    ui.on_delete_project(move |index| {
        if index < 0 {
            return;
        }
        let index = index as usize;
        let pname = {
            let mut pr = projects_pdel.lock().unwrap();
            if index >= pr.len() {
                return;
            }
            pr.remove(index).name
        };
        let new_active = {
            let mut st = sessions_pdel.lock().unwrap();
            let active_idx = active_pdel.get();
            let mut removed_before = 0usize;
            let mut removed_active = false;
            let mut kept: Vec<ChatSession> = Vec::new();
            for (i, s) in st.drain(..).enumerate() {
                if s.project == pname {
                    if i < active_idx {
                        removed_before += 1;
                    }
                    if i == active_idx {
                        removed_active = true;
                    }
                } else {
                    kept.push(s);
                }
            }
            if kept.is_empty() {
                kept.push(ChatSession {
                    title: String::new(),
                    messages: Vec::new(),
                    project: String::new(),
                });
            }
            *st = kept;
            let na = if removed_active {
                active_idx.saturating_sub(removed_before).min(st.len() - 1)
            } else {
                active_idx.saturating_sub(removed_before).min(st.len() - 1)
            };
            active_pdel.set(na);
            na
        };
        let ui = ui_weak.upgrade().unwrap();
        active_group_pdel.set(-1);
        ui.set_group_mode(false);
        ui.set_active_group_index(-1);
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        let cur = sessions_pdel.lock().unwrap()[new_active].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_sidebar(
            &ui,
            &projects_pdel.lock().unwrap(),
            &sessions_pdel.lock().unwrap(),
            new_active,
            &groups_pdel.lock().unwrap(),
            -1,
            false,
        );
        save_sessions(
            &sessions_pdel.lock().unwrap(),
            &projects_pdel.lock().unwrap(),
            new_active,
        );
    });

    let ui_weak = ui.as_weak();
    let sessions_pchat = sessions.clone();
    let projects_pchat = projects.clone();
    let active_pchat = active.clone();
    let groups_pchat = groups.clone();
    let active_group_pchat = active_group.clone();
    ui.on_new_project_chat(move |project_index| {
        if project_index < 0 {
            return;
        }
        let project_index = project_index as usize;
        let pname = {
            let st = projects_pchat.lock().unwrap();
            match st.get(project_index) {
                Some(p) => p.name.clone(),
                None => return,
            }
        };
        {
            let mut st = projects_pchat.lock().unwrap();
            if let Some(p) = st.get_mut(project_index) {
                p.expanded = true;
            }
        }
        let ui = ui_weak.upgrade().unwrap();
        sessions_pchat.lock().unwrap().push(ChatSession {
            title: String::new(),
            messages: Vec::new(),
            project: pname.clone(),
        });
        let idx = sessions_pchat.lock().unwrap().len() - 1;
        active_pchat.set(idx);
        active_group_pchat.set(-1);
        ui.set_group_mode(false);
        ui.set_active_group_index(-1);
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        load_chat_into_ui(
            &ui,
            &ChatSession { title: String::new(), messages: Vec::new(), project: pname.clone() },
        );
        refresh_sidebar(
            &ui,
            &projects_pchat.lock().unwrap(),
            &sessions_pchat.lock().unwrap(),
            idx,
            &groups_pchat.lock().unwrap(),
            -1,
            false,
        );
        save_sessions(
            &sessions_pchat.lock().unwrap(),
            &projects_pchat.lock().unwrap(),
            idx,
        );
    });

    let ui_weak = ui.as_weak();
    let projects_wiz = projects.clone();
    let sessions_wiz = sessions.clone();
    let active_wiz = active.clone();
    let groups_wiz = groups.clone();
    let active_group_wiz = active_group.clone();
    ui.on_pick_project_folder(move || {
        #[cfg(target_arch = "wasm32")]
        {
            return "".into();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            ask_dir_path()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
                .into()
        }
    });
    ui.on_pick_attach_file(move || {
        #[cfg(target_arch = "wasm32")]
        {
            return "".into();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
        let Some(path) = ask_open_file_path() else {
            return "".into();
        };
        const MAX_ATTACH: u64 = 200 * 1024;
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > MAX_ATTACH {
            return trf(
                "\n\n[Файл «{}» слишком большой — максимум 200 КБ]",
                "\n\n[File \"{}\" is too large — 200 KB max]",
                &[&name],
            )
            .into();
        }
        match std::fs::read_to_string(&path) {
            Ok(content) => trf(
                "\n\n[Файл: {}]\n{}",
                "\n\n[File: {}]\n{}",
                &[&name, &content],
            )
            .into(),
            Err(_) => trs("\n\n[Не удалось прочитать файл]", "\n\n[Could not read the file]").into(),
        }
        }
    });
    ui.on_wizard_advance(move || {
        let ui = ui_weak.upgrade().unwrap();
        let step = ui.get_wizard_step();
        let name = ui.get_wizard_name().trim().to_string();
        if step == 0 {
            if name.is_empty() {
                ui.set_wizard_error(trs("Укажите название проекта", "Specify the project name").into());
                return;
            }
            if projects_wiz.lock().unwrap().iter().any(|p| p.name == name) {
                ui.set_wizard_error(
                    trs("Проект с таким названием уже существует", "A project with this name already exists").into(),
                );
                return;
            }
            ui.set_wizard_error("".into());
            ui.set_wizard_step(1);
            return;
        }
        if step == 1 {
            ui.set_wizard_error("".into());
            ui.set_wizard_step(2);
            return;
        }
        let folder = ui.get_wizard_folder().trim().to_string();
        if !folder.is_empty() && !std::path::Path::new(&folder).is_dir() {
            ui.set_wizard_error(
                trs("Папка недоступна — проверьте путь", "Folder is unavailable — check the path").into(),
            );
            return;
        }
        let description = ui.get_wizard_description().to_string();
        let instructions = ui.get_wizard_instructions().to_string();
        projects_wiz.lock().unwrap().push(Project {
            name: name.clone(),
            description,
            instructions,
            folder,
            expanded: true,
        });
        let pidx = projects_wiz.lock().unwrap().len() - 1;
        let pname = projects_wiz.lock().unwrap()[pidx].name.clone();
        sessions_wiz.lock().unwrap().push(ChatSession {
            title: String::new(),
            messages: Vec::new(),
            project: pname.clone(),
        });
        let idx = sessions_wiz.lock().unwrap().len() - 1;
        active_wiz.set(idx);
        active_group_wiz.set(-1);
        ui.set_group_mode(false);
        ui.set_active_group_index(-1);
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        load_chat_into_ui(
            &ui,
            &ChatSession { title: String::new(), messages: Vec::new(), project: pname },
        );
        refresh_sidebar(&ui, &projects_wiz.lock().unwrap(), &sessions_wiz.lock().unwrap(), idx, &groups_wiz.lock().unwrap(), -1, false);
        save_sessions(&sessions_wiz.lock().unwrap(), &projects_wiz.lock().unwrap(), idx);
        ui.set_wizard_open(false);
        ui.set_wizard_step(0);
        ui.set_wizard_name("".into());
        ui.set_wizard_description("".into());
        ui.set_wizard_instructions("".into());
        ui.set_wizard_folder("".into());
        ui.set_wizard_error("".into());
    });

    let ui_weak = ui.as_weak();
    let models_add = models.clone();
    let settings_add = app_settings.clone();
    ui.on_add_model(move |name, id, url, key, power| {
        let ui = ui_weak.upgrade().unwrap();
        let name = name.trim().to_string();
        let mut mid = id.trim().to_string();
        let url = url.trim().to_string();
        if name.is_empty() || url.is_empty() {
            ui.set_settings_error(trs("Заполните название и адрес", "Fill in the name and address").into());
            return;
        }
        if mid.is_empty() {
            mid = name.clone();
        }
        if models_add.iter().any(|m| m.name.as_str() == name) {
            ui.set_settings_error(trs("Модель с таким названием уже подключена", "A model with this name is already connected").into());
            return;
        }
        if models_add.iter().any(|m| m.id.as_str() == mid) {
            ui.set_settings_error(trs("Модель с таким ID уже подключена", "A model with this ID is already connected").into());
            return;
        }
        ui.set_settings_error("".into());
        models_add.push(ModelInfo {
            name: name.clone().into(),
            id: mid.into(),
            power,
            url: url.clone().into(),
            key: key.trim().to_string().into(),
            keys: ModelRc::from(Rc::new(VecModel::from(vec![key.trim().to_string().into()]))),
            key_index: 0,
            manual: true,
            local: is_local_url(&url),
            prompt_set: false,
            favorite: false,
        });
        ui.set_selected_model(name.into());
        {
            let mut st = settings_add.lock().unwrap();
            sync_models_settings(&models_add, &mut st);
            save_settings(&st);
        }
        sync_compare_models(&ui, &models_add);
    });

    let models_power = models.clone();
    let settings_power = app_settings.clone();
    ui.on_set_model_power(move |index, power| {
        let model_rc = ModelRc::from(models_power.clone());
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>()
        else {
            return;
        };
        if index < 0 {
            return;
        }
        let index = index as usize;
        if index >= vec_model.row_count() {
            return;
        }
        let mut row = vec_model.row_data(index).unwrap();
        row.power = power;
        vec_model.set_row_data(index, row);
        {
            let mut st = settings_power.lock().unwrap();
            sync_models_settings(&models_power, &mut st);
            save_settings(&st);
        }
    });

    let ui_weak = ui.as_weak();
    let models_remove = models.clone();
    let settings_remove = app_settings.clone();
    ui.on_remove_model(move |index| {
        let ui = ui_weak.upgrade().unwrap();
        let model_rc = ModelRc::from(models_remove.clone());
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>()
        else {
            return;
        };
        if index < 0 {
            return;
        }
        let index = index as usize;
        if index >= vec_model.row_count() {
            return;
        }
        let removed = vec_model.remove(index);
        {
            let mut s = settings_remove.lock().unwrap();
            s.model_prompts.remove(removed.name.as_str());
            s.favorites.retain(|f| f != &removed.name.to_string());
            sync_models_settings(&models_remove, &mut s);
            save_settings(&s);
            refresh_favorites(&ui, &models_remove, &s);
        }
        sync_compare_models(&ui, &models_remove);
        if ui.get_selected_model() == removed.name {
            let next = vec_model
                .iter()
                .next()
                .map(|m| m.name)
                .unwrap_or_default();
            ui.set_selected_model(next);
        }
    });

    let ui_weak = ui.as_weak();
    let models_edit = models.clone();
    ui.on_edit_model(move |index| {
        let ui = ui_weak.upgrade().unwrap();
        let model_rc = ModelRc::from(models_edit.clone());
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>()
        else {
            return;
        };
        if index < 0 {
            return;
        }
        let Some(row) = vec_model.row_data(index as usize) else {
            return;
        };
        ui.set_model_edit_index(index);
        ui.set_model_edit_name(row.name.clone());
        ui.set_model_edit_id(row.id.clone());
        ui.set_model_edit_url(row.url.clone());
        ui.set_model_edit_active(row.key_index);
        let keys: Vec<slint::SharedString> = row.keys.iter().map(|k| k.clone()).collect();
        ui.set_model_edit_keys(ModelRc::from(Rc::new(VecModel::from(keys))));
        ui.set_model_edit_error("".into());
        ui.set_model_edit_open(true);
    });

    let ui_weak = ui.as_weak();
    let models_save = models.clone();
    let settings_save = app_settings.clone();
    let groups_edit = groups.clone();
    ui.on_save_model_edit(move |index, name, id, url| {
        let ui = ui_weak.upgrade().unwrap();
        let model_rc = ModelRc::from(models_save.clone());
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>()
        else {
            return;
        };
        if index < 0 || index as usize >= vec_model.row_count() {
            return;
        }
        let index = index as usize;
        let name = name.trim().to_string();
        let mut mid = id.trim().to_string();
        let url = url.trim().to_string();
        if name.is_empty() || url.is_empty() {
            ui.set_model_edit_error(
                trs("Заполните название и адрес", "Fill in the name and address").into(),
            );
            return;
        }
        if mid.is_empty() {
            mid = name.clone();
        }
        let mut row = vec_model.row_data(index).unwrap();
        let old_name = row.name.to_string();
        let old_id = row.id.to_string();
        if name != old_name && vec_model.iter().any(|m| m.name.as_str() == name) {
            ui.set_model_edit_error(
                trs("Модель с таким названием уже подключена", "A model with this name is already connected").into(),
            );
            return;
        }
        if mid != old_id && vec_model.iter().any(|m| m.id.as_str() == mid) {
            ui.set_model_edit_error(
                trs("Модель с таким ID уже подключена", "A model with this ID is already connected").into(),
            );
            return;
        }
        row.name = name.clone().into();
        row.id = mid.into();
        row.url = url.clone().into();
        row.local = is_local_url(&url);
        vec_model.set_row_data(index, row);
        if name != old_name {
            if ui.get_selected_model() == old_name {
                ui.set_selected_model(name.clone().into());
            }
            if ui.get_assistant_model() == old_name {
                ui.set_assistant_model(name.clone().into());
            }
            let mut st = settings_save.lock().unwrap();
            if let Some(p) = st.model_prompts.remove(old_name.as_str()) {
                st.model_prompts.insert(name.clone(), p);
            }
            if let Some(pos) = st.favorites.iter().position(|f| f == &old_name) {
                st.favorites[pos] = name.clone();
            }
            drop(st);
            {
                let mut gs = groups_edit.lock().unwrap();
                let mut changed = false;
                for g in gs.iter_mut() {
                    for mem in g.members.iter_mut() {
                        if mem.model == old_name {
                            mem.model = name.clone();
                            changed = true;
                        }
                    }
                }
                if changed {
                    save_groups(&gs);
                }
            }
        }
        {
            let mut st = settings_save.lock().unwrap();
            sync_models_settings(&models_save, &mut st);
            save_settings(&st);
        }
        refresh_favorites(&ui, &models_save, &settings_save.lock().unwrap());
        sync_compare_models(&ui, &models_save);
        ui.set_model_edit_error("".into());
        ui.set_model_edit_open(false);
    });

    let ui_weak = ui.as_weak();
    let models_keyadd = models.clone();
    let settings_keyadd = app_settings.clone();
    ui.on_add_model_key(move |index| {
        let ui = ui_weak.upgrade().unwrap();
        let model_rc = ModelRc::from(models_keyadd.clone());
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>()
        else {
            return;
        };
        if index < 0 || index as usize >= vec_model.row_count() {
            return;
        }
        let index = index as usize;
        let mut row = vec_model.row_data(index).unwrap();
        let mut keys: Vec<slint::SharedString> = row.keys.iter().map(|k| k.clone()).collect();
        keys.push("".into());
        row.keys = ModelRc::from(Rc::new(VecModel::from(keys.clone())));
        vec_model.set_row_data(index, row);
        ui.set_model_edit_keys(ModelRc::from(Rc::new(VecModel::from(keys))));
        let mut st = settings_keyadd.lock().unwrap();
        sync_models_settings(&models_keyadd, &mut st);
        save_settings(&st);
    });

    let ui_weak = ui.as_weak();
    let models_keyrm = models.clone();
    let settings_keyrm = app_settings.clone();
    ui.on_remove_model_key(move |index, key_idx| {
        let ui = ui_weak.upgrade().unwrap();
        let model_rc = ModelRc::from(models_keyrm.clone());
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>()
        else {
            return;
        };
        if index < 0 || key_idx < 0 {
            return;
        }
        let index = index as usize;
        let key_idx = key_idx as usize;
        if index >= vec_model.row_count() {
            return;
        }
        let mut row = vec_model.row_data(index).unwrap();
        let mut keys: Vec<slint::SharedString> = row.keys.iter().map(|k| k.clone()).collect();
        if key_idx >= keys.len() {
            return;
        }
        keys.remove(key_idx);
        let active = (row.key_index.max(0) as usize).min(keys.len().saturating_sub(1));
        row.key_index = active as i32;
        row.key = keys.get(active).cloned().unwrap_or_default();
        row.keys = ModelRc::from(Rc::new(VecModel::from(keys.clone())));
        vec_model.set_row_data(index, row);
        ui.set_model_edit_keys(ModelRc::from(Rc::new(VecModel::from(keys))));
        ui.set_model_edit_active(active as i32);
        let mut st = settings_keyrm.lock().unwrap();
        sync_models_settings(&models_keyrm, &mut st);
        save_settings(&st);
    });

    let models_keychg = models.clone();
    let settings_keychg = app_settings.clone();
    ui.on_change_model_key(move |index, key_idx, text| {
        let model_rc = ModelRc::from(models_keychg.clone());
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>()
        else {
            return;
        };
        if index < 0 || key_idx < 0 {
            return;
        }
        let index = index as usize;
        let key_idx = key_idx as usize;
        if index >= vec_model.row_count() {
            return;
        }
        let mut row = vec_model.row_data(index).unwrap();
        let mut keys: Vec<slint::SharedString> = row.keys.iter().map(|k| k.clone()).collect();
        if key_idx >= keys.len() {
            return;
        }
        keys[key_idx] = text.trim().into();
        if key_idx == row.key_index.max(0) as usize {
            row.key = keys[key_idx].clone();
        }
        row.keys = ModelRc::from(Rc::new(VecModel::from(keys)));
        vec_model.set_row_data(index, row);
        let mut st = settings_keychg.lock().unwrap();
        sync_models_settings(&models_keychg, &mut st);
        save_settings(&st);
    });

    let ui_weak = ui.as_weak();
    ui.on_download_file(move |filename, code| {
        let ui = ui_weak.upgrade().unwrap();
        let fname = sanitize_filename(&filename);
        if fname.is_empty() {
            ui.set_status(trs("Не удалось определить имя файла", "Could not determine the file name").into());
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            match web::download_file(&fname, code.as_str().as_bytes(), "text/plain; charset=utf-8") {
                Ok(()) => ui.set_status(
                    trf("Файл сохранён: {}", "File saved: {}", &[&fname]).into(),
                ),
                Err(e) => ui.set_status(trf("Ошибка сохранения: {}", "Save error: {}", &[&e]).into()),
            }
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            match ask_save_path(&fname) {
                Some(path) => match std::fs::write(&path, code.as_str()) {
                    Ok(_) => ui.set_status(
                        trf("Файл сохранён: {}", "File saved: {}", &[&path.display().to_string()]).into(),
                    ),
                    Err(e) => ui.set_status(trf("Ошибка сохранения: {}", "Save error: {}", &[&e.to_string()]).into()),
                },
                None => ui.set_status(trs("Сохранение отменено", "Save cancelled").into()),
            }
        }
    });

    let ui_weak = ui.as_weak();
    ui.on_attach_file(move || {
        #[cfg(target_arch = "wasm32")]
        {
            let ui_weak_a = ui_weak.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let Some(ui) = ui_weak_a.upgrade() else {
                    return;
                };
                let files = web::pick_files().await;
                if files.is_empty() {
                    ui.set_status(trs("Выбор файла отменён", "File selection cancelled").into());
                    return;
                }
                let mut added = 0usize;
                for (name, data) in files {
                    let ext = name
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_lowercase();
                    let size = data.len() as u64;
                    let size_str = human_size(size);
                    if let Some(mime) = is_image_ext(&ext) {
                        if size > 20 * 1024 * 1024 {
                            ui.set_status(
                                trf(
                                    "Изображение {} слишком большое (максимум 20 МБ)",
                                    "Image {} is too large (max 20 MB)",
                                    &[&name],
                                )
                                .into(),
                            );
                            continue;
                        }
                        let kind = mime.split('/').nth(1).unwrap_or(mime);
                        attachments().lock().unwrap().push(AttachedFile {
                            name: name.clone(),
                            meta: format!("{}, {}", kind, size_str),
                            text: None,
                            mime: Some(mime.to_string()),
                            data,
                        });
                        added += 1;
                    } else {
                        if size > 10 * 1024 * 1024 {
                            ui.set_status(
                                trf(
                                    "Файл {} слишком большой (максимум 10 МБ)",
                                    "File {} is too large (max 10 MB)",
                                    &[&name],
                                )
                                .into(),
                            );
                            continue;
                        }
                        let content = String::from_utf8_lossy(&data).to_string();
                        let text = format!("[Файл: {name}]\n```{ext}\n{content}\n```");
                        attachments().lock().unwrap().push(AttachedFile {
                            name: name.clone(),
                            meta: size_str.clone(),
                            text: Some(text),
                            mime: None,
                            data: Vec::new(),
                        });
                        added += 1;
                    }
                }
                refresh_attachments(&ui);
                if added > 0 {
                    ui.set_status(
                        trf(
                            "Вложений добавлено: {}",
                            "Attachments added: {}",
                            &[&added],
                        )
                        .into(),
                    );
                }
            });
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
        let ui = ui_weak.upgrade().unwrap();
        let paths = ask_open_paths();
        if paths.is_empty() {
            ui.set_status(trs("Выбор файла отменён", "File selection cancelled").into());
            return;
        }
        let mut added = 0usize;
        for path in paths {
            let meta = match std::fs::metadata(&path) {
                Ok(m) => m,
                Err(e) => {
                    ui.set_status(
                        trf(
                            "Не удалось прочитать файл: {}",
                            "Cannot read file: {}",
                            &[&e.to_string()],
                        )
                        .into(),
                    );
                    continue;
                }
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_string())
                .unwrap_or_default();
            let size_str = human_size(meta.len());
            if let Some(mime) = is_image_ext(&ext) {
                if meta.len() > 20 * 1024 * 1024 {
                    ui.set_status(
                        trf(
                            "Изображение {} слишком большое (максимум 20 МБ)",
                            "Image {} is too large (max 20 MB)",
                            &[&name],
                        )
                        .into(),
                    );
                    continue;
                }
                match std::fs::read(&path) {
                    Ok(data) => {
                        let kind = mime.split('/').nth(1).unwrap_or(mime);
                        attachments().lock().unwrap().push(AttachedFile {
                            name: name.clone(),
                            meta: format!("{}, {}", kind, size_str),
                            text: None,
                            mime: Some(mime.to_string()),
                            data,
                        });
                        added += 1;
                    }
                    Err(e) => {
                        ui.set_status(
                            trf(
                                "Не удалось прочитать файл: {}",
                                "Cannot read file: {}",
                                &[&e.to_string()],
                            )
                            .into(),
                        );
                    }
                }
            } else {
                if meta.len() > 10 * 1024 * 1024 {
                    ui.set_status(
                        trf(
                            "Файл {} слишком большой (максимум 10 МБ)",
                            "File {} is too large (max 10 MB)",
                            &[&name],
                        )
                        .into(),
                    );
                    continue;
                }
                match std::fs::read_to_string(&path) {
                    Ok(content) => {
                        let text = format!("[Файл: {name}]\n```{ext}\n{content}\n```");
                        attachments().lock().unwrap().push(AttachedFile {
                            name: name.clone(),
                            meta: size_str.clone(),
                            text: Some(text),
                            mime: None,
                            data: Vec::new(),
                        });
                        added += 1;
                    }
                    Err(_) => {
                        attachments().lock().unwrap().push(AttachedFile {
                            name: name.clone(),
                            meta: trf("бинарный, {}", "binary, {}", &[&size_str])
                                .to_string(),
                            text: Some(format!(
                                "[Файл: {name} — бинарный, {size_str}, содержимое не вставлено]"
                            )),
                            mime: None,
                            data: Vec::new(),
                        });
                        added += 1;
                    }
                }
            }
        }
        refresh_attachments(&ui);
        if added > 0 {
            ui.set_status(
                trf(
                    "Вложений добавлено: {}",
                    "Attachments added: {}",
                    &[&added],
                )
                .into(),
            );
        }
        }
    });

    let ui_weak = ui.as_weak();
    ui.on_remove_attachment(move |index| {
        let ui = ui_weak.upgrade().unwrap();
        let idx = index as usize;
        let mut files = attachments().lock().unwrap();
        if idx < files.len() {
            files.remove(idx);
        }
        drop(files);
        refresh_attachments(&ui);
    });

    let ui_weak = ui.as_weak();
    #[cfg(not(target_arch = "wasm32"))]
    let models_voice = models.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let settings_voice = app_settings.clone();
    ui.on_toggle_voice(move || {
        let ui = ui_weak.upgrade().unwrap();
        #[cfg(target_arch = "wasm32")]
        {
            ui.set_status(trs(
                "Голосовой ввод недоступен в веб-версии",
                "Voice input is unavailable in the web version",
            )
            .into());
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
        let mut guard = voice_state().lock().unwrap();
        if let Some(rec) = guard.take() {
            rec.stop.store(true, Ordering::Relaxed);
            drop(rec.stream);
            return;
        }
        let selected = ui.get_selected_model().to_string();
        let Some(m) = models_voice.iter().find(|m| m.name.as_str() == selected) else {
            ui.set_status(
                trs("Модель не подключена — добавьте её в настройках", "No model connected — add one in Settings").into(),
            );
            return;
        };
        let cfg = ModelCfg::from_info(&m);
        let endpoint = normalize_audio_endpoint(&cfg.url);
        let key = cfg.key.clone();
        let stt_model = settings_voice.lock().unwrap().voice_model.clone();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let wav_path = std::env::temp_dir().join(format!("vireon_voice_{ts}.wav"));
        let _ = std::fs::remove_file(&wav_path);
        match start_voice_recording() {
            Ok((stream, samples, rate, channels)) => {
                let stop = Arc::new(AtomicBool::new(false));
                *guard = Some(VoiceRec {
                    stream,
                    stop: stop.clone(),
                });
                drop(guard);
                ui.set_voice_recording(true);
                ui.set_status(
                    trs(
                        "🎙 Запись голоса… Нажмите на микрофон ещё раз для остановки",
                        "🎙 Recording… Tap the mic again to stop",
                    )
                    .into(),
                );
                let ui_weak_v = ui_weak.clone();
                spawn_bg(move || {
                    let mut timed_out = true;
                    for _ in 0..240 {
                        thread::sleep(Duration::from_millis(500));
                        if stop.load(Ordering::Relaxed) {
                            timed_out = false;
                            break;
                        }
                    }
                    if timed_out {
                        if let Some(rec) = voice_state().lock().unwrap().take() {
                            rec.stop.store(true, Ordering::Relaxed);
                            drop(rec.stream);
                        }
                    }
                    let raw = samples.lock().unwrap().clone();
                    let mono = mono_resample(&raw, channels, rate);
                    let recognized: Result<String, String> = if mono.len() < 1600 {
                        Err(trs(
                            "Запись слишком короткая — скажите чуть больше",
                            "Recording is too short — say a bit more",
                        )
                        .to_string())
                    } else {
                        let _ = write_wav(&wav_path, &mono, 16000);
                        let ui_weak_s = ui_weak_v.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = ui_weak_s.upgrade() {
                                ui.set_status(
                                    trs("Распознавание голоса…", "Transcribing voice…").into(),
                                );
                            }
                        });
                        match ensure_whisper_model(&mut |msg| {
                            let ui_weak_p = ui_weak_v.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_weak_p.upgrade() {
                                    ui.set_status(msg.into());
                                }
                            });
                        })
                        .and_then(|model_path| transcribe_local(&model_path, &mono))
                        {
                            Ok(text) => Ok(text),
                            Err(local_err) => {
                                match request_transcription(&endpoint, &key, &stt_model, &wav_path)
                                {
                                    Ok(text) => Ok(text),
                                    Err(api_err) => {
                                        Err(format!("{local_err} · API: {api_err}"))
                                    }
                                }
                            }
                        }
                    };
                    let _ = std::fs::remove_file(&wav_path);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui_weak_v.upgrade() {
                            ui.set_voice_recording(false);
                            match recognized {
                                Ok(text) => {
                                    let mut draft = ui.get_draft_text().to_string();
                                    if !draft.is_empty() {
                                        draft.push_str("\n\n");
                                    }
                                    draft.push_str(&text);
                                    ui.set_draft_text(draft.into());
                                    ui.set_status(
                                        if timed_out {
                                            trs(
                                                "Голос распознан (лимит 2 мин) — текст в поле ввода",
                                                "Voice recognized (2 min limit) — text is in the input",
                                            )
                                            .into()
                                        } else {
                                            trs(
                                                "Голос распознан — текст в поле ввода",
                                                "Voice recognized — text is in the input",
                                            )
                                            .into()
                                        },
                                    );
                                }
                                Err(e) => {
                                    ui.set_status(
                                        trf("Ошибка распознавания: {}", "Transcription error: {}", &[&e]).into(),
                                    );
                                }
                            }
                        }
                    });
                });
            }
            Err(e) => {
                ui.set_status(
                    trf(
                        "Не удалось начать запись: {}",
                        "Cannot start recording: {}",
                        &[&e],
                    )
                    .into(),
                );
            }
        }
        }
    });

    let ui_weak = ui.as_weak();
    let models_refresh = models.clone();
    let settings_refresh = app_settings.clone();
    ui.on_refresh_models(move |url_in, key_in| {
        let ui = ui_weak.upgrade().unwrap();
        let mut url = url_in.trim().to_string();
        let mut key = key_in.trim().to_string();
        if url.is_empty() {
            for m in models_refresh.iter() {
                if !m.url.is_empty() {
                    url = m.url.to_string();
                    key = m.key.to_string();
                    break;
                }
            }
        }
        if url.is_empty() {
            ui.set_settings_error(trs("Укажите адрес провайдера или подключите модель", "Specify the provider address or connect a model").into());
            return;
        }
        ui.set_settings_error("".into());
        ui.set_settings_status(trs("Загрузка списка моделей...", "Loading model list...").into());
        let ui_weak2 = ui_weak.clone();
        let url_c = url.clone();
        let key_c = key.clone();
        let settings_models = settings_refresh.clone();
        spawn_bg(move || {
            let result = fetch_models(&url, &key);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak2.upgrade() {
                    match result {
                        Ok(list) => {
                            let model_rc = ui.get_connected_models();
                            let Some(vec_model) =
                                model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>()
                            else {
                                return;
                            };
                            let manual: Vec<ModelInfo> =
                                vec_model.iter().filter(|m| m.manual).collect();
                            let mut rows = manual.clone();
                            for id in &list {
                                if rows.iter().any(|m| m.id.as_str() == id.as_str()) {
                                    continue;
                                }
                                rows.push(ModelInfo {
                                    name: id.clone().into(),
                                    id: id.clone().into(),
                                    power: "Средняя".into(),
                                    url: url_c.clone().into(),
                                    key: key_c.clone().into(),
                                    keys: ModelRc::from(Rc::new(VecModel::from(vec![key_c.clone().into()]))),
                                    key_index: 0,
                                    manual: false,
                                    local: is_local_url(&url_c),
                                    prompt_set: settings_models
                                        .lock()
                                        .unwrap()
                                        .model_prompts
                                        .get(id.as_str())
                                        .map(|p| p.enabled && !p.text.trim().is_empty())
                                        .unwrap_or(false),
                                    favorite: settings_models
                                        .lock()
                                        .unwrap()
                                        .favorites
                                        .iter()
                                        .any(|f| f == id.as_str()),
                                });
                            }
                            let added = rows.len() - manual.len();
                            vec_model.set_vec(rows);
                            {
                                let mut st = settings_models.lock().unwrap();
                                sync_models_settings(&vec_model, &mut st);
                                save_settings(&st);
                            }
                            refresh_favorites(&ui, &vec_model, &settings_models.lock().unwrap());
                            sync_compare_models(&ui, &vec_model);
                            ui.set_settings_status(
                                trf(
                                    "Найдено моделей: {} (всего: {})",
                                    "Found {} models (total: {})",
                                    &[&added.to_string(), &vec_model.row_count().to_string()],
                                )
                                .into(),
                            );
                            if ui.get_selected_model().is_empty() {
                                if let Some(first) = vec_model.iter().next() {
                                    ui.set_selected_model(first.name.clone());
                                }
                            }
                        }
                        Err(e) => {
                            ui.set_settings_status("".into());
                            ui.set_settings_error(trf("Ошибка: {}", "Error: {}", &[&e]).into());
                        }
                    }
                }
            });
        });
    });

    let ui_weak = ui.as_weak();
    let models_fav = models.clone();
    let settings_fav = app_settings.clone();
    ui.on_toggle_favorite(move |name| {
        let ui = ui_weak.upgrade().unwrap();
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        {
            let mut st = settings_fav.lock().unwrap();
            if let Some(pos) = st.favorites.iter().position(|f| f == &name) {
                st.favorites.remove(pos);
            } else if models_fav.iter().any(|m| m.name.as_str() == name) {
                st.favorites.push(name.clone());
            } else {
                return;
            }
            save_settings(&st);
        }
        {
            let st = settings_fav.lock().unwrap();
            refresh_favorites(&ui, &models_fav, &st);
            let favs = st.favorites.clone();
            drop(st);
            let model_rc = ModelRc::from(models_fav.clone());
            if let Some(vm) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>() {
                for i in 0..vm.row_count() {
                    if let Some(mut row) = vm.row_data(i) {
                        let now = favs.iter().any(|f| f == &row.name.to_string());
                        if row.favorite != now {
                            row.favorite = now;
                            vm.set_row_data(i, row);
                        }
                    }
                }
                sort_models_by_favorite(vm);
            }
        }
    });

    let ui_weak = ui.as_weak();
    ui.on_compare_pick_model(move |slot, index| {
        let ui = ui_weak.upgrade().unwrap();
        if ui.get_compare_busy() {
            return;
        }
        let rc = ui.get_compare_models();
        let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
            return;
        };
        if index < 0 || index as usize >= vm.row_count() {
            return;
        }
        let picked = vm
            .row_data(index as usize)
            .map(|r| r.name.to_string())
            .unwrap_or_default();
        let selected: Vec<String> = vm
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.name.to_string())
            .collect();
        let mut first = selected.first().cloned().unwrap_or_default();
        let mut second = selected.get(1).cloned().unwrap_or_default();
        if slot == 0 {
            first = picked.clone();
            if second == picked {
                second.clear();
            }
        } else {
            second = picked.clone();
            if first == picked {
                first.clear();
            }
        }
        for i in 0..vm.row_count() {
            if let Some(mut row) = vm.row_data(i) {
                let name = row.name.to_string();
                let now = name == first || name == second;
                if row.selected != now {
                    row.selected = now;
                    vm.set_row_data(i, row);
                }
            }
        }
        ui.set_compare_slot0(first.into());
        ui.set_compare_slot1(second.into());
        let count = vm.iter().filter(|r| r.selected).count();
        ui.set_compare_selected_count(count as i32);
        reorder_compare_models(&ui);
    });

    let ui_weak = ui.as_weak();
    let models_cmp_send = models.clone();
    let settings_cmp_send = app_settings.clone();
    let compares_cmp_send = compares.clone();
    let active_compare_send = active_compare.clone();
    ui.on_compare_send(move |text| {
        let ui = ui_weak.upgrade().unwrap();
        let text = text.trim().to_string();
        if text.is_empty() || ui.get_compare_busy() {
            return;
        }
        let rc = ui.get_compare_models();
        let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
            return;
        };
        let mut targets: Vec<(usize, ModelCfg)> = Vec::new();
        for i in 0..vm.row_count() {
            if let Some(row) = vm.row_data(i) {
                if !row.selected {
                    continue;
                }
                if let Some(m) = models_cmp_send.iter().find(|m| m.name == row.name) {
                    targets.push((i, ModelCfg::from_info(&m)));
                }
            }
        }
        if targets.is_empty() {
            return;
        }
        for i in 0..vm.row_count() {
            if let Some(mut row) = vm.row_data(i) {
                if row.selected {
                    row.status = 1;
                    row.blocks = empty_blocks();
                    vm.set_row_data(i, row);
                }
            }
        }
        ui.set_compare_prompt(text.clone().into());
        ui.set_compare_busy(true);
        ui.set_status("".into());
        ui.set_compare_verdict(-1);
        ui.set_compare_answered(false);
        let chat_idx = ui.get_active_compare_index();
        {
            let mut cs = compares_cmp_send.lock().unwrap();
            let ai = active_compare_send.get();
            if ai >= 0 {
                if let Some(chat) = cs.get_mut(ai as usize) {
                    chat.prompt = text.clone();
                    if chat.title.is_empty() {
                        let t = compare_title_from(&text);
                        if !t.is_empty() {
                            chat.title = t;
                        }
                    }
                    chat.models = targets.iter().map(|(_, c)| c.name.clone()).collect();
                    chat.answers = Vec::new();
                    chat.verdict = -1;
                    save_compares(&cs);
                    refresh_compare_list(&ui, &cs);
                }
            }
        }
        let total = targets.len();
        let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for (idx, cfg) in targets {
            let ui_w = ui_weak.clone();
            let done_c = done.clone();
            let compares_res = compares_cmp_send.clone();
            let sysp = system_prompt_for(&settings_cmp_send.lock().unwrap(), &cfg.name);
            let msgs = with_system_prompt(&[("user".to_string(), text.clone())], sysp.as_deref());
            spawn_bg(move || {
                let result = request_chat_keys(&cfg, &msgs, &[], &mut |_, _| {});
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = ui_w.upgrade() else { return };
                    let rc = ui.get_compare_models();
                    let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
                        return;
                    };
                    if let Some(mut row) = vm.row_data(idx) {
                        let (status, answer_text) = match &result {
                            Ok(answer) => (2, answer.clone()),
                            Err(e) => (
                                3,
                                format!(
                                    "{} {}",
                                    trs("Ошибка запроса:", "Request error:"),
                                    e
                                ),
                            ),
                        };
                        let row_name = row.name.to_string();
                        row.status = status;
                        row.text = answer_text.clone().into();
                        row.blocks = parse_markdown(&answer_text);
                        vm.set_row_data(idx, row);
                        if chat_idx >= 0 {
                            let mut cs = compares_res.lock().unwrap();
                            if let Some(chat) = cs.get_mut(chat_idx as usize) {
                                if let Some(pos) = chat.answers.iter().position(|a| a.0 == row_name) {
                                    chat.answers[pos] = (row_name, status, answer_text);
                                } else {
                                    chat.answers.push((row_name, status, answer_text));
                                }
                                save_compares(&cs);
                            }
                        }
                    }
                    let d = done_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    if d >= total {
                        ui.set_compare_busy(false);
                        let ans = compare_all_answered(&ui);
                        ui.set_compare_answered(ans);
                    }
                });
            });
        }
    });

    let ui_weak = ui.as_weak();
    let compares_clear = compares.clone();
    let active_compare_clear = active_compare.clone();
    ui.on_compare_clear(move || {
        let ui = ui_weak.upgrade().unwrap();
        if ui.get_compare_busy() {
            return;
        }
        let rc = ui.get_compare_models();
        let Some(vm) = rc.as_any().downcast_ref::<VecModel<CompareModel>>() else {
            return;
        };
        for i in 0..vm.row_count() {
            if let Some(mut row) = vm.row_data(i) {
                row.status = 0;
                row.text = "".into();
                row.blocks = empty_blocks();
                vm.set_row_data(i, row);
            }
        }
        ui.set_compare_prompt("".into());
        ui.set_compare_verdict(-1);
        ui.set_compare_answered(false);
        let ai = active_compare_clear.get();
        if ai >= 0 {
            let mut cs = compares_clear.lock().unwrap();
            if let Some(chat) = cs.get_mut(ai as usize) {
                chat.prompt = String::new();
                chat.answers = Vec::new();
                chat.verdict = -1;
                save_compares(&cs);
                refresh_compare_list(&ui, &cs);
            }
        }
    });

    let ui_weak = ui.as_weak();
    let compares_verdict = compares.clone();
    let active_compare_verdict = active_compare.clone();
    let settings_verdict = app_settings.clone();
    let models_verdict = models.clone();
    ui.on_compare_set_verdict(move |verdict| {
        let ui = ui_weak.upgrade().unwrap();
        if ui.get_compare_busy()
            || !ui.get_compare_answered()
            || !(0..=3).contains(&verdict)
        {
            return;
        }
        let prev = ui.get_compare_verdict();
        let next = if prev == verdict { -1 } else { verdict };
        ui.set_compare_verdict(next);
        let ai = active_compare_verdict.get();
        if ai >= 0 {
            let mut cs = compares_verdict.lock().unwrap();
            if let Some(chat) = cs.get_mut(ai as usize) {
                chat.verdict = next;
                save_compares(&cs);
            }
        }
        let name_a = ui.get_compare_slot0().to_string();
        let name_b = ui.get_compare_slot1().to_string();
        if name_a.is_empty()
            || name_b.is_empty()
            || name_a == name_b
        {
            return;
        }
        let undo = match prev {
            0 => (-1, 1),
            1 => (-1, -1),
            2 => (1, 1),
            3 => (1, -1),
            _ => (0, 0),
        };
        let apply = match next {
            0 => (1, -1),
            1 => (1, 1),
            2 => (-1, -1),
            3 => (-1, 1),
            _ => (0, 0),
        };
        let d0 = undo.0 + apply.0;
        let d1 = undo.1 + apply.1;
        if d0 == 0 && d1 == 0 {
            return;
        }
        let mut st = settings_verdict.lock().unwrap();
        *st.ratings.entry(name_a).or_insert(0) += d0;
        *st.ratings.entry(name_b).or_insert(0) += d1;
        save_settings(&st);
        refresh_ratings(&ui, &models_verdict, &st);
    });

    let ui_weak = ui.as_weak();
    let compares_delc = compares.clone();
    let active_compare_delc = active_compare.clone();
    ui.on_delete_compare_chat(move |index| {
        if index < 0 {
            return;
        }
        let ui = ui_weak.upgrade().unwrap();
        let index = index as usize;
        let mut cs = compares_delc.lock().unwrap();
        if index >= cs.len() {
            return;
        }
        cs.remove(index);
        let ai = active_compare_delc.get();
        if ai == index as i32 {
            active_compare_delc.set(-1);
            ui.set_active_compare_index(-1);
            ui.set_compare_mode(false);
            reset_compare_view(&ui);
        } else if ai > index as i32 {
            active_compare_delc.set(ai - 1);
            ui.set_active_compare_index(ai - 1);
        }
        save_compares(&cs);
        refresh_compare_list(&ui, &cs);
    });

    let ui_weak = ui.as_weak();
    let models_send = models.clone();
    let chat_send = chat.clone();
    let sessions_send = sessions.clone();
    let projects_send = projects.clone();
    let active_send = active.clone();
    let settings_send = app_settings.clone();
    let groups_send = groups.clone();
    let active_group_send = active_group.clone();
    ui.on_send_message(move |text| {
        let ui = ui_weak.upgrade().unwrap();
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let selected = ui.get_selected_model().to_string();
        let cfg = models_send
            .iter()
            .find(|m| m.name.as_str() == selected)
            .map(|m| ModelCfg::from_info(&m));
        let Some(cfg) = cfg else {
            ui.set_status(trs("Модель не подключена — добавьте её в настройках", "No model connected — add one in Settings").into());
            return;
        };
        let send_idx = active_send.get();
        if send_idx >= sessions_send.lock().unwrap().len() {
            return;
        }
        let files: Vec<AttachedFile> = std::mem::take(&mut *attachments().lock().unwrap());
        refresh_attachments(&ui);
        let mut display = text.clone();
        if !files.is_empty() {
            let marks = files
                .iter()
                .map(|f| format!("[📎 {} ({})]", f.name, f.meta))
                .collect::<Vec<_>>()
                .join("\n");
            display.push_str("\n\n");
            display.push_str(&marks);
        }
        let file_texts: Vec<String> = files.iter().filter_map(|f| f.text.clone()).collect();
        let images: Vec<(String, String)> = files
            .iter()
            .filter(|f| f.mime.is_some())
            .map(|f| (f.mime.clone().unwrap(), base64_encode(&f.data)))
            .collect();
        let is_assistant = sessions_send.lock().unwrap()[send_idx].project == ASSISTANT_MARK;
        let cfg = if is_assistant {
            let am = settings_send.lock().unwrap().assistant_model.clone();
            if am.is_empty() {
                cfg
            } else {
                models_send
                    .iter()
                    .find(|m| m.name.as_str() == am)
                    .map(|m| ModelCfg::from_info(&m))
                    .unwrap_or(cfg)
            }
        } else {
            cfg
        };
        {
            let mut store = sessions_send.lock().unwrap();
            if store[send_idx].title.is_empty() {
                store[send_idx].title = chat_title_from(&text);
            }
            store[send_idx].messages.push(("user".into(), display.clone()));
        }
        chat_send.push(ChatMsg {
            role: "user".into(),
            blocks: user_msg_blocks(&text, &files),
        });
        refresh_sidebar(&ui, &projects_send.lock().unwrap(), &sessions_send.lock().unwrap(), send_idx, &groups_send.lock().unwrap(), active_group_send.get(), ui.get_group_mode());
        save_sessions(&sessions_send.lock().unwrap(), &projects_send.lock().unwrap(), send_idx);
        ui.set_generating(true);
        ui.set_status(trf("Отправка запроса к {}...", "Sending request to {}...", &[&cfg.name]).into());
        let snapshot = sessions_send.lock().unwrap()[send_idx].messages.clone();
        let proj_instr = if is_assistant {
            String::new()
        } else {
            let store = sessions_send.lock().unwrap();
            let pname = store[send_idx].project.clone();
            projects_send
                .lock()
                .unwrap()
                .iter()
                .find(|p| p.name == pname)
                .map(|p| p.instructions.clone())
                .unwrap_or_default()
        };
        let sys_prompt = if is_assistant {
            Some(format!(
                "{}\n\n---\n\n{}",
                ASSISTANT_PROMPT,
                assistant_snapshot(&settings_send.lock().unwrap())
            ))
        } else {
            merge_system_prompts(&[
                Some(proj_instr),
                system_prompt_for(&settings_send.lock().unwrap(), &cfg.name),
            ])
        };
        let mut msgs = with_system_prompt(&snapshot, sys_prompt.as_deref());
        let amp_setup = {
            let s = settings_send.lock().unwrap();
            if s.amp_enabled && !is_assistant {
                let prompt = {
                    let p = s.amp_prompt.trim();
                    if p.is_empty() {
                        AMP_PROMPT.to_string()
                    } else {
                        p.to_string()
                    }
                };
                Some((s.amp_model.clone(), prompt, s.amp_visible, s.amp_streaming))
            } else {
                None
            }
        };
        let amp_cfg = amp_setup.as_ref().and_then(|(name, _, _, _)| {
            models_send
                .iter()
                .find(|m| m.name.as_str() == name)
                .map(|m| ModelCfg::from_info(&m))
        });
        let ui_weak2 = ui_weak.clone();
        {
            let ui_weak_s = ui_weak.clone();
            slint::Timer::single_shot(Duration::from_millis(50), move || {
                if let Some(ui) = ui_weak_s.upgrade() {
                    if ui.get_opt_auto_scroll() {
                        scroll_chat_to_bottom(&ui);
                    }
                }
            });
        }
        let sessions_answer = sessions_send.clone();
        let projects_answer = projects_send.clone();
        let groups_answer = groups_send.clone();
        let use_streaming = settings_send.lock().unwrap().gen_streaming;
        let stream_rendered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ui_weak_keys = ui_weak2.clone();
        let settings_keys = settings_send.clone();
        #[cfg(not(target_arch = "wasm32"))]
        spawn_bg(move || {
            let model_name = cfg.name.clone();
            let mut on_switch = |idx: usize, key: String| {
                persist_active_key(&ui_weak_keys, &settings_keys, &model_name, idx, &key);
            };
            if let (Some(amp_cfg), Some((_, amp_prompt, amp_visible, amp_stream))) = (amp_cfg, amp_setup) {
                if let Some(pos) = msgs.iter().rposition(|(r, _)| r == "user") {
                    let orig = msgs[pos].1.clone();
                    let amp_msgs = with_system_prompt(&[("user".to_string(), orig)], Some(&amp_prompt));
                    let enhanced = if amp_stream {
                        let acc = std::sync::Mutex::new(String::new());
                        match request_amp_stream(&amp_cfg, &amp_msgs, &acc, &ui_weak2, send_idx, amp_visible) {
                            Ok(a) => Ok(a),
                            Err(e) => {
                                let partial = acc.lock().unwrap().clone();
                                if partial.trim().is_empty() {
                                    Err(e)
                                } else {
                                    Ok(partial)
                                }
                            }
                        }
                    } else {
                        request_chat(&amp_cfg, &amp_msgs, &[])
                    };
                    if let Ok(enhanced) = enhanced {
                        let enhanced = enhanced.trim().to_string();
                        if !enhanced.is_empty() {
                            msgs[pos].1 = enhanced.clone();
                            if amp_visible {
                                {
                                    let mut store = sessions_answer.lock().unwrap();
                                    if send_idx < store.len() {
                                        if let Some(p) = store[send_idx]
                                            .messages
                                            .iter_mut()
                                            .rposition(|(r, _)| r == "user")
                                        {
                                            store[send_idx].messages[p].1 = enhanced.clone();
                                        }
                                    }
                                }
                                let ui_w = ui_weak2.clone();
                                let enh = enhanced;
                                let _ = slint::invoke_from_event_loop(move || {
                                    let Some(ui) = ui_w.upgrade() else { return };
                                    if ui.get_active_chat() as usize != send_idx {
                                        return;
                                    }
                                    let model = ui.get_chat_history();
                                    let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() else {
                                        return;
                                    };
                                    let mut i = vm.row_count();
                                    while i > 0 {
                                        i -= 1;
                                        if let Some(m) = vm.row_data(i) {
                                            if m.role == "user" {
                                                vm.set_row_data(
                                                    i,
                                                    ChatMsg {
                                                        role: "user".into(),
                                                        blocks: parse_markdown(&enh),
                                                    },
                                                );
                                                break;
                                            }
                                        }
                                    }
                                });
                                save_sessions(
                                    &sessions_answer.lock().unwrap(),
                                    &projects_answer.lock().unwrap(),
                                    send_idx,
                                );
                            }
                        }
                    }
                }
            }
            inject_attachments(&mut msgs, &file_texts);
            let result = if use_streaming {
                let acc = Arc::new(std::sync::Mutex::new(String::new()));
                match request_chat_stream_keys(
                    &cfg,
                    &msgs,
                    &images,
                    &acc,
                    send_idx,
                    &ui_weak2,
                    &stream_rendered,
                    &mut on_switch,
                ) {
                    Ok(answer) => Ok(answer),
                    Err(e) => {
                        let partial = acc.lock().unwrap().clone();
                        if partial.trim().is_empty() {
                            Err(e)
                        } else {
                            Ok(partial)
                        }
                    }
                }
            } else {
                request_chat_keys(&cfg, &msgs, &images, &mut on_switch)
            };
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak2.upgrade() {
                    ui.set_generating(false);
                    match result {
                        Ok(answer) => {
                            {
                                let mut store = sessions_answer.lock().unwrap();
                                if send_idx < store.len() {
                                    store[send_idx]
                                        .messages
                                        .push(("assistant".into(), answer.clone()));
                                }
                            }
                            let active_now = ui.get_active_chat() as usize;
                            let already_streamed =
                                use_streaming && stream_rendered.load(std::sync::atomic::Ordering::SeqCst);
                            if active_now == send_idx && !already_streamed {
                                let model = ui.get_chat_history();
                                if let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() {
                                    vm.push(ChatMsg {
                                        role: "assistant".into(),
                                        blocks: parse_markdown(&answer),
                                    });
                                }
                            }
                            refresh_sidebar(
                                &ui,
                                &projects_answer.lock().unwrap(),
                                &sessions_answer.lock().unwrap(),
                                active_now,
                                &groups_answer.lock().unwrap(),
                                ui.get_active_group_index(),
                                ui.get_group_mode(),
                            );
                            save_sessions(&sessions_answer.lock().unwrap(), &projects_answer.lock().unwrap(), active_now);
                            ui.set_status("".into());
                        }
                        Err(e) => {
                            ui.set_status(trf("Ошибка: {}", "Error: {}", &[&e]).into());
                        }
                    }
                    let ui_weak_s = ui_weak2.clone();
                    slint::Timer::single_shot(Duration::from_millis(50), move || {
                        if let Some(ui) = ui_weak_s.upgrade() {
                            if ui.get_opt_auto_scroll() {
                                scroll_chat_to_bottom(&ui);
                            }
                        }
                    });
                }
            });
        });

        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let model_name = cfg.name.clone();
            let mut on_switch = |idx: usize, key: String| {
                persist_active_key(&ui_weak_keys, &settings_keys, &model_name, idx, &key);
            };
            if let (Some(amp_cfg), Some((_, amp_prompt, amp_visible, _amp_stream))) = (amp_cfg, amp_setup) {
                if let Some(pos) = msgs.iter().rposition(|(r, _)| r == "user") {
                    let orig = msgs[pos].1.clone();
                    let amp_msgs = with_system_prompt(&[("user".to_string(), orig)], Some(&amp_prompt));
                    let enhanced = request_chat(&amp_cfg, &amp_msgs, &[]);
                    if let Ok(enhanced) = enhanced {
                        let enhanced = enhanced.trim().to_string();
                        if !enhanced.is_empty() {
                            msgs[pos].1 = enhanced.clone();
                            if amp_visible {
                                {
                                    let mut store = sessions_answer.lock().unwrap();
                                    if send_idx < store.len() {
                                        if let Some(p) = store[send_idx]
                                            .messages
                                            .iter_mut()
                                            .rposition(|(r, _)| r == "user")
                                        {
                                            store[send_idx].messages[p].1 = enhanced.clone();
                                        }
                                    }
                                }
                                let ui_w = ui_weak2.clone();
                                let enh = enhanced;
                                let _ = slint::invoke_from_event_loop(move || {
                                    let Some(ui) = ui_w.upgrade() else { return };
                                    if ui.get_active_chat() as usize != send_idx {
                                        return;
                                    }
                                    let model = ui.get_chat_history();
                                    let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() else {
                                        return;
                                    };
                                    let mut i = vm.row_count();
                                    while i > 0 {
                                        i -= 1;
                                        if let Some(m) = vm.row_data(i) {
                                            if m.role == "user" {
                                                vm.set_row_data(
                                                    i,
                                                    ChatMsg {
                                                        role: "user".into(),
                                                        blocks: parse_markdown(&enh),
                                                    },
                                                );
                                                break;
                                            }
                                        }
                                    }
                                });
                                save_sessions(
                                    &sessions_answer.lock().unwrap(),
                                    &projects_answer.lock().unwrap(),
                                    send_idx,
                                );
                            }
                        }
                    }
                }
            }
            inject_attachments(&mut msgs, &file_texts);
            let result = if use_streaming {
                let acc = Arc::new(std::sync::Mutex::new(String::new()));
                match request_chat_stream_keys_wasm(
                    &cfg,
                    &msgs,
                    &images,
                    &acc,
                    send_idx,
                    &ui_weak2,
                    &stream_rendered,
                    &mut on_switch,
                )
                .await
                {
                    Ok(answer) => Ok(answer),
                    Err(e) => {
                        let partial = acc.lock().unwrap().clone();
                        if partial.trim().is_empty() {
                            Err(e)
                        } else {
                            Ok(partial)
                        }
                    }
                }
            } else {
                request_chat_keys(&cfg, &msgs, &images, &mut on_switch)
            };
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak2.upgrade() {
                    ui.set_generating(false);
                    match result {
                        Ok(answer) => {
                            {
                                let mut store = sessions_answer.lock().unwrap();
                                if send_idx < store.len() {
                                    store[send_idx]
                                        .messages
                                        .push(("assistant".into(), answer.clone()));
                                }
                            }
                            let active_now = ui.get_active_chat() as usize;
                            let already_streamed =
                                use_streaming && stream_rendered.load(std::sync::atomic::Ordering::SeqCst);
                            if active_now == send_idx && !already_streamed {
                                let model = ui.get_chat_history();
                                if let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() {
                                    vm.push(ChatMsg {
                                        role: "assistant".into(),
                                        blocks: parse_markdown(&answer),
                                    });
                                }
                            }
                            refresh_sidebar(
                                &ui,
                                &projects_answer.lock().unwrap(),
                                &sessions_answer.lock().unwrap(),
                                active_now,
                                &groups_answer.lock().unwrap(),
                                ui.get_active_group_index(),
                                ui.get_group_mode(),
                            );
                            save_sessions(&sessions_answer.lock().unwrap(), &projects_answer.lock().unwrap(), active_now);
                            ui.set_status("".into());
                        }
                        Err(e) => {
                            ui.set_status(trf("Ошибка: {}", "Error: {}", &[&e]).into());
                        }
                    }
                    let ui_weak_s = ui_weak2.clone();
                    slint::Timer::single_shot(Duration::from_millis(50), move || {
                        if let Some(ui) = ui_weak_s.upgrade() {
                            if ui.get_opt_auto_scroll() {
                                scroll_chat_to_bottom(&ui);
                            }
                        }
                    });
                }
            });
        });
    });

    let ui_weak = ui.as_weak();
    let settings_theme = app_settings.clone();
    ui.on_theme_changed(move |id| {
        let ui = ui_weak.upgrade().unwrap();
        apply_theme(&ui, id);
        ui.set_theme_id(id);
        let mut s = settings_theme.lock().unwrap();
        s.theme_id = id;
        save_settings(&s);
    });

    let ui_weak = ui.as_weak();
    let settings_lang = app_settings.clone();
    ui.on_lang_changed(move |en| {
        let ui = ui_weak.upgrade().unwrap();
        LANG_EN.store(en, std::sync::atomic::Ordering::SeqCst);
        ui.global::<L10n>().set_en(en);
        ui.set_lang_en(en);
        let mut s = settings_lang.lock().unwrap();
        s.lang_en = en;
        save_settings(&s);
    });

    let ui_weak = ui.as_weak();
    let settings_opts = app_settings.clone();
    ui.on_opts_changed(move || {
        let ui = ui_weak.upgrade().unwrap();
        let mut s = settings_opts.lock().unwrap();
        s.auto_scroll = ui.get_opt_auto_scroll();
        s.open_last_chat = ui.get_opt_open_last();
        save_settings(&s);
    });

    let ui_weak = ui.as_weak();
    let settings_feat = app_settings.clone();
    let sessions_feat = sessions.clone();
    let projects_feat = projects.clone();
    let active_feat = active.clone();
    let groups_feat = groups.clone();
    let active_group_feat = active_group.clone();
    let active_compare_feat = active_compare.clone();
    ui.on_features_changed(move || {
        let ui = ui_weak.upgrade().unwrap();
        {
            let mut s = settings_feat.lock().unwrap();
            s.feat_projects = ui.get_feat_projects();
            s.feat_groups = ui.get_feat_groups();
            s.feat_assistant = ui.get_feat_assistant();
            s.feat_compare = ui.get_feat_compare();
            save_settings(&s);
        }
        if !ui.get_feat_groups() && ui.get_group_mode() {
            active_group_feat.set(-1);
            ui.set_group_mode(false);
            ui.set_active_group_index(-1);
        }
        if !ui.get_feat_compare() && ui.get_compare_mode() {
            active_compare_feat.set(-1);
            ui.set_compare_mode(false);
            ui.set_active_compare_index(-1);
        }
        enforce_features(&ui, &sessions_feat, &active_feat);
        refresh_sidebar(
            &ui,
            &projects_feat.lock().unwrap(),
            &sessions_feat.lock().unwrap(),
            active_feat.get(),
            &groups_feat.lock().unwrap(),
            ui.get_active_group_index(),
            ui.get_group_mode(),
        );
    });

    let ui_weak = ui.as_weak();
    let settings_chatgen = app_settings.clone();
    ui.on_chatgen_changed(move || {
        let ui = ui_weak.upgrade().unwrap();
        let text = ui.get_gen_temperature_text().trim().replace(',', ".");
        let mut s = settings_chatgen.lock().unwrap();
        if let Ok(v) = text.parse::<f32>() {
            let v = v.clamp(0.0, 2.0);
            s.gen_temperature = v;
            ui.set_gen_temperature_text(format!("{v}").into());
        }
        s.gen_streaming = ui.get_gen_streaming();
        s.gen_hashing = ui.get_gen_hashing();
        set_gen_options(s.gen_temperature, s.gen_hashing);
        save_settings(&s);
    });

    let settings_asst = app_settings.clone();
    ui.on_assistant_model_changed(move |name| {
        let mut s = settings_asst.lock().unwrap();
        s.assistant_model = name.to_string();
        save_settings(&s);
    });

    let settings_amp = app_settings.clone();
    ui.on_amp_changed(move |enabled, model, prompt, visible, stream| {
        let mut s = settings_amp.lock().unwrap();
        s.amp_enabled = enabled;
        s.amp_model = model.to_string();
        s.amp_prompt = prompt.to_string();
        s.amp_visible = visible;
        s.amp_streaming = stream;
        save_settings(&s);
    });

    let settings_voice = app_settings.clone();
    ui.on_voice_changed(move |model| {
        let mut s = settings_voice.lock().unwrap();
        s.voice_model = model.trim().to_string();
        if s.voice_model.is_empty() {
            s.voice_model = "whisper-1".to_string();
        }
        save_settings(&s);
    });

    let settings_def = app_settings.clone();
    ui.on_save_default_prompt(move |text, enabled| {
        let mut s = settings_def.lock().unwrap();
        s.sys_default = PromptEntry {
            enabled,
            text: text.to_string(),
        };
        save_settings(&s);
    });

    let ui_weak = ui.as_weak();
    let settings_sel = app_settings.clone();
    ui.on_select_prompt_model(move |name| {
        let ui = ui_weak.upgrade().unwrap();
        ui.set_prompt_model_name(name.clone());
        let s = settings_sel.lock().unwrap();
        match s.model_prompts.get(name.as_str()) {
            Some(p) => {
                ui.set_prompt_model_text(p.text.clone().into());
                ui.set_prompt_model_on(p.enabled);
            }
            None => {
                ui.set_prompt_model_text("".into());
                ui.set_prompt_model_on(false);
            }
        }
    });

    let models_prompt = models.clone();
    let settings_mp = app_settings.clone();
    ui.on_save_model_prompt(move |name, text, enabled| {
        let name = name.to_string();
        {
            let mut s = settings_mp.lock().unwrap();
            s.model_prompts.insert(
                name.clone(),
                PromptEntry {
                    enabled,
                    text: text.to_string(),
                },
            );
            save_settings(&s);
        }
        let model_rc = ModelRc::from(models_prompt.clone());
        if let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<ModelInfo>>() {
            for i in 0..vec_model.row_count() {
                let mut row = vec_model.row_data(i).unwrap();
                if row.name == name {
                    row.prompt_set = enabled;
                    vec_model.set_row_data(i, row);
                    break;
                }
            }
        }
    });

    let ui_weak = ui.as_weak();
    let models_gwiz = models.clone();
    ui.on_open_group_wizard(move || {
        let ui = ui_weak.upgrade().unwrap();
        let rows: Vec<GroupCheckModel> = models_gwiz
            .iter()
            .map(|m| GroupCheckModel {
                name: m.name.clone(),
                nick: friendly_model_name(&m.name).into(),
                local: m.local,
                checked: false,
            })
            .collect();
        ui.set_group_check_models(ModelRc::from(Rc::new(VecModel::from(rows))));
        ui.set_group_wizard_name("".into());
        ui.set_group_wizard_prompt("".into());
        ui.set_group_wizard_error("".into());
        ui.set_group_wizard_open(true);
    });

    let ui_weak = ui.as_weak();
    ui.on_group_toggle_model(move |index| {
        let ui = ui_weak.upgrade().unwrap();
        let model_rc = ui.get_group_check_models();
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<GroupCheckModel>>()
        else {
            return;
        };
        if index < 0 {
            return;
        }
        let index = index as usize;
        if index >= vec_model.row_count() {
            return;
        }
        let mut row = vec_model.row_data(index).unwrap();
        row.checked = !row.checked;
        vec_model.set_row_data(index, row);
    });

    let ui_weak = ui.as_weak();
    ui.on_group_nick_changed(move |index, nick| {
        let ui = ui_weak.upgrade().unwrap();
        let model_rc = ui.get_group_check_models();
        let Some(vec_model) = model_rc.as_any().downcast_ref::<VecModel<GroupCheckModel>>()
        else {
            return;
        };
        if index < 0 {
            return;
        }
        let index = index as usize;
        if index >= vec_model.row_count() {
            return;
        }
        let mut row = vec_model.row_data(index).unwrap();
        row.nick = nick.into();
        vec_model.set_row_data(index, row);
    });

    let ui_weak = ui.as_weak();
    let groups_create = groups.clone();
    let active_group_create = active_group.clone();
    let models_create = models.clone();
    let settings_create = app_settings.clone();
    let projects_create = projects.clone();
    let sessions_create = sessions.clone();
    let active_create = active.clone();
    ui.on_create_group(move || {
        let ui = ui_weak.upgrade().unwrap();
        let name = ui.get_group_wizard_name().trim().to_string();
        if name.is_empty() {
            ui.set_group_wizard_error(
                trs("Укажите название группы", "Specify the group name").into(),
            );
            return;
        }
        let checked: Vec<(String, String)> = ui
            .get_group_check_models()
            .iter()
            .filter(|c| c.checked)
            .map(|c| {
                let nick = c.nick.trim().to_string();
                let nick = if nick.is_empty() {
                    friendly_model_name(&c.name)
                } else {
                    nick
                };
                (c.name.to_string(), nick)
            })
            .collect();
        if checked.is_empty() {
            ui.set_group_wizard_error(
                trs("Выберите хотя бы одну модель", "Select at least one model").into(),
            );
            return;
        }
        let mut seen_nicks = std::collections::HashSet::new();
        if checked
            .iter()
            .any(|(_, n)| !seen_nicks.insert(n.to_lowercase()))
        {
            ui.set_group_wizard_error(
                trs(
                    "Имена участников должны различаться",
                    "Member names must be unique",
                )
                .into(),
            );
            return;
        }
        {
            let gs = groups_create.lock().unwrap();
            if gs.iter().any(|g| g.name == name) {
                ui.set_group_wizard_error(
                    trs(
                        "Группа с таким названием уже существует",
                        "A group with this name already exists",
                    )
                    .into(),
                );
                return;
            }
        }
        let prompt = ui.get_group_wizard_prompt().to_string();
        let members: Vec<GroupMember> = checked
            .iter()
            .enumerate()
            .map(|(i, (mname, nick))| GroupMember {
                id: group_uid("m"),
                name: nick.clone(),
                model: mname.clone(),
                prompt: system_prompt_for(&settings_create.lock().unwrap(), mname)
                    .unwrap_or_default(),
                color: i % 8,
                local: models_create
                    .iter()
                    .find(|m| m.name.as_str() == mname.as_str())
                    .map(|m| m.local)
                    .unwrap_or(false),
            })
            .collect();
        groups_create.lock().unwrap().push(GroupChat {
            id: group_uid("g"),
            name: name.clone(),
            prompt,
            members,
            messages: Vec::new(),
        });
        let gi = groups_create.lock().unwrap().len() - 1;
        save_groups(&groups_create.lock().unwrap());
        let g = groups_create.lock().unwrap()[gi].clone();
        active_group_create.set(gi as i32);
        ui.set_group_mode(true);
        ui.set_active_group_index(gi as i32);
        load_group_into_ui(&ui, &g);
        refresh_sidebar(
            &ui,
            &projects_create.lock().unwrap(),
            &sessions_create.lock().unwrap(),
            active_create.get(),
            &groups_create.lock().unwrap(),
            gi as i32,
            true,
        );
        ui.set_group_wizard_open(false);
        ui.set_group_wizard_name("".into());
        ui.set_group_wizard_prompt("".into());
        ui.set_group_wizard_error("".into());
    });

    let ui_weak = ui.as_weak();
    let groups_delg = groups.clone();
    let active_group_delg = active_group.clone();
    let stop_delg = group_stop.clone();
    let projects_delg = projects.clone();
    let sessions_delg = sessions.clone();
    let active_delg = active.clone();
    ui.on_delete_group(move |index| {
        if index < 0 {
            return;
        }
        let index = index as usize;
        {
            let mut gs = groups_delg.lock().unwrap();
            if index >= gs.len() {
                return;
            }
            gs.remove(index);
            save_groups(&gs);
        }
        stop_delg.store(true, std::sync::atomic::Ordering::Relaxed);
        let ui = ui_weak.upgrade().unwrap();
        if active_group_delg.get() == index as i32 || active_group_delg.get() >= groups_delg.lock().unwrap().len() as i32 {
            active_group_delg.set(-1);
            ui.set_group_mode(false);
            ui.set_active_group_index(-1);
        } else if active_group_delg.get() > index as i32 {
            let new_index = active_group_delg.get() - 1;
            active_group_delg.set(new_index);
            ui.set_active_group_index(new_index);
        }
        ui.set_group_generating(false);
        refresh_sidebar(
            &ui,
            &projects_delg.lock().unwrap(),
            &sessions_delg.lock().unwrap(),
            active_delg.get(),
            &groups_delg.lock().unwrap(),
            active_group_delg.get(),
            ui.get_group_mode(),
        );
    });

    let ui_weak = ui.as_weak();
    let groups_gsend = groups.clone();
    let active_group_gsend = active_group.clone();
    let models_gsend = models.clone();
    let settings_gsend = app_settings.clone();
    let stop_gsend = group_stop.clone();
    ui.on_send_group_message(move |text| {
        let ui = ui_weak.upgrade().unwrap();
        let raw = text.trim().to_string();
        if raw.is_empty() {
            return;
        }
        let gi = active_group_gsend.get();
        if gi < 0 {
            return;
        }
        let gi = gi as usize;
        let was_generating = ui.get_group_generating();
        let (members, mention_disp, msg) = {
            let mut gs = groups_gsend.lock().unwrap();
            if gi >= gs.len() {
                return;
            }
            let g = &mut gs[gi];
            let usage = |ru: &str, en: &str| GroupMsgData {
                author: "user".to_string(),
                text: trs(ru, en),
                ts: now_secs(),
                err: true,
                ..Default::default()
            };
            let (private_to, offer, body, disp, usage_msg) = match parse_group_command(&raw) {
                GroupCommand::Private { target, body } => {
                    if target.is_empty() || body.is_empty() {
                        (
                            String::new(),
                            false,
                            String::new(),
                            String::new(),
                            usage(
                                "Использование: /private @Имя вопрос — вопрос увидит только указанный участник",
                                "Usage: /private @Name question — only the named member will see it",
                            ),
                        )
                    } else {
                        match g
                            .members
                            .iter()
                            .find(|m| {
                                m.name.to_lowercase() == target.to_lowercase()
                                    || (target.len() >= 3
                                        && m.name.to_lowercase().starts_with(&target.to_lowercase()))
                            }) {
                            Some(tm) => (
                                tm.name.clone(),
                                false,
                                body,
                                format!("@{}", tm.name),
                                GroupMsgData::default(),
                            ),
                            None => (
                                String::new(),
                                false,
                                String::new(),
                                String::new(),
                                GroupMsgData {
                                    author: "user".to_string(),
                                    text: format!(
                                        "{} @{target}",
                                        trs("Участник не найден:", "Member not found:")
                                    ),
                                    ts: now_secs(),
                                    err: true,
                                    ..Default::default()
                                },
                            ),
                        }
                    }
                }
                GroupCommand::Offer { body } => {
                    if body.is_empty() {
                        (
                            String::new(),
                            false,
                            String::new(),
                            String::new(),
                            usage(
                                "Использование: /offer текст — предложение, которое участники оценят 👍/👎",
                                "Usage: /offer text — a proposal members will vote 👍/👎 on",
                            ),
                        )
                    } else {
                        (
                            String::new(),
                            true,
                            body,
                            String::new(),
                            GroupMsgData::default(),
                        )
                    }
                }
                GroupCommand::Normal => {
                    let parsed = parse_mentions(&raw, &g.members);
                    let disp = if parsed.all {
                        "@all".to_string()
                    } else {
                        parsed
                            .names
                            .iter()
                            .map(|n| format!("@{n}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    (
                        String::new(),
                        false,
                        raw.clone(),
                        disp,
                        GroupMsgData::default(),
                    )
                }
            };
            if !usage_msg.text.is_empty() {
                g.messages.push(usage_msg.clone());
                (g.members.clone(), String::new(), usage_msg)
            } else {
                let msg = GroupMsgData {
                    author: "user".to_string(),
                    text: body,
                    ts: now_secs(),
                    mentions: disp.clone(),
                    private_to,
                    offer,
                    ..Default::default()
                };
                g.messages.push(msg.clone());
                (g.members.clone(), disp, msg)
            }
        };
        save_groups(&groups_gsend.lock().unwrap());
        group_push_msg(
            &ui_weak,
            GroupMsgUi {
                name: trs("Вы", "You"),
                letter: first_letter(&trs("Вы", "You")),
                color: -1,
                text: msg.text.clone(),
                is_user: true,
                err: msg.err,
                mentions: mention_disp.clone(),
                private_to: msg.private_to.clone(),
                is_offer: msg.offer,
                likes: msg.likes,
                dislikes: msg.dislikes,
            },
        );
        if msg.err {
            return;
        }
        let cfgs: std::collections::HashMap<String, ModelCfg> = models_gsend
            .iter()
            .map(|m| (m.name.to_string(), ModelCfg::from_info(&m)))
            .collect();
        if members.is_empty() {
            return;
        }
        if was_generating {
            return;
        }
        ui.set_group_generating(true);
        stop_gsend.store(false, std::sync::atomic::Ordering::Relaxed);
        let groups_mgr = groups_gsend.clone();
        let settings_mgr = settings_gsend.clone();
        let stop_mgr = stop_gsend.clone();
        let ui_weak_mgr = ui_weak.clone();
        spawn_bg(move || {
            group_manager_run(groups_mgr, gi, cfgs, stop_mgr, ui_weak_mgr, settings_mgr);
        });
    });

    let stop_gstop = group_stop.clone();
    let ui_weak = ui.as_weak();
    ui.on_stop_group_discussion(move || {
        stop_gstop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_group_generating(false);
        }
    });

    ui.run()
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn main_web() -> Result<(), wasm_bindgen::JsValue> {
    console_error_panic_hook::set_once();
    main().map_err(|e| format!("{e}").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_request_body_includes_temperature() {
        set_gen_options(0.5, false);
        let cfg = ModelCfg {
            name: "m".into(),
            id: "m-id".into(),
            url: "http://x".into(),
            key: String::new(),
            keys: Vec::new(),
            key_idx: 0,
        };
        let body = chat_request_body(&cfg, &[("user".to_string(), "hi".to_string())], false, &[]);
        assert_eq!(body["temperature"], 0.5);
        assert_eq!(body["stream"], false);
        set_gen_options(0.0, false);
        let body = chat_request_body(&cfg, &[("user".to_string(), "hi".to_string())], false, &[]);
        assert!(body.get("temperature").is_none());
        set_gen_options(0.7, false);
    }

    #[test]
    fn cache_key_is_stable_and_sensitive() {
        let cfg = ModelCfg {
            name: "m".into(),
            id: "m".into(),
            url: "u".into(),
            key: String::new(),
            keys: Vec::new(),
            key_idx: 0,
        };
        let msgs = vec![("user".to_string(), "hello".to_string())];
        assert_eq!(cache_key(&cfg, &msgs, 0.7), cache_key(&cfg, &msgs, 0.7));
        assert_ne!(cache_key(&cfg, &msgs, 0.7), cache_key(&cfg, &msgs, 0.8));
        let other = ModelCfg {
            name: "m2".into(),
            id: "m2".into(),
            url: "u".into(),
            key: String::new(),
            keys: Vec::new(),
            key_idx: 0,
        };
        assert_ne!(cache_key(&cfg, &msgs, 0.7), cache_key(&other, &msgs, 0.7));
    }

    #[test]
    fn parse_markdown_keeps_text_around_code() {
        let md = "Объяснение перед кодом.\n\n```python main.py\nprint('hi')\n```\n\nТекст после кода.\n";
        let model = parse_markdown(md);
        let vm = model.as_any().downcast_ref::<VecModel<Block>>().unwrap();
        assert!(vm.row_count() >= 3);
        assert_eq!(vm.row_data(0).unwrap().kind, 0);
        assert!(vm.row_data(0).unwrap().text.contains("Объяснение перед кодом"));
        assert_eq!(vm.row_data(1).unwrap().kind, 1);
        assert_eq!(vm.row_data(vm.row_count() - 1).unwrap().kind, 0);
        assert!(vm.row_data(vm.row_count() - 1).unwrap().text.contains("Текст после кода"));
    }

    #[test]
    fn parse_markdown_default_filename_for_code() {
        let md = "```python\nprint('hi')\n```\n";
        let model = parse_markdown(md);
        let vm = model.as_any().downcast_ref::<VecModel<Block>>().unwrap();
        assert_eq!(vm.row_count(), 1);
        assert_eq!(vm.row_data(0).unwrap().filename, "code.py");
    }


    #[test]
    fn settings_models_roundtrip() {
        let mut s = AppSettings::default();
        s.models.push(StoredModel {
            name: "gpt-test".into(),
            id: "gpt-4o-mini".into(),
            url: "https://api.example.com/v1".into(),
            key: "sk-2".into(),
            keys: vec!["sk-1".into(), "sk-2".into()],
            key_index: 1,
            power: "Средняя".into(),
            manual: true,
        });
        s.models.push(StoredModel {
            name: "auto-model".into(),
            id: "auto-model".into(),
            url: "https://api.example.com/v1".into(),
            key: String::new(),
            keys: Vec::new(),
            key_index: 0,
            power: "Лёгкая".into(),
            manual: false,
        });
        let doc = serde_json::json!({
            "theme_id": s.theme_id,
            "lang_en": s.lang_en,
            "auto_scroll": s.auto_scroll,
            "open_last_chat": s.open_last_chat,
            "sys_default": { "enabled": false, "text": "" },
            "model_prompts": serde_json::Map::<String, serde_json::Value>::new(),
            "models": s
                .models
                .iter()
                .map(|m| serde_json::json!({
                    "name": m.name,
                    "id": m.id,
                    "url": m.url,
                    "key": m.key,
                    "keys": m.keys,
                    "key_index": m.key_index,
                    "power": m.power,
                    "manual": m.manual,
                }))
                .collect::<Vec<serde_json::Value>>(),
        });
        let doc: serde_json::Value = serde_json::from_str(&doc.to_string()).unwrap();
        let arr = doc.get("models").and_then(|m| m.as_array()).unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0].get("name").and_then(|v| v.as_str()), Some("gpt-test"));
        assert_eq!(arr[1].get("power").and_then(|v| v.as_str()), Some("Лёгкая"));
        assert_eq!(arr[1].get("manual").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(
            arr[0].get("keys").and_then(|v| v.as_array()).map(|a| a.len()),
            Some(2)
        );
        assert_eq!(arr[0].get("key_index").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(
            arr[0].get("id").and_then(|v| v.as_str()),
            Some("gpt-4o-mini")
        );
    }

    #[test]
    fn model_cfg_uses_active_key() {
        let keys = ModelRc::from(Rc::new(VecModel::from(vec![
            slint::SharedString::from("k1"),
            slint::SharedString::from("k2"),
        ])));
        let info = ModelInfo {
            name: "m".into(),
            id: "m-id".into(),
            power: "".into(),
            url: "u".into(),
            key: "k1".into(),
            keys,
            key_index: 1,
            manual: true,
            local: false,
            prompt_set: false,
            favorite: false,
        };
        let cfg = ModelCfg::from_info(&info);
        assert_eq!(cfg.key, "k2");
        assert_eq!(cfg.key_idx, 1);
        assert_eq!(cfg.id, "m-id");
        assert_eq!(rotate_step(2, 1), 0);
        assert_eq!(rotate_step(2, 0), 1);

        let keys = ModelRc::from(Rc::new(VecModel::from(vec![slint::SharedString::from("k1")])));
        let info = ModelInfo {
            name: "m".into(),
            id: "".into(),
            power: "".into(),
            url: "u".into(),
            key: "k1".into(),
            keys,
            key_index: 7,
            manual: true,
            local: false,
            prompt_set: false,
            favorite: false,
        };
        let cfg = ModelCfg::from_info(&info);
        assert_eq!(cfg.key, "k1");
        assert_eq!(cfg.key_idx, 0);

        let info = ModelInfo {
            name: "m".into(),
            id: "".into(),
            power: "".into(),
            url: "u".into(),
            key: "legacy".into(),
            keys: ModelRc::default(),
            key_index: 0,
            manual: true,
            local: false,
            prompt_set: false,
            favorite: false,
        };
        let cfg = ModelCfg::from_info(&info);
        assert_eq!(cfg.key, "legacy");
        assert!(cfg.keys.is_empty());
        assert_eq!(cfg.id, "m");
    }

    #[test]
    fn is_local_url_detects_local_hosts() {
        assert!(is_local_url("http://localhost:11434/v1"));
        assert!(is_local_url("http://127.0.0.1:8080"));
        assert!(is_local_url("http://192.168.1.5:1234"));
        assert!(is_local_url("http://10.0.0.2"));
        assert!(is_local_url("http://ollama"));
        assert!(!is_local_url("https://api.openai.com/v1"));
        assert!(!is_local_url("https://openrouter.ai/api/v1"));
    }

    #[test]
    fn highlight_code_kinds() {
        let lines = highlight_code("print(1)  # счётчик", "python");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "print(1)  # счётчик");
        assert_eq!(lines[0].kind, 0);
        let lines = highlight_code("# комментарий", "python");
        assert_eq!(lines[0].text, "# комментарий");
        assert_eq!(lines[0].kind, 3);
        let lines = highlight_code("let s = \"ok\";", "rust");
        assert_eq!(lines[0].text, "let s = \"ok\";");
        assert_eq!(lines[0].kind, 0);
    }

    fn test_members() -> Vec<GroupMember> {
        vec![
            GroupMember {
                id: "m1".into(),
                name: "Gemini".into(),
                model: "gemini".into(),
                prompt: String::new(),
                color: 0,
                local: false,
            },
            GroupMember {
                id: "m2".into(),
                name: "Локал".into(),
                model: "llama3".into(),
                prompt: String::new(),
                color: 1,
                local: true,
            },
        ]
    }

    #[test]
    fn parse_mentions_exact_prefix_and_all() {
        let members = test_members();
        let m = parse_mentions("Привет @Gemini, что скажешь?", &members);
        assert_eq!(m.indices, vec![0]);
        assert!(!m.all);

        let m = parse_mentions("@gem, ответь", &members);
        assert_eq!(m.indices, vec![0]);

        let m = parse_mentions("@all собираемся", &members);
        assert!(m.all);
        assert!(m.indices.is_empty());

        let m = parse_mentions("без упоминаний", &members);
        assert!(!m.all);
        assert!(m.indices.is_empty());

        let m = parse_mentions("@Gemini @Локал @Gemini", &members);
        assert_eq!(m.indices, vec![0, 1]);
    }

    #[test]
    fn silence_mark_detection() {
        assert!(is_silence("<NO_RESPONSE>"));
        assert!(is_silence("  <NO_RESPONSE>\n"));
        assert!(is_silence("`<NO_RESPONSE>`"));
        assert!(!is_silence("<no_response_extra>"));
        assert!(!is_silence("Обычный ответ"));
    }

    #[test]
    fn groups_json_roundtrip() {
        let groups = vec![GroupChat {
            id: "g1".into(),
            name: "Команда".into(),
            prompt: "Обсуждаем код".into(),
            members: test_members(),
            messages: vec![
                GroupMsgData {
                    author: "user".into(),
                    name: String::new(),
                    text: "Вопрос?".into(),
                    ts: 42,
                    err: false,
                    mentions: "@all".into(),
                    ..Default::default()
                },
                GroupMsgData {
                    author: "m1".into(),
                    name: "Gemini".into(),
                    text: "Ответ".into(),
                    ts: 43,
                    err: false,
                    mentions: String::new(),
                    ..Default::default()
                },
            ],
        }];
        let doc = build_groups_doc(&groups);
        let parsed = parse_groups_doc(&doc);
        assert_eq!(parsed.len(), 1);
        let g = &parsed[0];
        assert_eq!(g.name, "Команда");
        assert_eq!(g.prompt, "Обсуждаем код");
        assert_eq!(g.members.len(), 2);
        assert!(g.members[1].local);
        assert_eq!(g.members[1].color, 1);
        assert_eq!(g.messages.len(), 2);
        assert_eq!(g.messages[0].mentions, "@all");
        assert_eq!(g.messages[1].author, "m1");
    }

    #[test]
    fn trailing_model_messages_counts_streak() {
        let msgs = vec![
            GroupMsgData {
                author: "user".into(),
                name: String::new(),
                text: "в".into(),
                ts: 0,
                err: false,
                mentions: String::new(),
                ..Default::default()
            },
            GroupMsgData {
                author: "m1".into(),
                name: "A".into(),
                text: "1".into(),
                ts: 1,
                err: false,
                mentions: String::new(),
                ..Default::default()
            },
            GroupMsgData {
                author: "m2".into(),
                name: "B".into(),
                text: "2".into(),
                ts: 2,
                err: false,
                mentions: String::new(),
                ..Default::default()
            },
        ];
        assert_eq!(trailing_model_messages(&msgs), 2);
        let mut with_err = msgs.clone();
        with_err.push(GroupMsgData {
            author: "m1".into(),
            name: "A".into(),
            text: "ошибка".into(),
            ts: 3,
            err: true,
            mentions: String::new(),
            ..Default::default()
        });
        assert_eq!(trailing_model_messages(&with_err), 0);
    }

    #[test]
    fn group_request_messages_labels_authors() {
        let msgs = vec![
            GroupMsgData {
                author: "user".into(),
                name: String::new(),
                text: "вопрос".into(),
                ts: 0,
                err: false,
                mentions: String::new(),
                ..Default::default()
            },
            GroupMsgData {
                author: "m1".into(),
                name: "Gemini".into(),
                text: "ответ Gemini".into(),
                ts: 1,
                err: false,
                mentions: String::new(),
                ..Default::default()
            },
            GroupMsgData {
                author: "m2".into(),
                name: "Локал".into(),
                text: "ошибка".into(),
                ts: 2,
                err: true,
                mentions: String::new(),
                ..Default::default()
            },
        ];
        let req = group_request_messages(&msgs, "m2", "Локал");
        assert_eq!(req.len(), 2);
        assert_eq!(req[0], ("user".to_string(), "вопрос".to_string()));
        assert_eq!(req[1], ("user".to_string(), "Gemini: ответ Gemini".to_string()));
    }

    #[test]
    fn group_system_prompt_contains_context() {
        let g = GroupChat {
            id: "g1".into(),
            name: "Команда".into(),
            prompt: "Правила".into(),
            members: test_members(),
            messages: Vec::new(),
        };
        let member = &g.members[0];
        let sys = build_group_system_prompt(&g, member, "@Локал", true, 3);
        assert!(sys.contains("Gemini"));
        assert!(sys.contains("это ты"));
        assert!(sys.contains("обязан ответить"));
        assert!(sys.contains("@Локал"));
        assert!(sys.contains("Правила"));
        assert!(sys.contains("сообщений моделей"));
        assert!(sys.contains(GROUP_SILENCE_MARK));
    }

    #[test]
    fn group_limit_constant_ready_for_tuning() {
        assert_eq!(GROUP_MAX_AUTO, 10);
    }

    #[test]
    fn friendly_model_name_cleans_ids() {
        assert_eq!(friendly_model_name("models/gemini-flash-lite-latest"), "Gemini Flash Lite");
        assert_eq!(friendly_model_name("gpt-4o-mini"), "Gpt 4o Mini");
        assert_eq!(friendly_model_name("llama3.1"), "Llama3 1");
    }

    #[test]
    fn parse_group_command_detects_private_and_offer() {
        match parse_group_command("/private @Гем как дела?") {
            GroupCommand::Private { target, body } => {
                assert_eq!(target, "Гем");
                assert_eq!(body, "как дела?");
            }
            _ => panic!("expected private"),
        }
        match parse_group_command("/offer Добавить тёмную тему") {
            GroupCommand::Offer { body } => assert_eq!(body, "Добавить тёмную тему"),
            _ => panic!("expected offer"),
        }
        match parse_group_command("привет всем") {
            GroupCommand::Normal => {}
            _ => panic!("expected normal"),
        }
    }

    #[test]
    fn parse_vote_accepts_plus_minus_and_words() {
        assert_eq!(parse_vote("+"), Some(true));
        assert_eq!(parse_vote("-"), Some(false));
        assert_eq!(parse_vote("`+`"), Some(true));
        assert_eq!(parse_vote("Лайк"), Some(true));
        assert_eq!(parse_vote("dislike"), Some(false));
        assert_eq!(parse_vote("Согласен, но обсудим"), None);
    }

    #[test]
    fn group_request_messages_hides_private_from_others() {
        let msgs = vec![
            GroupMsgData {
                author: "user".into(),
                text: "личный вопрос".into(),
                ts: 0,
                mentions: "@Gemini".into(),
                private_to: "Gemini".into(),
                ..Default::default()
            },
            GroupMsgData {
                author: "user".into(),
                text: "общий вопрос".into(),
                ts: 1,
                offer: true,
                ..Default::default()
            },
        ];
        let for_target = group_request_messages(&msgs, "m1", "Gemini");
        assert_eq!(for_target.len(), 2);
        let for_other = group_request_messages(&msgs, "m2", "Локал");
        assert_eq!(for_other.len(), 1);
        assert!(for_other[0].1.contains("Предложение"));
    }

    #[test]
    fn assistant_snapshot_lists_models_without_keys() {
        let mut s = AppSettings::default();
        s.models.push(StoredModel {
            name: "Qwen".into(),
            id: "qwen2.5:7b".into(),
            url: "http://localhost:11434/v1".into(),
            key: "sk-secret".into(),
            keys: vec!["sk-secret".into()],
            key_index: 0,
            power: "Средняя".into(),
            manual: true,
        });
        s.amp_enabled = true;
        s.amp_model = "Qwen".into();
        let snap = assistant_snapshot(&s);
        assert!(snap.contains("qwen2.5:7b"));
        assert!(snap.contains("localhost:11434"));
        assert!(!snap.contains("sk-secret"));
        assert!(snap.contains("Усилитель промптов: включён"));
    }

    #[test]
    fn amp_defaults_are_ready() {
        let s = AppSettings::default();
        assert!(!s.amp_enabled);
        assert!(s.amp_model.is_empty());
        assert!(!s.amp_prompt.trim().is_empty());
    }
}

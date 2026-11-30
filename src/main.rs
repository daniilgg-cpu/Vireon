slint::include_modules!();

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Clone)]
struct ModelCfg {
    name: String,
    url: String,
    key: String,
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

fn request_chat(cfg: &ModelCfg, messages: &[(String, String)]) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(30))
        .build();
    let url = normalize_endpoint(&cfg.url);
    let mut req = agent.post(&url);
    if !cfg.key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", cfg.key));
    }
    let body = serde_json::json!({
        "model": cfg.name,
        "messages": messages
            .iter()
            .map(|(role, content)| serde_json::json!({"role": role, "content": content}))
            .collect::<Vec<_>>(),
        "stream": false
    });
    let resp = req.send_json(body).map_err(|e| match e {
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
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| "Неожиданный формат ответа".to_string())
}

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
        let after = trimmed.trim_start_matches('#');
        let hashes = trimmed.len() - after.len();
        if hashes >= 1 && hashes <= 6 && after.starts_with(' ') {
            flush_para(&mut para, out);
            out.push(Block {
                kind: 2,
                text: inline_clean(after.trim()).into(),
                lang: "".into(),
                filename: "".into(),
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
            out.push(Block {
                kind: 1,
                text: code.into(),
                lang: lang.into(),
                filename: filename.unwrap_or_default().into(),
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

#[derive(Clone)]
struct ChatSession {
    title: String,
    messages: Vec<(String, String)>,
}

fn sessions_file() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let dir = PathBuf::from(home).join(".local/share/vireon");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("sessions.json"))
}

fn save_sessions(sessions: &[ChatSession], active: usize) {
    let Some(path) = sessions_file() else {
        return;
    };
    let chats: Vec<serde_json::Value> = sessions
        .iter()
        .map(|s| {
            serde_json::json!({
                "title": s.title,
                "messages": s
                    .messages
                    .iter()
                    .map(|(r, m)| serde_json::json!([r, m]))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let doc = serde_json::json!({ "active": active, "chats": chats });
    let _ = std::fs::write(&path, doc.to_string());
}

fn load_sessions() -> (Vec<ChatSession>, usize) {
    let empty: Vec<serde_json::Value> = Vec::new();
    let Some(path) = sessions_file() else {
        return (Vec::new(), 0);
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (Vec::new(), 0);
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        return (Vec::new(), 0);
    };
    let mut out = Vec::new();
    for chat in doc.get("chats").and_then(|c| c.as_array()).unwrap_or(&empty) {
        let title = chat
            .get("title")
            .and_then(|t| t.as_str())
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
        out.push(ChatSession { title, messages });
    }
    let active = doc.get("active").and_then(|a| a.as_u64()).unwrap_or(0) as usize;
    (out, active)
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

fn refresh_chat_list(ui: &AppWindow, sessions: &[ChatSession], active: usize) {
    let rows: Vec<ChatSessionInfo> = sessions
        .iter()
        .map(|s| ChatSessionInfo {
            title: s.title.clone().into(),
        })
        .collect();
    ui.set_chat_list(ModelRc::from(Rc::new(VecModel::from(rows))));
    ui.set_active_chat(active as i32);
}

fn scroll_chat_to_bottom(ui: &AppWindow) {
    let view = ui.get_chat_view_height();
    let content = ui.get_chat_content_height();
    ui.set_chat_content_y((view - content).min(0.0));
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;

    let models = Rc::new(VecModel::<ModelInfo>::default());
    ui.set_connected_models(ModelRc::from(models.clone()));
    let chat = Rc::new(VecModel::<ChatMsg>::default());
    ui.set_chat_history(ModelRc::from(chat.clone()));

    let (loaded_sessions, loaded_active) = load_sessions();
    let sessions = Arc::new(Mutex::new(if loaded_sessions.is_empty() {
        vec![ChatSession {
            title: String::new(),
            messages: Vec::new(),
        }]
    } else {
        loaded_sessions
    }));
    let active = Rc::new(std::cell::Cell::new(
        loaded_active.min(sessions.lock().unwrap().len() - 1),
    ));
    {
        let cur = sessions.lock().unwrap()[active.get()].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_chat_list(&ui, &sessions.lock().unwrap(), active.get());
    }

    let ui_weak = ui.as_weak();
    let sessions_new = sessions.clone();
    let active_new = active.clone();
    ui.on_new_chat(move || {
        let ui = ui_weak.upgrade().unwrap();
        sessions_new.lock().unwrap().push(ChatSession {
            title: String::new(),
            messages: Vec::new(),
        });
        let idx = sessions_new.lock().unwrap().len() - 1;
        active_new.set(idx);
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        let cur = sessions_new.lock().unwrap()[idx].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_chat_list(&ui, &sessions_new.lock().unwrap(), idx);
        save_sessions(&sessions_new.lock().unwrap(), idx);
    });

    let ui_weak = ui.as_weak();
    let sessions_sel = sessions.clone();
    let active_sel = active.clone();
    ui.on_select_chat(move |index| {
        if index < 0 {
            return;
        }
        let index = index as usize;
        if index >= sessions_sel.lock().unwrap().len() {
            return;
        }
        let ui = ui_weak.upgrade().unwrap();
        active_sel.set(index);
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        let cur = sessions_sel.lock().unwrap()[index].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_chat_list(&ui, &sessions_sel.lock().unwrap(), index);
        save_sessions(&sessions_sel.lock().unwrap(), index);
    });

    let ui_weak = ui.as_weak();
    let models_add = models.clone();
    ui.on_add_model(move |name, url, key, power| {
        let ui = ui_weak.upgrade().unwrap();
        let name = name.trim().to_string();
        let url = url.trim().to_string();
        if name.is_empty() || url.is_empty() {
            ui.set_settings_error("Заполните название и адрес".into());
            return;
        }
        if models_add.iter().any(|m| m.name.as_str() == name) {
            ui.set_settings_error("Модель с таким названием уже подключена".into());
            return;
        }
        ui.set_settings_error("".into());
        models_add.push(ModelInfo {
            name: name.clone().into(),
            power,
            url: url.into(),
            key: key.trim().to_string().into(),
            manual: true,
        });
        ui.set_selected_model(name.into());
    });

    let models_power = models.clone();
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
    });

    let ui_weak = ui.as_weak();
    let models_remove = models.clone();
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
    ui.on_download_file(move |filename, code| {
        let ui = ui_weak.upgrade().unwrap();
        let fname = sanitize_filename(&filename);
        if fname.is_empty() {
            ui.set_status("Не удалось определить имя файла".into());
            return;
        }
        match ask_save_path(&fname) {
            Some(path) => match std::fs::write(&path, code.as_str()) {
                Ok(_) => ui.set_status(format!("Файл сохранён: {}", path.display()).into()),
                Err(e) => ui.set_status(format!("Ошибка сохранения: {e}").into()),
            },
            None => ui.set_status("Сохранение отменено".into()),
        }
    });

    let ui_weak = ui.as_weak();
    let models_refresh = models.clone();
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
            ui.set_settings_error("Укажите адрес провайдера или подключите модель".into());
            return;
        }
        ui.set_settings_error("".into());
        ui.set_settings_status("Загрузка списка моделей...".into());
        let ui_weak2 = ui_weak.clone();
        let url_c = url.clone();
        let key_c = key.clone();
        thread::spawn(move || {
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
                                if rows.iter().any(|m| m.name.as_str() == id.as_str()) {
                                    continue;
                                }
                                rows.push(ModelInfo {
                                    name: id.clone().into(),
                                    power: "Средняя".into(),
                                    url: url_c.clone().into(),
                                    key: key_c.clone().into(),
                                    manual: false,
                                });
                            }
                            let added = rows.len() - manual.len();
                            vec_model.set_vec(rows);
                            ui.set_settings_status(
                                format!(
                                    "Найдено моделей: {added} (всего: {})",
                                    vec_model.row_count()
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
                            ui.set_settings_error(format!("Ошибка: {e}").into());
                        }
                    }
                }
            });
        });
    });

    let ui_weak = ui.as_weak();
    let models_send = models.clone();
    let chat_send = chat.clone();
    let sessions_send = sessions.clone();
    let active_send = active.clone();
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
            .map(|m| ModelCfg {
                name: m.name.to_string(),
                url: m.url.to_string(),
                key: m.key.to_string(),
            });
        let Some(cfg) = cfg else {
            ui.set_status("Модель не подключена — добавьте её в настройках".into());
            return;
        };
        let send_idx = active_send.get();
        if send_idx >= sessions_send.lock().unwrap().len() {
            return;
        }
        {
            let mut store = sessions_send.lock().unwrap();
            if store[send_idx].title.is_empty() {
                store[send_idx].title = chat_title_from(&text);
            }
            store[send_idx].messages.push(("user".into(), text.clone()));
        }
        chat_send.push(ChatMsg {
            role: "user".into(),
            blocks: ModelRc::from(Rc::new(VecModel::from(vec![Block {
                kind: 0,
                text: text.clone().into(),
                lang: "".into(),
                filename: "".into(),
            }]))),
        });
        refresh_chat_list(&ui, &sessions_send.lock().unwrap(), send_idx);
        save_sessions(&sessions_send.lock().unwrap(), send_idx);
        ui.set_generating(true);
        ui.set_status(format!("Отправка запроса к {}...", cfg.name).into());
        let snapshot = sessions_send.lock().unwrap()[send_idx].messages.clone();
        let ui_weak2 = ui_weak.clone();
        {
            let ui_weak_s = ui_weak.clone();
            slint::Timer::single_shot(Duration::from_millis(50), move || {
                if let Some(ui) = ui_weak_s.upgrade() {
                    scroll_chat_to_bottom(&ui);
                }
            });
        }
        let sessions_answer = sessions_send.clone();
        thread::spawn(move || {
            let result = request_chat(&cfg, &snapshot);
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
                            if active_now == send_idx {
                                let _ = ui.get_chat_history().push_row(ChatMsg {
                                    role: "assistant".into(),
                                    blocks: parse_markdown(&answer),
                                });
                            }
                            refresh_chat_list(&ui, &sessions_answer.lock().unwrap(), active_now);
                            save_sessions(&sessions_answer.lock().unwrap(), active_now);
                            ui.set_status("".into());
                        }
                        Err(e) => {
                            ui.set_status(format!("Ошибка: {e}").into());
                        }
                    }
                    let ui_weak_s = ui_weak2.clone();
                    slint::Timer::single_shot(Duration::from_millis(50), move || {
                        if let Some(ui) = ui_weak_s.upgrade() {
                            scroll_chat_to_bottom(&ui);
                        }
                    });
                }
            });
        });
    });

    ui.run()
}

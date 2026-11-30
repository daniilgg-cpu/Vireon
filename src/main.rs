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
    let home = std::env::var_os("HOME")?;
    let dir = PathBuf::from(home).join(".local/share/vireon");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("sessions.json"))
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
    let _ = std::fs::write(&path, doc.to_string());
}

fn load_sessions() -> (Vec<ChatSession>, Vec<Project>, usize) {
    let empty: Vec<serde_json::Value> = Vec::new();
    let Some(path) = sessions_file() else {
        return (Vec::new(), Vec::new(), 0);
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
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
            agent_log: ModelRc::from(Rc::new(VecModel::from(Vec::<AgentLogLine>::new()))),
            agent_status: "".into(),
            agent_running: false,
        })
        .collect();
    let model = ui.get_chat_history();
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() {
        vm.set_vec(msgs);
    }
}

fn refresh_sidebar(
    ui: &AppWindow,
    projects: &[Project],
    sessions: &[ChatSession],
    active_chat: usize,
) {
    let mut items: Vec<SidebarItem> = Vec::new();
    for (pi, p) in projects.iter().enumerate() {
        let proj_active = sessions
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
                        active: (si == active_chat).into(),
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
                active: (si == active_chat).into(),
            });
        }
    }
    ui.set_sidebar_items(ModelRc::from(Rc::new(VecModel::from(items))));
    ui.set_active_chat(active_chat as i32);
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

// ---------- AI-агент ----------

const AGENT_MAX_ATTEMPTS: usize = 3;
const AGENT_RUN_TIMEOUT_SECS: u64 = 120;
const AGENT_GUI_STOP_SECS: u64 = 3;
const AGENT_OUTPUT_TAIL: usize = 4000;

static AGENT_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
    url: String,
    key: String,
    power: String,
    manual: bool,
}

#[derive(Clone)]
struct AppSettings {
    theme_dark: bool,
    lang_en: bool,
    auto_scroll: bool,
    open_last_chat: bool,
    sys_default: PromptEntry,
    model_prompts: std::collections::BTreeMap<String, PromptEntry>,
    models: Vec<StoredModel>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme_dark: true,
            lang_en: false,
            auto_scroll: true,
            open_last_chat: true,
            sys_default: PromptEntry {
                enabled: false,
                text: String::new(),
            },
            model_prompts: std::collections::BTreeMap::new(),
            models: Vec::new(),
        }
    }
}

fn settings_file() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let dir = PathBuf::from(home).join(".local/share/vireon");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("settings.json"))
}

fn save_settings(s: &AppSettings) {
    let Some(path) = settings_file() else {
        return;
    };
    let prompts = |m: &PromptEntry| serde_json::json!({ "enabled": m.enabled, "text": m.text });
    let doc = serde_json::json!({
        "theme_dark": s.theme_dark,
        "lang_en": s.lang_en,
        "auto_scroll": s.auto_scroll,
        "open_last_chat": s.open_last_chat,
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
                "url": m.url,
                "key": m.key,
                "power": m.power,
                "manual": m.manual,
            }))
            .collect::<Vec<serde_json::Value>>(),
    });
    let _ = std::fs::write(&path, doc.to_string());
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
    let Ok(text) = std::fs::read_to_string(&path) else {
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
            models.push(StoredModel {
                name,
                url: m
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                key: m
                    .get("key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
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
        theme_dark: doc.get("theme_dark").and_then(|t| t.as_bool()).unwrap_or(true),
        lang_en: doc.get("lang_en").and_then(|t| t.as_bool()).unwrap_or(false),
        auto_scroll: doc.get("auto_scroll").and_then(|t| t.as_bool()).unwrap_or(true),
        open_last_chat: doc
            .get("open_last_chat")
            .and_then(|t| t.as_bool())
            .unwrap_or(true),
        sys_default: load_prompt(doc.get("sys_default")),
        model_prompts: prompts,
        models,
    }
}

fn sync_models_settings(vec_model: &VecModel<ModelInfo>, s: &mut AppSettings) {
    s.models = vec_model
        .iter()
        .map(|m| StoredModel {
            name: m.name.to_string(),
            url: m.url.to_string(),
            key: m.key.to_string(),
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

fn apply_theme(ui: &AppWindow, dark: bool) {
    use slint::Color;
    let th = ui.global::<Theme>();
    let c = |r: u8, g: u8, b: u8| Color::from_rgb_u8(r, g, b);
    if dark {
        th.set_bg(c(0x15, 0x0d, 0x07));
        th.set_surface(c(0x1d, 0x12, 0x0a));
        th.set_card(c(0x23, 0x17, 0x10));
        th.set_card_hover(c(0x2d, 0x1d, 0x12));
        th.set_stroke(c(0x46, 0x30, 0x1d));
        th.set_stroke_soft(c(0x33, 0x22, 0x0f));
        th.set_copper(c(0xc8, 0x7e, 0x4f));
        th.set_copper_deep(c(0x8f, 0x4f, 0x28));
        th.set_copper_light(c(0xe8, 0xa7, 0x6b));
        th.set_text(c(0xf2, 0xdd, 0xc4));
        th.set_text_dim(c(0xb3, 0x9a, 0x7e));
        th.set_text_faint(c(0x7d, 0x68, 0x52));
        th.set_error(c(0xe0, 0x76, 0x5a));
        th.set_bg_grad_1(c(0x1c, 0x11, 0x09));
        th.set_bg_grad_2(c(0x15, 0x0d, 0x07));
        th.set_bg_grad_3(c(0x0f, 0x09, 0x04));
        th.set_side_grad_1(c(0x1e, 0x13, 0x0b));
        th.set_side_grad_2(c(0x17, 0x0e, 0x07));
        th.set_menu_bg(c(0x14, 0x0c, 0x06));
        th.set_menu_border(c(0x2c, 0x1d, 0x10));
        th.set_hover_bg(c(0x2c, 0x1d, 0x10));
        th.set_chip_bg(c(0x25, 0x18, 0x10));
        th.set_chip_hover(c(0x31, 0x20, 0x0f));
        th.set_code_bg(c(0x12, 0x0b, 0x06));
        th.set_row_bg(c(0x1a, 0x10, 0x09));
        th.set_row_hover(c(0x24, 0x17, 0x10));
        th.set_row_active(c(0x2c, 0x1c, 0x0e));
        th.set_input_grad_1(c(0x24, 0x18, 0x12));
        th.set_input_grad_2(c(0x1d, 0x12, 0x0b));
        th.set_badge_bg(Color::from_argb_u8(0x88, 0x35, 0x22, 0x13));
        th.set_del_hover_bg(c(0x3a, 0x1d, 0x14));
        th.set_btn_grad_1(c(0xe0, 0x8a, 0x4c));
        th.set_btn_grad_2(c(0xb8, 0x5c, 0x2a));
        th.set_btn_grad_hover_1(c(0xf0, 0x9a, 0x5c));
        th.set_btn_grad_hover_2(c(0xc9, 0x6a, 0x32));
        th.set_user_grad_1(c(0xa3, 0x5c, 0x2e));
        th.set_user_grad_2(c(0x8f, 0x4f, 0x28));
        th.set_user_border(c(0xb0, 0x6a, 0x3c));
        th.set_user_text(c(0xff, 0xe9, 0xd2));
        th.set_logo_grad_1(c(0xf5, 0xc0, 0x8b));
        th.set_logo_grad_2(c(0xd9, 0x7a, 0x3e));
        th.set_welcome_grad_1(c(0xf5, 0xc0, 0x8b));
        th.set_welcome_grad_2(c(0xe0, 0x8a, 0x4c));
        th.set_welcome_grad_3(c(0xc9, 0x6a, 0x32));
        th.set_copper_btn_text(c(0xff, 0xf3, 0xe2));
        th.set_mode_grad_1(c(0x3a, 0x24, 0x14));
        th.set_mode_grad_2(c(0x2a, 0x1a, 0x0e));
        th.set_mode_border(c(0x55, 0x3a, 0x22));
        th.set_code_keyword(c(0xe8, 0xa7, 0x6b));
        th.set_code_string(c(0xa9, 0xc1, 0x78));
        th.set_code_number(c(0xd4, 0xb0, 0x6a));
    } else {
        th.set_bg(c(0xf2, 0xea, 0xdf));
        th.set_surface(c(0xf4, 0xed, 0xe2));
        th.set_card(c(0xfa, 0xf5, 0xec));
        th.set_card_hover(c(0xf1, 0xe9, 0xdb));
        th.set_stroke(c(0xc6, 0xb0, 0x96));
        th.set_stroke_soft(c(0xdc, 0xcb, 0xb2));
        th.set_copper(c(0xb9, 0x6a, 0x38));
        th.set_copper_deep(c(0xa0, 0x5a, 0x2e));
        th.set_copper_light(c(0xa8, 0x5c, 0x2e));
        th.set_text(c(0x36, 0x2a, 0x1d));
        th.set_text_dim(c(0x71, 0x5d, 0x47));
        th.set_text_faint(c(0x9c, 0x88, 0x71));
        th.set_error(c(0xc2, 0x54, 0x3c));
        th.set_bg_grad_1(c(0xf6, 0xf0, 0xe7));
        th.set_bg_grad_2(c(0xf2, 0xea, 0xdf));
        th.set_bg_grad_3(c(0xec, 0xe2, 0xd3));
        th.set_side_grad_1(c(0xfa, 0xf5, 0xec));
        th.set_side_grad_2(c(0xf2, 0xeb, 0xe0));
        th.set_menu_bg(c(0xe9, 0xdf, 0xcf));
        th.set_menu_border(c(0xd8, 0xc8, 0xae));
        th.set_hover_bg(c(0xe6, 0xd9, 0xc3));
        th.set_chip_bg(c(0xee, 0xe3, 0xd2));
        th.set_chip_hover(c(0xe0, 0xd2, 0xbd));
        th.set_code_bg(c(0xfa, 0xf6, 0xee));
        th.set_row_bg(c(0xf1, 0xe9, 0xda));
        th.set_row_hover(c(0xea, 0xe0, 0xcc));
        th.set_row_active(c(0xf2, 0xe2, 0xc8));
        th.set_input_grad_1(c(0xf2, 0xeb, 0xdf));
        th.set_input_grad_2(c(0xec, 0xe4, 0xd5));
        th.set_badge_bg(Color::from_argb_u8(0xaa, 0xe3, 0xd3, 0xb8));
        th.set_del_hover_bg(c(0xec, 0xd0, 0xc0));
        th.set_btn_grad_1(c(0xe0, 0x8a, 0x4c));
        th.set_btn_grad_2(c(0xb8, 0x5c, 0x2a));
        th.set_btn_grad_hover_1(c(0xf0, 0x9a, 0x5c));
        th.set_btn_grad_hover_2(c(0xc9, 0x6a, 0x32));
        th.set_user_grad_1(c(0xa3, 0x5c, 0x2e));
        th.set_user_grad_2(c(0x8f, 0x4f, 0x28));
        th.set_user_border(c(0xb0, 0x6a, 0x3c));
        th.set_user_text(c(0xff, 0xe9, 0xd2));
        th.set_logo_grad_1(c(0xb9, 0x6a, 0x38));
        th.set_logo_grad_2(c(0x8f, 0x4f, 0x28));
        th.set_welcome_grad_1(c(0xb9, 0x6a, 0x38));
        th.set_welcome_grad_2(c(0xa8, 0x5c, 0x2e));
        th.set_welcome_grad_3(c(0x8f, 0x4f, 0x28));
        th.set_copper_btn_text(c(0xff, 0xf3, 0xe2));
        th.set_mode_grad_1(c(0xf0, 0xe4, 0xd2));
        th.set_mode_grad_2(c(0xe4, 0xd6, 0xc0));
        th.set_mode_border(c(0xd0, 0xbd, 0x9f));
        th.set_code_keyword(c(0xb9, 0x6a, 0x38));
        th.set_code_string(c(0x7d, 0x8f, 0x4a));
        th.set_code_number(c(0xa3, 0x74, 0x2e));
    }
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

fn agent_error_status(e: &str) -> String {
    let mut line = e.lines().next().unwrap_or("Ошибка").to_string();
    if line.chars().count() > 80 {
        line = line.chars().take(80).collect::<String>() + "…";
    }
    format!("{}{line}", trs("Ошибка · ", "Error · "))
}

struct AgentPlan {
    files: Vec<(String, String)>,
    install: Vec<String>,
}

const AGENT_CHAT_SUFFIX: &str = r#"

При ответе соблюдай формат:
1. Для КАЖДОГО создаваемого файла — отдельный код-блок, где после языка указано имя файла с расширением, например:

```python main.py
<полный код файла>
```

2. В самом конце ответа — отдельный код-блок с командами установки библиотек и зависимостей, язык блока — install:

```install
pip install requests
```

Если зависимостей нет — явно укажи это: оставь блок install пустым или напиши в нём строку "зависимостей нет".
Разрешены только команды установки пакетов (pip install). Никаких других системных команд."#;

fn is_display_error(out: &str) -> bool {
    let low = out.to_lowercase();
    [
        "no display",
        "cannot open display",
        "couldn't connect to display",
        "could not connect to display",
        "no display name",
        "display environment variable",
        "tclerror",
        "qt.qpa.plugin",
        "cannot open display",
        "xcb",
        "egl platform",
    ]
    .iter()
    .any(|p| low.contains(p))
}

fn looks_like_code_task(text: &str) -> bool {
    let t = text.to_lowercase();
    const KEYS: &[&str] = &[
        "напиши", "написать", "созда", "сдела", "реализу", "разработа", "сгенери",
        "программ", "скрипт", "код", "приложени", "сайт", "игру", "бота", "функци",
        "алгоритм", "калькулятор", "write", "create", "make", "build", "implement",
        "develop", "program", "script", "code", "function", "app", "game", "bot",
        "website", "generate",
    ];
    KEYS.iter().any(|k| t.contains(k))
}

fn agent_fix_prompt(
    task: &str,
    files: &[(String, String)],
    output: &str,
    attempt: usize,
) -> String {
    let files_txt = files
        .iter()
        .map(|(name, code)| format!("--- {name} ---\n{code}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let out_tail: String = output.chars().rev().take(AGENT_OUTPUT_TAIL).collect::<String>().chars().rev().collect();
    format!(
        r#"Программа завершается с ошибкой. Проанализируй проблему и верни ИСПРАВЛЕННЫЕ ПОЛНЫЕ версии всех файлов в том же формате (код-блоки с именами файлов и блок install, если зависимости изменились). Попытка исправления: {attempt}.

Задача: {task}

Текущие файлы:
{files_txt}

Вывод программы (stdout и stderr):
{out_tail}"#
    )
}

fn parse_agent_response(md: &str) -> AgentPlan {
    let mut install: Vec<String> = Vec::new();
    let mut raw: Vec<(String, Option<String>, String)> = Vec::new();
    let mut trailing: Option<String> = None;
    for (i, seg) in md.split("```").enumerate() {
        if i % 2 == 1 {
            let mut lines = seg.splitn(2, '\n');
            let info = lines.next().unwrap_or("").trim().to_string();
            let code = lines.next().unwrap_or("").trim_end().to_string();
            let (lang, mut filename) = fence_parts(&info);
            if filename.is_none() {
                filename = trailing.take();
            } else {
                trailing = None;
            }
            raw.push((lang.to_ascii_lowercase(), filename, code));
        } else {
            trailing = if seg.trim().is_empty() {
                trailing
            } else {
                trailing_filename(seg)
            };
            for line in seg.lines() {
                agent_collect_install_line(line, &mut install);
            }
        }
    }
    let code_blocks: Vec<(String, Option<String>, String)> = raw
        .into_iter()
        .filter(|(lang, _, code)| {
            let is_install_lang =
                matches!(lang.as_str(), "install" | "deps" | "dependencies");
            let is_shell = matches!(lang.as_str(), "bash" | "sh" | "shell" | "zsh");
            if is_install_lang {
                for line in code.lines() {
                    agent_collect_install_line(line, &mut install);
                }
                return false;
            }
            if is_shell {
                for line in code.lines() {
                    agent_collect_install_line(line, &mut install);
                }
                return false;
            }
            !code.trim().is_empty()
        })
        .collect();
    let mut files: Vec<(String, String)> = Vec::new();
    let total = code_blocks.len();
    for (idx, (lang, filename, code)) in code_blocks.into_iter().enumerate() {
        let mut name = filename
            .or_else(|| if total == 1 { Some(default_filename(&lang)) } else { None })
            .unwrap_or_else(|| format!("file{}.{}", idx + 1, agent_ext_of(&lang)));
        name = sanitize_filename(&name);
        if name.is_empty() {
            name = format!("file{}.txt", idx + 1);
        }
        while files.iter().any(|(n, _)| *n == name) {
            name = agent_unique_name(&name);
        }
        files.push((name, code));
    }
    install.dedup();
    AgentPlan { files, install }
}

fn agent_ext_of(lang: &str) -> String {
    let f = default_filename(lang);
    f.trim_start_matches("code.").to_string()
}

fn agent_unique_name(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{}-2{}", &name[..dot], &name[dot..]),
        _ => format!("{name}-2"),
    }
}

fn agent_collect_install_line(line: &str, out: &mut Vec<String>) {
    let t = line.trim();
    if t.starts_with("pip install")
        || t.starts_with("pip3 install")
        || (t.starts_with("python") && t.contains(" -m pip install"))
    {
        out.push(t.to_string());
    }
}

fn install_command_args(cmd: &str) -> Option<Vec<String>> {
    let c = cmd.trim();
    if c.is_empty() || c.starts_with('#') {
        return None;
    }
    if c.chars().any(|ch| ";|&><`$\\".contains(ch)) {
        return None;
    }
    let toks: Vec<String> = c.split_whitespace().map(str::to_string).collect();
    match toks[0].as_str() {
        "pip" | "pip3" => {
            if toks.len() > 2 && toks[1] == "install" {
                Some(toks)
            } else {
                None
            }
        }
        t if t.starts_with("python") => {
            if toks.len() > 4 && toks[1] == "-m" && toks[2] == "pip" && toks[3] == "install" {
                Some(toks)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn agent_tasks_root() -> PathBuf {
    let root = sessions_file()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .map(|p| p.join("agent"))
        .unwrap_or_else(|| PathBuf::from("/tmp/vireon-agent"));
    let _ = std::fs::create_dir_all(&root);
    root
}

fn agent_task_dir(base: Option<&str>) -> Result<PathBuf, String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = match base {
        Some(f) if !f.trim().is_empty() => {
            PathBuf::from(f.trim()).join(format!("vireon-task-{secs}"))
        }
        _ => agent_tasks_root().join(format!("task-{secs}")),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("Не удалось создать рабочую папку: {e}"))?;
    Ok(dir)
}

fn agent_entry_file(files: &[(String, String)]) -> Option<String> {
    let py: Vec<&String> = files
        .iter()
        .map(|(n, _)| n)
        .filter(|n| n.ends_with(".py"))
        .collect();
    if py.is_empty() {
        return None;
    }
    for pref in ["main.py", "app.py", "run.py"] {
        if py.iter().any(|n| n.as_str() == pref) {
            return Some(pref.to_string());
        }
    }
    Some(py[0].clone())
}

#[derive(Clone)]
struct AgentUi {
    ui: slint::Weak<AppWindow>,
    row: usize,
    active_chat: usize,
}

impl AgentUi {
    fn with_msg(&self, f: impl FnOnce(&mut ChatMsg) + Send + 'static) {
        let ui = self.ui.clone();
        let row = self.row;
        let active_chat = self.active_chat;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui.upgrade() else { return };
            if ui.get_active_chat() as usize != active_chat {
                return;
            }
            let model = ui.get_chat_history();
            let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() else {
                return;
            };
            if row >= vm.row_count() {
                return;
            }
            let mut msg = vm.row_data(row).unwrap();
            f(&mut msg);
            vm.set_row_data(row, msg);
        });
    }

    fn log(&self, kind: i32, text: &str) {
        let text = text.to_string();
        self.with_msg(move |msg| {
            let model = msg.agent_log.clone();
            if let Some(vm) = model.as_any().downcast_ref::<VecModel<AgentLogLine>>() {
                vm.push(AgentLogLine {
                    kind,
                    text: text.into(),
                });
            }
        });
    }

    fn status(&self, status: &str, running: bool) {
        let status = status.to_string();
        self.with_msg(move |msg| {
            msg.agent_status = status.into();
            msg.agent_running = running;
        });
    }
}

fn agent_create_venv(dir: &std::path::Path, ui: &AgentUi) -> Result<(), String> {
    let venv = dir.join(".venv");
    if venv.exists() {
        return Ok(());
    }
    ui.log(2, "$ python3 -m venv .venv");
    let out = Command::new("python3")
        .args(["-m", "venv", ".venv"])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("{}: {e}", trs("Не удалось запустить python3 (нужен Python 3)", "Failed to run python3 (Python 3 required)")))?;
    if !out.status.success() {
        return Err(format!(
            "{}: {}",
            trs("Не удалось создать окружение .venv", "Failed to create the .venv environment"),
            String::from_utf8_lossy(&out.stderr).chars().take(500).collect::<String>()
        ));
    }
    Ok(())
}

fn agent_install(
    dir: &std::path::Path,
    cmd: &str,
    ui: &AgentUi,
) -> Result<(), String> {
    let Some(toks) = install_command_args(cmd) else {
        ui.log(
            4,
            &format!(
                "{}: {cmd}",
                trs("Команда заблокирована (разрешён только pip install в .venv)", "Command blocked (only pip install into .venv is allowed)")
            ),
        );
        return Ok(());
    };
    let (program, args) = match toks[0].as_str() {
        "pip" | "pip3" => (dir.join(".venv/bin/pip"), toks[1..].to_vec()),
        _ => (dir.join(".venv/bin/python"), toks[1..].to_vec()),
    };
    if !program.exists() {
        return Err(format!(
        "{}: {}",
        trs("Не найден интерпретатор", "Interpreter not found"),
        program.display()
    ));
    }
    ui.log(2, &format!("$ {} ({})", toks.join(" "), trs("в .venv", "in .venv")));
    let out = Command::new(&program)
        .args(&args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("{}: {e}", trs("Не удалось выполнить установку", "Failed to run installation")))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    for line in stdout.lines().last().into_iter() {
        if !line.trim().is_empty() {
            ui.log(3, line);
        }
    }
    if !out.status.success() {
        let tail: String = stderr.chars().rev().take(300).collect::<String>().chars().rev().collect();
        ui.log(4, &format!("{}: {tail}", trs("Установка завершилась с ошибкой", "Installation failed")));
    }
    Ok(())
}

fn agent_run(
    dir: &std::path::Path,
    entry: &str,
    cancel: &std::sync::atomic::AtomicBool,
    child_slot: &Arc<Mutex<Option<std::process::Child>>>,
    ui: &AgentUi,
) -> Result<(i32, String), String> {
    use std::io::Read;
    use std::sync::atomic::Ordering;
    let program = dir.join(".venv/bin/python");
    if !program.exists() {
        return Err(trs("Виртуальное окружение .venv не найдено", "The .venv virtual environment was not found").into());
    }
    ui.log(2, &format!("$ .venv/bin/python {entry}"));
    let out = Arc::new(Mutex::new(String::new()));
    let err_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut child = Command::new(&program)
        .arg(entry)
        .current_dir(dir)
        .env("PYTHONUNBUFFERED", "1")
        .env("DISPLAY", "")
        .env("WAYLAND_DISPLAY", "")
        .env("SDL_VIDEODRIVER", "dummy")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", trs("Не удалось запустить программу", "Failed to start the program")))?;
    let stdout: Box<dyn Read + Send> = Box::new(child.stdout.take().unwrap());
    let stderr: Box<dyn Read + Send> = Box::new(child.stderr.take().unwrap());
    for (reader, kind) in [(stdout, 3), (stderr, 4)] {
        let ui_p = ui.clone();
        let out_p = out.clone();
        let err_p = err_seen.clone();
        thread::spawn(move || {
            let mut buf = String::new();
            let mut reader = reader;
            loop {
                buf.clear();
                let mut byte = [0u8; 1];
                match reader.read(&mut byte) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if byte[0] == b'\n' {
                            let line = buf.clone();
                            if kind == 4 {
                                err_p.store(true, Ordering::SeqCst);
                            }
                            out_p.lock().unwrap().push_str(&line);
                            out_p.lock().unwrap().push('\n');
                            ui_p.log(kind, line.trim_end());
                            buf.clear();
                        } else {
                            buf.push(byte[0] as char);
                        }
                    }
                }
            }
            if !buf.trim().is_empty() {
                if kind == 4 {
                    err_p.store(true, Ordering::SeqCst);
                }
                out_p.lock().unwrap().push_str(&buf);
                ui_p.log(kind, buf.trim_end());
            }
        });
    }
    *child_slot.lock().unwrap() = Some(child);
    let start = std::time::Instant::now();
    let mut cancelled = false;
    let mut auto_stopped = false;
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            cancelled = true;
            break None;
        }
        let st = child_slot
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .try_wait()
            .map_err(|e| format!("{}: {e}", trs("Ошибка ожидания процесса", "Error waiting for the process")))?;
        if let Some(st) = st {
            break Some(st);
        }
        if start.elapsed() > Duration::from_secs(AGENT_GUI_STOP_SECS) && !err_seen.load(Ordering::SeqCst) {
            auto_stopped = true;
            break None;
        }
        if start.elapsed() > Duration::from_secs(AGENT_RUN_TIMEOUT_SECS) {
            ui.log(
                4,
                &trf(
                    "Превышен лимит времени ({}) с — процесс остановлен",
                    "Time limit exceeded ({}) s — process stopped",
                    &[&AGENT_RUN_TIMEOUT_SECS.to_string()],
                ),
            );
            break None;
        }
        thread::sleep(Duration::from_millis(100));
    };
    if let Some(child) = child_slot.lock().unwrap().as_mut() {
        let _ = child.kill();
    }
    if let Some(mut child) = child_slot.lock().unwrap().take() {
        let _ = child.wait();
    }
    *child_slot.lock().unwrap() = None;
    if cancelled {
        out.lock().unwrap().push_str(&format!("\n{}\n", trs("выполнение остановлено пользователем", "execution stopped by the user")));
        return Ok((-1, out.lock().unwrap().clone()));
    }
    if auto_stopped {
        ui.log(
            6,
            &trf(
                "Программа работает без ошибок — тестовый запуск остановлен через {} с",
                "Program runs without errors — test run stopped after {} s",
                &[&AGENT_GUI_STOP_SECS.to_string()],
            ),
        );
        return Ok((0, out.lock().unwrap().clone()));
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    if code == -1 {
        out.lock().unwrap().push_str(&format!("\n{}\n", trs("превышен лимит времени выполнения", "execution time limit exceeded")));
    }
    let text = out.lock().unwrap().clone();
    if code != 0 && is_display_error(&text) {
        ui.log(
            1,
            &trs(
                "Окно приложения подавлено (нет доступа к дисплею) — код считается рабочим",
                "Application window suppressed (no display access) — code treated as working",
            ),
        );
        return Ok((0, text));
    }
    Ok((code, text))
}

fn agent_task_new(
    ui: &AgentUi,
    cancel: &std::sync::atomic::AtomicBool,
    child_slot: &Arc<Mutex<Option<std::process::Child>>>,
    cfg: &ModelCfg,
    sys_prompt: Option<&str>,
    task: &str,
    first_answer: &str,
    base_dir: Option<&str>,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let dir = agent_task_dir(base_dir)?;
    ui.log(0, &trf("Рабочая папка: {}", "Working folder: {}", &[&dir.display().to_string()]));
    let mut history: Vec<(String, String)> = vec![
        ("user".into(), task.to_string()),
        ("assistant".into(), first_answer.to_string()),
    ];
    let mut answer = first_answer.to_string();
    let mut plan = parse_agent_response(first_answer);
    let mut attempt: usize = 0;
    let mut commands: usize = 0;
    let mut venv_ready = false;
    loop {
        ui.status(&trs("Выполняю…", "Running…"), true);
        if plan.files.is_empty() {
            if attempt >= AGENT_MAX_ATTEMPTS {
                ui.status(&trs("Ошибка · модель не вернула файлов", "Error · model returned no files"), false);
                return Err(trs("Модель не вернула файлов — лимит попыток исчерпан", "Model returned no files — attempt limit exhausted").into());
            }
            ui.log(4, &trs("Модель не вернула файлов, запрашиваю исправление", "Model returned no files, requesting a fix"));
            history = vec![
                ("user".into(), task.to_string()),
                ("assistant".into(), answer.clone()),
                (
                    "user".into(),
                    agent_fix_prompt(task, &[], &trs("В ответе не было код-блоков с именами файлов.", "The response contained no code blocks with file names."), attempt + 1),
                ),
            ];
            ui.status(
                &trf("Исправление · попытка {}/{}", "Fixing · attempt {}/{}", &[&(attempt + 1).to_string(), &AGENT_MAX_ATTEMPTS.to_string()]),
                true,
            );
            answer = request_chat(cfg, &with_system_prompt(&history, sys_prompt))?;
            if cancel.load(Ordering::SeqCst) {
                ui.status(&trs("Остановлено", "Stopped"), false);
                return Ok(());
            }
            plan = parse_agent_response(&answer);
            attempt += 1;
            continue;
        }
        for (name, code) in &plan.files {
            let path = dir.join(name);
            std::fs::write(&path, code)
                .map_err(|e| format!("{} {}: {e}", trs("Не удалось записать", "Failed to write"), path.display()))?;
            ui.log(5, &trf("Файл: {} ({} байт)", "File: {} ({} bytes)", &[name, &code.len().to_string()]));
        }
        if !venv_ready {
            commands += 1;
            agent_create_venv(&dir, ui)?;
            venv_ready = true;
        }
        if plan.install.is_empty() {
            ui.log(1, &trs("Зависимости не требуются", "No dependencies required"));
        }
        for cmd in &plan.install {
            commands += 1;
            agent_install(&dir, cmd, ui)?;
            if cancel.load(Ordering::SeqCst) {
                ui.status(&trs("Остановлено", "Stopped"), false);
                return Ok(());
            }
        }
        let Some(entry) = agent_entry_file(&plan.files) else {
            if attempt >= AGENT_MAX_ATTEMPTS {
                ui.status(&trs("Ошибка · нет файла для запуска", "Error · no file to run"), false);
                return Err(trs("В ответе нет Python-файла для запуска — лимит попыток исчерпан", "No Python file to run in the response — attempt limit exhausted").into());
            }
            ui.log(4, &trs("В ответе нет Python-файла для запуска, запрашиваю исправление", "No Python file to run in the response, requesting a fix"));
            history = vec![
                ("user".into(), task.to_string()),
                ("assistant".into(), answer.clone()),
                (
                    "user".into(),
                    agent_fix_prompt(
                        task,
                        &plan.files,
                        &trs("Нет исполняемого Python-файла (нужен main.py).", "No executable Python file (main.py required)."),
                        attempt + 1,
                    ),
                ),
            ];
            ui.status(
                &trf("Исправление · попытка {}/{}", "Fixing · attempt {}/{}", &[&(attempt + 1).to_string(), &AGENT_MAX_ATTEMPTS.to_string()]),
                true,
            );
            answer = request_chat(cfg, &with_system_prompt(&history, sys_prompt))?;
            if cancel.load(Ordering::SeqCst) {
                ui.status(&trs("Остановлено", "Stopped"), false);
                return Ok(());
            }
            plan = parse_agent_response(&answer);
            attempt += 1;
            continue;
        };
        commands += 1;
        let (code, output) = agent_run(&dir, &entry, cancel, child_slot, ui)?;
        if cancel.load(Ordering::SeqCst) {
            ui.status(&trs("Остановлено", "Stopped"), false);
            return Ok(());
        }
        if code == 0 {
            ui.log(6, &trs("Программа успешно завершилась (код 0)", "Program finished successfully (code 0)"));
            ui.status(&format!("Ran {commands} commands"), false);
            return Ok(());
        }
        if code < 0 {
            ui.status(&trs("Ошибка · превышен лимит времени выполнения", "Error · execution time limit exceeded"), false);
            return Err(format!(
                "{}\n{output}",
                trs("Программа не завершилась штатно (таймаут или сбой). Вывод:", "Program did not exit normally (timeout or crash). Output:")
            ));
        }
        ui.log(4, &trf("Программа завершилась с кодом {}", "Program exited with code {}", &[&code.to_string()]));
        if attempt >= AGENT_MAX_ATTEMPTS {
            ui.status(&trf("Ошибка · код {}", "Error · code {}", &[&code.to_string()]), false);
            return Err(trf(
                "Программа завершилась с кодом {code} — лимит попыток ({max}) исчерпан",
                "Program exited with code {code} — attempt limit ({max}) exhausted",
                &[&code.to_string(), &AGENT_MAX_ATTEMPTS.to_string()],
            ));
        }
        ui.log(0, &trf("Отправляю ошибку модели (попытка {}/{})…", "Sending the error to the model (attempt {}/{})…", &[&(attempt + 1).to_string(), &AGENT_MAX_ATTEMPTS.to_string()]));
        history = vec![
            ("user".into(), task.to_string()),
            ("assistant".into(), answer.clone()),
            (
                "user".into(),
                agent_fix_prompt(task, &plan.files, &output, attempt + 1),
            ),
        ];
        ui.status(
                &trf("Исправление · попытка {}/{}", "Fixing · attempt {}/{}", &[&(attempt + 1).to_string(), &AGENT_MAX_ATTEMPTS.to_string()]),
                true,
            );
        answer = request_chat(cfg, &with_system_prompt(&history, sys_prompt))?;
        if cancel.load(Ordering::SeqCst) {
            ui.status(&trs("Остановлено", "Stopped"), false);
            return Ok(());
        }
        plan = parse_agent_response(&answer);
        attempt += 1;
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;

    let models = Rc::new(VecModel::<ModelInfo>::default());
    ui.set_connected_models(ModelRc::from(models.clone()));
    let chat = Rc::new(VecModel::<ChatMsg>::default());
    ui.set_chat_history(ModelRc::from(chat.clone()));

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
    let projects = Arc::new(Mutex::new(loaded_projects));
    let active = Rc::new(std::cell::Cell::new(
        loaded_active.min(sessions.lock().unwrap().len() - 1),
    ));
    {
        let cur = sessions.lock().unwrap()[active.get()].clone();
        load_chat_into_ui(&ui, &cur);
        refresh_sidebar(&ui, &projects.lock().unwrap(), &sessions.lock().unwrap(), active.get());
    }

    let app_settings = Arc::new(Mutex::new(load_settings()));
    {
        let s = app_settings.lock().unwrap().clone();
        LANG_EN.store(s.lang_en, std::sync::atomic::Ordering::SeqCst);
        apply_theme(&ui, s.theme_dark);
        ui.global::<L10n>().set_en(s.lang_en);
        ui.set_theme_dark(s.theme_dark);
        ui.set_lang_en(s.lang_en);
        ui.set_opt_auto_scroll(s.auto_scroll);
        ui.set_opt_open_last(s.open_last_chat);
        ui.set_sys_prompt_default(s.sys_default.text.clone().into());
        ui.set_sys_prompt_default_on(s.sys_default.enabled);
        for m in &s.models {
            models.push(ModelInfo {
                name: m.name.clone().into(),
                power: m.power.clone().into(),
                url: m.url.clone().into(),
                key: m.key.clone().into(),
                manual: m.manual,
                prompt_set: s
                    .model_prompts
                    .get(&m.name)
                    .map(|p| p.enabled && !p.text.trim().is_empty())
                    .unwrap_or(false),
            });
        }
        if let Some(first) = models.iter().next() {
            ui.set_selected_model(first.name.clone());
        }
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
        refresh_sidebar(&ui, &projects.lock().unwrap(), &sessions.lock().unwrap(), idx);
        save_sessions(&sessions.lock().unwrap(), &projects.lock().unwrap(), idx);
    }

    let ui_weak = ui.as_weak();
    let sessions_new = sessions.clone();
    let projects_new = projects.clone();
    let active_new = active.clone();
    ui.on_new_chat(move || {
        let ui = ui_weak.upgrade().unwrap();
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
        refresh_sidebar(&ui, &projects_new.lock().unwrap(), &sessions_new.lock().unwrap(), idx);
        save_sessions(&sessions_new.lock().unwrap(), &projects_new.lock().unwrap(), idx);
    });

    let ui_weak = ui.as_weak();
    let sessions_sel = sessions.clone();
    let projects_sel = projects.clone();
    let active_sel = active.clone();
    ui.on_sidebar_click(move |kind, index| {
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
            );
            save_sessions(
                &sessions_sel.lock().unwrap(),
                &projects_sel.lock().unwrap(),
                active_sel.get(),
            );
            return;
        }
        if kind != 1 && kind != 2 {
            return;
        }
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
        refresh_sidebar(
            &ui,
            &projects_sel.lock().unwrap(),
            &sessions_sel.lock().unwrap(),
            index,
        );
        save_sessions(
            &sessions_sel.lock().unwrap(),
            &projects_sel.lock().unwrap(),
            index,
        );
    });

    let ui_weak = ui.as_weak();
    let sessions_pchat = sessions.clone();
    let projects_pchat = projects.clone();
    let active_pchat = active.clone();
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
    ui.on_pick_project_folder(move || ask_dir_path()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
        .into());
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
        ui.set_generating(false);
        ui.set_status("".into());
        ui.set_chat_content_y(0.0);
        load_chat_into_ui(
            &ui,
            &ChatSession { title: String::new(), messages: Vec::new(), project: pname },
        );
        refresh_sidebar(&ui, &projects_wiz.lock().unwrap(), &sessions_wiz.lock().unwrap(), idx);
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
    ui.on_add_model(move |name, url, key, power| {
        let ui = ui_weak.upgrade().unwrap();
        let name = name.trim().to_string();
        let url = url.trim().to_string();
        if name.is_empty() || url.is_empty() {
            ui.set_settings_error(trs("Заполните название и адрес", "Fill in the name and address").into());
            return;
        }
        if models_add.iter().any(|m| m.name.as_str() == name) {
            ui.set_settings_error(trs("Модель с таким названием уже подключена", "A model with this name is already connected").into());
            return;
        }
        ui.set_settings_error("".into());
        models_add.push(ModelInfo {
            name: name.clone().into(),
            power,
            url: url.into(),
            key: key.trim().to_string().into(),
            manual: true,
            prompt_set: false,
        });
        ui.set_selected_model(name.into());
        {
            let mut st = settings_add.lock().unwrap();
            sync_models_settings(&models_add, &mut st);
            save_settings(&st);
        }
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
            sync_models_settings(&models_remove, &mut s);
            save_settings(&s);
        }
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
            ui.set_status(trs("Не удалось определить имя файла", "Could not determine the file name").into());
            return;
        }
        match ask_save_path(&fname) {
            Some(path) => match std::fs::write(&path, code.as_str()) {
                Ok(_) => ui.set_status(
                    trf("Файл сохранён: {}", "File saved: {}", &[&path.display().to_string()]).into(),
                ),
                Err(e) => ui.set_status(trf("Ошибка сохранения: {}", "Save error: {}", &[&e.to_string()]).into()),
            },
            None => ui.set_status(trs("Сохранение отменено", "Save cancelled").into()),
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
                                    prompt_set: settings_models
                                        .lock()
                                        .unwrap()
                                        .model_prompts
                                        .get(id.as_str())
                                        .map(|p| p.enabled && !p.text.trim().is_empty())
                                        .unwrap_or(false),
                                });
                            }
                            let added = rows.len() - manual.len();
                            vec_model.set_vec(rows);
                            {
                                let mut st = settings_models.lock().unwrap();
                                sync_models_settings(&vec_model, &mut st);
                                save_settings(&st);
                            }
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

    let agent_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let agent_child = Arc::new(Mutex::new(None::<std::process::Child>));
    let cancel_send = agent_cancel.clone();
    let child_send = agent_child.clone();

    let ui_weak = ui.as_weak();
    let models_send = models.clone();
    let chat_send = chat.clone();
    let sessions_send = sessions.clone();
    let projects_send = projects.clone();
    let active_send = active.clone();
    let settings_send = app_settings.clone();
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
            ui.set_status(trs("Модель не подключена — добавьте её в настройках", "No model connected — add one in Settings").into());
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
                code_lines: empty_code_lines(),
            }]))),
            agent_log: ModelRc::from(Rc::new(VecModel::from(Vec::<AgentLogLine>::new()))),
            agent_status: "".into(),
            agent_running: false,
        });
        refresh_sidebar(&ui, &projects_send.lock().unwrap(), &sessions_send.lock().unwrap(), send_idx);
        save_sessions(&sessions_send.lock().unwrap(), &projects_send.lock().unwrap(), send_idx);
        ui.set_generating(true);
        ui.set_status(trf("Отправка запроса к {}...", "Sending request to {}...", &[&cfg.name]).into());
        let is_code_task = looks_like_code_task(&text);
        let mut snapshot = sessions_send.lock().unwrap()[send_idx].messages.clone();
        if let Some(last) = snapshot.last_mut() {
            if last.0 == "user" && is_code_task {
                last.1 = format!("{}\n\n{}", last.1, AGENT_CHAT_SUFFIX);
            }
        }
        let (proj_instr, proj_folder) = {
            let store = sessions_send.lock().unwrap();
            let pname = store[send_idx].project.clone();
            projects_send
                .lock()
                .unwrap()
                .iter()
                .find(|p| p.name == pname)
                .map(|p| (p.instructions.clone(), p.folder.clone()))
                .unwrap_or_default()
        };
        let sys_prompt = merge_system_prompts(&[
            Some(proj_instr),
            system_prompt_for(&settings_send.lock().unwrap(), &cfg.name),
        ]);
        let msgs = with_system_prompt(&snapshot, sys_prompt.as_deref());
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
        let cancel_run = cancel_send.clone();
        let child_run = child_send.clone();
        let projects_answer = projects_send.clone();
        thread::spawn(move || {
            let result = request_chat(&cfg, &msgs);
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
                            let mut agent_row: Option<usize> = None;
                            if active_now == send_idx {
                                let model = ui.get_chat_history();
                                if let Some(vm) = model.as_any().downcast_ref::<VecModel<ChatMsg>>() {
                                    let row = vm.row_count();
                                    vm.push(ChatMsg {
                                        role: "assistant".into(),
                                        blocks: parse_markdown(&answer),
                                        agent_log: ModelRc::from(Rc::new(VecModel::from(
                                            Vec::<AgentLogLine>::new(),
                                        ))),
                                        agent_status: "".into(),
                                        agent_running: false,
                                    });
                                    agent_row = Some(row);
                                }
                            }
                            refresh_sidebar(&ui, &projects_answer.lock().unwrap(), &sessions_answer.lock().unwrap(), active_now);
                            save_sessions(&sessions_answer.lock().unwrap(), &projects_answer.lock().unwrap(), active_now);
                            ui.set_status("".into());
                            if let Some(row) = agent_row {
                                let plan = parse_agent_response(&answer);
                                if is_code_task
                                    && !plan.files.is_empty()
                                    && !AGENT_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst)
                                {
                                    let aui = AgentUi {
                                        ui: ui_weak2.clone(),
                                        row,
                                        active_chat: send_idx,
                                    };
                                    aui.status(&trs("Выполняю…", "Running…"), true);
                                    let cancel = cancel_run.clone();
                                    let child = child_run.clone();
                                    let cfg_a = cfg.clone();
                                    let task_text = format!("{text}\n\n{AGENT_CHAT_SUFFIX}");
                                    let answer_a = answer.clone();
                                    let sys_agent = sys_prompt.clone();
                                    let base_dir = proj_folder.clone();
                                    thread::spawn(move || {
                                        if let Err(e) = agent_task_new(
                                            &aui, &cancel, &child, &cfg_a, sys_agent.as_deref(),
                                            &task_text, &answer_a, Some(base_dir.as_str()),
                                        ) {
                                            aui.log(4, &e);
                                            aui.status(&agent_error_status(&e), false);
                                        }
                                        AGENT_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
                                    });
                                }
                            }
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

    let cancel_agent = agent_cancel.clone();
    let child_agent = agent_child.clone();
    ui.on_agent_stop(move || {
        cancel_agent.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(child) = child_agent.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    });

    let ui_weak = ui.as_weak();
    let settings_theme = app_settings.clone();
    ui.on_theme_changed(move |dark| {
        let ui = ui_weak.upgrade().unwrap();
        apply_theme(&ui, dark);
        ui.set_theme_dark(dark);
        let mut s = settings_theme.lock().unwrap();
        s.theme_dark = dark;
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

    ui.run()
}

#[cfg(test)]
mod agent_tests {
    use super::*;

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
    fn display_error_detection() {
        assert!(is_display_error("_tkinter.TclError: no display name and no $DISPLAY environment variable"));
        assert!(is_display_error("qt.qpa.plugin: could not connect to display"));
        assert!(is_display_error("cannot open display"));
        assert!(!is_display_error("Traceback (most recent call last):\nZeroDivisionError: division by zero"));
        assert!(!is_display_error(""));
    }

    #[test]
    fn settings_models_roundtrip() {
        let mut s = AppSettings::default();
        s.models.push(StoredModel {
            name: "gpt-test".into(),
            url: "https://api.example.com/v1".into(),
            key: "sk-test".into(),
            power: "Средняя".into(),
            manual: true,
        });
        s.models.push(StoredModel {
            name: "auto-model".into(),
            url: "https://api.example.com/v1".into(),
            key: String::new(),
            power: "Лёгкая".into(),
            manual: false,
        });
        let doc = serde_json::json!({
            "theme_dark": s.theme_dark,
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
                    "url": m.url,
                    "key": m.key,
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
    }

    #[test]
    fn code_task_detection() {
        assert!(looks_like_code_task("Напиши калькулятор на Python"));
        assert!(looks_like_code_task("Создай файл index.html"));
        assert!(looks_like_code_task("Сделай бота для телеграма"));
        assert!(looks_like_code_task("write a snake game"));
        assert!(!looks_like_code_task("Кто ты?"));
        assert!(!looks_like_code_task("Привет, как дела?"));
        assert!(!looks_like_code_task("Что ты умеешь?"));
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

    #[test]
    fn parse_files_and_install() {
        let md = "Решение ниже.\n\n```python main.py\nprint('hi')\n```\n\n```install\npip install requests\npip install rich\n```\n";
        let plan = parse_agent_response(md);
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].0, "main.py");
        assert_eq!(plan.files[0].1, "print('hi')");
        assert_eq!(plan.install, vec!["pip install requests", "pip install rich"]);
    }

    #[test]
    fn parse_empty_install_means_no_deps() {
        let md = "```python main.py\nprint(1)\n```\n\n```install\n# зависимостей нет\n```\n";
        let plan = parse_agent_response(md);
        assert_eq!(plan.files.len(), 1);
        assert!(plan.install.is_empty());
    }

    #[test]
    fn parse_without_filename_uses_default() {
        let md = "```python\nprint(1)\n```\n";
        let plan = parse_agent_response(md);
        assert_eq!(plan.files[0].0, "code.py");
    }

    #[test]
    fn parse_dedupes_duplicate_names() {
        let md = "```python main.py\nprint(1)\n```\n```python main.py\nprint(2)\n```\n";
        let plan = parse_agent_response(md);
        assert_eq!(plan.files.len(), 2);
        assert_eq!(plan.files[0].0, "main.py");
        assert_eq!(plan.files[1].0, "main-2.py");
    }

    #[test]
    fn install_args_allowlist() {
        assert!(install_command_args("pip install requests").is_some());
        assert!(install_command_args("pip3 install numpy==1.2").is_some());
        assert!(install_command_args("python3 -m pip install pandas").is_some());
        assert!(install_command_args("rm -rf /").is_none());
        assert!(install_command_args("pip").is_none());
        assert!(install_command_args("pip uninstall requests").is_none());
        assert!(install_command_args("pip install a; b").is_none());
        assert!(install_command_args("pip install $(x)").is_none());
        assert!(install_command_args("# comment").is_none());
    }

    #[test]
    fn entry_file_prefers_main() {
        let files = vec![
            ("utils.py".to_string(), "".to_string()),
            ("main.py".to_string(), "".to_string()),
        ];
        assert_eq!(agent_entry_file(&files).as_deref(), Some("main.py"));
        assert!(agent_entry_file(&[("main.rs".to_string(), "".to_string())]).is_none());
    }

    #[test]
    fn unique_names() {
        assert_eq!(agent_unique_name("main.py"), "main-2.py");
        assert_eq!(agent_unique_name("Makefile"), "Makefile-2");
    }
}

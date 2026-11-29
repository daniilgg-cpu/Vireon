slint::include_modules!();

use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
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

fn request_chat(cfg: &ModelCfg, text: &str) -> Result<String, String> {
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
        "messages": [{"role": "user", "content": text}],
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

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;

    let models = Rc::new(VecModel::<ModelInfo>::default());
    ui.set_connected_models(ModelRc::from(models.clone()));
    let cfgs: Rc<RefCell<Vec<ModelCfg>>> = Rc::new(RefCell::new(Vec::new()));

    let ui_weak = ui.as_weak();
    let models_c = models.clone();
    let cfgs_add = cfgs.clone();
    ui.on_add_model(move |name, url, key, power| {
        let ui = ui_weak.upgrade().unwrap();
        let name = name.trim().to_string();
        let url = url.trim().to_string();
        if name.is_empty() || url.is_empty() {
            ui.set_settings_error("Заполните название и адрес".into());
            return;
        }
        if cfgs_add.borrow().iter().any(|m| m.name == name) {
            ui.set_settings_error("Модель с таким названием уже подключена".into());
            return;
        }
        ui.set_settings_error("".into());
        cfgs_add.borrow_mut().push(ModelCfg {
            name: name.clone(),
            url,
            key: key.trim().to_string(),
        });
        models_c.push(ModelInfo {
            name: name.clone().into(),
            power: power.into(),
        });
        ui.set_selected_model(name.into());
    });

    let ui_weak = ui.as_weak();
    let cfgs_send = cfgs.clone();
    ui.on_send_message(move |text| {
        let ui = ui_weak.upgrade().unwrap();
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let selected = ui.get_selected_model().to_string();
        let cfg = cfgs_send
            .borrow()
            .iter()
            .find(|m| m.name == selected)
            .cloned();
        let Some(cfg) = cfg else {
            ui.set_status("Модель не подключена — добавьте её в настройках".into());
            return;
        };
        let cfg_name = cfg.name.clone();
        ui.set_status(format!("Отправка запроса к {}...", cfg_name).into());
        let ui_weak2 = ui_weak.clone();
        thread::spawn(move || {
            let result = request_chat(&cfg, &text);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak2.upgrade() {
                    match result {
                        Ok(answer) => ui.set_status(
                            format!(
                                "{}: {}",
                                cfg_name,
                                answer.chars().take(200).collect::<String>()
                            )
                            .into(),
                        ),
                        Err(e) => ui.set_status(format!("Ошибка: {e}").into()),
                    }
                }
            });
        });
    });

    ui.run()
}

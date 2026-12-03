use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::Window;

pub fn window() -> Result<Window, String> {
    web_sys::window().ok_or_else(|| "Браузерное окно недоступно".to_string())
}

pub fn js_err(v: JsValue) -> String {
    match v.as_string() {
        Some(s) => s,
        None => format!("{v:?}"),
    }
}

pub fn storage_get(key: &str) -> Option<String> {
    let window = web_sys::window()?;
    let storage = window.local_storage().ok().flatten()?;
    storage.get_item(key).ok().flatten()
}

pub fn storage_set(key: &str, value: &str) {
    if let Some(window) = web_sys::window() {
        if let Ok(Some(storage)) = window.local_storage() {
            let _ = storage.set_item(key, value);
        }
    }
}

pub fn http_sync(
    method: &str,
    url: &str,
    auth: Option<&str>,
    body: Option<&str>,
) -> Result<String, String> {
    let xhr = web_sys::XmlHttpRequest::new().map_err(|_| "Не удалось создать запрос".to_string())?;
    xhr.open_with_async(method, url, false)
        .map_err(js_err)?;
    if let Some(k) = auth {
        if !k.is_empty() {
            xhr.set_request_header("Authorization", &format!("Bearer {k}"))
                .map_err(js_err)?;
        }
    }
    let sent = match body {
        Some(b) => {
            xhr.set_request_header("Content-Type", "application/json")
                .map_err(js_err)?;
            xhr.send_with_opt_str(Some(b))
        }
        None => xhr.send(),
    };
    sent.map_err(|e| format!("Сеть: {}", js_err(e)))?;
    let status = xhr.status().unwrap_or(0);
    let text = xhr
        .response_text()
        .ok()
        .flatten()
        .unwrap_or_default();
    if (200..300).contains(&status) {
        Ok(text)
    } else {
        let snippet: String = text.chars().take(300).collect();
        Err(format!("HTTP {status}: {snippet}"))
    }
}

async fn fetch_response(
    url: &str,
    auth: &str,
    body: &str,
) -> Result<web_sys::Response, String> {
    let window = window()?;
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    let headers = web_sys::Headers::new().map_err(js_err)?;
    headers
        .append("Content-Type", "application/json")
        .map_err(js_err)?;
    if !auth.is_empty() {
        headers
            .append("Authorization", &format!("Bearer {auth}"))
            .map_err(js_err)?;
    }
    init.set_headers(&headers.into());
    init.set_body(&JsValue::from_str(body));
    let request = web_sys::Request::new_with_str_and_init(url, &init).map_err(js_err)?;
    let resp_value = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|e| format!("Сеть: {}", js_err(e)))?;
    resp_value
        .dyn_into()
        .map_err(|_| "Некорректный ответ".to_string())
}

async fn response_text(resp: &web_sys::Response) -> String {
    match resp.text() {
        Ok(p) => match JsFuture::from(p).await {
            Ok(v) => v.as_string().unwrap_or_default(),
            Err(_) => String::new(),
        },
        Err(_) => String::new(),
    }
}

pub async fn http_sse(
    url: &str,
    auth: &str,
    body: &str,
    on_data: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let resp = fetch_response(url, auth, body).await?;
    let status = resp.status();
    if !(200..300).contains(&status) {
        let text = response_text(&resp).await;
        let snippet: String = text.chars().take(300).collect();
        return Err(format!("HTTP {status}: {snippet}"));
    }
    let stream = resp
        .body()
        .ok_or_else(|| "Поток ответа недоступен".to_string())?;
    let reader = stream
        .get_reader()
        .unchecked_into::<web_sys::ReadableStreamDefaultReader>();
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let res = JsFuture::from(reader.read())
            .await
            .map_err(js_err)?;
        let done = js_sys::Reflect::get(&res, &JsValue::from_str("done"))
            .map_err(js_err)?
            .is_truthy();
        if done {
            break;
        }
        let value = js_sys::Reflect::get(&res, &JsValue::from_str("value"))
            .map_err(js_err)?;
        let chunk: js_sys::Uint8Array = value
            .dyn_into()
            .map_err(|_| "Некорректный чанк потока".to_string())?;
        buf.extend_from_slice(&chunk.to_vec());
        loop {
            let Some(pos) = buf.iter().position(|&b| b == b'\n') else {
                break;
            };
            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]);
            let line = line.trim();
            if !line.starts_with("data:") {
                continue;
            }
            let data = line[5..].trim();
            if data == "[DONE]" {
                return Ok(());
            }
            on_data(data);
        }
    }
    Ok(())
}

pub async fn pick_files() -> Vec<(String, Vec<u8>)> {
    let window = match window() {
        Ok(w) => w,
        Err(_) => return Vec::new(),
    };
    let Some(document) = window.document() else {
        return Vec::new();
    };
    let Some(input) = document
        .create_element("input")
        .ok()
        .and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok())
    else {
        return Vec::new();
    };
    input.set_type("file");
    input.set_multiple(true);
    let mut resolve_cb = |resolve: js_sys::Function, _: js_sys::Function| {
        let cb = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            let _ = resolve.call0(&JsValue::NULL);
        });
        input.set_onchange(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
    };
    let promise = js_sys::Promise::new(&mut resolve_cb);
    input.click();
    let _ = JsFuture::from(promise).await;
    let mut out = Vec::new();
    if let Some(list) = input.files() {
        for i in 0..list.length() {
            let Some(file) = list.get(i) else {
                continue;
            };
            let name = file.name();
            match JsFuture::from(file.array_buffer()).await {
                Ok(v) => {
                    let arr = js_sys::Uint8Array::new(&v);
                    out.push((name, arr.to_vec()));
                }
                Err(_) => {}
            }
        }
    }
    out
}

pub fn download_file(name: &str, bytes: &[u8], mime: &str) -> Result<(), String> {
    let window = window()?;
    let document = window.document().ok_or("Документ недоступен")?;
    let arr = js_sys::Uint8Array::from(bytes);
    let props = web_sys::BlobPropertyBag::new();
    props.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&arr.into(), &props)
        .map_err(js_err)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js_err)?;
    let anchor = document
        .create_element("a")
        .map_err(js_err)?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| "Некорректный элемент".to_string())?;
    anchor.set_href(&url);
    anchor.set_download(name);
    if let Some(body) = document.body() {
        let _ = body.append_child(&anchor);
        let _ = body.remove_child(&anchor);
    }
    anchor.click();
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

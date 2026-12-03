use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    pub port: u16,
    pub token: String,
    pub ollama_url: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: 11435,
            token: String::new(),
            ollama_url: "http://127.0.0.1:11434".to_string(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("VIREON_SERVER_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    let home = std::env::var_os("HOME").unwrap_or_else(|| "/root".into());
    PathBuf::from(home).join(".config/vireon-server")
}

pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("VIREON_SERVER_CONFIG") {
        return PathBuf::from(p);
    }
    config_dir().join("config.toml")
}

pub fn pid_path() -> PathBuf {
    config_dir().join("vireon-server.pid")
}

pub fn load_or_create() -> Config {
    let path = config_path();
    let cfg = match fs::read_to_string(&path) {
        Ok(text) => toml::from_str::<Config>(&text).unwrap_or_default(),
        Err(_) => Config::default(),
    };
    let mut cfg = cfg;
    if let Ok(p) = std::env::var("VIREON_SERVER_PORT") {
        if let Ok(p) = p.parse() {
            cfg.port = p;
        }
    }
    if let Ok(t) = std::env::var("VIREON_SERVER_TOKEN") {
        cfg.token = t;
    }
    if let Ok(u) = std::env::var("VIREON_SERVER_OLLAMA_URL") {
        cfg.ollama_url = u;
    }
    if cfg.token.is_empty() {
        cfg.token = generate_token();
    }
    let _ = fs::create_dir_all(config_dir());
    if let Ok(toml_text) = toml::to_string_pretty(&cfg) {
        let _ = fs::write(&path, toml_text);
    }
    cfg
}

fn generate_token() -> String {
    use std::io::Read;
    let mut buf = [0u8; 24];
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut buf);
    } else {
        let mut state = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        for b in buf.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *b = (state & 0xff) as u8;
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

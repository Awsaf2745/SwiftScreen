//! Tiny `key=value` settings file in the user's own settings folder.
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct Config {
    path: PathBuf,
    map: BTreeMap<String, String>,
}

/// Where the settings are, made if need be.
pub fn folder() -> PathBuf {
    let dir = crate::util::arg("--config-dir").map(PathBuf::from).or_else(crate::util::settings_dir).unwrap_or_default();
    _ = std::fs::create_dir_all(&dir);
    dir
}

impl Config {
    pub fn load(name: &str) -> Self {
        let path = folder().join(format!("{name}.ini"));
        let map = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            .collect();
        Self { path, map }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(String::as_str)
    }

    /// Values of all keys that start with `prefix`.
    pub fn values<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a str> {
        self.map.iter().filter(move |(k, _)| k.starts_with(prefix)).map(|(_, v)| v.as_str())
    }

    pub fn number(&self, key: &str, default: usize) -> usize {
        self.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }

    pub fn set(&mut self, key: &str, value: impl ToString) {
        let value = value.to_string().replace(['\r', '\n'], " ");
        if self.map.get(key) != Some(&value) {
            self.map.insert(key.into(), value);
            self.save();
        }
    }

    pub fn remove_prefix(&mut self, prefix: &str) {
        self.map.retain(|k, _| !k.starts_with(prefix));
        self.save();
    }

    fn save(&self) {
        let text: String = self.map.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
        let tmp = self.path.with_extension("tmp");
        if crate::util::write_private(&tmp, &text).is_ok() {
            _ = std::fs::rename(&tmp, &self.path);
        }
    }

    /// A random id for this install, created on first use.
    pub fn identity(&mut self) -> [u8; 16] {
        if let Some(id) = self.get("id").and_then(unhex) {
            return id;
        }
        let id = crate::util::random();
        self.set("id", hex(&id));
        id
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.is_ascii() {
        return None;
    }
    let mut out = [0; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

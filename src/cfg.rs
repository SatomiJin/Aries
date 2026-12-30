//! User settings, stored as `key=value` lines.
use serde_json::{json, Value};

pub const GOOGLE: &str = "https://www.google.com/search?q=";

#[derive(Clone)]
pub struct Cfg {
    pub engine: String,
    pub suggest: bool,
    pub restore: bool,
    /// Seconds before a background tab sleeps; 0 = never.
    pub sleep: u64,
    /// Minutes before a background tab is closed down; 0 = never.
    pub discard: u64,
    pub live: usize,
    /// auto, dark or light: what websites are told.
    pub scheme: String,
    pub drops: bool,
    /// Empty means the Windows default.
    pub downloads: String,
    pub offer: bool,
    pub autofill: bool,
    /// MB for all of Aries before background tabs are closed down; 0 = no limit.
    pub ram: usize,
    /// How private windows reach the internet: ask, tor, proxy or direct.
    pub private: String,
    pub proxy: String,
    /// Fetch new versions from GitHub.
    pub update: bool,
    /// Which cookies are kept: all, or only the visited site's own.
    pub cookies: String,
    /// Whether sites may ask for these; otherwise the answer is no.
    pub camera: bool,
    pub mic: bool,
    pub notify: bool,
    pub location: bool,
    pub clipboard: bool,
}

/// `scheme://host:port` and nothing else: it ends up on a command line.
fn is_proxy(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once("://") else { return false };
    let Some((host, port)) = rest.rsplit_once(':') else { return false };
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    ["socks5", "http", "https"].contains(&scheme) && !host.is_empty() && host.chars().all(plain) && port.parse::<u16>().is_ok_and(|p| p > 0)
}

impl Default for Cfg {
    fn default() -> Self {
        Cfg {
            engine: "google".into(),
            suggest: true,
            restore: true,
            sleep: 45,
            discard: 10,
            live: 4,
            scheme: "auto".into(),
            drops: true,
            downloads: String::new(),
            offer: true,
            autofill: false,
            ram: 1200,
            private: "ask".into(),
            proxy: String::new(),
            update: true,
            cookies: "all".into(),
            camera: true,
            mic: true,
            notify: true,
            location: true,
            clipboard: true,
        }
    }
}

impl Cfg {
    pub fn parse(lines: &[String]) -> Cfg {
        let mut c = Cfg::default();
        for (k, v) in lines.iter().filter_map(|l| l.split_once('=')) {
            c.set(k, v);
        }
        c
    }

    /// Returns false, changing nothing, when the key or value is not valid.
    pub fn set(&mut self, key: &str, v: &str) -> bool {
        fn put<T: std::str::FromStr>(slot: &mut T, v: &str, ok: impl Fn(&T) -> bool) -> bool {
            match v.parse::<T>() {
                Ok(n) if ok(&n) => {
                    *slot = n;
                    true
                }
                _ => false,
            }
        }
        match key {
            "engine" => put(&mut self.engine, v, |s| ["google", "duckduckgo", "bing", "coccoc"].contains(&s.as_str())),
            "scheme" => put(&mut self.scheme, v, |s| ["auto", "dark", "light"].contains(&s.as_str())),
            "downloads" => put(&mut self.downloads, v, |s| !s.contains(['\n', '\r'])),
            "suggest" => put(&mut self.suggest, v, |_| true),
            "restore" => put(&mut self.restore, v, |_| true),
            "update" => put(&mut self.update, v, |_| true),
            "cookies" => put(&mut self.cookies, v, |s| ["all", "own"].contains(&s.as_str())),
            "camera" => put(&mut self.camera, v, |_| true),
            "mic" => put(&mut self.mic, v, |_| true),
            "notify" => put(&mut self.notify, v, |_| true),
            "location" => put(&mut self.location, v, |_| true),
            "clipboard" => put(&mut self.clipboard, v, |_| true),
            "drops" => put(&mut self.drops, v, |_| true),
            "offer" => put(&mut self.offer, v, |_| true),
            "autofill" => put(&mut self.autofill, v, |_| true),
            "sleep" => put(&mut self.sleep, v, |n| *n == 0 || (15..=3600).contains(n)),
            "discard" => put(&mut self.discard, v, |n| *n <= 24 * 60),
            "live" => put(&mut self.live, v, |n| (1..=50).contains(n)),
            "ram" => put(&mut self.ram, v, |n| *n == 0 || (400..=64000).contains(n)),
            "private" => put(&mut self.private, v, |s| ["ask", "tor", "proxy", "direct"].contains(&s.as_str())),
            "proxy" => put(&mut self.proxy, v, |s| s.is_empty() || is_proxy(s)),
            _ => false,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "engine": self.engine, "suggest": self.suggest, "restore": self.restore, "sleep": self.sleep,
            "discard": self.discard, "live": self.live, "scheme": self.scheme, "drops": self.drops,
            "downloads": self.downloads, "offer": self.offer, "autofill": self.autofill,
            "ram": self.ram, "private": self.private, "proxy": self.proxy, "update": self.update,
            "cookies": self.cookies, "camera": self.camera, "mic": self.mic, "notify": self.notify,
            "location": self.location, "clipboard": self.clipboard,
        })
    }

    pub fn to_text(&self) -> String {
        let all = self.to_json();
        let row = |(k, v): (&String, &Value)| format!("{k}={}", v.as_str().map_or_else(|| v.to_string(), Into::into));
        all.as_object().map(|o| o.iter().map(row).collect::<Vec<_>>().join("\n")).unwrap_or_default()
    }

    /// Whether sites may ask for this permission (see `perm::KINDS`).
    pub fn may_ask(&self, key: &str) -> bool {
        self.to_json()[key].as_bool().unwrap_or(false)
    }

    pub fn search_base(&self) -> &'static str {
        match self.engine.as_str() {
            "duckduckgo" => "https://duckduckgo.com/?q=",
            "bing" => "https://www.bing.com/search?q=",
            "coccoc" => "https://coccoc.com/search?query=",
            _ => GOOGLE,
        }
    }

    pub fn engine_name(&self) -> &'static str {
        match self.engine.as_str() {
            "duckduckgo" => "DuckDuckGo",
            "bing" => "Bing",
            "coccoc" => "Cốc Cốc",
            _ => "Google",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_reject_junk() {
        let mut c = Cfg::default();
        assert!(c.set("sleep", "120") && c.set("engine", "bing") && c.set("suggest", "false"));
        assert!(!c.set("sleep", "3") && !c.set("engine", "x") && !c.set("nope", "1"));
        assert!(c.set("proxy", "socks5://127.0.0.1:1080") && c.set("ram", "0"));
        assert!(!c.set("proxy", "socks5://a:1 --no-sandbox") && !c.set("proxy", "a:1") && !c.set("proxy", "http://a\"b:1"));
        assert!(c.set("camera", "false") && c.set("cookies", "own") && !c.set("cookies", "x"));
        assert!(!c.may_ask("camera") && crate::perm::KINDS.iter().skip(1).all(|k| c.may_ask(k.0)));
        assert!(c.set("downloads", "D:\\Tải về=1"));
        let lines: Vec<String> = c.to_text().lines().map(Into::into).collect();
        let d = Cfg::parse(&lines);
        assert_eq!(d.to_json(), c.to_json());
    }
}

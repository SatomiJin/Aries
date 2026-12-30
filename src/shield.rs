//! Ad and tracker blocking, built on Brave's `adblock` engine.
use adblock::{
    cosmetic_filter_cache::ProceduralOrActionFilter,
    lists::{FilterSet, ParseOptions},
    request::Request,
    resources::{PermissionMask, Resource},
    Engine,
};
use std::{collections::HashSet, error::Error, fs, path::Path, time::Duration};

/// (file name, url, may use "trusted" scriptlets). Only uBlock's own lists get that permission.
const LISTS: &[(&str, &str, bool)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt", false),
    ("easyprivacy.txt", "https://easylist.to/easylist/easyprivacy.txt", false),
    ("ubo.txt", "https://ublockorigin.github.io/uAssets/filters/filters.min.txt", true),
    ("ubo-fixes.txt", "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt", true),
    ("ubo-unbreak.txt", "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt", true),
    ("abpvn.txt", "https://raw.githubusercontent.com/abpvn/abpvn/master/filter/abpvn.txt", false),
];
/// uBlock's scriptlets and redirect stand-ins, made by tools/build-resources.mjs.
const RESOURCES: &[u8] = include_bytes!("../assets/ubo-resources.json");
const TRUSTED: u8 = 1;
const MAX_AGE: Duration = Duration::from_secs(3 * 24 * 3600);

/// Prelude that uBlock scriptlets expect (same shape Brave provides).
const SCRIPTLET_PRELUDE: &str = r#"const scriptletGlobals=(()=>{const f=["has","get","set"];return new Proxy(new Map(),{get(t,p){return f.includes(p)?Map.prototype[p].bind(t):t.get(p)},set(t,p,v){if(!f.includes(p))t.set(p,v);return true}})})();let deAmpEnabled=false;"#;

const PAGE_JS: &str = include_str!("page.js");

#[derive(Default)]
pub struct Shield {
    engine: Option<Engine>,
    /// Hosts where the user turned blocking off.
    pub allow: HashSet<String>,
}

pub enum Verdict {
    Allow,
    Block,
    /// Serve this harmless stand-in (mime, body) so the page keeps working.
    Replace(String, Vec<u8>),
}

pub fn host_of(url: &str) -> &str {
    let Some((_, rest)) = url.split_once("://") else { return "" };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    host.strip_prefix("www.").unwrap_or(host)
}

impl Shield {
    pub fn load(&mut self, dir: &Path) -> bool {
        let Ok(bytes) = fs::read(dir.join("engine.dat")) else { return false };
        let mut engine = Engine::default();
        if engine.deserialize(&bytes).is_err() {
            return false;
        }
        if let Ok(list) = serde_json::from_slice::<Vec<Resource>>(RESOURCES) {
            engine.use_resources(list);
        }
        self.engine = Some(engine);
        true
    }

    pub fn ready(&self) -> bool {
        self.engine.is_some()
    }

    pub fn active_on(&self, page: &str) -> bool {
        self.engine.is_some() && !self.allow.contains(host_of(page))
    }

    pub fn check(&self, url: &str, page: &str, kind: &str, method: &str) -> Verdict {
        let Some(engine) = &self.engine else { return Verdict::Allow };
        if !self.active_on(page) {
            return Verdict::Allow;
        }
        let Ok(req) = Request::new(url, page, kind, method) else { return Verdict::Allow };
        let r = engine.check_network_request(&req);
        if !r.should_block() {
            return Verdict::Allow;
        }
        match r.redirect.as_deref().and_then(parse_data_url) {
            Some((mime, body)) => Verdict::Replace(mime, body),
            None => Verdict::Block,
        }
    }

    /// Script to run in the page before its own scripts, plus the exceptions needed later by
    /// [`Shield::generic_css`].
    pub fn page_script(&self, url: &str) -> (String, HashSet<String>) {
        let mut css = String::new();
        let (mut scripts, mut exceptions, mut generic) = (String::new(), HashSet::new(), false);
        if let (true, Some(engine)) = (self.active_on(url), &self.engine) {
            let r = engine.url_cosmetic_resources(url);
            for s in &r.hide_selectors {
                css.push_str(s);
                css.push_str("{display:none!important}\n");
            }
            for p in &r.procedural_actions {
                let rule = serde_json::from_str::<ProceduralOrActionFilter>(p).ok();
                if let Some((sel, style)) = rule.and_then(|f| f.as_css()) {
                    css.push_str(&format!("{sel}{{{style}}}\n"));
                }
            }
            if !r.injected_script.is_empty() {
                scripts = format!("{SCRIPTLET_PRELUDE}\n{}", r.injected_script);
            }
            exceptions = r.exceptions;
            generic = !r.generichide;
        }
        let host = url.split_once("://").map_or("", |(_, r)| r);
        let host = &host[..host.find(['/', '?', '#', ':']).unwrap_or(host.len())];
        let js = PAGE_JS
            .replace("$HOST", &serde_json::to_string(host).unwrap_or_default())
            .replace("$GENERIC", if generic { "true" } else { "false" })
            .replace("$CSS", &serde_json::to_string(&css).unwrap_or_default())
            .replace("/*$SCRIPTLETS*/", &scripts);
        (js, exceptions)
    }

    /// Answer to the page's "c\n<classes>\n<ids>" message: one hide selector per line.
    pub fn generic_css(&self, msg: &str, exceptions: &HashSet<String>) -> Option<String> {
        let mut parts = msg.strip_prefix("c\n")?.split('\n');
        let classes = parts.next()?.split(' ').filter(|s| !s.is_empty());
        let ids = parts.next()?.split(' ').filter(|s| !s.is_empty());
        let found = self.engine.as_ref()?.hidden_class_id_selectors(classes, ids, exceptions);
        (!found.is_empty()).then(|| found.join("\n"))
    }
}

fn parse_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let (mime, body) = url.strip_prefix("data:")?.split_once(";base64,")?;
    let body = base64::engine::general_purpose::STANDARD.decode(body).ok()?;
    // The mime ends up in a response header.
    let clean = !mime.contains(['\r', '\n']);
    clean.then(|| (mime.to_string(), body))
}

pub fn is_stale(dir: &Path) -> bool {
    let age = fs::metadata(dir.join("engine.dat")).and_then(|m| m.modified()).ok();
    age.and_then(|t| t.elapsed().ok()).is_none_or(|e| e > MAX_AGE)
}

pub fn age_text(dir: &Path) -> String {
    let age = fs::metadata(dir.join("engine.dat")).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    match age.map(|a| a.as_secs() / 3600) {
        None => "Chưa tải xong".into(),
        Some(0) => "Vừa cập nhật".into(),
        Some(h) if h < 48 => format!("Cập nhật {h} giờ trước"),
        Some(h) => format!("Cập nhật {} ngày trước", h / 24),
    }
}

/// HTTPS client that trusts what Windows trusts.
pub fn agent(seconds: u64) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(seconds)))
        .user_agent("Mozilla/5.0")
        .build()
        .into()
}

/// Runs in a short-lived child process so the memory used for parsing is given back to Windows.
pub fn update(dir: &Path) -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(dir)?;
    let agent = agent(60);
    let fetch = |file: &str, url: &str, ok: fn(&str) -> bool| -> Result<String, Box<dyn Error + Send + Sync>> {
        let path = dir.join(file);
        let fresh = agent.get(url).call().and_then(|mut r| {
            r.body_mut().with_config().limit(32 << 20).read_to_string()
        });
        match fresh {
            Ok(text) if ok(&text) => {
                write_atomic(&path, text.as_bytes())?;
                Ok(text)
            }
            // Offline or a bad download: keep using the previous copy.
            _ => Ok(fs::read_to_string(&path)?),
        }
    };
    let is_list = |t: &str| t.len() > 1000 && !t.trim_start().starts_with('<');

    let fetch = &fetch;
    let texts: Vec<_> = std::thread::scope(|s| {
        let jobs: Vec<_> = LISTS
            .iter()
            .map(|&(f, u, t)| (t, s.spawn(move || fetch(f, u, is_list))))
            .collect();
        jobs.into_iter().map(|(t, j)| (t, j.join())).collect()
    });
    let mut set = FilterSet::new(false);
    let mut loaded = 0;
    for (trusted, text) in texts {
        if let Ok(Ok(text)) = text {
            let permissions = PermissionMask::from_bits(if trusted { TRUSTED } else { 0 });
            set.add_filter_list(text, ParseOptions { permissions, ..Default::default() });
            loaded += 1;
        }
    }
    if loaded == 0 {
        return Err("no filter list available".into());
    }
    let data = Engine::new_with_filter_set(set).serialize();
    write_atomic(&dir.join("engine.dat"), &data)?;
    Ok(())
}

pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(host_of("https://www.facebook.com/a?b"), "facebook.com");
        assert_eq!(host_of("http://u:p@x.vn:8080/"), "x.vn");
        assert_eq!(host_of("http://[::1]:3000/"), "[::1]");
        assert_eq!(host_of("about:blank"), "");
    }

    /// Needs network: downloads the real lists into target/shield-test.
    #[test]
    fn real_lists_block_ads_but_not_content() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/shield-test");
        if is_stale(&dir) {
            update(&dir).unwrap();
        }
        let mut s = Shield::default();
        assert!(s.load(&dir));
        let page = "https://vnexpress.net/";
        let blocked = |s: &Shield, u: &str, k: &str| !matches!(s.check(u, page, k, "GET"), Verdict::Allow);
        assert!(blocked(&s, "https://securepubads.g.doubleclick.net/tag/js/gpt.js", "script"));
        assert!(blocked(&s, "https://www.google-analytics.com/analytics.js", "script"));
        assert!(!blocked(&s, "https://vnexpress.net/main.js", "script"));
        assert!(!blocked(&s, "https://static.xx.fbcdn.net/rsrc.php/v3/a.js", "script"));

        let (yt, _) = s.page_script("https://www.youtube.com/watch?v=1");
        assert!(yt.contains("adPlacements"), "YouTube scriptlets missing");
        let (fb, _) = s.page_script("https://www.facebook.com/");
        assert!(fb.contains("MarketplaceFeedAdStory"), "Facebook scriptlets missing");
        assert!(!fb.contains("$HOST") && fb.contains("\"www.facebook.com\""));

        s.allow.insert("vnexpress.net".into());
        assert!(!blocked(&s, "https://www.google-analytics.com/analytics.js", "script"));
    }
}

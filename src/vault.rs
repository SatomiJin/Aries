//! Saved passwords, encrypted with the Windows account (DPAPI).
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{LocalFree, HLOCAL},
        Security::Cryptography::*,
    },
};

#[derive(Serialize, Deserialize, Clone)]
pub struct Entry {
    pub id: u32,
    /// scheme://host[:port]
    pub site: String,
    pub user: String,
    pub pass: String,
}

#[derive(Default)]
pub struct Vault {
    path: PathBuf,
    pub items: Vec<Entry>,
    /// The file exists but could not be read; it is kept aside rather than overwritten.
    unreadable: bool,
}

#[derive(PartialEq, Debug)]
pub enum Change {
    Added,
    Updated,
    Same,
}

/// scheme://host[:port] in lower case, or None when it is not a web address.
pub fn site_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.to_ascii_lowercase();
    (!host.is_empty()).then(|| format!("{scheme}://{host}"))
}

/// A login only goes to the very same host and port ("www." aside), and never from https to http.
fn fits(saved: &str, page: &str) -> bool {
    let split = |s: &str| s.split_once("://").map(|(a, b)| (a == "https", b.strip_prefix("www.").unwrap_or(b).to_string()));
    match (split(saved), split(page)) {
        (Some((saved_tls, a)), Some((page_tls, b))) => a == b && (page_tls || !saved_tls),
        _ => false,
    }
}

/// The host without its port.
fn host_of(site: &str) -> &str {
    let host = site.split_once("://").map_or(site, |(_, h)| h);
    host.rsplit_once(':').map_or(host, |(h, port)| if port.contains(']') { host } else { h })
}

/// The name someone registered ("a.com.vn" for "login.a.com.vn"). None for IP addresses,
/// "localhost" and shared suffixes such as "github.io", where neighbours are strangers.
fn owner(site: &str) -> Option<&str> {
    let domain = psl::domain(host_of(site).as_bytes())?;
    if !domain.suffix().is_known() {
        return None;
    }
    std::str::from_utf8(domain.as_bytes()).ok()
}

/// Another site of the same owner, as when the login page has an address of its own.
/// Weaker than [`fits`]: such a login is only offered by name, never filled unasked.
fn near(saved: &str, page: &str) -> bool {
    let tls = |s: &str| s.starts_with("https://");
    !fits(saved, page) && (tls(page) || !tls(saved)) && owner(saved).is_some_and(|o| owner(page) == Some(o))
}

fn crypt(data: &[u8], seal: bool) -> Option<Vec<u8>> {
    let blob = |b: &[u8]| CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 };
    let (input, salt) = (blob(data), blob(b"Aries vault v1"));
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        let done = if seal {
            CryptProtectData(&input, PCWSTR::null(), Some(&salt), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, None, Some(&salt), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        done.ok()?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
        LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Some(bytes)
    }
}

impl Vault {
    pub fn open(path: PathBuf) -> Vault {
        let mut v = Vault { path, ..Default::default() };
        if let Ok(sealed) = fs::read(&v.path) {
            match crypt(&sealed, false).and_then(|b| serde_json::from_slice(&b).ok()) {
                Some(items) => v.items = items,
                None => v.unreadable = true,
            }
        }
        v
    }

    pub fn save(&mut self) -> bool {
        if std::mem::take(&mut self.unreadable) {
            let _ = fs::rename(&self.path, self.path.with_extension("unreadable"));
        }
        let sealed = serde_json::to_vec(&self.items).ok().and_then(|b| crypt(&b, true));
        sealed.is_some_and(|s| crate::shield::write_atomic(&self.path, &s).is_ok())
    }

    pub fn for_page(&self, url: &str) -> Vec<Entry> {
        let Some(page) = site_of(url) else { return vec![] };
        self.items.iter().filter(|e| fits(&e.site, &page)).cloned().collect()
    }

    /// Logins of the owner's other sites, grouped by site. Those the address mentions (a login page
    /// is told where to return to) come first; the address decides the order and nothing else.
    pub fn nearby(&self, url: &str) -> Vec<Entry> {
        let Some(page) = site_of(url) else { return vec![] };
        let own = self.for_page(url);
        let mut found: Vec<Entry> = self.items.iter().filter(|e| near(&e.site, &page)).filter(|e| !own.iter().any(|o| o.user == e.user && o.pass == e.pass)).cloned().collect();
        let url = url.to_ascii_lowercase();
        found.sort_by_cached_key(|e| (!url.contains(host_of(&e.site)), e.site.clone()));
        found
    }

    /// What storing this login would do, without doing it.
    pub fn compare(&self, site: &str, user: &str, pass: &str) -> Change {
        match self.items.iter().find(|e| fits(&e.site, site) && e.user == user) {
            Some(e) if e.pass == pass => Change::Same,
            Some(_) => Change::Updated,
            None => Change::Added,
        }
    }

    pub fn put(&mut self, site: &str, user: &str, pass: &str) -> Change {
        let change = self.compare(site, user, pass);
        if change == Change::Updated {
            for e in self.items.iter_mut().filter(|e| fits(&e.site, site) && e.user == user) {
                e.pass = pass.into();
            }
        } else if change == Change::Added {
            let id = self.items.iter().map(|e| e.id).max().unwrap_or(0) + 1;
            self.items.push(Entry { id, site: site.into(), user: user.into(), pass: pass.into() });
        }
        change
    }

    /// Import a CSV exported by Google, Chrome, Brave or Edge.
    /// Returns (added, updated, skipped), or None when it is not such a file.
    pub fn import(&mut self, text: &str) -> Option<(usize, usize, usize)> {
        let mut rows = csv(text.trim_start_matches('\u{feff}')).into_iter();
        let head: Vec<String> = rows.next()?.iter().map(|h| h.trim().to_lowercase()).collect();
        let col = |names: &[&str]| head.iter().position(|h| names.contains(&h.as_str()));
        let (url, user, pass) = (col(&["url"])?, col(&["username", "login"])?, col(&["password"])?);
        let (mut added, mut updated, mut skipped) = (0, 0, 0);
        for r in rows {
            let get = |i: usize| r.get(i).map_or("", |s| s.as_str());
            match site_of(get(url)) {
                Some(site) if !get(pass).is_empty() => match self.put(&site, get(user), get(pass)) {
                    Change::Added => added += 1,
                    Change::Updated => updated += 1,
                    Change::Same => {}
                },
                _ => skipped += 1, // Android apps, empty rows
            }
        }
        Some((added, updated, skipped))
    }
}

fn csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell, mut quoted) = (vec![], vec![], String::new(), false);
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                it.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            _ => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|r| r.iter().any(|c| !c.is_empty()));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_only_go_to_their_own_site() {
        assert!(fits("https://www.facebook.com", "https://facebook.com"));
        assert!(!fits("https://facebook.com", "https://facebook.com.evil.vn"));
        assert!(!fits("https://facebook.com", "https://m.facebook.com"));
        assert!(!fits("https://a.vn", "http://a.vn"));
        assert!(fits("http://10.0.0.5:8080", "http://10.0.0.5:8080"));
        assert!(!fits("http://10.0.0.5:8080", "http://10.0.0.5:9090"));
        assert_eq!(site_of("https://U:p@A.vn/x?y"), Some("https://a.vn".into()));
        assert_eq!(site_of("android://abc@com.app/"), None);
    }

    #[test]
    fn login_page_with_its_own_address() {
        assert!(near("https://e2e.a.com.vn", "https://auth.a.com.vn"));
        assert!(!near("https://a.com.vn", "https://b.com.vn"));
        assert!(!near("https://a.github.io", "https://b.github.io"));
        assert!(!near("https://a.vn", "https://a.vn.evil.com"));
        assert!(!near("https://e2e.a.vn", "http://auth.a.vn"));
        assert!(!near("http://10.0.0.5", "http://10.1.0.5"));
        assert!(!near("http://10.0.0.5:8080", "http://10.0.0.5:9090"));
        assert!(!near("https://www.a.vn", "https://a.vn")); // that one fits

        let mut v = Vault::default();
        v.put("https://admin.a.vn", "root", "1");
        v.put("https://e2e.a.vn", "me", "2");
        v.put("https://other.vn", "x", "3");
        let page = "https://auth.a.vn/Login?ReturnUrl=%2Fcb%3Fredirect_uri%3Dhttps%253A%252F%252Fe2e.a.vn%252Fcb";
        let users = |l: Vec<Entry>| l.into_iter().map(|e| e.user).collect::<Vec<_>>();
        assert!(v.for_page(page).is_empty(), "never filled on its own");
        assert_eq!(users(v.nearby(page)), ["me", "root"]);
        v.put("https://auth.a.vn", "me", "2");
        assert_eq!(users(v.nearby(page)), ["root"]);
    }

    #[test]
    fn import_and_encrypted_file() {
        let path = std::env::temp_dir().join(format!("aries-vault-test-{}.dat", std::process::id()));
        let mut v = Vault::open(path.clone());
        let text = "\u{feff}name,url,username,password,note\r\nA,https://a.vn/login,me,\"p,\"\"1\nx\",\r\nB,android://k@com.b/,me,z,\r\nC,https://c.vn/,u,s3cret-c,hi\r\n";
        assert_eq!(v.import(text), Some((2, 0, 1)));
        assert_eq!(v.items[0].pass, "p,\"1\nx");
        assert_eq!(v.import("foo,bar\n1,2"), None);
        assert_eq!(v.put("https://c.vn", "u", "new"), Change::Updated);
        assert!(v.save());
        let raw = fs::read(&path).unwrap();
        assert!(!raw.windows(5).any(|w| w == b"https"), "file must not be readable");
        let again = Vault::open(path.clone());
        assert_eq!(again.for_page("https://www.c.vn/x")[0].pass, "new");

        fs::write(&path, b"garbage").unwrap();
        let mut broken = Vault::open(path.clone());
        assert!(broken.items.is_empty() && broken.save());
        let aside = path.with_extension("unreadable");
        assert_eq!(fs::read(&aside).unwrap(), b"garbage");
        let _ = (fs::remove_file(path), fs::remove_file(aside));
    }
}

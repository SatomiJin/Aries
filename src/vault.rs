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

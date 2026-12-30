//! Gets new versions from the project's GitHub releases.
//!
//! The running program can be renamed but not overwritten, so the new file takes its place and
//! is used from the next start. The one before stays as `<name>.previous.exe`.
use crate::shield;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

const LATEST: &str = "https://api.github.com/repos/SatomiJin/Aries/releases/latest";
const FILE: &str = "Aries.exe";
const HOME: &str = "https://github.com/SatomiJin/Aries/releases/download/";

fn parts(v: &str) -> Option<[u32; 3]> {
    let mut it = v.trim_start_matches('v').split('.').map(|p| p.parse().ok());
    let out = [it.next()??, it.next()??, it.next()??];
    it.next().is_none().then_some(out)
}

fn newer(found: &str, mine: &str) -> bool {
    matches!((parts(found), parts(mine)), (Some(a), Some(b)) if a > b)
}

/// Version, address and SHA-256 of the program in GitHub's answer.
fn read(answer: &str) -> Option<(String, String, String)> {
    let v: serde_json::Value = serde_json::from_str(answer).ok()?;
    let version = v["tag_name"].as_str()?.trim_start_matches('v').to_string();
    let file = v["assets"].as_array()?.iter().find(|a| a["name"] == FILE)?;
    let url = file["browser_download_url"].as_str().filter(|u| u.starts_with(HOME))?;
    let hash = file["digest"].as_str()?.strip_prefix("sha256:")?;
    Some((version, url.into(), hash.to_ascii_lowercase()))
}

/// Put the latest version in place of `exe`. Returns its number, or None when there is none newer.
pub fn run(exe: &Path) -> Result<Option<String>, String> {
    let answer = shield::agent(20).get(LATEST).call().and_then(|mut r| r.body_mut().read_to_string());
    let answer = match answer {
        Ok(a) => a,
        Err(ureq::Error::StatusCode(404)) => return Ok(None), // nothing published yet
        Err(_) => return Err("Không hỏi được GitHub".into()),
    };
    let (version, url, hash) = read(&answer).ok_or("Bản phát hành trên GitHub thiếu file Aries.exe")?;
    if !newer(&version, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let body = shield::agent(600).get(&url).call().and_then(|mut r| r.body_mut().with_config().limit(100 << 20).read_to_vec());
    let body = body.map_err(|_| "Tải bản mới không xong")?;
    let got: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
    if got != hash || !body.starts_with(b"MZ") {
        return Err("Bản tải về không khớp mã kiểm tra, đã bỏ".into());
    }
    swap(exe, &body).map_err(|_| "Không ghi được vào thư mục của Aries")?;
    Ok(Some(version))
}

fn swap(exe: &Path, body: &[u8]) -> std::io::Result<()> {
    let (fresh, before) = (exe.with_extension("new"), exe.with_extension("previous.exe"));
    fs::write(&fresh, body)?;
    if before.exists() {
        fs::remove_file(&before)?;
    }
    fs::rename(exe, &before)?;
    fs::rename(&fresh, exe).inspect_err(|_| drop(fs::rename(&before, exe)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("v0.10.0", "0.9.9") && newer("1.0.0", "0.99.99"));
        assert!(!newer("0.5.0", "0.5.0") && !newer("0.4.9", "0.5.0") && !newer("nightly", "0.5.0") && !newer("1.0", "0.5.0"));
    }

    #[test]
    fn only_our_own_file_with_a_hash() {
        let answer = |url: &str, digest: &str| format!(r#"{{"tag_name":"v1.2.3","assets":[{{"name":"Aries.exe","browser_download_url":"{url}","digest":{digest}}}]}}"#);
        let good = format!("{HOME}v1.2.3/Aries.exe");
        assert_eq!(read(&answer(&good, r#""sha256:AB""#)), Some(("1.2.3".into(), good.clone(), "ab".into())));
        assert_eq!(read(&answer(&good, "null")), None);
        assert_eq!(read(&answer("https://evil.example/Aries.exe", r#""sha256:ab""#)), None);
    }

    #[test]
    fn the_old_program_is_kept() {
        let dir = std::env::temp_dir().join(format!("aries-update-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("Aries.exe");
        fs::write(&exe, "one").unwrap();
        swap(&exe, b"two").unwrap();
        swap(&exe, b"three").unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"three");
        assert_eq!(fs::read(dir.join("Aries.previous.exe")).unwrap(), b"two");
        fs::remove_dir_all(dir).unwrap();
    }
}

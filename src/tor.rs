//! Hides the address of private windows behind Tor. The official program is downloaded once,
//! checked against a pinned hash, and runs only while a private window is open.
use crate::shield;
use sha2::{Digest, Sha256};
use std::{
    error::Error,
    fs,
    io::{BufRead, BufReader},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Tor Expert Bundle. The hash is of the file signed by the Tor Browser Developers key
/// EF6E 286D DA85 EA2A 4BA7 DE68 4E2C 6E87 9329 8290; check the signature again when updating.
const URL: &str = "https://archive.torproject.org/tor-package-archive/torbrowser/16.0.4/tor-expert-bundle-windows-x86_64-16.0.4.tar.gz";
const HASH: &str = "a604c095282582fb7a466a47c945715f0ea148cbe8bbfe71a070970c702dbbd9";
const VERSION: &str = "16.0.4";
const NO_WINDOW: u32 = 0x0800_0000;

pub enum Step {
    Note(String),
    /// Local SOCKS port, once Tor can carry traffic.
    Ready(u16),
    Failed(String),
}

fn install(dir: &Path, say: &impl Fn(Step)) -> Result<PathBuf, Box<dyn Error>> {
    let home = dir.join(VERSION);
    let exe = home.join("tor").join("tor.exe");
    if exe.exists() {
        return Ok(exe);
    }
    say(Step::Note("Đang tải Tor (23 MB, chỉ lần đầu)…".into()));
    let mut r = shield::agent(600).get(URL).call()?;
    let data = r.body_mut().with_config().limit(64 << 20).read_to_vec()?;
    let hash: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    if hash != HASH {
        return Err("file tải về không đúng bản chính thức".into());
    }
    // Unpacked beside the final place, so a half-finished copy is never used.
    let fresh = dir.join("fresh");
    let _ = fs::remove_dir_all(&fresh);
    fs::create_dir_all(&fresh)?;
    let pack = dir.join("tor.tar.gz");
    fs::write(&pack, &data)?;
    let tar = PathBuf::from(std::env::var("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\tar.exe");
    let ok = Command::new(tar).arg("-xzf").arg(&pack).arg("-C").arg(&fresh).arg("tor/tor.exe").creation_flags(NO_WINDOW).status()?.success();
    let _ = fs::remove_file(&pack);
    if !ok {
        return Err("không giải nén được".into());
    }
    let _ = fs::remove_dir_all(&home);
    fs::rename(&fresh, &home)?;
    Ok(exe)
}

/// Blocks until Tor ends; call it on its own thread.
pub fn run(dir: &Path, say: impl Fn(Step)) {
    let work = || -> Result<(), Box<dyn Error>> {
        fs::create_dir_all(dir)?;
        let exe = install(dir, &say)?;
        say(Step::Note("Đang nối vào mạng Tor…".into()));
        let mut child = Command::new(exe)
            .args(["--ignore-missing-torrc", "-f"]).arg(dir.join("torrc"))
            .args(["--SocksPort", "auto", "--ClientOnly", "1", "--Log", "notice stdout", "--DataDirectory"]).arg(dir.join("state"))
            // Tor ends by itself when this window is gone, even after a crash.
            .args(["--__OwningControllerProcess", &std::process::id().to_string()])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
            .creation_flags(NO_WINDOW)
            .spawn()?;
        let mut port = None;
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                port = socks_port(&line).or(port);
                match (percent(&line), port) {
                    (Some(100), Some(p)) => say(Step::Ready(p)),
                    (Some(n), _) => say(Step::Note(format!("Đang nối vào mạng Tor… {n}%"))),
                    _ => {}
                }
            }
        }
        let _ = child.wait();
        Err("Tor đã dừng".into())
    };
    if let Err(e) = work() {
        say(Step::Failed(e.to_string()));
    }
}

fn socks_port(line: &str) -> Option<u16> {
    line.split_once("Opened Socks listener")?.1.trim().rsplit_once(':')?.1.parse().ok()
}

fn percent(line: &str) -> Option<u8> {
    line.split_once("Bootstrapped ")?.1.split_once('%')?.0.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_log() {
        assert_eq!(socks_port("Dec 30 [notice] Opened Socks listener connection (ready) on 127.0.0.1:50123\r"), Some(50123));
        assert_eq!(percent("Dec 30 [notice] Bootstrapped 45% (requesting_descriptors): Asking"), Some(45));
        assert_eq!((socks_port("Opening Socks listener on 127.0.0.1:0"), percent("x")), (None, None));
    }

    /// Needs network, 23 MB: `cargo test --release -- --ignored official_download`.
    #[test]
    #[ignore]
    fn official_download() {
        let dir = std::env::temp_dir().join("aries-tor-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = install(&dir, &|_| ()).unwrap();
        assert!(fs::metadata(&exe).unwrap().len() > 5_000_000);
        assert!(!dir.join("tor.tar.gz").exists() && !dir.join("fresh").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}

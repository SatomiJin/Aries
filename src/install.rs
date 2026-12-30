//! Makes Windows aware of Aries: Start menu, installed apps, and the list of browsers to choose
//! as default. Only for this Windows account, so it needs no administrator rights.
use std::path::{Path, PathBuf};
use windows::{
    core::{w, Interface, HSTRING, PCWSTR},
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::{Com::*, Registry::*},
        UI::Shell::*,
    },
};

const CLIENT: &str = r"Software\Clients\StartMenuInternet\Aries";
const CLASS: &str = r"Software\Classes\AriesHTML";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Aries";
const APP_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths\Aries.exe";
const REGISTERED: &str = r"Software\RegisteredApplications";

/// Every (key, name, value) to write; an empty name is the key's default value.
fn entries(exe: &Path) -> Vec<(String, &'static str, String)> {
    let path = exe.display().to_string();
    let folder = exe.parent().map(|p| p.display().to_string()).unwrap_or_default();
    let (icon, open) = (format!("{path},0"), format!("\"{path}\" \"%1\""));
    let caps = format!(r"{CLIENT}\Capabilities");
    let row = |key: String, name: &'static str, value: &str| (key, name, value.to_string());
    vec![
        row(CLASS.into(), "", "Aries"),
        row(format!(r"{CLASS}\DefaultIcon"), "", &icon),
        row(format!(r"{CLASS}\shell\open\command"), "", &open),
        row(CLIENT.into(), "", "Aries"),
        row(format!(r"{CLIENT}\DefaultIcon"), "", &icon),
        row(format!(r"{CLIENT}\shell\open\command"), "", &format!("\"{path}\"")),
        row(caps.clone(), "ApplicationName", "Aries"),
        row(caps.clone(), "ApplicationDescription", "Trình duyệt cá nhân nhẹ, chặn quảng cáo"),
        row(caps.clone(), "ApplicationIcon", &icon),
        row(format!(r"{caps}\StartMenu"), "StartMenuInternet", "Aries"),
        row(format!(r"{caps}\URLAssociations"), "http", "AriesHTML"),
        row(format!(r"{caps}\URLAssociations"), "https", "AriesHTML"),
        row(REGISTERED.into(), "Aries", &caps),
        row(APP_PATH.into(), "", &path),
        row(UNINSTALL.into(), "DisplayName", "Aries"),
        row(UNINSTALL.into(), "DisplayVersion", env!("CARGO_PKG_VERSION")),
        row(UNINSTALL.into(), "DisplayIcon", &icon),
        row(UNINSTALL.into(), "Publisher", "Aries"),
        row(UNINSTALL.into(), "InstallLocation", &folder),
        row(UNINSTALL.into(), "UninstallString", &format!("\"{path}\" --uninstall")),
    ]
}

fn read(key: &str, name: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = size_of_val(&buf) as u32;
    let done = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size))
    };
    (done == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

fn write(key: &str, name: &str, value: &str) -> bool {
    let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), REG_SZ.0, Some(wide.as_ptr().cast()), wide.len() as u32 * 2) == ERROR_SUCCESS
    }
}

fn exe() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

fn shortcut() -> Option<PathBuf> {
    let programs = unsafe { SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None) }.ok()?;
    let path = unsafe { programs.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(programs.0 as *const _)) };
    Some(PathBuf::from(path?).join("Aries.lnk"))
}

/// Windows knows this very copy of Aries.
pub fn installed() -> bool {
    exe().is_some_and(|e| read(APP_PATH, "").is_some_and(|p| Path::new(&p) == e))
}

/// After an update: put the new version number in place.
pub fn refresh() {
    if installed() && read(UNINSTALL, "DisplayVersion").as_deref() != Some(env!("CARGO_PKG_VERSION")) {
        install();
    }
}

/// Needs COM to be started on this thread.
pub fn install() -> bool {
    let (Some(exe), Some(link)) = (exe(), shortcut()) else { return false };
    let written = entries(&exe).iter().all(|(k, n, v)| write(k, n, v));
    let linked = || -> windows::core::Result<()> {
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(exe.as_path()))?;
            l.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(&exe)))?;
            l.SetDescription(w!("Trình duyệt Aries"))?;
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_path()), true)
        }
    };
    let ok = written && linked().is_ok();
    announce();
    ok
}

/// Takes back what [`install`] did. Passwords, bookmarks and the program itself stay.
pub fn uninstall() {
    unsafe {
        for key in [CLIENT, CLASS, UNINSTALL, APP_PATH] {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key));
        }
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(REGISTERED), w!("Aries"));
    }
    if let Some(link) = shortcut() {
        let _ = std::fs::remove_file(link);
    }
    announce();
}

fn announce() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Only the user may choose the default browser, on Windows' own page.
pub fn choose_default() {
    unsafe {
        ShellExecuteW(None, w!("open"), w!("ms-settings:defaultapps?registeredAppUser=Aries"), PCWSTR::null(), PCWSTR::null(), windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_open_with_a_quoted_path() {
        let all = entries(Path::new(r"D:\My Apps\Aries.exe"));
        let open = all.iter().find(|e| e.0.ends_with(r"AriesHTML\shell\open\command")).unwrap();
        assert_eq!(open.2, r#""D:\My Apps\Aries.exe" "%1""#);
        assert!(all.iter().any(|e| e.1 == "https" && e.2 == "AriesHTML"));
    }
}

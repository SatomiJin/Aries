//! Browser extensions: folders with a manifest.json, such as the ones you write yourself.
//! The engine runs them; it has no toolbar, so Aries lists them and opens their popups.
use crate::*;
use std::path::Path;

pub const SCHEME: &str = "chrome-extension://";

pub struct Ext {
    pub id: String,
    pub name: String,
    pub on: bool,
    /// Where it was added from; empty when we do not know.
    pub path: String,
    pub popup: String,
    pub options: String,
    /// Counts on `activeTab`, which only a real toolbar button gives.
    pub blind: bool,
}

impl Ext {
    /// What a click on the extension opens; empty when it only works by itself.
    pub fn page(&self) -> &str {
        if self.popup.is_empty() { &self.options } else { &self.popup }
    }
}

/// The popup and options page a manifest names, or empty, and whether it lacks access to pages.
fn pages(manifest: &str) -> Option<(String, String, bool)> {
    let m: serde_json::Value = serde_json::from_str(manifest.trim_start_matches('\u{feff}')).ok()?;
    m["manifest_version"].as_u64()?;
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").trim_start_matches('/').to_string();
    let popup = ["action", "browser_action", "page_action"].iter().map(|k| s(&m[k]["default_popup"])).find(|p| !p.is_empty());
    let options = Some(s(&m["options_ui"]["page"])).filter(|p| !p.is_empty()).unwrap_or_else(|| s(&m["options_page"]));
    let has = |k: &str, ok: fn(&str) -> bool| m[k].as_array().is_some_and(|l| l.iter().filter_map(|v| v.as_str()).any(ok));
    let blind = has("permissions", |p| p == "activeTab") && !has("host_permissions", |_| true) && !has("permissions", |p| p.contains("://") || p == "<all_urls>");
    Some((popup.unwrap_or_default(), options, blind))
}

fn manifest(dir: &Path) -> Option<(String, String, bool)> {
    pages(&fs::read_to_string(dir.join("manifest.json")).ok()?)
}

fn profile(wv: &ICoreWebView2) -> Res<ICoreWebView2Profile7> {
    unsafe { wv.cast::<ICoreWebView2_13>()?.Profile()?.cast() }
}

/// Any tab's view: extensions belong to the profile, which all tabs share.
fn any_view() -> Option<ICoreWebView2> {
    app(|a| a.tabs.iter().find_map(|t| t.wv.clone()))
}

/// Ask the engine what is installed, then show it. `toast` is for the settings page.
pub fn refresh(toast: Option<String>) {
    let Some(p) = any_view().and_then(|wv| profile(&wv).ok()) else { return refresh_settings(toast.as_deref()) };
    let done = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_, list| {
        let paths: HashMap<String, String> =
            app(|a| a.lines("extensions.txt")).iter().filter_map(|l| l.split_once('\t')).map(|(i, p)| (i.into(), p.into())).collect();
        let mut found = vec![];
        if let Some(list) = list {
            let mut n = 0;
            unsafe { list.Count(&mut n)? };
            for i in 0..n {
                let e = unsafe { list.GetValueAtIndex(i)? };
                let id = read_str(|p| unsafe { e.Id(p) });
                // The engine lists parts of its own too, such as the PDF viewer.
                let Some(path) = paths.get(&id).cloned() else { continue };
                let (popup, options, blind) = manifest(Path::new(&path)).unwrap_or_default();
                found.push(Ext { name: read_str(|p| unsafe { e.Name(p) }), on: read_bool(|b| unsafe { e.IsEnabled(b) }), id, path, popup, options, blind });
            }
        }
        found.sort_by_key(|e| e.name.to_lowercase());
        app(|a| a.exts = found);
        refresh_settings(toast.as_deref());
        Ok(())
    }));
    if unsafe { p.GetBrowserExtensions(&done) }.is_err() {
        refresh_settings(Some("WebView2 trên máy này chưa hỗ trợ extension"));
    }
}

/// Copy a folder, without the store's `_metadata`, which the engine refuses in a loose folder.
fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for f in fs::read_dir(from)? {
        let f = f?;
        let (kind, target) = (f.file_type()?, to.join(f.file_name()));
        if kind.is_dir() && f.file_name() != "_metadata" {
            copy(&f.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(f.path(), target)?;
        }
    }
    Ok(())
}

/// Let the user choose a folder and install it.
pub fn choose() {
    let Some(dir) = pick_path(true) else { return };
    if manifest(&dir).is_none() {
        return refresh_settings(Some("Thư mục này không có manifest.json hợp lệ"));
    }
    if !dir.join("_metadata").exists() {
        return add(&dir); // used where it is, so that your edits count
    }
    // Taken from another browser's store: that browser may delete it at its next update.
    let name = dir.parent().and_then(|p| p.file_name()).unwrap_or(dir.as_os_str()).to_string_lossy().into_owned();
    let own = app(|a| a.dir.join("extensions").join(name));
    match copy(&dir, &own) {
        Ok(()) => add(&own),
        Err(_) => refresh_settings(Some("Không chép được extension")),
    }
}

/// Install a folder, or read it again when it is already installed.
pub fn add(dir: &Path) {
    let Some(p) = any_view().and_then(|wv| profile(&wv).ok()) else { return };
    let path = dir.to_string_lossy().into_owned();
    let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new({
        let path = path.clone();
        move |r, e| {
            let (Ok(()), Some(e)) = (&r, e) else {
                refresh_settings(Some("WebView2 không nhận extension này. Xem lại manifest.json (cần manifest_version 3)"));
                return Ok(());
            };
            let id = read_str(|p| unsafe { e.Id(p) });
            app(|a| {
                let mut rows: Vec<_> = a.lines("extensions.txt").into_iter().filter(|l| l.split('\t').next() != Some(&id)).collect();
                rows.push(format!("{id}\t{path}"));
                a.save("extensions.txt", &rows.join("\n"));
            });
            refresh(Some("Đã nạp extension. Tải lại trang đang mở để dùng".into()));
            Ok(())
        }
    }));
    if unsafe { p.AddBrowserExtension(&HSTRING::from(path), &done) }.is_err() {
        refresh_settings(Some("Không nạp được extension"));
    }
}

/// Switch an extension on or off, or remove it (`on` is None). Its own folder is left alone.
pub fn change(id: String, on: Option<bool>) {
    let Some(p) = any_view().and_then(|wv| profile(&wv).ok()) else { return };
    let done = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_, list| {
        let Some(list) = list else { return Ok(()) };
        let mut n = 0;
        unsafe { list.Count(&mut n)? };
        for i in 0..n {
            let e = unsafe { list.GetValueAtIndex(i)? };
            if read_str(|p| unsafe { e.Id(p) }) != id {
                continue;
            }
            return match on {
                Some(on) => unsafe {
                    e.Enable(on, &BrowserExtensionEnableCompletedHandler::create(Box::new(|_| {
                        refresh(None);
                        Ok(())
                    })))
                },
                None => {
                    let id = id.clone();
                    let gone = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |r| {
                        if r.is_ok() {
                            app(|a| {
                                let rows: Vec<_> = a.lines("extensions.txt").into_iter().filter(|l| l.split('\t').next() != Some(&id)).collect();
                                a.save("extensions.txt", &rows.join("\n"));
                            });
                        }
                        refresh(Some(if r.is_ok() { "Đã gỡ extension" } else { "Không gỡ được extension" }.into()));
                        Ok(())
                    }));
                    unsafe { e.Remove(&gone) }
                }
            };
        }
        Ok(())
    }));
    let _ = unsafe { p.GetBrowserExtensions(&done) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_pages() {
        let m = r#"{"manifest_version":3,"action":{"default_popup":"/a.html"},"options_ui":{"page":"o.html"}}"#;
        assert_eq!(pages(m), Some(("a.html".into(), "o.html".into(), false)));
        assert_eq!(pages(&format!("\u{feff}{m}")), pages(m));
        assert_eq!(pages(r#"{"manifest_version":2,"browser_action":{"default_popup":"b.html"},"options_page":"p.html"}"#), Some(("b.html".into(), "p.html".into(), false)));
        assert_eq!(pages(r#"{"manifest_version":3}"#), Some(("".into(), "".into(), false)));
        let blind = |m: &str| pages(m).is_some_and(|p| p.2);
        assert!(blind(r#"{"manifest_version":3,"permissions":["activeTab","scripting"]}"#));
        assert!(!blind(r#"{"manifest_version":3,"permissions":["activeTab"],"host_permissions":["https://a.vn/*"]}"#));
        assert!(pages("{}").is_none() && pages("x").is_none());
    }
}

//! Reads the user's own bookmarks and history from Brave, and nothing else.

use serde_json::Value;
use std::collections::HashSet;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{env, fs, process, ptr, slice};

const MAX_HISTORY: usize = 2000;
// GROUP BY because Chromium does not declare urls.url unique.
const HISTORY_SQL: &CStr = c"SELECT url, MAX(last_visit_time) AS t FROM urls \
    WHERE hidden = 0 AND length(url) <= 300 AND (url LIKE 'http://%' OR url LIKE 'https://%') \
    GROUP BY url ORDER BY t DESC LIMIT 2000";

#[derive(Debug, Default)]
pub struct Found {
    /// (title, url)
    pub bookmarks: Vec<(String, String)>,
    /// Oldest first, most recent last.
    pub history: Vec<String>,
}

pub fn user_data() -> Option<PathBuf> {
    let dir = PathBuf::from(env::var_os("LOCALAPPDATA")?).join(r"BraveSoftware\Brave-Browser\User Data");
    dir.is_dir().then_some(dir)
}

/// Never fails: whatever is missing, corrupt or locked is left out.
pub fn read(user_data: &Path) -> Found {
    let mut bookmarks = Vec::new();
    let mut visits = Vec::new();
    for profile in profiles(user_data) {
        read_bookmarks(&profile.join("Bookmarks"), &mut bookmarks);
        visits.extend(read_history(&profile).unwrap_or_default());
    }
    let mut seen = HashSet::new();
    bookmarks.retain(|(_, url)| seen.insert(url.clone()));

    visits.sort_by_key(|&(time, _)| std::cmp::Reverse(time));
    let mut seen = HashSet::new();
    visits.retain(|(_, url)| seen.insert(url.clone()));
    visits.truncate(MAX_HISTORY);
    Found { bookmarks, history: visits.into_iter().rev().map(|(_, url)| url).collect() }
}

fn profiles(user_data: &Path) -> Vec<PathBuf> {
    let mut names: Vec<String> = fs::read_dir(user_data)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n == "Default" || n.starts_with("Profile "))
        .collect();
    // Length first gives Default, Profile 2, Profile 10.
    names.sort_by(|a, b| (a.len(), a).cmp(&(b.len(), b)));
    names.iter().map(|n| user_data.join(n)).collect()
}

fn is_web(url: &str) -> bool {
    let starts = |p: &str| url.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p));
    starts("http://") || starts("https://")
}

fn read_bookmarks(file: &Path, out: &mut Vec<(String, String)>) {
    let Ok(bytes) = fs::read(file) else { return };
    let Ok(json) = serde_json::from_slice::<Value>(&bytes) else { return };
    // serde_json sorts keys; Brave's own order (bookmark_bar, other, synced) is already sorted.
    for root in json["roots"].as_object().into_iter().flat_map(|r| r.values()) {
        walk(root, out);
    }
}

// Depth is bounded by serde_json's own nesting limit.
fn walk(node: &Value, out: &mut Vec<(String, String)>) {
    match node["type"].as_str() {
        Some("url") => {
            if let Some(url) = node["url"].as_str().filter(|u| is_web(u)) {
                out.push((node["name"].as_str().unwrap_or_default().to_owned(), url.to_owned()));
            }
        }
        Some("folder") => {
            for child in node["children"].as_array().into_iter().flatten() {
                walk(child, out);
            }
        }
        _ => {}
    }
}

fn read_history(profile: &Path) -> Option<Vec<(i64, String)>> {
    let source = profile.join("History");
    if !source.is_file() {
        return None;
    }
    // Brave keeps the original open, so query a copy. `temp` outlives `db`, which must close first.
    let temp = TempDir::new()?;
    let copy = temp.0.join("History");
    fs::copy(&source, &copy).ok()?;
    for name in ["History-wal", "History-journal"] {
        let _ = fs::copy(profile.join(name), temp.0.join(name));
    }
    let db = Db::open(&copy, OPEN_READWRITE)?; // read-write so SQLite can replay the wal/journal
    let mut rows = db.prepare(HISTORY_SQL)?;
    let mut visits = Vec::new();
    while rows.next() {
        visits.push((rows.int(1), rows.text(0)));
    }
    Some(visits)
}

/// A new directory that is deleted on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Option<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("aries-brave-{}-{nanos}-{n}", process::id()));
        fs::create_dir(&dir).ok()?;
        Some(Self(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const OPEN_READWRITE: c_int = 2;

// winsqlite3.h declares these __stdcall, which is what "system" means (on x64 there is only one convention).
#[link(name = "winsqlite3", kind = "raw-dylib")]
unsafe extern "system" {
    fn sqlite3_open_v2(file: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        len: c_int,
        stmt: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_text(stmt: *mut c_void, col: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, col: c_int) -> i64;
    #[cfg(test)]
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        callback: *const c_void,
        arg: *mut c_void,
        error: *mut *mut c_char,
    ) -> c_int;
}

struct Db(*mut c_void);

impl Db {
    fn open(file: &Path, flags: c_int) -> Option<Self> {
        let file = CString::new(file.to_str()?).ok()?;
        let mut db = Self(ptr::null_mut());
        // A failed open can still return a handle; dropping `db` closes it.
        let rc = unsafe { sqlite3_open_v2(file.as_ptr(), &mut db.0, flags, ptr::null()) };
        (rc == SQLITE_OK).then_some(db)
    }

    fn prepare(&self, sql: &CStr) -> Option<Rows<'_>> {
        let mut rows = Rows(ptr::null_mut(), self);
        let rc = unsafe { sqlite3_prepare_v2(self.0, sql.as_ptr(), -1, &mut rows.0, ptr::null_mut()) };
        (rc == SQLITE_OK).then_some(rows)
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        unsafe { sqlite3_close(self.0) }; // null is a no-op
    }
}

/// A statement; the borrow keeps its database open until it is finalized.
struct Rows<'a>(*mut c_void, #[allow(dead_code)] &'a Db);

impl Rows<'_> {
    fn next(&mut self) -> bool {
        unsafe { sqlite3_step(self.0) == SQLITE_ROW }
    }

    fn int(&self, col: c_int) -> i64 {
        unsafe { sqlite3_column_int64(self.0, col) }
    }

    fn text(&self, col: c_int) -> String {
        unsafe {
            // In this order: column_bytes reports the size of what column_text just produced.
            let text = sqlite3_column_text(self.0, col);
            let len = sqlite3_column_bytes(self.0, col);
            if text.is_null() || len <= 0 {
                return String::new();
            }
            String::from_utf8_lossy(slice::from_raw_parts(text, len as usize)).into_owned()
        }
    }
}

impl Drop for Rows<'_> {
    fn drop(&mut self) {
        unsafe { sqlite3_finalize(self.0) }; // null is a no-op
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Mutex, MutexGuard};

    const OPEN_CREATE: c_int = 4;
    const SCHEMA: &str = "CREATE TABLE urls(id INTEGER PRIMARY KEY, url LONGVARCHAR, title LONGVARCHAR, \
        visit_count INTEGER, typed_count INTEGER, last_visit_time INTEGER, hidden INTEGER);";

    // One test at a time, so leftover temp directories can be counted.
    fn lock() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn temp_dirs() -> usize {
        let prefix = format!("aries-brave-{}-", process::id());
        let entries = fs::read_dir(env::temp_dir()).unwrap().flatten();
        entries.filter(|e| e.file_name().to_string_lossy().starts_with(&prefix)).count()
    }

    fn exec(db: &Db, sql: &str) {
        let sql = CString::new(sql).unwrap();
        let rc = unsafe { sqlite3_exec(db.0, sql.as_ptr(), ptr::null(), ptr::null_mut(), ptr::null_mut()) };
        assert_eq!(rc, SQLITE_OK);
    }

    fn insert(db: &Db, rows: &[(&str, i64, i64)]) {
        for (url, time, hidden) in rows {
            exec(db, &format!("INSERT INTO urls VALUES(NULL, '{url}', 't', 1, 0, {time}, {hidden})"));
        }
    }

    /// Creates `profile` with a History holding (url, last_visit_time, hidden) rows.
    fn history(root: &TempDir, profile: &str, rows: &[(&str, i64, i64)]) -> Db {
        let dir = root.0.join(profile);
        fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("History"), OPEN_READWRITE | OPEN_CREATE).unwrap();
        exec(&db, SCHEMA);
        insert(&db, rows);
        db
    }

    fn bookmarks(root: &TempDir, profile: &str, roots: Value) {
        let dir = root.0.join(profile);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Bookmarks"), json!({ "roots": roots, "version": 1 }).to_string()).unwrap();
    }

    fn link(name: &str, url: &str) -> Value {
        json!({ "type": "url", "name": name, "url": url })
    }

    fn folder(children: Vec<Value>) -> Value {
        json!({ "type": "folder", "name": "f", "children": children })
    }

    #[test]
    fn bookmarks_nested_filtered_deduped() {
        let _lock = lock();
        let root = TempDir::new().unwrap();
        bookmarks(
            &root,
            "Default",
            json!({
                "bookmark_bar": folder(vec![
                    link("A", "https://a.test/"),
                    folder(vec![link("B", "http://b.test/"), folder(vec![link("Cừu", "https://c.test/")])]),
                    link("js", "javascript:alert(1)"),
                    link("settings", "brave://settings"),
                    link("D", "https://d.test/"),
                ]),
                "other": folder(vec![link("A again", "https://a.test/"), link("E", "https://e.test/")]),
                "sync_transaction_version": "1",
            }),
        );
        bookmarks(&root, "Profile 10", json!({ "other": folder(vec![link("G", "https://g.test/")]) }));
        bookmarks(
            &root,
            "Profile 2",
            json!({ "synced": folder(vec![link("B2", "http://b.test/"), link("F", "https://f.test/")]) }),
        );
        bookmarks(&root, "Guest Profile", json!({ "other": folder(vec![link("X", "https://x.test/")]) }));
        let found = read(&root.0);
        let got: Vec<_> = found.bookmarks.iter().map(|(t, u)| (t.as_str(), u.as_str())).collect();
        assert_eq!(
            got,
            [
                ("A", "https://a.test/"),
                ("B", "http://b.test/"),
                ("Cừu", "https://c.test/"),
                ("D", "https://d.test/"),
                ("E", "https://e.test/"),
                ("F", "https://f.test/"),
                ("G", "https://g.test/"),
            ]
        );
        assert!(found.history.is_empty());
    }

    #[test]
    fn history_merged_filtered_ordered() {
        let _lock = lock();
        let root = TempDir::new().unwrap();
        let fits = format!("https://long.test/{}", "a".repeat(282));
        let too_long = format!("{fits}a");
        assert_eq!(fits.len(), 300);
        drop(history(
            &root,
            "Default",
            &[
                ("https://new.test/", 50, 0),
                ("https://both.test/", 10, 0),
                ("https://hidden.test/", 60, 1),
                ("chrome://history/", 70, 0),
                ("file:///c:/x", 71, 0),
                (&too_long, 72, 0),
                (&fits, 20, 0),
                ("https://twice.test/", 5, 0),
                ("https://twice.test/", 30, 0),
            ],
        ));
        drop(history(&root, "Profile 1", &[("https://both.test/", 40, 0), ("http://old.test/ừ", 1, 0)]));
        assert_eq!(
            read(&root.0).history,
            ["http://old.test/ừ", &fits, "https://twice.test/", "https://both.test/", "https://new.test/"]
        );
        assert_eq!(temp_dirs(), 1); // only the fixture
    }

    #[test]
    fn history_keeps_newest_2000() {
        let _lock = lock();
        let root = TempDir::new().unwrap();
        for (profile, offset) in [("Default", 0), ("Profile 1", 1)] {
            let db = history(&root, profile, &[]);
            exec(
                &db,
                &format!(
                    "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 2099) \
                     INSERT INTO urls SELECT NULL, 'https://n.test/' || (i * 2 + {offset}), '', 1, 0, \
                     i * 2 + {offset}, 0 FROM n"
                ),
            );
        }
        let want: Vec<_> = (2200..4200).map(|i| format!("https://n.test/{i}")).collect();
        assert_eq!(read(&root.0).history, want);
    }

    #[test]
    fn history_open_elsewhere_with_wal() {
        let _lock = lock();
        let root = TempDir::new().unwrap();
        let db = history(&root, "Default", &[("https://main.test/", 1, 0)]);
        exec(&db, "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0");
        insert(&db, &[("https://wal.test/", 2, 0)]);
        assert!(fs::metadata(root.0.join("Default/History-wal")).unwrap().len() > 0);
        assert_eq!(read(&root.0).history, ["https://main.test/", "https://wal.test/"]);
        // An open write transaction in the "browser" must not block the read or leak into it.
        exec(&db, "BEGIN EXCLUSIVE");
        insert(&db, &[("https://uncommitted.test/", 3, 0)]);
        assert_eq!(read(&root.0).history, ["https://main.test/", "https://wal.test/"]);
        drop(db);
        assert_eq!(temp_dirs(), 1);
    }

    #[test]
    fn missing_and_corrupt() {
        let _lock = lock();
        let root = TempDir::new().unwrap();
        let none = read(&root.0.join("nowhere"));
        assert!(none.bookmarks.is_empty() && none.history.is_empty());

        fs::create_dir(root.0.join("Default")).unwrap(); // both files missing
        for (profile, content) in [("Profile 1", "{\"roots\": {"), ("Profile 2", ""), ("Profile 3", "[1, null]")] {
            let dir = root.0.join(profile);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("Bookmarks"), content).unwrap();
            fs::write(dir.join("History"), content.repeat(500)).unwrap();
        }
        // Valid header, damaged pages.
        drop(history(&root, "Profile 4", &[("https://lost.test/", 1, 0)]));
        let file = root.0.join("Profile 4/History");
        let mut bytes = fs::read(&file).unwrap();
        bytes[100..].fill(0xAA);
        fs::write(&file, bytes).unwrap();
        // Odd shapes inside valid JSON, next to one good entry.
        bookmarks(
            &root,
            "Profile 5",
            json!({ "bookmark_bar": folder(vec![
                json!({ "type": "url", "name": "no url" }),
                json!({ "type": "url", "url": 7 }),
                json!({ "type": "folder" }),
                json!(null),
                json!({ "type": "url", "url": "https://untitled.test/" }),
            ]) }),
        );
        drop(history(&root, "Profile 5", &[("https://kept.test/", 1, 0)]));

        let found = read(&root.0);
        assert_eq!(found.bookmarks, [(String::new(), "https://untitled.test/".to_owned())]);
        assert_eq!(found.history, ["https://kept.test/"]);
        assert_eq!(temp_dirs(), 1);
    }
}

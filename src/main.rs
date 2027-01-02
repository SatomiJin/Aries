//! Aries: a small personal browser. Native Win32 UI, WebView2 for pages.
//!
//! Rule for this file: never call WebView2 or send window messages while holding the
//! `app(..)` borrow, because both can call back into this code. Copy what you need out first.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod brave;
mod cfg;
mod glass;
mod install;
mod perm;
mod pop;
mod ext;
mod shield;
mod tor;
mod update;
mod vault;

use glass::{mix, rgb, Box2, BG, ME, YOU};
use shield::{host_of, Shield, Verdict};
use std::{
    cell::{Cell, RefCell},
    sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc},
    collections::{HashMap, HashSet},
    ffi::c_void,
    fs,
    hash::{Hash, Hasher},
    path::PathBuf,
    time::{Duration, Instant},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier},
    core::{w, Interface, BOOL, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*, GdiPlus as gp},
        System::{
            Com::*, DataExchange::*, Memory::*, WinRT::IUserConsentVerifierInterop, LibraryLoader::GetModuleHandleW,
            ProcessStatus::*, SystemInformation::{GetLocalTime, GetTickCount}, Threading::*,
        },
        UI::{
            Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::{Common::COMDLG_FILTERSPEC, *},
            WindowsAndMessaging::*,
        },
    },
};

use windows_future::IAsyncOperation;

type Res<T = ()> = windows::core::Result<T>;

const TITLE: &str = "Aries";
const WM_CMD: u32 = WM_APP + 1;
const WM_FILTERS_READY: u32 = WM_APP + 2;
const WM_CLOSE_TAB: u32 = WM_APP + 3;
const WM_ENGINE_GONE: u32 = WM_APP + 4;
const WM_INTERNAL: u32 = WM_APP + 5;
const WM_VERIFIED: u32 = WM_APP + 6;
const WM_SUGGEST: u32 = WM_APP + 7;
const WM_PICK: u32 = WM_APP + 8;
const WM_ROUTE: u32 = WM_APP + 9;
const WM_FRAME: u32 = WM_APP + 10;
const WM_NEWER: u32 = WM_APP + 11;
const WM_UPDATED: u32 = WM_APP + 12;
/// Between two looks for a new version.
const UPDATE_EVERY: Duration = Duration::from_secs(4 * 3600);
/// At most this often, so that being offline does not mean trying all the time.
const FILTERS_EVERY: Duration = Duration::from_secs(30 * 60);
const EDIT_ID: usize = 10;
const EM_SETSEL_: u32 = 0x00B1;

/// Addresses remembered for suggestions.
const HISTORY: usize = 3000;
/// The GPU process is restarted when it holds more than this; Chromium brings it back by itself.
const GPU_LIMIT_MB: usize = 1200;
const GPU_COOLDOWN: Duration = Duration::from_secs(20 * 60);

const PILL: COLORREF = rgb(0x2d, 0x30, 0x3a);
const FIELD: COLORREF = rgb(0x23, 0x25, 0x2d);
const TEXT: COLORREF = rgb(0xec, 0xed, 0xf2);
const DIM: COLORREF = rgb(0x8b, 0x8f, 0x9d);

/// Time constant of the easing: smaller is snappier.
const EASE_MS: f32 = 55.0;
const T_MAINTAIN: usize = 1;
const T_DROPS: usize = 3;
const T_SUGGEST: usize = 4;
const TILES: usize = 6;

// Commands (shortcuts and menu entries).
const C_NEW: usize = 1;
const C_CLOSE: usize = 2;
const C_NEXT: usize = 3;
const C_PREV: usize = 4;
const C_ADDRESS: usize = 5;
const C_RELOAD: usize = 6;
const C_REOPEN: usize = 7;
const C_BACK: usize = 8;
const C_FORWARD: usize = 9;
const C_FULLSCREEN: usize = 10;
const C_BOOKMARK: usize = 11;
const C_SHIELD: usize = 12;
const C_KEEP: usize = 13;
const C_SLEEP_ALL: usize = 15;
const C_DOWNLOADS: usize = 16;
const C_CLEAR_HISTORY: usize = 17;
const C_SETTINGS: usize = 18;
const C_PASSWORDS: usize = 19;
const C_HISTORY: usize = 20;
const C_FILL: usize = 21;
const C_PRIVATE: usize = 22;
const C_MENU: usize = 23;
const C_FIND: usize = 24;
const C_PRINT: usize = 25;
const C_ZOOM_IN: usize = 26;
const C_ZOOM_OUT: usize = 27;
const C_ZOOM_RESET: usize = 28;
const C_HARD_RELOAD: usize = 29;
const C_MOVE_LEFT: usize = 30;
const C_MOVE_RIGHT: usize = 31;
const C_QUIT: usize = 32;
const C_DEVTOOLS: usize = 33;
const C_BOOKMARKS: usize = 34;
const C_CLEAR_DATA: usize = 35;
const C_RELAUNCH: usize = 36;
const C_ALLOW: usize = 37;
const C_ONCE: usize = 38;
const C_BLOCK: usize = 39;
const C_PERMS: usize = 40;
const C_EXTS: usize = 41;
const C_TAB: usize = 100; // 101..=109
const C_EXT: usize = 500;
const C_MARK: usize = 1000;

struct Tab {
    id: usize,
    url: String,
    title: String,
    ctl: Option<ICoreWebView2Controller>,
    wv: Option<ICoreWebView2>,
    creating: bool,
    loading: bool,
    suspended: bool,
    /// The user typed something in the page.
    dirty: bool,
    /// Never put to sleep (for chat or notifications).
    keep: bool,
    hidden_since: Instant,
    /// Top-level URL being loaded, to tell page loads from iframes.
    nav_url: String,
    nav_gen: u32,
    script_ids: Vec<String>,
    /// Exact host the registered page script is for.
    script_host: String,
    yt_script: String,
    /// Second chance for the page script, when a link leads straight to another site.
    page_js: String,
    exceptions: HashSet<String>,
    blocked: u32,
    /// Set when a page opened this tab, so `window.opener` keeps working.
    opener: Option<(ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2Deferral)>,
    /// How many saved logins fit the login form on this page.
    logins: usize,
    /// Login just typed (site, user, password), and one waiting for a yes or no.
    typed: Option<(String, String, String, Instant)>,
    offer: Option<(String, String, String)>,
    /// What the page asked to use, oldest first.
    asks: Vec<perm::Ask>,
    /// Something was allowed for this visit only.
    lent: bool,
    /// Zoom we expect the page to have; anything else means the user changed it.
    zoom: f64,
    /// Animated position, width, hover and selection. Width < 0 means not placed yet.
    x: f32,
    w: f32,
    glow: f32,
    on: f32,
}

/// A tab being pulled along the strip.
struct Drag {
    id: usize,
    /// Where the mouse went down, where in the tab that was, and where the mouse is now.
    start: i32,
    grab: f32,
    x: i32,
    on: bool,
}

/// How this window reaches the internet. No page loads before that is settled.
#[derive(Clone, PartialEq)]
enum Route {
    Unset,
    Direct,
    /// Every request goes through this proxy, or fails.
    Via(String),
}

struct App {
    /// A window that leaves nothing behind.
    private: bool,
    route: Route,
    /// What the private start page says about the connection.
    route_note: String,
    /// The user still has to say how to connect.
    choosing: bool,
    drag: Option<Drag>,
    /// Page zoom per site.
    zooms: HashMap<String, f64>,
    grants: Vec<perm::Grant>,
    /// The cookie rule the engine was started with.
    cookies: String,
    hwnd: HWND,
    edit: HWND,
    list: HWND,
    pop_wnd: HWND,
    pop: Option<pop::Pop>,
    /// How visible the popup is, and when the last one closed.
    pop_on: f32,
    pop_gone: Option<(pop::Kind, Instant)>,
    /// When a login was last filled in; the page getting its focus back is not a new question.
    filled: Option<Instant>,
    /// A web view started ahead of time, so the next page does not wait for one.
    spare: Option<ICoreWebView2Controller>,
    warming: bool,
    env: Option<ICoreWebView2Environment>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: usize,
    shield: Shield,
    updating: bool,
    filters_tried: Instant,
    dir: PathBuf,
    closed: Vec<String>,
    history: Vec<String>,
    marks: Vec<(String, String)>,
    session_dirty: bool,
    history_dirty: bool,
    minimized: bool,
    fullscreen: Option<WINDOWPLACEMENT>,
    hover: Hit,
    tracking: bool,
    user_typing: bool,
    gpu_kick: Option<Instant>,
    dpi: i32,
    font: HFONT,
    icons: HFONT,
    small_icons: HFONT,
    big: HFONT,
    field_brush: HBRUSH,
    /// Hover glow of: new, back, forward, reload, shield, menu, site.
    glows: [f32; 7],
    focused: bool,
    focus: f32,
    /// Loading line: opacity and phase.
    load: f32,
    phase: f32,
    last_frame: Option<Instant>,
    cfg: cfg::Cfg,
    vault: vault::Vault,
    exts: Vec<ext::Ext>,
    asked_exts: bool,
    unlocked: Option<Instant>,
    /// (settings tab, login, copy instead of show) waiting for the owner check.
    secret: Option<(usize, u32, bool)>,
    sugs: Vec<Sug>,
    /// Chosen row, where its highlight is right now, how visible the list is, and its glass.
    sel: isize,
    sel_y: f32,
    list_on: f32,
    frost: Option<glass::Dib>,
    sug_gen: usize,
    remote: Vec<String>,
    /// Shield glow after something was blocked.
    pulse: f32,
    tile_glows: [f32; TILES],
    /// Ads and trackers blocked since the first run.
    total: u64,
    aurora: Option<glass::Dib>,
    /// What the window shows, kept between frames. In plain memory, where GDI+ draws fastest.
    back: Option<glass::Dib>,
    dropping: bool,
    born: Instant,
    /// Date of the program file at the start, to notice an update.
    build: Option<std::time::SystemTime>,
    /// Start again once this window is gone.
    relaunch: bool,
    /// A newer version already in place, used from the next start.
    fresh: Option<String>,
    checked: Option<Instant>,
    checking: bool,
    update_note: String,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// True while we change the address text ourselves.
    static SETTING_TEXT: Cell<bool> = const { Cell::new(false) };
    static FRAMES: Frames = Frames::new(app(|a| a.hwnd.0 as isize));
    static LIST_MOUSE: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
}

fn app<R>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with_borrow_mut(|a| f(a.as_mut().expect("app is initialised before the window")))
}

fn tab<R>(id: usize, f: impl FnOnce(&mut Tab) -> R) -> Option<R> {
    app(|a| a.tabs.iter_mut().find(|t| t.id == id).map(f))
}

fn active() -> usize {
    app(|a| a.active)
}

fn view(id: usize) -> Option<(ICoreWebView2Controller, ICoreWebView2)> {
    tab(id, |t| t.ctl.clone().zip(t.wv.clone())).flatten()
}

fn redraw() {
    let hwnd = app(|a| a.hwnd);
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    wake();
    if app(|a| a.blank() && a.cfg.drops && !std::mem::replace(&mut a.dropping, true)) {
        unsafe {
            SetTimer(Some(hwnd), T_DROPS, 42, None);
        }
    }
}

/// Start the frames. They only run until everything has settled, so an idle window costs nothing.
fn wake() {
    if app(|a| a.last_frame.is_none() && a.last_frame.replace(Instant::now()).is_none()) {
        FRAMES.with(|f| f.run(true));
    }
}

/// Sends WM_FRAME once per screen refresh. A timer comes last in the message queue and keeps its
/// own pace, which shows as stutter when something has to follow the mouse.
struct Frames {
    on: Arc<AtomicBool>,
    /// A frame was sent and not drawn yet: never pile them up.
    waiting: Arc<AtomicBool>,
    thread: std::thread::Thread,
}

impl Frames {
    fn new(hwnd: isize) -> Frames {
        let (on, waiting) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (go, sent) = (on.clone(), waiting.clone());
        let job = std::thread::spawn(move || loop {
            while !go.load(Relaxed) {
                std::thread::park();
            }
            let start = Instant::now();
            // Returns at the next refresh; the sleep covers screens that are off or remote.
            if unsafe { DwmFlush() }.is_err() || start.elapsed() < Duration::from_millis(1) {
                std::thread::sleep(Duration::from_millis(5));
            }
            if go.load(Relaxed) && !sent.swap(true, Relaxed) && unsafe { PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_FRAME, WPARAM(0), LPARAM(0)) }.is_err() {
                sent.store(false, Relaxed);
            }
        });
        Frames { on, waiting, thread: job.thread().clone() }
    }

    fn run(&self, on: bool) {
        self.on.store(on, Relaxed);
        if on {
            self.thread.unpark();
        }
    }
}

/// One frame of the two drops. They rest whenever nobody is looking at them.
fn move_drops() {
    app(|a| unsafe {
        if a.blank() && a.cfg.drops && !a.minimized && GetForegroundWindow() == a.hwnd && animations_on() {
            let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
            let _ = GetLastInputInfo(&mut last);
            if GetTickCount().wrapping_sub(last.dwTime) < 20_000 {
                let dc = GetDC(Some(a.hwnd));
                a.draw_drops(dc);
                ReleaseDC(Some(a.hwnd), dc);
            }
        } else {
            let _ = KillTimer(Some(a.hwnd), T_DROPS);
            a.dropping = false;
        }
    });
}

fn animations_on() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let p = &mut on as *mut _ as *mut c_void;
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(p), Default::default());
    }
    on.as_bool()
}

fn animate() {
    let (hwnd, moving, strip, list, alpha, pop, pop_alpha) = app(|a| {
        let moving = a.step();
        if !moving {
            a.last_frame = None;
        }
        // While a tab is dragged nothing below the bar changes.
        let strip = if a.blank() && a.drag.is_none() { a.client() } else { RECT { bottom: a.top(), ..a.client() } };
        (a.hwnd, moving, strip, a.list, (a.list_on * 255.0) as u8, a.pop_wnd, (a.pop_on * 255.0) as u8)
    });
    unsafe {
        if IsWindowVisible(list).as_bool() {
            let _ = SetLayeredWindowAttributes(list, COLORREF(0), alpha, LWA_ALPHA);
            let _ = InvalidateRect(Some(list), None, false);
        }
        if IsWindowVisible(pop).as_bool() {
            let _ = SetLayeredWindowAttributes(pop, COLORREF(0), pop_alpha, LWA_ALPHA);
        }
        if !moving {
            FRAMES.with(|f| f.run(false));
        }
        let _ = InvalidateRect(Some(hwnd), Some(&strip), false);
        let _ = UpdateWindow(hwnd); // now, or mouse messages keep pushing it back
    }
}

fn read_str(f: impl FnOnce(*mut PWSTR) -> Res) -> String {
    let mut p = PWSTR::null();
    match f(&mut p) {
        Ok(()) if !p.is_null() => take_pwstr(p),
        _ => String::new(),
    }
}

fn read_bool(f: impl FnOnce(*mut BOOL) -> Res) -> bool {
    let mut b = BOOL(0);
    f(&mut b).is_ok() && b.as_bool()
}

// ---------------------------------------------------------------- layout

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    None,
    Tab(usize),
    CloseTab(usize),
    New,
    Back,
    Forward,
    Reload,
    Shield,
    Menu,
    Tile(usize),
    Choice(usize),
    Fill,
    Save,
    Ask,
    No,
    /// What the page may use, inside the address field.
    Site,
}

/// Button that appears beside the address on pages with a login or a question.
struct Pill {
    rect: RECT,
    label: String,
    hit: Hit,
    /// A question, so it also has a "no".
    ask: bool,
}

impl App {
    fn px(&self, n: i32) -> i32 {
        n * self.dpi / 96
    }

    fn client(&self) -> RECT {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        r
    }

    fn top(&self) -> i32 {
        if self.fullscreen.is_some() { 0 } else { self.px(84) }
    }

    fn content(&self) -> RECT {
        RECT { top: self.top(), ..self.client() }
    }

    fn tab_rect(&self, i: usize) -> RECT {
        let avail = self.client().right - self.px(if self.private { 200 } else { 44 });
        let w = (avail / self.tabs.len().max(1) as i32).clamp(self.px(28), self.px(220));
        let left = self.px(6) + w * i as i32;
        RECT { left, top: self.px(6), right: left + w - self.px(4), bottom: self.px(38) }
    }

    fn close_rect(&self, i: usize) -> RECT {
        let r = self.tab_rect(i);
        RECT { left: r.right - self.px(26), ..r }
    }

    fn new_rect(&self) -> RECT {
        let left = self.tab_rect(self.tabs.len()).left.min(self.client().right - self.px(if self.private { 192 } else { 36 }));
        RECT { left, top: self.px(6), right: left + self.px(32), bottom: self.px(38) }
    }

    /// Where the dragged tab is drawn, and into which place it belongs.
    fn drag_place(&self, d: &Drag) -> (f32, usize) {
        let last = self.tabs.len() - 1;
        let (first, end) = (self.tab_rect(0).left as f32, self.tab_rect(last).left as f32);
        let slot = ((end - first) / last.max(1) as f32).max(1.0);
        let x = (d.x as f32 - d.grab).clamp(first, end);
        (x, (((x - first) / slot).round() as usize).min(last))
    }

    /// The mouse moved to `x` with a tab held down.
    fn drag_to(&mut self, x: i32) {
        let far = self.px(6);
        let Some(mut d) = self.drag.take() else { return };
        d.x = x;
        d.on |= (x - d.start).abs() > far;
        if let Some(from) = self.tabs.iter().position(|t| t.id == d.id) {
            if d.on {
                let to = self.drag_place(&d).1;
                if to != from {
                    let t = self.tabs.remove(from);
                    self.tabs.insert(to, t);
                    self.session_dirty = true;
                }
            }
            self.drag = Some(d);
        }
    }

    /// Ways to connect a private window: (what, title, explanation, place)
    fn choices(&self) -> Vec<(&'static str, &'static str, String, RECT)> {
        if !(self.private && self.choosing && self.blank()) {
            return vec![];
        }
        let mut all = vec![("tor", "Giấu IP qua Tor", "Trang web không thấy IP của cậu. Chậm hơn, có trang bắt xác minh.".to_string())];
        if !self.cfg.proxy.is_empty() {
            all.push(("proxy", "Qua proxy / VPN của cậu", self.cfg.proxy.clone()));
        }
        all.push(("direct", "Không giấu IP", "Nhanh như thường. Chỉ không để lại dấu vết trên máy này.".to_string()));
        let (w, gap) = (self.px(270), self.px(16));
        let n = all.len() as i32;
        let left = (self.client().right - n * w - (n - 1) * gap) / 2;
        let top = self.middle() + self.px(48);
        let place = |i: usize| {
            let x = left + i as i32 * (w + gap);
            RECT { left: x, top, right: x + w, bottom: top + self.px(104) }
        };
        all.into_iter().enumerate().map(|(i, (k, t, n))| (k, t, n, place(i))).collect()
    }

    /// Back, forward, reload, shield, menu.
    fn buttons(&self) -> [(Hit, RECT); 5] {
        let w = self.client().right;
        let b = |left: i32, width: i32| RECT {
            left,
            top: self.px(45),
            right: left + self.px(width),
            bottom: self.px(77),
        };
        [
            (Hit::Back, b(self.px(6), 32)),
            (Hit::Forward, b(self.px(40), 32)),
            (Hit::Reload, b(self.px(74), 32)),
            (Hit::Shield, b(w - self.px(102), 60)),
            (Hit::Menu, b(w - self.px(38), 32)),
        ]
    }

    fn pill(&self) -> Option<Pill> {
        let t = self.tabs.iter().find(|t| t.id == self.active)?;
        let (label, width, hit) = match (&t.offer, t.logins) {
            _ if !t.asks.is_empty() => ("Cho phép?".to_string(), 142, Hit::Ask),
            (Some(_), _) => ("Lưu mật khẩu?".to_string(), 172, Hit::Save),
            (None, 0) => return None,
            (None, 1) => ("Điền".to_string(), 80, Hit::Fill),
            (None, n) => (format!("Điền ({n})"), 100, Hit::Fill),
        };
        let right = self.client().right - self.px(108);
        Some(Pill { rect: RECT { left: right - self.px(width), top: self.px(45), right, bottom: self.px(77) }, label, hit, ask: hit != Hit::Fill })
    }

    fn field(&self) -> RECT {
        let end = self.pill().map_or(self.client().right - self.px(108), |p| p.rect.left - self.px(8));
        RECT {
            left: self.px(114),
            top: self.px(45),
            right: end.max(self.px(160)),
            bottom: self.px(77),
        }
    }

    /// Button at the start of the address field.
    fn site_rect(&self) -> RECT {
        let f = self.field();
        RECT { right: f.left + self.px(34), ..f }
    }

    /// Site of the active tab, unless it shows a page of ours.
    fn site(&self) -> Option<String> {
        let t = self.tabs.iter().find(|t| t.id == self.active)?;
        vault::site_of(&t.url).filter(|_| !t.url.starts_with(INTERNAL))
    }

    /// The active tab shows our own start page.
    fn blank(&self) -> bool {
        let t = self.tabs.iter().find(|t| t.id == self.active);
        self.fullscreen.is_none() && t.is_some_and(|t| t.url.is_empty() && t.wv.is_none() && !t.creating)
    }

    fn middle(&self) -> i32 {
        let c = self.content();
        (c.top + c.bottom) / 2 - self.px(24)
    }

    fn drops_area(&self) -> Box2 {
        let (w, h) = (self.px(300), self.px(172));
        let y = (self.middle() - self.px(232)).max(self.top());
        Box2 { x: ((self.client().right - w) / 2).max(0) as f32, y: y as f32, w: w as f32, h: h as f32 }
    }

    /// Quick links: bookmarks first, then the most recent sites. (label, url, place)
    fn tiles(&self) -> Vec<(String, String, RECT)> {
        let mut out: Vec<(String, String)> = vec![];
        if self.private {
            return vec![];
        }
        for url in self.marks.iter().map(|m| &m.1).chain(self.history.iter().rev()) {
            let host = host_of(url);
            if out.len() == TILES {
                break;
            }
            if !host.is_empty() && !out.iter().any(|o| o.0 == host) {
                out.push((host.to_string(), url.clone()));
            }
        }
        let (w, gap) = (self.px(112), self.px(14));
        let n = out.len() as i32;
        let left = (self.client().right - n * w - (n - 1).max(0) * gap) / 2;
        let top = self.middle() + self.px(56);
        let place = |i: usize| {
            let x = left + i as i32 * (w + gap);
            RECT { left: x, top, right: x + w, bottom: top + self.px(96) }
        };
        out.into_iter().enumerate().map(|(i, (l, u))| (l, u, place(i))).collect()
    }

    fn draw_drops(&self, dc: HDC) {
        let Some(back) = &self.aurora else { return };
        let area = self.drops_area();
        if area.x as i32 + area.w as i32 > back.w || area.y as i32 + area.h as i32 > back.h {
            return;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        let u = self.dpi as f32 / 96.0;
        let aim = |v: f32| (v / (260.0 * u)).clamp(-1.0, 1.0);
        let look = (aim(p.x as f32 - area.x - area.w / 2.0), aim(p.y as f32 - area.y - area.h / 2.0));
        if let Some(d) = glass::drops(back, area, u, self.born.elapsed().as_secs_f32(), look) {
            unsafe {
                let _ = BitBlt(dc, area.x as i32, area.y as i32, d.w, d.h, Some(d.dc), 0, 0, SRCCOPY);
            }
        }
    }

    /// Redraw the backdrop only when the size changes. Pages need just the top strip of it, and
    /// that is the same in the full one, so going back and forth costs nothing.
    fn refresh_aurora(&mut self) {
        let c = self.client();
        let (w, h) = (c.right.max(1), if self.blank() { c.bottom } else { self.top() }.max(1));
        if !self.aurora.as_ref().is_some_and(|d| d.w == w && (d.h == h || d.h > h && !self.blank())) {
            self.aurora = glass::aurora(w, h, self.top(), self.dpi as f32 / 96.0, self.private);
        }
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if self.fullscreen.is_some() {
            return Hit::None;
        }
        if inside(self.new_rect()) {
            return Hit::New;
        }
        for i in 0..self.tabs.len() {
            let r = self.tab_rect(i);
            if inside(r) {
                let roomy = r.right - r.left > self.px(60) || self.tabs[i].id == self.active;
                return if roomy && inside(self.close_rect(i)) { Hit::CloseTab(i) } else { Hit::Tab(i) };
            }
        }
        if let Some(p) = self.pill().filter(|p| inside(p.rect)) {
            return if p.ask && x > p.rect.right - self.px(30) { Hit::No } else { p.hit };
        }
        if inside(self.site_rect()) && self.site().is_some() {
            return Hit::Site;
        }
        if self.blank() {
            if let Some(i) = self.tiles().iter().position(|t| inside(t.2)) {
                return Hit::Tile(i);
            }
            if let Some(i) = self.choices().iter().position(|c| inside(c.3)) {
                return Hit::Choice(i);
            }
        }
        self.buttons().into_iter().find(|b| inside(b.1)).map_or(Hit::None, |b| b.0)
    }

    fn make_fonts(&mut self) {
        let make = |name: &str, px: i32| {
            let mut f = LOGFONTW { lfHeight: -px, lfWeight: 400, lfQuality: CLEARTYPE_QUALITY, ..Default::default() };
            for (d, s) in f.lfFaceName.iter_mut().zip(name.encode_utf16()) {
                *d = s;
            }
            unsafe { CreateFontIndirectW(&f) }
        };
        for old in [self.font, self.icons, self.small_icons, self.big] {
            unsafe {
                let _ = DeleteObject(old.into());
            }
        }
        self.font = make("Segoe UI", self.px(13));
        self.icons = make("Segoe MDL2 Assets", self.px(14));
        self.small_icons = make("Segoe MDL2 Assets", self.px(9));
        self.big = make("Segoe UI Light", self.px(34));
    }

    /// Advance every animation by one frame. Returns whether anything still moves.
    fn step(&mut self) -> bool {
        let animations = animations_on();
        let now = Instant::now();
        let dt = self.last_frame.replace(now).map_or(16.0, |t| (now - t).as_secs_f32() * 1000.0);
        let k = if animations { 1.0 - (-dt / EASE_MS).exp() } else { 1.0 };
        let mut moving = self.drag.as_ref().is_some_and(|d| d.on);
        let mut ease = |v: &mut f32, to: f32, eps: f32| {
            *v += (to - *v) * k;
            if (to - *v).abs() < eps { *v = to } else { moving = true }
        };
        let goals: Vec<Box2> = (0..self.tabs.len()).map(|i| self.tab_rect(i).into()).collect();
        let (hover, act) = (self.hover, self.active);
        let held = self.drag.as_ref().filter(|d| d.on).map(|d| (d.id, self.drag_place(d).0));
        for (i, t) in self.tabs.iter_mut().enumerate() {
            if t.w < 0.0 {
                (t.x, t.w) = (goals[i].x, 0.0);
            }
            match held {
                Some((id, x)) if id == t.id => t.x = x, // stays under the mouse
                _ => ease(&mut t.x, goals[i].x, 0.3),
            }
            ease(&mut t.w, goals[i].w, 0.3);
            let over = matches!(hover, Hit::Tab(h) | Hit::CloseTab(h) if h == i);
            ease(&mut t.glow, over as u8 as f32, 0.01);
            ease(&mut t.on, (t.id == act) as u8 as f32, 0.01);
        }
        let order = [Hit::New, Hit::Back, Hit::Forward, Hit::Reload, Hit::Shield, Hit::Menu, Hit::Site];
        for (g, h) in self.glows.iter_mut().zip(order) {
            ease(g, (hover == h) as u8 as f32, 0.01);
        }
        for (i, g) in self.tile_glows.iter_mut().enumerate() {
            ease(g, (hover == Hit::Tile(i) || hover == Hit::Choice(i)) as u8 as f32, 0.01);
        }
        ease(&mut self.focus, self.focused as u8 as f32, 0.01);
        let loading = self.tabs.iter().any(|t| t.id == act && t.loading) && !self.minimized;
        ease(&mut self.load, loading as u8 as f32, 0.01);
        let row = self.row() as f32;
        ease(&mut self.sel_y, self.sel.max(0) as f32 * row, 0.4);
        ease(&mut self.list_on, 1.0, 0.01);
        ease(&mut self.pop_on, 1.0, 0.01);
        self.pulse *= (-dt / 260.0).exp();
        if self.pulse < 0.01 { self.pulse = 0.0 } else { moving = true }
        self.phase = (self.phase + dt / 1500.0).fract();
        moving || (loading && animations)
    }

    /// Draw the top `depth` pixels of the window, or a little more.
    fn paint(&self, dc: HDC, depth: i32) {
        unsafe {
            let text = |s: &str, mut r: RECT, font: HFONT, c: COLORREF, flags: DRAW_TEXT_FORMAT| {
                let mut v: Vec<u16> = s.encode_utf16().collect();
                if v.is_empty() || r.right <= r.left {
                    return;
                }
                SelectObject(dc, font.into());
                SetTextColor(dc, c);
                DrawTextW(dc, &mut v, &mut r, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | flags);
            };
            SetBkMode(dc, TRANSPARENT);
            let client = self.client();
            let bg = CreateSolidBrush(BG);
            FillRect(dc, &RECT { bottom: depth, ..client }, bg);
            let _ = DeleteObject(bg.into());
            if self.fullscreen.is_some() {
                return;
            }
            if let Some(back) = &self.aurora {
                let _ = BitBlt(dc, 0, 0, back.w, back.h.min(depth), Some(back.dc), 0, 0, SRCCOPY);
            }
            let u = self.dpi as f32 / 96.0;

            // The tab being dragged goes last, so it lies on top of the others.
            let held = self.drag.as_ref().filter(|d| d.on).map(|d| d.id);
            let mut order: Vec<_> = self.tabs.iter().enumerate().collect();
            order.sort_by_key(|(_, t)| Some(t.id) == held);
            for (i, t) in order {
                if t.w < 1.0 {
                    continue;
                }
                let goal = self.tab_rect(i);
                let b = Box2 { x: t.x, w: t.w, ..goal.into() };
                if Some(t.id) == held {
                    glass::solid(dc, b, 13.0 * u, PILL, 0.92);
                }
                glass::glass(dc, b, 13.0 * u, t.on.max(0.30 + t.glow * 0.30));
                let r = RECT { left: t.x as i32, right: (t.x + t.w) as i32, ..goal };
                let roomy = t.w > 60.0 * u;
                let mut tr = RECT { left: r.left + self.px(12), right: r.right - self.px(if roomy { 28 } else { 4 }), ..r };
                let asleep = t.suspended || (t.wv.is_none() && !t.url.is_empty() && !t.creating);
                if asleep && roomy {
                    text("\u{E708}", tr, self.small_icons, DIM, DT_LEFT);
                    tr.left += self.px(16);
                }
                let name = match () {
                    _ if !t.title.is_empty() => &t.title,
                    _ if t.loading => "Đang tải…",
                    _ if t.url.is_empty() => "Tab mới",
                    _ => host_of(&t.url),
                };
                text(name, tr, self.font, mix(DIM, TEXT, t.on.max(0.35 + t.glow * 0.4)), DT_LEFT | DT_END_ELLIPSIS);
                if roomy || t.id == self.active {
                    let c = if self.hover == Hit::CloseTab(i) { TEXT } else { DIM };
                    let show = if roomy { t.on.max(t.glow) } else { t.on };
                    let close = RECT { left: r.right - self.px(26), ..r };
                    if show > 0.3 {
                        text("\u{E711}", close, self.small_icons, mix(PILL, c, show), DT_CENTER);
                    }
                }
            }
            let icon = |i: usize, r: RECT, glyph: &str| {
                glass::glass(dc, r.into(), 16.0 * u, self.glows[i]);
                text(glyph, r, self.icons, mix(DIM, TEXT, 0.6 + self.glows[i] * 0.4), DT_CENTER);
            };
            icon(0, self.new_rect(), "\u{E710}");
            if self.private {
                let r = RECT { left: client.right - self.px(152), top: self.px(8), right: client.right - self.px(6), bottom: self.px(36) };
                let (label, color) = match &self.route {
                    Route::Via(p) if p.starts_with("socks5://127.0.0.1:") && self.cfg.proxy != *p => ("Ẩn danh · Tor", YOU),
                    Route::Via(_) => ("Ẩn danh · Proxy", YOU),
                    Route::Direct => ("Ẩn danh · IP thật", ME),
                    Route::Unset => ("Ẩn danh", DIM),
                };
                glass::solid(dc, r.into(), 14.0 * u, color, 0.30);
                glass::glass(dc, r.into(), 14.0 * u, 0.5);
                text(label, r, self.font, TEXT, DT_CENTER);
            }

            let f: Box2 = self.field().into();
            let e = 1.5 * u;
            glass::solid(dc, Box2 { x: f.x - e, y: f.y - e, w: f.w + 2.0 * e, h: f.h + 2.0 * e }, 18.0 * u, YOU, self.focus);
            glass::smoked(dc, f, 16.0 * u, FIELD);
            match self.site() {
                Some(_) => icon(6, self.site_rect(), "\u{E9E9}"),
                None => text("\u{E721}", self.site_rect(), self.icons, DIM, DT_CENTER),
            }

            let cur = self.tabs.iter().find(|t| t.id == self.active);
            let b = self.buttons();
            if let Some(p) = self.pill() {
                let lit = self.hover == p.hit;
                glass::solid(dc, p.rect.into(), 16.0 * u, if p.ask { ME } else { YOU }, if lit { 0.50 } else { 0.32 });
                glass::glass(dc, p.rect.into(), 16.0 * u, 0.5);
                text("\u{E8D7}", RECT { right: p.rect.left + self.px(34), ..p.rect }, self.icons, TEXT, DT_CENTER);
                text(&p.label, RECT { left: p.rect.left + self.px(34), ..p.rect }, self.font, TEXT, DT_LEFT);
                if p.ask {
                    let c = if self.hover == Hit::No { TEXT } else { DIM };
                    text("\u{E711}", RECT { left: p.rect.right - self.px(30), ..p.rect }, self.small_icons, c, DT_CENTER);
                }
            }
            icon(1, b[0].1, "\u{E72B}");
            icon(2, b[1].1, "\u{E72A}");
            icon(3, b[2].1, if cur.is_some_and(|t| t.loading) { "\u{E711}" } else { "\u{E72C}" });
            icon(5, b[4].1, "\u{E712}");
            if self.fresh.is_some() {
                let r = b[4].1; // a small dot: a new version is waiting
                glass::solid(dc, Box2 { x: r.right as f32 - 11.0 * u, y: r.top as f32 + 4.0 * u, w: 7.0 * u, h: 7.0 * u }, 3.5 * u, ME, 1.0);
            }
            let r = b[3].1;
            let on = cur.is_some_and(|t| self.shield.active_on(&t.url));
            glass::solid(dc, r.into(), 16.0 * u, ME, self.pulse * 0.45);
            glass::glass(dc, r.into(), 16.0 * u, self.glows[4].max(0.35));
            text("\u{EA18}", RECT { right: r.left + self.px(30), ..r }, self.icons, if on { YOU } else { DIM }, DT_CENTER);
            let label = match cur {
                _ if !self.shield.ready() => "…".into(),
                Some(t) if on => t.blocked.to_string(),
                _ => "tắt".into(),
            };
            text(&label, RECT { left: r.left + self.px(30), ..r }, self.font, TEXT, DT_LEFT);

            // Loading: the two of us chase each other along the bottom of the bar.
            for (lag, color) in [(0.10, ME), (0.0, YOU)] {
                let q = ((self.phase - lag) / 0.9).clamp(0.0, 1.0);
                let q = q * q * (3.0 - 2.0 * q);
                let w = client.right as f32 * (0.05 + 0.13 * (q * std::f32::consts::PI).sin());
                let line = Box2 { x: q * (client.right as f32 + w) - w, y: self.top() as f32 - 3.5 * u, w, h: 3.0 * u };
                glass::solid(dc, line, 1.5 * u, color, self.load);
            }

            if depth <= self.top() {
                return;
            }
            if self.private && self.route == Route::Unset && !self.blank() {
                text(&self.route_note, self.content(), self.font, DIM, DT_CENTER);
            }
            if self.blank() {
                self.draw_drops(dc);
                let mid = self.middle();
                let line = |y: i32, h: i32| RECT { top: mid + self.px(y), bottom: mid + self.px(y + h), ..client };
                let hello = match GetLocalTime().wHour {
                    5..=10 => "Chào buổi sáng",
                    11..=12 => "Trưa rồi, nghỉ chút nha",
                    13..=17 => "Chào buổi chiều",
                    18..=22 => "Chào buổi tối",
                    _ => "Khuya rồi đó",
                };
                text(if self.private { "Đi ẩn danh cùng tớ" } else { hello }, line(-58, 52), self.big, TEXT, DT_CENTER);
                let together = match self.total {
                    _ if self.private => self.route_note.clone(),
                    0 => "Từ giờ có cậu & tớ, quảng cáo ở ngoài nhé".to_string(),
                    n => format!("Cậu & tớ đã cùng chặn {} quảng cáo và trình theo dõi", dotted(n)),
                };
                text(&together, line(2, 24), self.font, mix(DIM, TEXT, 0.45), DT_CENTER);
                for (i, (label, _, r)) in self.tiles().into_iter().enumerate() {
                    let g = self.tile_glows[i];
                    let mut b: Box2 = r.into();
                    b.y -= 3.0 * u * g;
                    glass::glass(dc, b, 20.0 * u, 0.55 + 0.6 * g);
                    let up = (3.0 * u * g) as i32;
                    let dot = Box2 { x: b.x + b.w / 2.0 - 19.0 * u, y: b.y + 13.0 * u, w: 38.0 * u, h: 38.0 * u };
                    glass::solid(dc, dot, 19.0 * u, mix(YOU, ME, i as f32 / (TILES - 1) as f32), 0.85);
                    let letter: String = label.chars().next().unwrap_or(' ').to_uppercase().collect();
                    let lr = RECT { top: r.top + self.px(13) - up, bottom: r.top + self.px(51) - up, ..r };
                    text(&letter, lr, self.font, rgb(0x14, 0x15, 0x1c), DT_CENTER);
                    let nr = RECT { left: r.left + self.px(8), right: r.right - self.px(8), top: r.top + self.px(60) - up, bottom: r.top + self.px(84) - up };
                    text(&label, nr, self.font, mix(DIM, TEXT, 0.5 + 0.5 * g), DT_CENTER | DT_END_ELLIPSIS);
                }
                for (i, (_, title, note, r)) in self.choices().into_iter().enumerate() {
                    let g = self.tile_glows[i];
                    let mut b: Box2 = r.into();
                    b.y -= 3.0 * u * g;
                    glass::glass(dc, b, 20.0 * u, 0.55 + 0.6 * g);
                    let up = (3.0 * u * g) as i32;
                    let side = |top: i32, bottom: i32| RECT { left: r.left + self.px(18), right: r.right - self.px(18), top: r.top + self.px(top) - up, bottom: r.top + self.px(bottom) - up };
                    text(title, side(14, 38), self.font, TEXT, DT_LEFT);
                    let mut nr = side(42, 96);
                    let mut v: Vec<u16> = note.encode_utf16().collect();
                    SetTextColor(dc, mix(DIM, TEXT, 0.35));
                    DrawTextW(dc, &mut v, &mut nr, DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
                }
                if self.private {
                    let y = if self.choosing { 178 } else { 44 };
                    text("Đóng cửa sổ là xoá sạch: lịch sử, cookie, đăng nhập. File đã tải về thì còn.", line(y, 24), self.font, DIM, DT_CENTER);
                    return;
                }
                let y = if self.tiles().is_empty() { 44 } else { 174 };
                text("Ctrl+L địa chỉ   ·   Ctrl+T tab mới   ·   Ctrl+D lưu trang vào đây", line(y, 24), self.font, DIM, DT_CENTER);
            }
        }
    }
}

/// 1234567 -> "1.234.567"
fn dotted(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// Put child windows where the current size and DPI say they belong.
fn relayout() {
    let (edit, list, field, left, content, h, pad, full) =
        app(|a| (a.edit, a.list, a.field(), a.site_rect().right + a.px(4), a.content(), a.px(19), a.px(16), a.fullscreen.is_some()));
    let id = active();
    unsafe {
        let _ = ShowWindow(list, SW_HIDE);
        let y = (field.top + field.bottom - h) / 2;
        let _ = MoveWindow(edit, left, y, field.right - left - pad, h, true);
        let _ = ShowWindow(edit, if full { SW_HIDE } else { SW_SHOWNA });
        if let Some((ctl, _)) = view(id) {
            let _ = ctl.SetBounds(content);
        }
    }
    redraw();
}

// ---------------------------------------------------------------- tabs

fn new_tab(url: &str, title: &str) -> usize {
    app(|a| {
        let id = a.next_id;
        a.next_id += 1;
        let at = a.tabs.iter().position(|t| t.id == a.active).map_or(a.tabs.len(), |i| i + 1);
        a.tabs.insert(at, Tab {
            id,
            url: url.into(),
            title: title.into(),
            ctl: None,
            wv: None,
            creating: false,
            loading: false,
            suspended: false,
            dirty: false,
            keep: false,
            hidden_since: Instant::now(),
            nav_url: String::new(),
            nav_gen: 0,
            script_ids: vec![],
            script_host: String::new(),
            yt_script: String::new(),
            page_js: String::new(),
            exceptions: HashSet::new(),
            blocked: 0,
            opener: None,
            logins: 0,
            typed: None,
            offer: None,
            asks: vec![],
            lent: false,
            zoom: 1.0,
            x: 0.0,
            w: -1.0,
            glow: 0.0,
            on: 0.0,
        });
        a.session_dirty = true;
        id
    })
}

fn open_tab(url: &str) {
    let id = new_tab(url, "");
    activate(id);
}

fn hide(id: usize) {
    tab(id, |t| t.hidden_since = Instant::now());
    // Its memory is given back when it falls asleep, not now: people flip between two tabs a lot.
    if let Some((ctl, _)) = view(id) {
        unsafe {
            let _ = ctl.SetIsVisible(false);
        }
    }
}

fn activate(id: usize) {
    pop::close();
    let prev = app(|a| {
        a.session_dirty = true;
        a.user_typing = false;
        std::mem::replace(&mut a.active, id)
    });
    show_active();
    if prev != id {
        hide(prev);
    }
}

fn show_active() {
    let id = active();
    sync_address(true);
    relayout();
    if let Some((ctl, wv)) = view(id) {
        tab(id, |t| t.suspended = false);
        apply_zoom(id);
        unsafe {
            let _ = ctl.SetIsVisible(true); // also resumes a suspended page
            if let Ok(w) = wv.cast::<ICoreWebView2_19>() {
                let _ = w.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
            }
            let _ = ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
    } else if tab(id, |t| t.url.is_empty()).unwrap_or(true) {
        focus_address();
        prewarm();
    } else {
        let hwnd = app(|a| a.hwnd);
        unsafe {
            let _ = SetFocus(Some(hwnd)); // keys must not land in the address meanwhile
        }
        ensure_live(id);
    }
}

/// Start the web engine for a tab that has none yet.
fn ensure_live(id: usize) {
    let Some(spare) = app(|a| {
        a.env.as_ref()?;
        let t = a.tabs.iter_mut().find(|t| t.id == id)?;
        if t.ctl.is_some() || t.creating || (t.url.is_empty() && t.opener.is_none()) {
            return None;
        }
        t.creating = true;
        Some(a.spare.take())
    }) else {
        return;
    };
    if spare.is_some_and(|c| attach(id, c).is_ok()) {
        return;
    }
    let started = create_view(move |made| {
        if made.and_then(|c| attach(id, c)).is_err() {
            let opener = tab(id, |t| {
                t.creating = false;
                t.title = "Không mở được trang".into();
                t.opener.take()
            });
            if let Some(Some((_, deferral))) = opener {
                unsafe { deferral.Complete()? };
            }
            redraw();
        }
        Ok(())
    });
    if started.is_err() {
        tab(id, |t| t.creating = false);
    }
}

fn create_view(done: impl FnOnce(Res<ICoreWebView2Controller>) -> Res + 'static) -> Res {
    let (env, hwnd, private) = app(|a| (a.env.clone(), a.hwnd, a.private));
    let env = env.ok_or(E_POINTER)?;
    let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |err, ctl| done(err.and_then(|_| ctl.ok_or(E_POINTER.into())))));
    unsafe {
        if !private {
            return env.CreateCoreWebView2Controller(hwnd, &done);
        }
        let env = env.cast::<ICoreWebView2Environment10>()?;
        let options = env.CreateCoreWebView2ControllerOptions()?;
        options.SetIsInPrivateModeEnabled(true)?;
        env.CreateCoreWebView2ControllerWithOptions(hwnd, &options, &done)
    }
}

/// On the start page a site is about to be opened: have a web view ready for it.
fn prewarm() {
    if !app(|a| a.env.is_some() && a.spare.is_none() && !std::mem::replace(&mut a.warming, true)) {
        return;
    }
    let started = create_view(|made| {
        if let Ok(ctl) = &made {
            unsafe {
                let _ = ctl.SetIsVisible(false);
            }
        }
        app(|a| {
            a.warming = false;
            a.spare = made.ok();
        });
        Ok(())
    });
    if started.is_err() {
        app(|a| a.warming = false);
    }
}

/// Give the page the zoom its site was left at.
fn apply_zoom(id: usize) {
    let Some((ctl, wv)) = view(id) else { return };
    let url = read_str(|p| unsafe { wv.Source(p) });
    let want = app(|a| {
        let want = a.zooms.get(host_of(&url)).copied().unwrap_or(1.0);
        let t = a.tabs.iter_mut().find(|t| t.id == id)?;
        (std::mem::replace(&mut t.zoom, want) != want).then_some(want)
    });
    if let Some(z) = want {
        unsafe {
            let _ = ctl.SetZoomFactor(z);
        }
    }
}

/// The engine forgets a zoom made with Ctrl+wheel on the next load, unless we set it ourselves.
fn on_zoom(id: usize, ctl: &ICoreWebView2Controller) {
    let mut z = 1.0;
    let ok = unsafe { ctl.ZoomFactor(&mut z) }.is_ok();
    if !ok || tab(id, |t| (std::mem::replace(&mut t.zoom, z) - z).abs() < 0.001) != Some(false) {
        return;
    }
    unsafe {
        let _ = ctl.SetZoomFactor(z);
    }
    let url = view(id).map(|v| read_str(|p| unsafe { v.1.Source(p) })).unwrap_or_default();
    let host = host_of(&url).to_string();
    app(|a| {
        if (z - 1.0).abs() < 0.001 {
            a.zooms.remove(&host);
        } else if !host.is_empty() {
            a.zooms.insert(host, z);
        }
        let rows: Vec<_> = a.zooms.iter().map(|(h, z)| format!("{h}\t{z}")).collect();
        a.save("zoom.txt", &rows.join("\n"));
    });
}

fn attach(id: usize, ctl: ICoreWebView2Controller) -> Res {
    unsafe {
        let wv = ctl.CoreWebView2()?;
        if tab(id, |_| ()).is_none() {
            return ctl.Close(); // closed while starting
        }
        let s = wv.Settings()?;
        s.SetIsStatusBarEnabled(true)?;
        s.SetAreHostObjectsAllowed(false)?;
        if let Ok(s) = s.cast::<ICoreWebView2Settings4>() {
            s.SetIsPasswordAutosaveEnabled(false)?; // the vault does this
            s.SetIsGeneralAutofillEnabled(true)?;
        }
        let _ = apply_profile(&wv);
        let _ = perm::load(&wv);
        wire_events(id, &ctl, &wv)?;

        let is_active = active() == id;
        ctl.SetBounds(app(|a| a.content()))?;
        ctl.SetIsVisible(is_active && !app(|a| a.minimized))?;
        let (url, opener) = tab(id, |t| {
            t.ctl = Some(ctl.clone());
            t.wv = Some(wv.clone());
            t.zoom = 1.0;
            t.creating = false;
            t.suspended = false;
            t.hidden_since = Instant::now();
            (t.url.clone(), t.opener.take())
        })
        .unwrap_or_default();
        if let Some((args, deferral)) = opener {
            let _ = args.SetNewWindow(&wv);
            let _ = args.SetHandled(true);
            let _ = deferral.Complete();
        } else {
            // YouTube's ads must be handled before its first script, however we get there.
            let yt = app(|a| {
                let url = "https://www.youtube.com/";
                a.shield.active_on(url).then(|| a.shield.page_script(url).0)
            });
            if let Some(js) = yt {
                let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, sid| {
                    tab(id, |t| t.yt_script = sid);
                    Ok(())
                }));
                let _ = wv.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(js), &done);
            }
            navigate(id, &wv, &url);
        }
        if is_active && !app(|a| a.user_typing) {
            let _ = ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
    }
    // The menu lists the extensions, so it needs them before settings are ever opened.
    if !app(|a| a.private || std::mem::replace(&mut a.asked_exts, true)) {
        ext::refresh(None);
    }
    redraw();
    Ok(())
}

fn wire_events(id: usize, ctl: &ICoreWebView2Controller, wv: &ICoreWebView2) -> Res {
    let hwnd = app(|a| a.hwnd);
    let mut tok = 0i64;
    unsafe {
        // --- ad blocking
        let all = w!("*");
        if let Ok(w) = wv.cast::<ICoreWebView2_22>() {
            w.AddWebResourceRequestedFilterWithRequestSourceKinds(
                all,
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )?;
        } else {
            wv.AddWebResourceRequestedFilter(all, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        }
        wv.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let _ = on_request(id, &args);
                }
                Ok(())
            })),
            &mut tok,
        )?;
        wv.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |wv, args| {
                let (Some(wv), Some(args)) = (wv, args) else { return Ok(()) };
                let msg = read_str(|p| args.TryGetWebMessageAsString(p));
                let source = read_str(|p| args.Source(p));
                if msg.len() > 2 << 20 {
                    return Ok(());
                }
                if source.starts_with(INTERNAL) {
                    // Handled later: these may open dialogs, which must not run inside an event.
                    let p = Box::into_raw(Box::new(msg));
                    if PostMessageW(Some(hwnd), WM_INTERNAL, WPARAM(id), LPARAM(p as isize)).is_err() {
                        drop(Box::from_raw(p));
                    }
                    return Ok(());
                }
                on_page_message(id, &wv, &source, &msg)
            })),
            &mut tok,
        )?;

        wv.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                perm::on_ask(id, args)
            })),
            &mut tok,
        )?;

        // --- navigation
        wv.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |wv, args| {
                let (Some(wv), Some(args)) = (wv, args) else { return Ok(()) };
                on_nav_start(id, &wv, read_str(|p| args.Uri(p)))
            })),
            &mut tok,
        )?;
        wv.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |wv, _| {
                let Some(wv) = wv else { return Ok(()) };
                let url = read_str(|p| wv.Source(p));
                if url == "about:blank" {
                    return Ok(());
                }
                app(|a| {
                    if let Some(t) = a.tabs.iter_mut().find(|t| t.id == id) {
                        t.url = url.clone();
                    }
                    a.remember(&url);
                    a.session_dirty = true;
                });
                if active() == id {
                    sync_address(false);
                }
                Ok(())
            })),
            &mut tok,
        )?;
        wv.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |wv, _| {
                apply_zoom(id);
                if active() == id {
                    pop::close_logins(); // the old page may have asked again on its way out
                }
                let js = tab(id, |t| std::mem::take(&mut t.page_js)).unwrap_or_default();
                if let (Some(wv), false) = (wv, js.is_empty()) {
                    let done = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
                    wv.ExecuteScript(&HSTRING::from(js), &done)?;
                }
                Ok(())
            })),
            &mut tok,
        )?;
        wv.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, _| {
                tab(id, |t| t.loading = false);
                offer_login(id);
                redraw();
                Ok(())
            })),
            &mut tok,
        )?;
        wv.add_DocumentTitleChanged(
            &DocumentTitleChangedEventHandler::create(Box::new(move |wv, _| {
                let Some(wv) = wv else { return Ok(()) };
                let title = read_str(|p| wv.DocumentTitle(p));
                tab(id, |t| t.title = title);
                app(|a| a.session_dirty = true);
                update_caption();
                redraw();
                Ok(())
            })),
            &mut tok,
        )?;
        wv.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                on_new_window(id, args)
            })),
            &mut tok,
        )?;
        wv.add_WindowCloseRequested(
            &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                PostMessageW(Some(hwnd), WM_CLOSE_TAB, WPARAM(id), LPARAM(0))
            })),
            &mut tok,
        )?;
        wv.add_ContainsFullScreenElementChanged(
            &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |wv, _| {
                if let (Some(wv), true) = (wv, active() == id) {
                    set_fullscreen(read_bool(|b| wv.ContainsFullScreenElement(b)));
                }
                Ok(())
            })),
            &mut tok,
        )?;
        wv.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                args.ProcessFailedKind(&mut kind)?;
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                    PostMessageW(Some(hwnd), WM_ENGINE_GONE, WPARAM(0), LPARAM(0))?;
                } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                    tab(id, |t| {
                        t.loading = false;
                        t.title = "Trang bị lỗi, nhấn F5".into();
                    });
                    redraw();
                }
                Ok(())
            })),
            &mut tok,
        )?;
        ctl.add_ZoomFactorChanged(
            &ZoomFactorChangedEventHandler::create(Box::new(move |ctl, _| {
                if let Some(ctl) = ctl {
                    on_zoom(id, &ctl);
                }
                Ok(())
            })),
            &mut tok,
        )?;
        ctl.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                let mut vk = 0u32;
                args.KeyEventKind(&mut kind)?;
                args.VirtualKey(&mut vk)?;
                let down = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
                if down && pop::key_in_page(id, VIRTUAL_KEY(vk as u16)) {
                    return args.SetHandled(true);
                }
                if let (true, Some(cmd)) = (down, shortcut(vk as u16)) {
                    args.SetHandled(true)?;
                    PostMessageW(Some(hwnd), WM_CMD, WPARAM(cmd), LPARAM(0))?;
                }
                Ok(())
            })),
            &mut tok,
        )?;
    }
    Ok(())
}

fn on_request(id: usize, args: &ICoreWebView2WebResourceRequestedEventArgs) -> Res {
    unsafe {
        let req = args.Request()?;
        let url = read_str(|p| req.Uri(p));
        if !url.starts_with("http") {
            return Ok(());
        }
        let method = read_str(|p| req.Method(p));
        let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
        args.ResourceContext(&mut ctx)?;
        let kind = match ctx {
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "sub_frame",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
            | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
            | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE => "xmlhttprequest",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT => "csp_report",
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
            _ => "other",
        };
        let same = |a: &str, b: &str| a.split('#').next() == b.split('#').next();
        if url.starts_with("https://aries.internal/") {
            // Our own page, only as a page of its own: never for frames, fetches or scripts.
            let ours = kind == "sub_frame" && tab(id, |t| same(&t.nav_url, &url)) == Some(true) && same(&url, INTERNAL) && !app(|a| a.private);
            let Some(env) = app(|a| a.env.clone()) else { return Ok(()) };
            let body = if ours { SHCreateMemStream(Some(include_bytes!("settings.html"))) } else { None };
            let headers = w!("Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nX-Frame-Options: DENY\r\nCross-Origin-Opener-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'");
            let (code, reason) = if ours { (200, w!("OK")) } else { (403, w!("Forbidden")) };
            return args.SetResponse(&env.CreateWebResourceResponse(body.as_ref(), code, reason, headers)?);
        }
        let is_page = kind == "sub_frame" && tab(id, |t| same(&t.nav_url, &url)) == Some(true);
        if is_page {
            return Ok(()); // the page itself, not an iframe
        }
        let verdict = app(|a| {
            let Some(t) = a.tabs.iter_mut().find(|t| t.id == id) else { return Verdict::Allow };
            let v = a.shield.check(&url, &t.url, kind, &method);
            if !matches!(v, Verdict::Allow) {
                t.blocked += 1;
                a.total += 1;
                a.session_dirty = true;
                if t.id == a.active {
                    a.pulse = 1.0;
                }
            }
            v
        });
        let page = tab(id, |t| t.url.clone()).unwrap_or_default();
        let (status, reason, mime, body) = match verdict {
            Verdict::Allow => return Ok(()),
            // A site that sends statistics to itself would read a refusal as "ads are blocked here".
            Verdict::Block if matches!(kind, "xmlhttprequest" | "ping" | "image") && shield::same_site(&url, &page) => (204, w!("No Content"), String::new(), vec![]),
            Verdict::Block => (403, w!("Blocked"), String::new(), vec![]),
            Verdict::Replace(mime, body) => (200, w!("OK"), mime, body),
        };
        let Some(env) = app(|a| a.env.clone()) else { return Ok(()) };
        let stream = if body.is_empty() { None } else { SHCreateMemStream(Some(&body)) };
        // Without the header a request to another site fails like one that never got through, which
        // is what uBlock's rules expect; with it, the page could read our 403.
        let headers = if mime.is_empty() { HSTRING::new() } else { HSTRING::from(format!("Content-Type: {mime}\r\nAccess-Control-Allow-Origin: *")) };
        args.SetResponse(&env.CreateWebResourceResponse(stream.as_ref(), status, reason, &headers)?)?;
        if active() == id {
            redraw();
        }
    }
    Ok(())
}

fn on_nav_start(id: usize, wv: &ICoreWebView2, url: String) -> Res {
    perm::cancel(id);
    let new_host = tab(id, |t| {
        t.nav_url = url.clone();
        t.loading = true;
        t.dirty = false;
        t.blocked = 0;
        // `page_js` stays: a redirect within the new host starts again before anything has loaded.
        t.logins = 0;
        t.script_host != full_host(&url)
    });
    if new_host == Some(true) {
        // Too late to be certain it runs first, so ContentLoading delivers it once more.
        let js = register_script(id, wv, &url, Box::new(|| ()));
        tab(id, |t| t.page_js = js);
    }
    if active() == id {
        pop::close_logins();
        relayout(); // the login button goes away with the old page
    }
    redraw();
    Ok(())
}

fn full_host(url: &str) -> &str {
    let rest = if (url.starts_with("http") || url.starts_with(ext::SCHEME)) && !url.starts_with("https://aries.internal/") { url.split_once("://").map_or("", |(_, r)| r) } else { "" };
    &rest[..rest.find(['/', '?', '#', ':']).unwrap_or(rest.len())]
}

/// Swap the tab's page script for the one `url` needs, then run `then`. Returns the script.
fn register_script(id: usize, wv: &ICoreWebView2, url: &str, then: Box<dyn FnOnce()>) -> String {
    let host = full_host(url).to_string();
    let Some((gen, old, js)) = app(|a| {
        let t = a.tabs.iter_mut().find(|t| t.id == id)?;
        let (js, exceptions) = match () {
            _ if host.is_empty() => Default::default(),
            _ if url.starts_with(ext::SCHEME) => (include_str!("popup.js").to_string(), HashSet::new()),
            _ => a.shield.page_script(url),
        };
        t.nav_gen += 1;
        t.exceptions = exceptions;
        t.script_host = host;
        Some((t.nav_gen, std::mem::take(&mut t.script_ids), js))
    }) else {
        return String::new();
    };
    unsafe {
        for s in old {
            let _ = wv.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(s));
        }
        if js.is_empty() {
            then();
            return js;
        }
        let me = wv.clone();
        let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, sid| {
            let current = tab(id, |t| {
                let ok = t.nav_gen == gen;
                if ok {
                    t.script_ids.push(sid.clone());
                }
                ok
            });
            if current != Some(true) {
                let _ = me.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(sid));
            }
            then();
            Ok(())
        }));
        let _ = wv.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(&js), &done);
    }
    js
}

/// Open `url` with its page script already in place.
fn navigate(id: usize, wv: &ICoreWebView2, url: &str) {
    let ready = tab(id, |t| t.script_host == full_host(url)) == Some(true);
    let (me, target) = (wv.clone(), HSTRING::from(url));
    let open = move || unsafe {
        let _ = me.Navigate(&target);
    };
    if ready {
        open();
    } else {
        register_script(id, wv, url, Box::new(open));
    }
}

fn on_new_window(from: usize, args: ICoreWebView2NewWindowRequestedEventArgs) -> Res {
    unsafe {
        let url = read_str(|p| args.Uri(p));
        let asked = read_bool(|b| args.IsUserInitiated(b));
        let ad = app(|a| {
            let page = a.tabs.iter().find(|t| t.id == from).map(|t| t.url.clone()).unwrap_or_default();
            !matches!(a.shield.check(&url, &page, "popup", "GET"), Verdict::Allow)
        });
        if !asked || ad {
            tab(from, |t| t.blocked += 1);
            redraw();
            return args.SetHandled(true);
        }
        let background = GetKeyState(VK_CONTROL.0 as i32) < 0 || GetKeyState(VK_MBUTTON.0 as i32) < 0;
        let deferral = args.GetDeferral()?;
        let id = new_tab(&url, "");
        tab(id, |t| t.opener = Some((args, deferral)));
        ensure_live(id);
        if !background {
            activate(id);
        }
        redraw();
    }
    Ok(())
}

/// Stop the web engine of a tab but keep the tab; it reloads when opened again.
fn discard(id: usize) {
    perm::cancel(id);
    let ctl = tab(id, |t| {
        t.wv = None;
        t.suspended = false;
        t.loading = false;
        t.script_ids.clear();
        t.script_host.clear();
        t.ctl.take()
    });
    if let Some(Some(ctl)) = ctl {
        unsafe {
            let _ = ctl.Close();
        }
    }
}

fn close_tab(id: usize) {
    perm::cancel(id);
    let Some((ctl, opener, was_active, next)) = app(|a| {
        let i = a.tabs.iter().position(|t| t.id == id)?;
        let t = a.tabs.remove(i);
        if t.url.starts_with("http") {
            a.closed.push(t.url);
        }
        a.session_dirty = true;
        let next = a.tabs.get(i).or(a.tabs.last()).map(|t| t.id);
        Some((t.ctl, t.opener, a.active == id, next))
    }) else {
        return;
    };
    unsafe {
        if let Some((args, deferral)) = opener {
            let _ = args.SetHandled(true);
            let _ = deferral.Complete();
        }
        if let Some(ctl) = ctl {
            let _ = ctl.Close();
        }
    }
    if app(|a| a.fullscreen.is_some()) && was_active {
        set_fullscreen(false);
    }
    match next {
        None => open_tab(""),
        Some(n) if was_active => activate(n),
        _ => redraw(),
    }
}

fn suspend(id: usize) {
    if let Some((_, wv)) = view(id) {
        if let Ok(w) = wv.cast::<ICoreWebView2_19>() {
            unsafe {
                let _ = w.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
            }
        }
        if let Ok(w) = wv.cast::<ICoreWebView2_3>() {
            let done = TrySuspendCompletedHandler::create(Box::new(move |err, ok| {
                let hidden = active() != id || app(|a| a.minimized);
                if err.is_ok() && ok && hidden {
                    tab(id, |t| t.suspended = true);
                    redraw();
                }
                Ok(())
            }));
            unsafe {
                let _ = w.TrySuspend(&done);
            }
        }
    }
}

fn playing(wv: &ICoreWebView2) -> bool {
    wv.cast::<ICoreWebView2_8>().is_ok_and(|w| read_bool(|b| unsafe { w.IsDocumentPlayingAudio(b) }))
}

impl App {
    /// The tab must not be put to sleep.
    fn awake(&self, t: &Tab) -> bool {
        t.keep || perm::needed(&self.grants, t.lent, &t.url)
    }
}

/// Periodic housekeeping: sleep, discard, GPU watchdog, save session.
fn maintain(force: bool) {
    let (act, minimized) = app(|a| (a.active, a.minimized));
    // (id, view, hidden for, suspended, may be discarded)
    let live: Vec<_> = app(|a| {
        a.tabs
            .iter()
            .filter(|t| !a.awake(t) && (t.id != act || minimized))
            .filter_map(|t| Some((t.id, t.wv.clone()?, t.hidden_since.elapsed(), t.suspended, !t.dirty && !t.loading && t.id != act)))
            .collect()
    });
    if let Some(ctl) = app(|a| if a.blank() { None } else { a.spare.take() }) {
        unsafe {
            let _ = ctl.Close(); // the user went elsewhere, so it is only using memory
        }
    }
    let cfg = app(|a| a.cfg.clone());
    let past = |limit: u64, hidden: Duration| limit > 0 && hidden.as_secs() > limit;
    let mut live_count = app(|a| a.tabs.iter().filter(|t| t.wv.is_some()).count());
    let mut order = live;
    order.sort_by_key(|t| std::cmp::Reverse(t.2)); // longest hidden first
    for (id, wv, hidden, suspended, may_discard) in order {
        if playing(&wv) {
            tab(id, |t| t.hidden_since = Instant::now());
            continue;
        }
        let over = live_count > cfg.live && hidden > Duration::from_secs(20);
        if may_discard && (past(cfg.discard * 60, hidden) || over || force) {
            discard(id);
            live_count -= 1;
        } else if !suspended && (past(cfg.sleep, hidden) || force) {
            suspend(id);
        }
    }
    if cfg.ram > 0 && !force {
        shed(cfg.ram);
    }
    // Not in the first seconds, which belong to the user's first page.
    if cfg.update && app(|a| a.born.elapsed().as_secs() > 15 && a.checked.is_none_or(|t| t.elapsed() > UPDATE_EVERY)) {
        check_update();
    }
    // Rules go stale while the window stays open for days, too.
    if app(|a| !a.private && !a.updating && a.filters_tried.elapsed() > FILTERS_EVERY && shield::is_stale(&a.dir.join("filters"))) {
        update_filters();
    }
    gpu_watchdog();
    save_session();
    redraw();
}

/// Over the memory limit: shut down the background tab unused for longest. One per round, so
/// the next round sees what it brought.
fn shed(limit: usize) {
    let mut idle: Vec<_> = app(|a| {
        let act = a.active;
        let free = |t: &&Tab| t.id != act && !a.awake(t) && !t.dirty && !t.loading && t.hidden_since.elapsed().as_secs() >= 60;
        a.tabs.iter().filter(free).filter_map(|t| Some((t.hidden_since, t.id, t.wv.clone()?))).collect()
    });
    idle.sort_by_key(|t| t.0);
    if let Some((_, id, _)) = idle.into_iter().find(|t| !playing(&t.2)) {
        if used_mb() > limit {
            discard(id);
        }
    }
}

/// Memory of the whole browser, counted the way Task Manager does.
fn used_mb() -> usize {
    processes().iter().map(|p| resident_mb(p.0)).sum::<usize>() + resident_mb(std::process::id())
}

fn resident_mb(pid: u32) -> usize {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return 0 };
        let mut m = PROCESS_MEMORY_COUNTERS_EX2::default();
        let size = size_of_val(&m) as u32;
        let ok = GetProcessMemoryInfo(h, &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, size);
        let _ = CloseHandle(h);
        if ok.is_ok() { m.PrivateWorkingSetSize >> 20 } else { private_mb(pid) }
    }
}

fn processes() -> Vec<(u32, bool)> {
    let env = app(|a| a.env.clone()).and_then(|e| e.cast::<ICoreWebView2Environment8>().ok());
    let Some(env) = env else { return vec![] };
    let mut out = vec![];
    unsafe {
        let Ok(list) = env.GetProcessInfos() else { return out };
        let mut n = 0;
        let _ = list.Count(&mut n);
        for i in 0..n {
            if let Ok(p) = list.GetValueAtIndex(i) {
                let (mut pid, mut kind) = (0, COREWEBVIEW2_PROCESS_KIND::default());
                if p.ProcessId(&mut pid).is_ok() && p.Kind(&mut kind).is_ok() {
                    out.push((pid as u32, kind == COREWEBVIEW2_PROCESS_KIND_GPU));
                }
            }
        }
    }
    out
}

fn private_mb(pid: u32) -> usize {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return 0 };
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        let size = size_of_val(&m) as u32;
        let ok = GetProcessMemoryInfo(h, &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, size);
        let _ = CloseHandle(h);
        if ok.is_ok() { m.PrivateUsage >> 20 } else { 0 }
    }
}

fn gpu_watchdog() {
    if app(|a| a.fullscreen.is_some() || a.gpu_kick.is_some_and(|t| t.elapsed() < GPU_COOLDOWN)) {
        return;
    }
    let Some(pid) = processes().into_iter().find(|p| p.1 && private_mb(p.0) > GPU_LIMIT_MB) else { return };
    if view(active()).is_some_and(|(_, wv)| playing(&wv)) {
        return; // do not flicker while a video plays
    }
    app(|a| a.gpu_kick = Some(Instant::now()));
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid.0) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

// ---------------------------------------------------------------- address bar

/// Turn what the user typed into a URL, or a search.
fn to_url(input: &str) -> String {
    url_for(input, app(|a| a.cfg.search_base()))
}

fn url_for(input: &str, search: &str) -> String {
    let s = input.trim();
    if s.is_empty() {
        return String::new();
    }
    let lower = s.to_ascii_lowercase();
    if let Some(section) = lower.strip_prefix("aries://") {
        return format!("{INTERNAL}#{}", section.trim_matches('/'));
    }
    if ["http://", "https://", "file://", "about:", "edge://", "view-source:"].iter().any(|p| lower.starts_with(p)) {
        return s.into();
    }
    let authority = s.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
    let port_ok = port.chars().all(|c| c.is_ascii_digit());
    let is_ip = host.split('.').count() == 4 && host.split('.').all(|p| p.parse::<u8>().is_ok());
    let local = host.eq_ignore_ascii_case("localhost") || is_ip;
    let tld_ok = host.rsplit_once('.').is_some_and(|(h, t)| !h.is_empty() && t.len() >= 2 && !t.chars().any(|c| c.is_ascii_digit()));
    if !s.contains(char::is_whitespace) && port_ok && (local || tld_ok) {
        return format!("{}://{s}", if local { "http" } else { "https" });
    }
    search_for(s, search)
}

fn search_for(s: &str, search: &str) -> String {
    let mut q = String::from(search);
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => q.push(b as char),
            b' ' => q.push('+'),
            _ => q.push_str(&format!("%{b:02X}")),
        }
    }
    q
}

fn go(input: &str) {
    let url = to_url(input);
    if url.is_empty() {
        return;
    }
    let id = active();
    app(|a| a.user_typing = false);
    tab(id, |t| {
        t.url = url.clone();
        t.title.clear();
    });
    match view(id) {
        Some((ctl, wv)) => unsafe {
            navigate(id, &wv, &url);
            let _ = ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        },
        None => {
            let hwnd = app(|a| a.hwnd);
            unsafe {
                let _ = SetFocus(Some(hwnd));
            }
            ensure_live(id);
        }
    }
    sync_address(true);
    redraw();
}

fn edit_text() -> String {
    let edit = app(|a| a.edit);
    unsafe {
        let mut buf = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
        let n = GetWindowTextW(edit, &mut buf);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn sync_address(force: bool) {
    let (edit, list, url, typing) = app(|a| {
        let url = a.tabs.iter().find(|t| t.id == a.active).map(|t| show_url(&t.url)).unwrap_or_default();
        (a.edit, a.list, url, a.user_typing)
    });
    if typing && !force {
        return;
    }
    SETTING_TEXT.set(true);
    unsafe {
        let _ = SetWindowTextW(edit, &HSTRING::from(url));
        let _ = ShowWindow(list, SW_HIDE);
    }
    SETTING_TEXT.set(false);
    update_caption();
}

fn update_caption() {
    let (hwnd, title) = app(|a| {
        let t = a.tabs.iter().find(|t| t.id == a.active).map(|t| t.title.clone()).unwrap_or_default();
        (a.hwnd, if t.is_empty() { TITLE.to_string() } else { format!("{t} - {TITLE}") })
    });
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(title));
    }
}

fn focus_address() {
    let edit = app(|a| a.edit);
    unsafe {
        let _ = SetFocus(Some(edit));
        SendMessageW(edit, EM_SETSEL_, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
}

// ---------------------------------------------------------------- logins

/// The page's own origin decides which logins apply, never what the page claims.
fn on_page_message(id: usize, wv: &ICoreWebView2, source: &str, msg: &str) -> Res {
    if msg == "d" {
        tab(id, |t| t.dirty = true);
    } else if msg == "l" {
        let (found, near) = app(|a| (a.vault.for_page(source), a.vault.nearby(source)));
        tab(id, |t| t.logins = found.len() + near.len());
        if let ([only], true) = (&found[..], app(|a| a.cfg.autofill)) {
            fill(wv, only)?;
        }
        if active() == id {
            relayout();
        }
    } else if let Some(place) = msg.strip_prefix("u\n") {
        suggest_logins(id, source, place);
    } else if msg == "v" {
        if active() == id {
            pop::close_logins();
        }
    } else if msg == "e" {
        pop::enter_in_page(id);
    } else if msg == "k" {
        // Any page can send this, so the key really has to be down.
        if active() == id && unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) } < 0 {
            focus_address();
        }
    } else if msg == "g" {
        offer_login(id);
    } else if let Some(typed) = msg.strip_prefix("p\n") {
        let (Ok((user, pass)), Some(site)) = (serde_json::from_str::<(String, String)>(typed), vault::site_of(source)) else {
            return Ok(());
        };
        if app(|a| a.cfg.offer && !a.private) && user.len() < 500 && pass.len() < 1000 {
            tab(id, |t| t.typed = Some((site, user, pass, Instant::now())));
        }
    } else {
        let css = app(|a| {
            let t = a.tabs.iter().find(|t| t.id == id)?;
            a.shield.generic_css(msg, &t.exceptions)
        });
        if let Some(css) = css {
            unsafe { wv.PostWebMessageAsString(&HSTRING::from(format!("s\n{css}")))? };
        }
    }
    Ok(())
}

/// The login form went away, so the login probably worked: show the "save?" button.
fn offer_login(id: usize) {
    let shown = app(|a| {
        let t = a.tabs.iter_mut().find(|t| t.id == id)?;
        let (site, user, pass, when) = t.typed.take()?;
        if when.elapsed() > Duration::from_secs(60) || a.vault.compare(&site, &user, &pass) == vault::Change::Same {
            return None;
        }
        t.offer = Some((site, user, pass));
        Some(a.active == id)
    });
    if shown == Some(true) {
        relayout();
    }
}

fn answer_offer(save: bool) {
    let id = active();
    let failed = app(|a| {
        let Some((site, user, pass)) = a.tabs.iter_mut().find(|t| t.id == id).and_then(|t| t.offer.take()) else { return false };
        save && {
            a.vault.put(&site, &user, &pass);
            !a.vault.save()
        }
    });
    relayout();
    refresh_settings(None);
    if failed {
        fatal("Không ghi được file mật khẩu.");
    }
}

fn fill(wv: &ICoreWebView2, e: &vault::Entry) -> Res {
    let source = read_str(|p| unsafe { wv.Source(p) });
    let Some(origin) = vault::site_of(&source) else { return Ok(()) };
    let args = serde_json::to_string(&(&origin, &e.user, &e.pass)).unwrap_or_default();
    // The script checks the origin itself, in case the page changed on the way.
    let js = format!(
        r#"(([origin, user, pass]) => {{
  if (location.origin !== origin) return;
  const put = (el, v) => {{
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(el, v);
    for (const n of ["input", "change"]) el.dispatchEvent(new Event(n, {{ bubbles: true }}));
  }};
  const all = [...document.querySelectorAll("input")].filter((e) => e.offsetWidth > 0 && !e.disabled && !e.readOnly);
  const pw = all.find((e) => e.type === "password");
  const names = (pw ? all.slice(0, all.indexOf(pw)) : all).filter((e) => /^(text|email|tel)$/.test(e.type));
  const name = pw ? names.pop() : names.find((e) => e.type === "email" || /username|email/.test(e.autocomplete));
  if (name && user) put(name, user);
  if (pw) {{ put(pw, pass); pw.focus(); }} else if (name) name.focus();
}})({args})"#
    );
    let done = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
    unsafe { wv.ExecuteScript(&HSTRING::from(js), &done) }
}

/// The page says a login field at `place` got the focus. It never learns what is offered.
fn suggest_logins(id: usize, source: &str, place: &str) {
    let Ok([x, y, w, h]) = serde_json::from_str::<[i32; 4]>(place) else { return };
    let (found, near, area, main) = app(|a| (a.vault.for_page(source), a.vault.nearby(source), a.content(), a.hwnd));
    let busy = app(|a| a.active != id || a.minimized || a.focused || a.filled.is_some_and(|t| t.elapsed() < Duration::from_millis(600)) || a.pop.as_ref().is_some_and(|p| p.kind != pop::Kind::Logins));
    if found.is_empty() && near.is_empty() || busy || unsafe { GetForegroundWindow() } != main {
        return;
    }
    let inside = |v: i32, max: i32| v.clamp(0, max.max(0));
    let left = area.left + inside(x, area.right - area.left);
    let top = area.top + inside(y, area.bottom - area.top);
    let field = RECT { left, top, right: (left + inside(w, 2000)).min(area.right), bottom: (top + inside(h, 200)).min(area.bottom) };
    pop::logins(id, &found, &near, field);
}

/// Fill a login the user picked, as long as it may still be offered on the page being shown.
fn fill_entry(entry: u32) {
    let Some((ctl, wv)) = view(active()) else { return };
    let source = read_str(|p| unsafe { wv.Source(p) });
    if let Some(e) = app(|a| a.vault.for_page(&source).into_iter().chain(a.vault.nearby(&source)).find(|e| e.id == entry)) {
        app(|a| a.filled = Some(Instant::now()));
        unsafe {
            let _ = ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
        let _ = fill(&wv, &e);
    }
}

fn fill_login() {
    let id = active();
    let Some((_, wv)) = view(id) else { return };
    let source = read_str(|p| unsafe { wv.Source(p) });
    let (found, near, at) = app(|a| (a.vault.for_page(&source), a.vault.nearby(&source), a.pill().map_or(a.field(), |p| p.rect)));
    match (&found[..], &near[..]) {
        ([], []) => {}
        ([only], []) => fill_entry(only.id),
        _ => pop::logins(id, &found, &near, at), // one from another site is always shown first
    }
}

// ---------------------------------------------------------------- settings page

const INTERNAL: &str = "https://aries.internal/settings";

fn show_url(url: &str) -> String {
    match url.strip_prefix(INTERNAL) {
        Some(rest) => format!("aries://{}", rest.strip_prefix('#').filter(|s| !s.is_empty()).unwrap_or("settings")),
        None => url.into(),
    }
}

fn open_settings(section: &str) {
    let url = format!("aries://{section}");
    let open = app(|a| a.tabs.iter().find(|t| t.url.starts_with(INTERNAL)).map(|t| t.id));
    match open {
        Some(id) => {
            activate(id);
            go(&url);
        }
        None if app(|a| a.blank()) => go(&url),
        None => open_tab(&to_url(&url)),
    }
}

/// Send to a settings tab, and only while it still shows our own page.
fn tell(id: usize, msg: serde_json::Value) {
    if let Some((_, wv)) = view(id) {
        if read_str(|p| unsafe { wv.Source(p) }).starts_with(INTERNAL) {
            unsafe {
                let _ = wv.PostWebMessageAsString(&HSTRING::from(msg.to_string()));
            }
        }
    }
}

/// Bring every open settings tab up to date; `toast` is shown in the active one.
fn refresh_settings(toast: Option<&str>) {
    let ids: Vec<usize> = app(|a| a.tabs.iter().filter(|t| t.wv.is_some() && t.url.starts_with(INTERNAL)).map(|t| t.id).collect());
    if ids.is_empty() {
        return;
    }
    let used = used_mb();
    let env = app(|a| a.env.clone());
    let engine = env.map(|e| read_str(|p| unsafe { e.BrowserVersionString(p) })).unwrap_or_default();
    let state = app(|a| {
        let mut allow: Vec<_> = a.shield.allow.iter().cloned().collect();
        allow.sort();
        let mut logins: Vec<_> = a.vault.items.iter().map(|e| serde_json::json!({"id": e.id, "site": e.site, "user": e.user})).collect();
        logins.sort_by_key(|l| l["site"].as_str().unwrap_or("").replace("://www.", "://"));
        let live = a.tabs.iter().filter(|t| t.wv.is_some()).count();
        serde_json::json!({
            "cfg": a.cfg.to_json(),
            "logins": logins,
            "marks": a.marks,
            "history": a.history.iter().rev().collect::<Vec<_>>(),
            "allow": allow,
            "kinds": perm::KINDS.map(|k| (k.0, k.2)),
            "perms": a.grants.iter().map(|g| (&g.site, perm::KINDS[g.kind].0, g.allow)).collect::<Vec<_>>(),
            "cookiesNow": a.cookies,
            "exts": a.exts.iter().map(|e| serde_json::json!({"id": e.id, "name": e.name, "on": e.on, "path": e.path, "popup": !e.popup.is_empty(), "blind": e.blind, "options": !e.options.is_empty()})).collect::<Vec<_>>(),
            "total": a.total,
            "updating": a.updating,
            "filters": shield::age_text(&a.dir.join("filters")),
            "memory": format!("Aries đang dùng {used} MB, {live}/{} tab đang chạy.", a.tabs.len()),
            "version": env!("CARGO_PKG_VERSION"),
            "installed": install::installed(),
            "fresh": a.fresh,
            "checking": a.checking,
            "updateNote": a.update_note,
            "engine": engine,
        })
    });
    for id in ids {
        tell(id, serde_json::json!({ "state": state }));
        if let (Some(t), true) = (toast, id == active()) {
            tell(id, serde_json::json!({ "toast": t }));
        }
    }
}

fn on_internal(id: usize, text: &str) {
    let Ok(m) = serde_json::from_str::<serde_json::Value>(text) else { return };
    let s = |k: &str| m[k].as_str().unwrap_or("").to_string();
    let entry = m["id"].as_u64().unwrap_or(0) as u32;
    let stored = |ok: bool, done: &'static str| Some(if ok { done.to_string() } else { "Không ghi được file mật khẩu".to_string() });
    let toast: Option<String> = match m["c"].as_str().unwrap_or("") {
        "state" => None,
        "set" => {
            let ok = app(|a| {
                let ok = a.cfg.set(&s("k"), &s("v"));
                if ok {
                    a.save("settings.txt", &a.cfg.to_text());
                }
                ok
            });
            if let Some((_, wv)) = view(id) {
                let _ = apply_profile(&wv);
            }
            (!ok).then(|| "Giá trị này không hợp lệ, tớ giữ như cũ".into())
        }
        "open" => {
            if s("url").starts_with("http") {
                open_tab(&s("url"));
            }
            return;
        }
        c @ ("pw_reveal" | "pw_copy") => {
            app(|a| a.secret = Some((id, entry, c == "pw_copy")));
            ask_owner();
            return;
        }
        "pw_delete" => {
            let ok = app(|a| {
                a.vault.items.retain(|e| e.id != entry);
                a.vault.save()
            });
            stored(ok, "Đã xoá")
        }
        "pw_save" => {
            let ok = app(|a| {
                if let Some(e) = a.vault.items.iter_mut().find(|e| e.id == entry) {
                    (e.user, e.pass) = (s("user"), s("pass"));
                } else {
                    let site = if s("site").contains("://") { s("site") } else { format!("https://{}", s("site")) };
                    a.vault.put(&vault::site_of(&site)?, &s("user"), &s("pass"));
                }
                Some(a.vault.save())
            });
            if ok.is_some() {
                tell(id, serde_json::json!({ "saved": true }));
            }
            ok.map_or(Some("Địa chỉ trang không hợp lệ".into()), |ok| stored(ok, "Đã lưu"))
        }
        "pw_import" => import_logins(),
        "brave" => Some(import_brave()),
        "install" => Some(if install::install() { "Đã đưa Aries vào Windows" } else { "Windows không cho ghi, chưa cài được" }.into()),
        "uninstall" => {
            install::uninstall();
            Some("Đã gỡ khỏi Windows".into())
        }
        "default" => return install::choose_default(),
        "relaunch" => return command(C_RELAUNCH),
        "check" => {
            check_update();
            None
        }
        "mark_del" => {
            app(|a| {
                a.marks.retain(|b| b.1 != s("v"));
                a.save_marks();
            });
            None
        }
        "hist_del" => {
            app(|a| {
                a.history.retain(|u| *u != s("v"));
                a.history_dirty = true;
                a.session_dirty = true;
            });
            None
        }
        "hist_clear" => {
            command(C_CLEAR_HISTORY);
            Some("Đã xoá lịch sử".into())
        }
        "allow_del" => {
            app(|a| {
                a.shield.allow.remove(&s("v"));
                a.save_allow();
            });
            None
        }
        "perm_set" => {
            let ok = view(id).is_some_and(|v| perm::change(&v.1, &s("site"), &s("k"), &s("v")).is_ok());
            return if !ok { refresh_settings(Some("Không đổi được quyền này")) };
        }
        c @ ("cookies" | "cookies_del") => {
            if let Some((_, wv)) = view(id) {
                let _ = perm::cookies(id, &wv, (c == "cookies_del").then(|| s("v")));
            }
            return;
        }
        "filters" => {
            update_filters();
            None
        }
        "ext_add" => return ext::choose(),
        c @ ("ext_on" | "ext_off" | "ext_del") => return ext::change(s("v"), (c != "ext_del").then_some(c == "ext_on")),
        c @ ("ext_reload" | "ext_popup" | "ext_options") => {
            let found = app(|a| a.exts.iter().find(|e| e.id == s("v")).map(|e| (e.path.clone(), if c == "ext_popup" { e.popup.clone() } else { e.options.clone() })));
            let Some((path, page)) = found else { return };
            if c == "ext_reload" {
                return ext::add(std::path::Path::new(&path));
            }
            return open_tab(&format!("{}{}/{page}", ext::SCHEME, s("v")));
        }
        "folder" => {
            if let Some(dir) = pick_path(true) {
                app(|a| {
                    a.cfg.set("downloads", &dir.to_string_lossy());
                    a.save("settings.txt", &a.cfg.to_text());
                });
                if let Some((_, wv)) = view(id) {
                    let _ = apply_profile(&wv);
                }
            }
            None
        }
        "clear" => {
            let kinds = if s("v") == "cache" {
                COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0
            } else {
                COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE.0 | COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES.0
            };
            let done = ClearBrowsingDataCompletedHandler::create(Box::new(|r| {
                refresh_settings(Some(if r.is_ok() { "Đã xoá xong" } else { "Không xoá được" }));
                Ok(())
            }));
            let profile = view(id).and_then(|v| v.1.cast::<ICoreWebView2_13>().ok());
            let profile = profile.and_then(|w| unsafe { w.Profile() }.ok()?.cast::<ICoreWebView2Profile2>().ok());
            if let Some(p) = profile {
                unsafe {
                    let _ = p.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS(kinds), &done);
                }
            }
            return;
        }
        _ => return,
    };
    refresh_settings(toast.as_deref());
}

fn apply_profile(wv: &ICoreWebView2) -> Res {
    let cfg = app(|a| a.cfg.clone());
    unsafe {
        let p = wv.cast::<ICoreWebView2_13>()?.Profile()?;
        p.SetPreferredColorScheme(match cfg.scheme.as_str() {
            "dark" => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
            "light" => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
            _ => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
        })?;
        // An empty path puts the Windows default back.
        p.SetDefaultDownloadFolderPath(&HSTRING::from(cfg.downloads))
    }
}

fn pick_path(folder: bool) -> Option<PathBuf> {
    let hwnd = app(|a| a.hwnd);
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if folder {
            d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS).ok()?;
        } else {
            let kinds = [COMDLG_FILTERSPEC { pszName: w!("CSV"), pszSpec: w!("*.csv") }];
            d.SetFileTypes(&kinds).ok()?;
            d.SetTitle(w!("Chọn file mật khẩu đã xuất từ Brave, Chrome hoặc Google")).ok()?;
        }
        d.Show(Some(hwnd)).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        Some(PathBuf::from(take_pwstr(p)))
    }
}

fn import_logins() -> Option<String> {
    let path = pick_path(false)?;
    let Ok(text) = fs::read_to_string(&path) else { return Some("Không đọc được file".into()) };
    let done = app(|a| {
        let n = a.vault.import(&text)?;
        Some((n, a.vault.save()))
    });
    let ((added, updated, skipped), ok) = match done {
        None => return Some("File này không phải danh sách mật khẩu".into()),
        Some(d) => d,
    };
    if !ok {
        return Some("Không ghi được file mật khẩu".into());
    }
    let hwnd = app(|a| a.hwnd);
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let ask = format!("Đã nhập xong.\n\nFile \"{name}\" chứa mọi mật khẩu ở dạng đọc được. Xoá hẳn file này luôn nhé?");
    let yes = unsafe { MessageBoxW(Some(hwnd), &HSTRING::from(ask), &HSTRING::from(TITLE), MB_YESNO | MB_ICONWARNING) } == IDYES;
    let removed = yes && fs::remove_file(&path).is_ok();
    let mut out = format!("Thêm {added}, cập nhật {updated} tài khoản");
    if skipped > 0 {
        out += &format!(", bỏ qua {skipped} mục không phải trang web");
    }
    if yes && !removed {
        out += ". Chưa xoá được file CSV, cậu xoá tay giúp nhé";
    }
    Some(out)
}

fn import_brave() -> String {
    let Some(dir) = brave::user_data() else { return "Không tìm thấy Brave trên máy".into() };
    let found = brave::read(&dir);
    app(|a| {
        let (marks, seen) = (a.marks.len(), a.history.len());
        for (title, url) in found.bookmarks {
            if !a.marks.iter().any(|m| m.1 == url) {
                a.marks.push((if title.is_empty() { url.clone() } else { title }, url));
            }
        }
        // Brave's visits count as older than the ones made here.
        let here: HashSet<String> = a.history.iter().cloned().collect();
        let mut all: Vec<String> = found.history.into_iter().filter(|u| !here.contains(u)).collect();
        all.append(&mut a.history);
        let extra = all.len().saturating_sub(HISTORY);
        a.history = all.split_off(extra);
        a.history_dirty = true;
        a.session_dirty = true;
        a.save_marks();
        format!("Đã kéo {} dấu trang, {} địa chỉ từ Brave", a.marks.len() - marks, a.history.len().saturating_sub(seen))
    })
}

/// Windows Hello (or PIN) before a password is shown or copied; good for two minutes.
fn ask_owner() {
    let (hwnd, open) = app(|a| (a.hwnd, a.unlocked.is_some_and(|t| t.elapsed() < Duration::from_secs(120))));
    if open {
        return give_secret();
    }
    let target = hwnd.0 as isize;
    let asked = || -> Res {
        let verifier = windows::core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
        let op: IAsyncOperation<UserConsentVerificationResult> =
            unsafe { verifier.RequestVerificationForWindowAsync(hwnd, &HSTRING::from("Xem mật khẩu đã lưu trong Aries"))? };
        op.when(move |r| unsafe {
            let code = r.map_or(-1, |r| r.0);
            let _ = PostMessageW(Some(HWND(target as *mut c_void)), WM_VERIFIED, WPARAM(0), LPARAM(code as isize));
        })
    };
    if asked().is_err() {
        on_verified(UserConsentVerificationResult::DeviceNotPresent.0);
    }
}

fn on_verified(code: i32) {
    let result = UserConsentVerificationResult(code);
    let no_hello = [
        UserConsentVerificationResult::DeviceNotPresent,
        UserConsentVerificationResult::NotConfiguredForUser,
        UserConsentVerificationResult::DisabledByPolicy,
    ]
    .contains(&result);
    let hwnd = app(|a| a.hwnd);
    let ask = w!("Máy chưa bật Windows Hello hoặc mã PIN nên Aries không thể xác nhận chủ máy.\n\nVẫn xem mật khẩu?");
    let ok = result == UserConsentVerificationResult::Verified
        || no_hello && unsafe { MessageBoxW(Some(hwnd), ask, &HSTRING::from(TITLE), MB_YESNO | MB_ICONWARNING) } == IDYES;
    if ok {
        app(|a| a.unlocked = Some(Instant::now()));
        give_secret();
    } else {
        app(|a| a.secret = None);
    }
}

fn give_secret() {
    let Some((id, copy, pass)) = app(|a| {
        let (id, entry, copy) = a.secret.take()?;
        let e = a.vault.items.iter().find(|e| e.id == entry)?;
        Some((id, copy, (e.id, e.pass.clone())))
    }) else {
        return;
    };
    if copy {
        let ok = copy_secret(&pass.1).is_ok();
        tell(id, serde_json::json!({ "toast": if ok { "Đã chép mật khẩu" } else { "Không chép được" } }));
    } else {
        tell(id, serde_json::json!({ "reveal": { "id": pass.0, "pass": pass.1 } }));
    }
}

/// Copy without leaving a trace in the Windows clipboard history.
fn copy_secret(text: &str) -> Res {
    let hwnd = app(|a| a.hwnd);
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        OpenClipboard(Some(hwnd))?;
        let put = || -> Res {
            EmptyClipboard()?;
            let mem = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
            let p = GlobalLock(mem) as *mut u16;
            if p.is_null() {
                return Err(E_POINTER.into());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            let _ = GlobalUnlock(mem);
            SetClipboardData(13, Some(HANDLE(mem.0)))?; // CF_UNICODETEXT
            let private = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
            let _ = SetClipboardData(private, Some(HANDLE(GlobalAlloc(GMEM_MOVEABLE, 4)?.0)));
            Ok(())
        };
        let done = put();
        let _ = CloseClipboard();
        done
    }
}

// ---------------------------------------------------------------- suggestions

const MAX_SUGS: usize = 9;

struct Sug {
    glyph: &'static str,
    text: String,
    note: String,
    url: String,
}

/// Called on every change of the address text.
fn suggest() {
    let (hwnd, wanted) = app(|a| {
        a.sug_gen += 1;
        (a.hwnd, a.cfg.suggest && !a.private) // private words never go to Google by a side door
    });
    show_suggestions(0);
    unsafe {
        let _ = KillTimer(Some(hwnd), T_SUGGEST);
        if wanted {
            SetTimer(Some(hwnd), T_SUGGEST, 130, None);
        }
    }
}

/// Typing paused: ask for search suggestions. Addresses are never sent.
fn fetch_suggestions() {
    let text = edit_text().trim().to_string();
    let (hwnd, gen, base) = app(|a| (a.hwnd.0 as isize, a.sug_gen, a.cfg.search_base()));
    if text.is_empty() || text.len() > 100 || !url_for(&text, base).starts_with(base) {
        return;
    }
    std::thread::spawn(move || {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let agent = AGENT.get_or_init(|| shield::agent(4));
        let url = url_for(&text, "https://suggestqueries.google.com/complete/search?client=firefox&hl=vi&ie=utf-8&oe=utf-8&q=");
        let found = agent.get(&url).call().ok().and_then(|mut r| {
            let v: serde_json::Value = serde_json::from_str(&r.body_mut().read_to_string().ok()?).ok()?;
            Some(v.get(1)?.as_array()?.iter().filter_map(|s| s.as_str().map(str::to_string)).collect::<Vec<_>>())
        });
        if let Some(found) = found {
            let p = Box::into_raw(Box::new(found));
            unsafe {
                if PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_SUGGEST, WPARAM(gen), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        }
    });
}

fn show_suggestions(select: isize) {
    let raw = edit_text();
    let text = raw.trim().to_string();
    let (list, r, hwnd, h, n) = app(|a| {
        a.sugs.clear();
        if !text.is_empty() {
            let base = a.cfg.search_base();
            let url = url_for(&text, base);
            let search = url.starts_with(base);
            let note = if search { format!("Tìm bằng {}", a.cfg.engine_name()) } else { "Mở trang".into() };
            a.sugs.push(Sug { glyph: if search { "\u{E721}" } else { "\u{E774}" }, text: text.clone(), note, url });
            let low = text.to_lowercase();
            let bare = |u: &str| {
                let s = u.split_once("://").map_or(u, |x| x.1);
                s.strip_prefix("www.").unwrap_or(s).trim_end_matches('/').to_string()
            };
            let mut local: Vec<(bool, Sug)> = vec![];
            for (title, u) in &a.marks {
                if bare(u).to_lowercase().contains(&low) || title.to_lowercase().contains(&low) {
                    let starts = bare(u).to_lowercase().starts_with(&low);
                    local.push((starts, Sug { glyph: "\u{E734}", text: title.clone(), note: bare(u), url: u.clone() }));
                }
            }
            for u in a.history.iter().rev() {
                let b = bare(u).to_lowercase();
                if b.contains(&low) && !local.iter().any(|l| l.1.url == *u) {
                    local.push((b.starts_with(&low), Sug { glyph: "\u{E81C}", text: bare(u), note: "Đã xem".into(), url: u.clone() }));
                    if local.len() > 40 {
                        break;
                    }
                }
            }
            local.sort_by_key(|l| !l.0); // sites whose name starts with the text come first
            a.sugs.extend(local.into_iter().take(3).map(|l| l.1));
            for s in a.remote.iter().filter(|s| s.to_lowercase().contains(low.split(' ').next().unwrap_or(""))) {
                if a.sugs.len() < MAX_SUGS && s.to_lowercase() != low {
                    let url = url_for(s, base);
                    let url = if url.starts_with(base) { url } else { search_for(s, base) };
                    a.sugs.push(Sug { glyph: "\u{E721}", text: s.clone(), note: String::new(), url });
                }
            }
        }
        let n = a.sugs.len();
        a.sel = select.clamp(0, (n as isize - 1).max(0));
        (a.list, a.field(), a.hwnd, a.list_height(n), n)
    });
    unsafe {
        if n == 0 {
            let _ = ShowWindow(list, SW_HIDE);
            return;
        }
        let w = r.right - r.left;
        let mut p = POINT { x: r.left, y: r.bottom + 6 };
        let _ = ClientToScreen(hwnd, &mut p);
        if !IsWindowVisible(list).as_bool() {
            // A resting mouse must not choose an entry just because the list opens under it.
            let mut m = POINT::default();
            let _ = GetCursorPos(&mut m);
            LIST_MOUSE.set((m.x, m.y));
            // Taken while the list is still hidden, tall enough for the longest list.
            app(|a| {
                a.frost = glass::frost(p.x, p.y, w.max(1), a.list_height(MAX_SUGS), a.dpi as f32 / 96.0);
                a.sel_y = 0.0;
                a.list_on = 0.0;
            });
            let _ = SetLayeredWindowAttributes(list, COLORREF(0), 0, LWA_ALPHA);
        }
        let _ = SetWindowPos(list, Some(HWND_TOP), p.x, p.y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(Some(list), None, false);
    }
    redraw(); // starts the fade and the sliding highlight
}

fn picked() -> Option<String> {
    let list = app(|a| a.list);
    if !unsafe { IsWindowVisible(list) }.as_bool() {
        return None;
    }
    app(|a| a.sugs.get(usize::try_from(a.sel).ok()?).map(|s| s.url.clone()))
}

fn select_row(i: isize) {
    app(|a| a.sel = i);
    redraw();
}

impl App {
    fn row(&self) -> i32 {
        self.px(38)
    }

    fn list_height(&self, rows: usize) -> i32 {
        self.row() * rows as i32 + 2 * self.px(7)
    }

    /// The row under a point of the list.
    fn row_at(&self, y: i32) -> Option<usize> {
        let i = (y - self.px(7)).div_euclid(self.row());
        usize::try_from(i).ok().filter(|i| *i < self.sugs.len())
    }

    fn draw_list(&self, dc: HDC, w: i32, h: i32) {
        let Some(m) = glass::Dib::new(w.max(1), h.max(1)) else { return };
        let u = self.dpi as f32 / 96.0;
        unsafe {
            FillRect(m.dc, &RECT { left: 0, top: 0, right: w, bottom: h }, self.field_brush);
            if let Some(f) = &self.frost {
                let _ = BitBlt(m.dc, 0, 0, w, h, Some(f.dc), 0, 0, SRCCOPY);
            }
            if self.sel >= 0 {
                let b = Box2 { x: 7.0 * u, y: self.px(7) as f32 + self.sel_y + 1.0 * u, w: w as f32 - 14.0 * u, h: self.row() as f32 - 2.0 * u };
                glass::solid(m.dc, b, 12.0 * u, YOU, 0.20);
                glass::glass(m.dc, b, 12.0 * u, 0.62);
            }
            SetBkMode(m.dc, TRANSPARENT);
            let text = |s: &str, mut r: RECT, f: HFONT, c: COLORREF, flags: DRAW_TEXT_FORMAT| {
                let mut v: Vec<u16> = s.encode_utf16().collect();
                if v.is_empty() {
                    return 0;
                }
                SelectObject(m.dc, f.into());
                SetTextColor(m.dc, c);
                DrawTextW(m.dc, &mut v, &mut r, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | flags);
                r.right
            };
            let soft = mix(DIM, TEXT, 0.35);
            for (i, s) in self.sugs.iter().enumerate() {
                let top = self.px(7) + self.row() * i as i32;
                let all = RECT { left: 0, top, right: w, bottom: top + self.row() };
                let tint = if s.glyph == "\u{E734}" { ME } else if i as isize == self.sel { YOU } else { soft };
                text(s.glyph, RECT { left: self.px(12), right: self.px(46), ..all }, self.icons, tint, DT_CENTER);
                let body = RECT { left: self.px(50), right: w - self.px(20), ..all };
                let end = text(&s.text, body, self.font, TEXT, DT_LEFT | DT_CALCRECT).min(w * 2 / 3);
                text(&s.text, RECT { right: end.max(w / 3), ..body }, self.font, TEXT, DT_LEFT | DT_END_ELLIPSIS);
                text(&s.note, RECT { left: end + self.px(14), ..body }, self.font, soft, DT_LEFT | DT_END_ELLIPSIS);
            }
            let _ = BitBlt(dc, 0, 0, w, h, Some(m.dc), 0, 0, SRCCOPY);
            SelectObject(m.dc, GetStockObject(SYSTEM_FONT));
        }
    }
}

/// The list follows the mouse and never takes the keyboard away from the address.
extern "system" fn list_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if !APP.with(|a| a.try_borrow().is_ok_and(|a| a.is_some())) {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let y = (lp.0 >> 16 & 0xffff) as i16 as i32;
        match msg {
            WM_MOUSEMOVE => {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                if LIST_MOUSE.replace((p.x, p.y)) != (p.x, p.y) {
                    if let Some(i) = app(|a| a.row_at(y).map(|i| i as isize).filter(|i| *i != a.sel)) {
                        select_row(i);
                    }
                }
            }
            WM_LBUTTONDOWN => {
                let (main, row) = app(|a| (a.hwnd, a.row_at(y)));
                if let Some(i) = row {
                    let _ = PostMessageW(Some(main), WM_PICK, WPARAM(i), LPARAM(0));
                }
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                app(|a| a.draw_list(dc, r.right, r.bottom));
                let _ = EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

/// Keys typed in the address bar. Returns true when handled.
fn address_key(vk: VIRTUAL_KEY) -> bool {
    let (list, edit) = app(|a| (a.list, a.edit));
    let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) < 0 };
    let (ctrl, shift, alt) = (held(VK_CONTROL), held(VK_SHIFT), held(VK_MENU));
    unsafe {
        match vk {
            VK_A if ctrl && !shift && !alt => {
                SendMessageW(edit, EM_SETSEL_, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
            VK_BACK if ctrl && !alt => {
                let (mut from, mut to) = (0u32, 0u32);
                SendMessageW(edit, EM_GETSEL, Some(WPARAM(&mut from as *mut _ as usize)), Some(LPARAM(&mut to as *mut _ as isize)));
                if from == to {
                    let text: Vec<u16> = edit_text().encode_utf16().collect();
                    from = word_start(&text, to as usize) as u32;
                    SendMessageW(edit, EM_SETSEL_, Some(WPARAM(from as usize)), Some(LPARAM(to as isize)));
                }
                SendMessageW(edit, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(w!("").as_ptr() as isize)));
            }
            VK_RETURN => {
                let typed = edit_text();
                let text = if ctrl { www_com(&typed) } else { picked().unwrap_or(typed) };
                let _ = ShowWindow(list, SW_HIDE);
                if alt && !text.trim().is_empty() {
                    app(|a| a.user_typing = false);
                    open_tab(&to_url(&text));
                } else {
                    go(&text);
                }
            }
            VK_ESCAPE => {
                app(|a| a.user_typing = false);
                sync_address(true);
                match view(active()) {
                    Some((ctl, _)) => drop(ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)),
                    None => focus_address(),
                }
            }
            VK_DOWN | VK_UP if IsWindowVisible(list).as_bool() => {
                let (n, i) = app(|a| (a.sugs.len() as isize, a.sel));
                select_row(if vk == VK_DOWN { (i + 1).min(n - 1) } else { (i - 1).max(-1) });
            }
            _ => return false,
        }
    }
    true
}

/// Where Ctrl+Backspace stops: the start of the word before `at`.
fn word_start(text: &[u16], at: usize) -> usize {
    let word = |c: u16| char::from_u32(c as u32).is_none_or(char::is_alphanumeric); // halves of a pair stay together
    let mut i = at.min(text.len());
    while i > 0 && !word(text[i - 1]) {
        i -= 1;
    }
    while i > 0 && word(text[i - 1]) {
        i -= 1;
    }
    i
}

/// Ctrl+Enter: "facebook" means www.facebook.com. Anything that is more than a word stays.
fn www_com(text: &str) -> String {
    let s = text.trim();
    let plain = !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if plain { format!("https://www.{s}.com") } else { s.into() }
}

// ---------------------------------------------------------------- commands

fn shortcut(vk: u16) -> Option<usize> {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) < 0 };
    shortcut_for(vk, down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU))
}

/// Shortcuts for when the focus is in our own part of the window. Inside a page the engine does
/// these itself, or the page may have its own use for them.
fn shortcut_outside(vk: u16) -> Option<usize> {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) < 0 };
    outside_for(vk, down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU))
}

fn outside_for(vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<usize> {
    let key = VIRTUAL_KEY(vk);
    match (ctrl, shift, alt) {
        (true, _, false) if key == VK_OEM_PLUS || key == VK_ADD => Some(C_ZOOM_IN),
        (true, false, false) => match key {
            VK_F | VK_G => Some(C_FIND),
            VK_P => Some(C_PRINT),
            VK_K | VK_E => Some(C_ADDRESS),
            VK_OEM_MINUS | VK_SUBTRACT => Some(C_ZOOM_OUT),
            VK_0 | VK_NUMPAD0 => Some(C_ZOOM_RESET),
            _ => None,
        },
        (true, true, false) if key == VK_O => Some(C_BOOKMARKS),
        (true, true, false) if key == VK_I => Some(C_DEVTOOLS),
        (false, false, true) if key == VK_F || key == VK_E => Some(C_MENU),
        (false, false, false) => match key {
            VK_F3 => Some(C_FIND),
            VK_F10 => Some(C_MENU),
            VK_F12 => Some(C_DEVTOOLS),
            _ => None,
        },
        _ => None,
    }
}

fn shortcut_for(vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<usize> {
    let key = VIRTUAL_KEY(vk);
    match (ctrl, shift, alt) {
        (true, false, false) => match key {
            VK_T | VK_N => Some(C_NEW),
            VK_W | VK_F4 => Some(C_CLOSE),
            VK_TAB | VK_NEXT => Some(C_NEXT),
            VK_PRIOR => Some(C_PREV),
            VK_F5 => Some(C_HARD_RELOAD),
            VK_L => Some(C_ADDRESS),
            VK_R => Some(C_RELOAD),
            VK_D => Some(C_BOOKMARK),
            VK_J => Some(C_DOWNLOADS),
            VK_H => Some(C_HISTORY),
            VK_OEM_COMMA => Some(C_SETTINGS),
            _ if (VK_1.0..=VK_9.0).contains(&vk) => Some(C_TAB + (vk - VK_0.0) as usize),
            _ if (VK_NUMPAD1.0..=VK_NUMPAD9.0).contains(&vk) => Some(C_TAB + (vk - VK_NUMPAD0.0) as usize),
            _ => None,
        },
        (true, true, false) => match key {
            VK_T => Some(C_REOPEN),
            VK_TAB => Some(C_PREV),
            VK_L => Some(C_FILL),
            VK_N => Some(C_PRIVATE),
            VK_R => Some(C_HARD_RELOAD),
            VK_W => Some(C_QUIT),
            VK_DELETE => Some(C_CLEAR_DATA),
            VK_PRIOR => Some(C_MOVE_LEFT),
            VK_NEXT => Some(C_MOVE_RIGHT),
            _ => None,
        },
        (false, true, false) if key == VK_F5 => Some(C_HARD_RELOAD),
        (false, false, true) => match key {
            VK_LEFT => Some(C_BACK),
            VK_RIGHT => Some(C_FORWARD),
            VK_D => Some(C_ADDRESS),
            VK_F4 => Some(C_QUIT),
            _ => None,
        },
        (false, false, false) => match key {
            VK_F5 => Some(C_RELOAD),
            VK_F6 => Some(C_ADDRESS),
            VK_F11 => Some(C_FULLSCREEN),
            _ => None,
        },
        _ => None,
    }
}

fn step_tab(by: isize) {
    let id = app(|a| {
        let n = a.tabs.len() as isize;
        let i = a.tabs.iter().position(|t| t.id == a.active).unwrap_or(0) as isize;
        a.tabs[(i + by).rem_euclid(n) as usize].id
    });
    activate(id);
}

fn command(cmd: usize) {
    let id = active();
    let wv = view(id).map(|v| v.1);
    if app(|a| a.private) && matches!(cmd, C_SETTINGS | C_PASSWORDS | C_HISTORY | C_BOOKMARK | C_BOOKMARKS | C_CLEAR_DATA | C_CLEAR_HISTORY | C_PERMS | C_EXTS) {
        return; // these belong to the normal window
    }
    unsafe {
        match cmd {
            C_PRIVATE => {
                if app(|a| a.private) {
                    open_tab("");
                } else if let Ok(exe) = std::env::current_exe() {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    let _ = std::process::Command::new(exe).arg("--private").spawn();
                }
            }
            C_NEW => open_tab(""),
            C_CLOSE => close_tab(id),
            C_NEXT => step_tab(1),
            C_PREV => step_tab(-1),
            C_ADDRESS => focus_address(),
            C_RELOAD => match wv {
                Some(wv) if tab(id, |t| t.loading) == Some(true) => drop(wv.Stop()),
                Some(wv) => drop(wv.Reload()),
                None => ensure_live(id),
            },
            C_HARD_RELOAD => match wv {
                Some(wv) => {
                    let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
                    if wv.CallDevToolsProtocolMethod(w!("Page.reload"), w!(r#"{"ignoreCache":true}"#), &done).is_err() {
                        let _ = wv.Reload();
                    }
                }
                None => ensure_live(id),
            },
            C_MOVE_LEFT | C_MOVE_RIGHT => {
                app(|a| {
                    let last = a.tabs.len() - 1;
                    let Some(i) = a.tabs.iter().position(|t| t.id == a.active) else { return };
                    let to = if cmd == C_MOVE_LEFT { i.saturating_sub(1) } else { (i + 1).min(last) };
                    a.tabs.swap(i, to);
                    a.session_dirty = true;
                });
                redraw();
            }
            C_MENU => pop::menu(),
            C_FIND => {
                if let Some((ctl, wv)) = view(id) {
                    let _ = ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                    let _ = find(&wv);
                }
            }
            C_PRINT => {
                if let Some(w) = wv.and_then(|w| w.cast::<ICoreWebView2_16>().ok()) {
                    let _ = w.ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER);
                }
            }
            C_ZOOM_IN | C_ZOOM_OUT | C_ZOOM_RESET => {
                if let Some((ctl, _)) = view(id) {
                    let mut z = 1.0;
                    let _ = ctl.ZoomFactor(&mut z);
                    let _ = ctl.SetZoomFactor(zoom_step(z, cmd));
                    on_zoom(id, &ctl);
                }
            }
            C_DEVTOOLS => drop(wv.map(|w| w.OpenDevToolsWindow())),
            C_RELAUNCH => {
                app(|a| a.relaunch = true);
                command(C_QUIT);
            }
            C_QUIT => {
                let hwnd = app(|a| a.hwnd);
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            C_REOPEN => {
                if let Some(url) = app(|a| a.closed.pop()) {
                    open_tab(&url);
                }
            }
            C_BACK => drop(wv.map(|w| w.GoBack())),
            C_FORWARD => drop(wv.map(|w| w.GoForward())),
            C_FULLSCREEN => set_fullscreen(app(|a| a.fullscreen.is_none())),
            C_BOOKMARK => app(|a| {
                let Some(t) = a.tabs.iter().find(|t| t.id == a.active && !t.url.is_empty()) else { return };
                match a.marks.iter().position(|m| m.1 == t.url) {
                    Some(i) => drop(a.marks.remove(i)),
                    None => a.marks.push((if t.title.is_empty() { t.url.clone() } else { t.title.clone() }, t.url.clone())),
                }
                a.save_marks();
            }),
            C_SHIELD => {
                app(|a| {
                    let Some(t) = a.tabs.iter().find(|t| t.id == a.active) else { return };
                    let host = host_of(&t.url).to_string();
                    if !host.is_empty() && !a.shield.allow.remove(&host) {
                        a.shield.allow.insert(host);
                    }
                    a.save_allow();
                });
                if let Some(wv) = wv {
                    let (url, yt) = tab(id, |t| (t.url.clone(), std::mem::take(&mut t.yt_script))).unwrap_or_default();
                    if !yt.is_empty() {
                        let _ = wv.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(yt));
                    }
                    let me = wv.clone();
                    register_script(id, &wv, &url, Box::new(move || drop(me.Reload())));
                }
                redraw();
            }
            C_KEEP => {
                tab(id, |t| t.keep = !t.keep);
                app(|a| a.session_dirty = true);
            }
            C_SETTINGS => open_settings("settings"),
            C_PASSWORDS => open_settings("passwords"),
            C_HISTORY => open_settings("history"),
            C_BOOKMARKS => open_settings("bookmarks"),
            C_CLEAR_DATA => open_settings("data"),
            C_PERMS => open_settings("permissions"),
            C_EXTS => open_settings("extensions"),
            C_ALLOW => perm::answer(perm::Answer::Allow),
            C_ONCE => perm::answer(perm::Answer::Once),
            C_BLOCK => perm::answer(perm::Answer::Block),
            C_FILL => fill_login(),
            C_SLEEP_ALL => maintain(true),
            C_DOWNLOADS => {
                if let Some(w) = wv.and_then(|w| w.cast::<ICoreWebView2_9>().ok()) {
                    let _ = w.OpenDefaultDownloadDialog();
                }
            }
            C_CLEAR_HISTORY => app(|a| {
                a.history.clear();
                a.closed.clear();
                a.save("history.txt", "");
            }),
            _ if cmd >= C_MARK => {
                if let Some(url) = app(|a| a.marks.get(cmd - C_MARK).map(|m| m.1.clone())) {
                    if tab(id, |t| t.url.is_empty()) == Some(true) { go(&url) } else { open_tab(&url) }
                }
            }
            _ if cmd >= C_EXT => {
                if let Some(url) = app(|a| a.exts.get(cmd - C_EXT).map(|e| format!("{}{}/{}", ext::SCHEME, e.id, e.page()))) {
                    open_tab(&url);
                }
            }
            _ if cmd > C_TAB => {
                // Ctrl+9 jumps to the last tab, like other browsers.
                let n = cmd - C_TAB;
                let target = app(|a| if n == 9 { a.tabs.last() } else { a.tabs.get(n - 1) }.map(|t| t.id));
                if let Some(t) = target {
                    activate(t);
                }
            }
            _ => {}
        }
    }
}

/// The engine's own find bar, for when Ctrl+F was pressed outside the page.
fn find(wv: &ICoreWebView2) -> Res {
    unsafe {
        let env = app(|a| a.env.clone()).ok_or(E_POINTER)?.cast::<ICoreWebView2Environment15>()?;
        let done = FindStartCompletedHandler::create(Box::new(|_| Ok(())));
        wv.cast::<ICoreWebView2_28>()?.Find()?.Start(&env.CreateFindOptions()?, &done)
    }
}

/// The next of the usual zoom levels.
fn zoom_step(now: f64, cmd: usize) -> f64 {
    const LEVELS: [f64; 16] = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0];
    match cmd {
        C_ZOOM_IN => LEVELS.into_iter().find(|l| *l > now + 0.01).unwrap_or(4.0),
        C_ZOOM_OUT => LEVELS.into_iter().rev().find(|l| *l < now - 0.01).unwrap_or(0.25),
        _ => 1.0,
    }
}

fn set_fullscreen(on: bool) {
    let (hwnd, saved) = app(|a| (a.hwnd, a.fullscreen));
    if on == saved.is_some() {
        return;
    }
    unsafe {
        let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
        if on {
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let _ = GetWindowPlacement(hwnd, &mut p);
            let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut m);
            app(|a| a.fullscreen = Some(p));
            SetWindowLongW(hwnd, GWL_STYLE, (style & !WS_OVERLAPPEDWINDOW).0 as i32);
            let r = m.rcMonitor;
            let _ = SetWindowPos(hwnd, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED);
        } else if let Some(p) = saved {
            app(|a| a.fullscreen = None);
            SetWindowLongW(hwnd, GWL_STYLE, (style | WS_OVERLAPPEDWINDOW).0 as i32);
            let _ = SetWindowPlacement(hwnd, &p);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
        }
    }
    relayout();
}

// ---------------------------------------------------------------- saved data

impl App {
    fn save(&self, file: &str, text: &str) {
        if self.private {
            return;
        }
        let _ = shield::write_atomic(&self.dir.join(file), text.as_bytes());
    }

    fn lines(&self, file: &str) -> Vec<String> {
        let text = fs::read_to_string(self.dir.join(file)).unwrap_or_default();
        text.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()
    }

    fn save_allow(&self) {
        let mut all: Vec<_> = self.shield.allow.iter().cloned().collect();
        all.sort();
        self.save("allow.txt", &all.join("\n"));
    }

    fn save_marks(&self) {
        let rows: Vec<_> = self.marks.iter().map(|(t, u)| format!("{u}\t{}", t.replace(['\t', '\n', '\r'], " "))).collect();
        self.save("bookmarks.txt", &rows.join("\n"));
    }

    fn remember(&mut self, url: &str) {
        if self.private || !url.starts_with("http") || url.starts_with(INTERNAL) || url.len() > 300 {
            return;
        }
        self.history.retain(|u| u != url);
        self.history.push(url.into());
        self.history_dirty = true;
        let extra = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..extra);
    }
}

fn save_session() {
    app(|a| {
        if !std::mem::take(&mut a.session_dirty) {
            return;
        }
        let rows: Vec<_> = a
            .tabs
            .iter()
            .filter(|t| !t.url.is_empty())
            .map(|t| {
                let flags = format!("{}{}", if t.id == a.active { "a" } else { "" }, if t.keep { "k" } else { "" });
                format!("{flags}\t{}\t{}", t.url, t.title.replace(['\t', '\n', '\r'], " "))
            })
            .collect();
        a.save("session.txt", &rows.join("\n"));
        if std::mem::take(&mut a.history_dirty) {
            a.save("history.txt", &a.history.join("\n"));
        }
        a.save("blocked.txt", &a.total.to_string());
    });
}

/// Look for a new version of Aries in the background.
fn check_update() {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(hwnd) = app(|a| {
        if a.private || a.checking || a.fresh.is_some() {
            return None;
        }
        (a.checking, a.checked) = (true, Some(Instant::now()));
        Some(a.hwnd.0 as isize)
    }) else {
        return;
    };
    std::thread::spawn(move || {
        let p = Box::into_raw(Box::new(update::run(&exe)));
        unsafe {
            if PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_UPDATED, WPARAM(0), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        }
    });
}

fn update_filters() {
    let (busy, hwnd) = app(|a| {
        a.filters_tried = Instant::now();
        (std::mem::replace(&mut a.updating, true), a.hwnd.0 as isize)
    });
    if busy {
        return;
    }
    std::thread::spawn(move || {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).arg("--update-filters").status();
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_FILTERS_READY, WPARAM(0), LPARAM(0));
        }
    });
}

// ---------------------------------------------------------------- window

/// Settle how a private window connects, then start the engine.
fn connect(how: &str) {
    let (hwnd, dir, proxy) = app(|a| {
        a.choosing = false;
        (a.hwnd.0 as isize, a.dir.join("tor"), a.cfg.proxy.clone())
    });
    match how {
        "direct" => set_route(Route::Direct, "Không lưu dấu vết trên máy. Trang web vẫn thấy IP thật của cậu."),
        "proxy" if !proxy.is_empty() => set_route(Route::Via(proxy.clone()), &format!("Mọi trang đi qua {proxy}")),
        "tor" => {
            app(|a| a.route_note = "Đang chuẩn bị Tor…".into());
            std::thread::spawn(move || {
                tor::run(&dir, |step| {
                    let p = Box::into_raw(Box::new(step));
                    unsafe {
                        if PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_ROUTE, WPARAM(0), LPARAM(p as isize)).is_err() {
                            drop(Box::from_raw(p));
                        }
                    }
                });
            });
        }
        _ => app(|a| {
            a.choosing = true;
            a.route_note = "Cậu muốn đi kiểu nào?".into();
        }),
    }
    redraw();
}

fn set_route(route: Route, note: &str) {
    app(|a| {
        a.route = route;
        a.route_note = note.into();
    });
    if start_engine().is_err() {
        fatal("Không khởi động được WebView2.");
    }
}

fn on_tor(step: tor::Step) {
    match step {
        tor::Step::Note(n) => app(|a| {
            if a.route == Route::Unset {
                a.route_note = n;
            }
        }),
        tor::Step::Ready(port) if app(|a| a.route == Route::Unset) => {
            set_route(Route::Via(format!("socks5://127.0.0.1:{port}")), "Đã nối Tor. Trang web không thấy IP của cậu. Xem thử: check.torproject.org");
        }
        tor::Step::Ready(_) => {}
        // Once pages go through Tor the route stays: they fail rather than show the real address.
        tor::Step::Failed(e) => app(|a| {
            a.route_note = format!("Không dùng được Tor: {e}. Đóng cửa sổ này rồi mở lại nhé.");
            a.choosing = a.route == Route::Unset;
        }),
    }
    redraw();
}

fn engine_args(private: bool, route: &Route, cookies: &str) -> String {
    // One renderer per site instead of one per tab, and no Edge extras.
    let mut args = String::from("--process-per-site --disable-features=msWebOOUI,msPdfOOUI,Translate");
    if cookies == "own" {
        args += " --test-third-party-cookie-phaseout"; // the engine has no setting for this
    }
    if let (true, Route::Via(proxy)) = (private, route) {
        let host = proxy.split_once("://").and_then(|p| p.1.rsplit_once(':')).map_or("", |p| p.0);
        // Names are looked up by the proxy, and calls (WebRTC) may not go around it.
        args += &format!(
            " --proxy-server={proxy} --force-webrtc-ip-handling-policy=disable_non_proxied_udp --webrtc-ip-handling-policy=disable_non_proxied_udp \"--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE {host}\""
        );
    }
    args
}

fn start_engine() -> Res {
    let (dir, private, route, cookies) = app(|a| (a.dir.join(if a.private { "private" } else { "profile" }), a.private, a.route.clone(), a.cookies.clone()));
    if private && route == Route::Unset {
        return Ok(());
    }
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        options.set_additional_browser_arguments(engine_args(private, &route, &cookies));
        options.set_are_browser_extensions_enabled(!private);
        options.set_enable_tracking_prevention(false); // the shield does this job
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let done = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(|err, env| {
            match (err, env) {
                (Ok(()), Some(env)) => {
                    app(|a| a.env = Some(env));
                    ensure_live(active());
                    if app(|a| a.blank()) {
                        prewarm();
                    }
                }
                _ => fatal("Không khởi động được WebView2."),
            }
            Ok(())
        }));
        CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &HSTRING::from(dir.as_path()), &options, &done)
    }
}

fn fatal(msg: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(msg), &HSTRING::from(TITLE), MB_ICONERROR);
    }
}

fn click(hit: Hit) {
    let at = |i: usize| app(|a| a.tabs.get(i).map(|t| t.id));
    match hit {
        Hit::Tab(i) => drop(at(i).map(activate)),
        Hit::CloseTab(i) => drop(at(i).map(close_tab)),
        Hit::New => command(C_NEW),
        Hit::Back => command(C_BACK),
        Hit::Forward => command(C_FORWARD),
        Hit::Reload => command(C_RELOAD),
        Hit::Shield => command(C_SHIELD),
        // The press on the button already closed what was open.
        Hit::Menu if pop::just_closed(pop::Kind::Menu) || pop::just_closed(pop::Kind::Marks) => {}
        Hit::Fill if pop::just_closed(pop::Kind::Logins) => {}
        Hit::Ask if pop::just_closed(pop::Kind::Ask) => {}
        Hit::Site if pop::just_closed(pop::Kind::Site) => {}
        Hit::Menu => pop::menu(),
        Hit::Site => pop::site(),
        Hit::Fill => fill_login(),
        Hit::Save => answer_offer(true),
        Hit::Ask => pop::ask(),
        Hit::No if tab(active(), |t| !t.asks.is_empty()) == Some(true) => perm::answer(perm::Answer::Later),
        Hit::No => answer_offer(false),
        Hit::Tile(i) => {
            if let Some(url) = app(|a| a.tiles().get(i).map(|t| t.1.clone())) {
                go(&url);
            }
        }
        Hit::Choice(i) => {
            if let Some(how) = app(|a| a.choices().get(i).map(|c| c.0)) {
                connect(how);
            }
        }
        Hit::None => {}
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let default = || unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    // Messages sent while the window is being created, or re-entrantly while state is borrowed.
    if !APP.with(|a| a.try_borrow().is_ok_and(|a| a.is_some())) {
        return default();
    }
    let (x, y) = ((lp.0 & 0xffff) as i16 as i32, (lp.0 >> 16 & 0xffff) as i16 as i32);
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                app(|a| {
                    a.refresh_aurora();
                    let r = a.client();
                    let (w, h) = (r.right.max(1), r.bottom.max(1));
                    let back = a.back.take().filter(|b| b.w == w);
                    // Pages cover everything below the bar, so they need no more than the strip.
                    let need = ps.rcPaint.bottom.clamp(1, h);
                    let Some(back) = back.filter(|b| b.h >= need).or_else(|| glass::Dib::new(w, need)) else { return };
                    a.paint(back.dc, need);
                    let _ = BitBlt(dc, 0, 0, w, need, Some(back.dc), 0, 0, SRCCOPY);
                    a.back = Some(back);
                });
                let _ = EndPaint(hwnd, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => {
                pop::close();
                let small = wp.0 as u32 == SIZE_MINIMIZED;
                let was = app(|a| std::mem::replace(&mut a.minimized, small));
                if small && !was {
                    hide(active());
                } else if !small {
                    if was { show_active() } else { relayout() }
                }
            }
            WM_MOVE => {
                pop::close();
                let list = app(|a| a.list);
                let _ = ShowWindow(list, SW_HIDE);
                if let Some((ctl, _)) = view(active()) {
                    let _ = ctl.NotifyParentWindowPositionChanged();
                }
            }
            WM_DPICHANGED => {
                app(|a| {
                    a.dpi = (wp.0 & 0xffff) as i32;
                    a.make_fonts();
                });
                apply_font();
                let r = *(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                relayout();
            }
            WM_GETMINMAXINFO => {
                let m = &mut *(lp.0 as *mut MINMAXINFO);
                m.ptMinTrackSize = POINT { x: 480, y: 320 };
            }
            WM_LBUTTONDOWN => {
                pop::close();
                let held = app(|a| {
                    let Hit::Tab(i) = a.hit(x, y) else { return false };
                    a.drag = Some(Drag { id: a.tabs[i].id, start: x, grab: x as f32 - a.tabs[i].x, x, on: false });
                    true
                });
                if held {
                    SetCapture(hwnd);
                }
            }
            WM_CAPTURECHANGED => {
                if app(|a| a.drag.take().is_some()) {
                    redraw();
                }
            }
            WM_MOUSEMOVE if app(|a| a.drag.is_some()) => {
                app(|a| a.drag_to(x));
                wake(); // the next frame picks the new place up
            }
            WM_MOUSEMOVE => {
                let (changed, track) = app(|a| {
                    let h = a.hit(x, y);
                    (std::mem::replace(&mut a.hover, h) != h, !std::mem::replace(&mut a.tracking, true))
                });
                if track {
                    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = TrackMouseEvent(&mut t);
                }
                if changed {
                    redraw();
                }
            }
            WM_MOUSELEAVE => {
                app(|a| {
                    a.hover = Hit::None;
                    a.tracking = false;
                });
                redraw();
            }
            WM_LBUTTONUP => {
                let drag = app(|a| a.drag.take());
                if drag.is_some() {
                    let _ = ReleaseCapture();
                }
                match drag {
                    Some(d) if d.on && d.id == active() => redraw(),
                    Some(d) if d.on => activate(d.id),
                    _ => click(app(|a| a.hit(x, y))),
                }
            }
            WM_MBUTTONUP => {
                if let Hit::Tab(i) | Hit::CloseTab(i) = app(|a| a.hit(x, y)) {
                    click(Hit::CloseTab(i));
                }
            }
            WM_COMMAND => {
                let (edit, list) = app(|a| (a.edit, a.list));
                let from = HWND(lp.0 as *mut c_void);
                let code = (wp.0 >> 16) as u32;
                if from == edit && code == EN_CHANGE && !SETTING_TEXT.get() {
                    app(|a| a.user_typing = true);
                    suggest();
                } else if from == edit && (code == EN_SETFOCUS || code == EN_KILLFOCUS) {
                    app(|a| a.focused = code == EN_SETFOCUS);
                    redraw();
                    if code == EN_KILLFOCUS && GetFocus() != list {
                        let _ = ShowWindow(list, SW_HIDE);
                    }
                }
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as *mut c_void);
                SetTextColor(dc, TEXT);
                SetBkColor(dc, FIELD);
                return LRESULT(app(|a| a.field_brush.0 as isize));
            }
            WM_SETFOCUS => match view(active()) {
                Some((ctl, _)) => drop(ctl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)),
                None if tab(active(), |t| t.url.is_empty()) == Some(true) => focus_address(),
                None => {}
            },
            WM_FRAME => {
                FRAMES.with(|f| f.waiting.store(false, Relaxed));
                if app(|a| a.last_frame.is_some()) {
                    animate();
                }
            }
            WM_TIMER if wp.0 == T_DROPS => move_drops(),
            // An open menu is part of this window, so the title bar should not go grey.
            WM_NCACTIVATE if wp.0 == 0 && app(|a| a.pop.as_ref().is_some_and(|p| !p.kind.quiet())) => {
                return DefWindowProcW(hwnd, msg, WPARAM(1), lp);
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xffff) as u32 == WA_INACTIVE {
                    pop::close_logins();
                }
                redraw();
                return default();
            }
            WM_TIMER if wp.0 == T_SUGGEST => {
                let _ = KillTimer(Some(hwnd), T_SUGGEST);
                fetch_suggestions();
            }
            WM_TIMER => maintain(false),
            WM_PICK => {
                let (list, url) = app(|a| (a.list, a.sugs.get(wp.0).map(|s| s.url.clone())));
                let _ = ShowWindow(list, SW_HIDE);
                if let Some(url) = url {
                    go(&url);
                }
            }
            WM_SUGGEST => {
                let found = *Box::from_raw(lp.0 as *mut Vec<String>);
                let (fresh, list) = app(|a| (a.sug_gen == wp.0, a.list));
                if fresh && IsWindowVisible(list).as_bool() {
                    app(|a| a.remote = found);
                    show_suggestions(app(|a| a.sel));
                }
            }
            WM_INTERNAL => {
                let text = *Box::from_raw(lp.0 as *mut String);
                on_internal(wp.0, &text);
            }
            WM_ROUTE => on_tor(*Box::from_raw(lp.0 as *mut tor::Step)),
            WM_VERIFIED => on_verified(lp.0 as i32),
            WM_CMD => command(wp.0),
            WM_CLOSE_TAB => close_tab(wp.0),
            WM_FILTERS_READY => {
                app(|a| {
                    a.updating = false;
                    let dir = a.dir.join("filters");
                    a.shield.load(&dir);
                });
                refresh_settings(Some("Bộ lọc đã sẵn sàng"));
                redraw();
            }
            WM_ENGINE_GONE => {
                // The whole web engine died: forget every view and start again.
                app(|a| {
                    a.env = None;
                    (a.spare, a.warming) = (None, false);
                    for t in &mut a.tabs {
                        (t.ctl, t.wv, t.opener) = (None, None, None);
                        (t.creating, t.loading, t.suspended) = (false, false, false);
                        t.script_ids.clear();
                        t.script_host.clear();
                        t.asks.clear();
                        t.lent = false;
                    }
                });
                let _ = start_engine();
                redraw();
            }
            WM_COPYDATA => {
                // A second launch hands over its URL (or nothing) and exits.
                let d = &*(lp.0 as *const COPYDATASTRUCT);
                let bytes = if d.lpData.is_null() || d.cbData > 8192 { &[][..] } else {
                    std::slice::from_raw_parts(d.lpData as *const u8, d.cbData as usize)
                };
                let url = String::from_utf8_lossy(bytes).into_owned();
                if url.starts_with("http://") || url.starts_with("https://") {
                    open_tab(&url);
                }
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
                if app(|a| a.build.is_some() && exe_date().is_some_and(|d| Some(d) != a.build)) {
                    let _ = PostMessageW(Some(hwnd), WM_NEWER, WPARAM(0), LPARAM(0)); // asked later: the other copy is waiting
                }
                return LRESULT(1);
            }
            WM_UPDATED => {
                let found = *Box::from_raw(lp.0 as *mut std::result::Result<Option<String>, String>);
                app(|a| {
                    a.checking = false;
                    a.update_note = match found {
                        Ok(Some(v)) => {
                            a.fresh = Some(v);
                            String::new()
                        }
                        Ok(None) => "Cậu đang dùng bản mới nhất".into(),
                        Err(e) => e,
                    };
                });
                refresh_settings(None);
                redraw();
            }
            WM_NEWER => {
                app(|a| a.build = exe_date()); // ask once per update
                let ask = w!("Có bản Aries mới, nhưng cửa sổ này vẫn đang chạy bản cũ.\n\nMở lại Aries ngay để dùng bản mới?");
                if MessageBoxW(Some(hwnd), ask, &HSTRING::from(TITLE), MB_YESNO | MB_ICONQUESTION) == IDYES {
                    app(|a| a.relaunch = true);
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            WM_ENDSESSION => {
                app(|a| a.session_dirty = true);
                save_session();
            }
            WM_CLOSE => {
                app(|a| a.session_dirty = true);
                save_session();
                let _ = ShowWindow(hwnd, SW_HIDE);
                let ctls: Vec<_> = app(|a| a.tabs.iter_mut().filter_map(|t| t.ctl.take()).chain(a.spare.take()).collect());
                for c in ctls {
                    let _ = c.Close();
                }
                let _ = DestroyWindow(hwnd);
            }
            WM_DESTROY => PostQuitMessage(0),
            _ => return default(),
        }
    }
    LRESULT(0)
}

fn apply_font() {
    let (edit, font) = app(|a| (a.edit, a.font));
    unsafe {
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
    }
}

const RELAUNCHED: &str = "--relaunched";

fn run() -> Res {
    let private = std::env::args().any(|a| a == "--private");
    // Aries reopening itself keeps its tabs, whatever the startup setting says.
    let relaunched = std::env::args().any(|a| a == RELAUNCHED);
    let url = std::env::args().skip(1).find(|a| a != "--private" && a != RELAUNCHED).map(|a| url_for(&a, cfg::GOOGLE)).unwrap_or_default();
    unsafe {
        // Only one window per user: a second launch passes its URL to the first.
        // Named after the data folder, so separate copies do not mix.
        let mut tag = std::hash::DefaultHasher::new();
        data_dir().hash(&mut tag);
        let class = HSTRING::from(format!("Aries-{:016x}{}", tag.finish(), if private { "-private" } else { "" }));
        let mutex = CreateMutexW(None, true, &HSTRING::from(format!("Local\\{class}")))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // No window means the first one is still starting or cleaning up, so wait for it.
            for _ in 0..60 {
                if let Ok(first) = FindWindowW(&class, None) {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    let data = COPYDATASTRUCT { dwData: 0, cbData: url.len() as u32, lpData: url.as_ptr() as *mut c_void };
                    SendMessageW(first, WM_COPYDATA, None, Some(LPARAM(&data as *const _ as isize)));
                    return Ok(());
                }
                if WaitForSingleObject(mutex, 200) != WAIT_TIMEOUT {
                    break;
                }
            }
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;

        let dir = data_dir();
        fs::create_dir_all(&dir).map_err(|_| windows::core::Error::from(E_ACCESSDENIED))?;
        if private {
            wipe(&dir.join("private")); // left over after a crash
        }
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: PCWSTR(class.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(inst), PCWSTR(1 as *const u16))?,
            ..Default::default()
        });
        let list_class = HSTRING::from(format!("{class}-list"));
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(list_proc),
            hInstance: inst,
            lpszClassName: PCWSTR(list_class.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            Default::default(), &class, &HSTRING::from(TITLE), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT, CW_USEDEFAULT, 1280, 820, None, None, Some(inst), None,
        )?;
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const c_void, 4);
        let edit = CreateWindowExW(
            Default::default(), w!("EDIT"), None,
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0, 0, 10, 10, Some(hwnd), Some(HMENU(EDIT_ID as *mut c_void)), Some(inst), None,
        )?;
        let list = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED, &list_class, None, WS_POPUP,
            0, 0, 10, 10, Some(hwnd), None, Some(inst), None,
        )?;

        let pop_class = HSTRING::from(format!("{class}-pop"));
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(pop::pop_proc),
            hInstance: inst,
            lpszClassName: PCWSTR(pop_class.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        });
        let pop_wnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_LAYERED, &pop_class, None, WS_POPUP, 0, 0, 10, 10, Some(hwnd), None, Some(inst), None)?;

        // Title bar in the same colour as the rest; rounded suggestion list.
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &BG as *const _ as *const c_void, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &PILL as *const _ as *const c_void, 4);
        for w in [list, pop_wnd] {
            let _ = DwmSetWindowAttribute(w, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND as *const _ as *const c_void, 4);
            let _ = DwmSetWindowAttribute(w, DWMWA_BORDER_COLOR, &PILL as *const _ as *const c_void, 4);
        }
        let mut token = 0usize;
        let input = gp::GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
        gp::GdiplusStartup(&mut token, &input, std::ptr::null_mut());

        let mut a = App {
            private,
            route: Route::Unset,
            route_note: String::new(),
            choosing: false,
            drag: None,
            zooms: HashMap::new(),
            grants: vec![],
            cookies: String::new(),
            hwnd, edit, list, pop_wnd,
            pop: None,
            pop_on: 0.0,
            pop_gone: None,
            filled: None,
            spare: None,
            warming: false,
            env: None,
            tabs: vec![],
            active: 0,
            next_id: 1,
            shield: Shield::default(),
            updating: false,
            filters_tried: Instant::now(),
            dir,
            closed: vec![],
            history: vec![],
            marks: vec![],
            session_dirty: false,
            history_dirty: false,
            minimized: false,
            fullscreen: None,
            hover: Hit::None,
            tracking: false,
            user_typing: false,
            gpu_kick: None,
            dpi: GetDpiForWindow(hwnd) as i32,
            font: HFONT::default(),
            icons: HFONT::default(),
            small_icons: HFONT::default(),
            big: HFONT::default(),
            field_brush: CreateSolidBrush(FIELD),
            glows: [0.0; 7],
            focused: false,
            focus: 0.0,
            load: 0.0,
            phase: 0.0,
            last_frame: None,
            cfg: cfg::Cfg::default(),
            vault: vault::Vault::default(),
            exts: vec![],
            asked_exts: false,
            unlocked: None,
            secret: None,
            sugs: vec![],
            sel: 0,
            sel_y: 0.0,
            list_on: 0.0,
            frost: None,
            sug_gen: 0,
            remote: vec![],
            pulse: 0.0,
            tile_glows: [0.0; TILES],
            total: 0,
            aurora: None,
            back: None,
            dropping: false,
            born: Instant::now(),
            build: exe_date(),
            relaunch: false,
            fresh: None,
            checked: None,
            checking: false,
            update_note: String::new(),
        };
        a.make_fonts();
        a.cfg = cfg::Cfg::parse(&a.lines("settings.txt"));
        a.cookies = a.cfg.cookies.clone();
        a.vault = vault::Vault::open(a.dir.join("passwords.dat"));
        a.zooms = a.lines("zoom.txt").iter().filter_map(|l| l.split_once('\t')).filter_map(|(h, z)| Some((h.to_string(), z.parse().ok()?))).collect();
        if !private {
            a.history = a.lines("history.txt");
        }
        a.total = a.lines("blocked.txt").first().and_then(|l| l.parse().ok()).unwrap_or(0);
        a.marks = a.lines("bookmarks.txt").iter().filter_map(|l| l.split_once('\t')).map(|(u, t)| (t.into(), u.into())).collect();
        a.shield.allow = a.lines("allow.txt").into_iter().collect();
        let filters = a.dir.join("filters");
        let stale = shield::is_stale(&filters) || !a.shield.load(&filters);
        if !a.shield.ready() {
            a.shield.load(&filters);
        }
        let how = a.cfg.private.clone();
        let session = if (a.cfg.restore || relaunched) && !private { a.lines("session.txt") } else { vec![] };
        APP.set(Some(a));
        apply_font();

        // Restored tabs stay asleep until opened.
        let mut current = 0;
        for row in session {
            let mut p = row.splitn(3, '\t');
            let (flags, u, title) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
            let id = new_tab(u, title);
            tab(id, |t| t.keep = flags.contains('k'));
            app(|a| a.active = id); // keeps the saved order
            if flags.contains('a') {
                current = id;
            }
        }
        if !url.is_empty() || current == 0 {
            current = new_tab(&url, "");
        }
        app(|a| a.active = current);

        if private {
            connect(&how);
        } else {
            start_engine()?;
        }
        if !private {
            install::refresh();
        }
        if stale && !private {
            update_filters();
        }
        let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
        show_active();
        SetTimer(Some(hwnd), T_MAINTAIN, 10_000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN || msg.message == WM_SYSKEYDOWN {
                let vk = msg.wParam.0 as u16;
                // Alt+Enter is the only "system" key the address bar cares about.
                if msg.hwnd == edit && (msg.message == WM_KEYDOWN || vk == VK_RETURN.0) && address_key(VIRTUAL_KEY(vk)) {
                    continue;
                }
                if msg.hwnd == edit || msg.hwnd == hwnd {
                    if let Some(cmd) = shortcut(vk).or_else(|| shortcut_outside(vk)) {
                        command(cmd);
                        continue;
                    }
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    if app(|a| a.relaunch) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).arg(if private { "--private" } else { RELAUNCHED }).spawn();
        }
    }
    if private {
        app(|a| (a.env, a.spare) = (None, None));
        wipe(&data_dir().join("private"));
    }
    Ok(())
}

/// Delete a private profile. The engine needs a moment to let go of its files.
fn wipe(dir: &std::path::Path) {
    for _ in 0..50 {
        if !dir.exists() || fs::remove_dir_all(dir).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn exe_date() -> Option<std::time::SystemTime> {
    fs::metadata(std::env::current_exe().ok()?).ok()?.modified().ok()
}

/// Everything the browser stores lives in `data` next to the program.
fn data_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().map(|p| p.join("data")).unwrap_or_else(|| "data".into())
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--update-filters") {
        let ok = shield::update(&data_dir().join("filters")).is_ok();
        std::process::exit(if ok { 0 } else { 1 });
    }
    match std::env::args().nth(1).as_deref() {
        Some("--install") => {
            let ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok() && install::install();
            std::process::exit(if ok { 0 } else { 1 });
        }
        Some("--uninstall") => return install::uninstall(),
        _ => {}
    }
    if let Err(e) = run() {
        fatal(&format!("Không khởi động được: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_input() {
        let to_url = |s: &str| url_for(s, cfg::GOOGLE);
        assert_eq!(to_url("aries://passwords"), format!("{INTERNAL}#passwords"));
        assert_eq!(show_url(&to_url("aries://passwords")), "aries://passwords");
        assert_eq!(show_url(INTERNAL), "aries://settings");
        assert_eq!(to_url("facebook.com"), "https://facebook.com");
        assert_eq!(to_url(" https://a.vn/x y "), "https://a.vn/x y");
        assert_eq!(to_url("localhost:3000/a"), "http://localhost:3000/a");
        assert_eq!(to_url("192.168.1.1"), "http://192.168.1.1");
        assert_eq!(to_url("rust là gì"), "https://www.google.com/search?q=rust+l%C3%A0+g%C3%AC");
        assert_eq!(to_url("3.14"), "https://www.google.com/search?q=3.14");
        assert!(to_url("javascript:alert(1)").starts_with("https://www.google.com/"));
        assert_eq!(to_url("  "), "");
        assert_eq!(dotted(1234567), "1.234.567");
        assert_eq!(dotted(42), "42");
    }

    #[test]
    fn private_windows_cannot_go_around_the_proxy() {
        let via = engine_args(true, &Route::Via("socks5://127.0.0.1:9050".into()), "own");
        assert!(via.contains("--proxy-server=socks5://127.0.0.1:9050 ") && via.contains("EXCLUDE 127.0.0.1\""));
        assert!(!engine_args(true, &Route::Direct, "all").contains("proxy"));
    }

    #[test]
    fn shortcuts() {
        assert_eq!(shortcut_for(VK_T.0, true, false, false), Some(C_NEW));
        assert_eq!(shortcut_for(VK_T.0, true, true, false), Some(C_REOPEN));
        assert_eq!(shortcut_for(VK_T.0, false, false, false), None);
        // AltGr arrives as Ctrl+Alt and must keep typing characters.
        assert_eq!(shortcut_for(VK_L.0, true, false, true), None);
        assert_eq!(shortcut_for(VK_9.0, true, false, false), Some(C_TAB + 9));
        assert_eq!(shortcut_for(VK_NUMPAD2.0, true, false, false), Some(C_TAB + 2));
        assert_eq!(shortcut_for(VK_NEXT.0, true, true, false), Some(C_MOVE_RIGHT));
        // Keys the page may use itself are ours only outside the page.
        for k in [VK_A, VK_C, VK_F, VK_K, VK_P, VK_0] {
            assert_eq!(shortcut_for(k.0, true, false, false), None);
        }
        assert_eq!(outside_for(VK_F.0, true, false, false), Some(C_FIND));
        assert_eq!(outside_for(VK_OEM_PLUS.0, true, true, false), Some(C_ZOOM_IN));
        assert_eq!(outside_for(VK_A.0, true, false, false), None);
    }

    #[test]
    fn address_editing() {
        let cut = |s: &str| { let v: Vec<u16> = s.encode_utf16().collect(); String::from_utf16(&v[..word_start(&v, v.len())]).unwrap() };
        assert_eq!(cut("https://a.vn/tin-tuc"), "https://a.vn/tin-");
        assert_eq!(cut("https://a.vn/"), "https://a.");
        assert_eq!(cut("thời tiết "), "thời ");
        assert_eq!(cut(""), "");
        assert_eq!(www_com(" facebook "), "https://www.facebook.com");
        assert_eq!(www_com("a.vn/x"), "a.vn/x");
    }

    #[test]
    fn zoom_levels() {
        assert_eq!(zoom_step(1.0, C_ZOOM_IN), 1.1);
        assert_eq!(zoom_step(1.0, C_ZOOM_OUT), 0.9);
        assert_eq!((zoom_step(4.0, C_ZOOM_IN), zoom_step(0.25, C_ZOOM_OUT), zoom_step(3.0, C_ZOOM_RESET)), (4.0, 0.25, 1.0));
    }
}

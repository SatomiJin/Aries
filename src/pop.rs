//! The frosted popup: main menu, bookmarks, the switches of a site, and the saved accounts under a login field.
//!
//! Menus take the keyboard and close as soon as something else is activated. The account list
//! must not take it, because the user is still in the page: arrow keys reach it through
//! [`key_in_page`], and Enter through the page script.
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Menu,
    Marks,
    Logins,
    /// What a page wants to use.
    Ask,
    /// Switches for the site in the address bar.
    Site,
}

impl Kind {
    /// Leaves the keyboard to the page.
    pub fn quiet(self) -> bool {
        matches!(self, Kind::Logins | Kind::Ask)
    }
}

/// Commands that only mean something inside a popup.
const P_MARKS: usize = 900;
const P_EXTS: usize = 899;
const P_MENU: usize = 901;
const P_MANAGE: usize = 902;
const P_RESET: usize = 903;
const P_JAR: usize = 904;
const P_THIRD: usize = 905;
/// Plus the place in [`perm::KINDS`].
const P_KIND: usize = 910;

#[derive(Default)]
pub struct Item {
    glyph: &'static str,
    text: String,
    /// Shortcut or detail, on the right.
    note: String,
    cmd: usize,
    checked: bool,
    /// Drawn as a switch at the right end.
    switch: Option<bool>,
    /// Only there to be read.
    label: bool,
    gap: bool,
}

pub struct Pop {
    pub kind: Kind,
    /// The tab whose login field this belongs to.
    tab: usize,
    items: Vec<Item>,
    sel: Option<usize>,
    /// The row was chosen with real arrow keys, so Enter may use it.
    keyed: bool,
    scroll: i32,
    h: i32,
    frost: Option<glass::Dib>,
    born: Instant,
    mouse: (i32, i32),
    /// For [`Kind::Site`]: whose switches, its cookies once counted, and whether deleting them was clicked once.
    site: String,
    jar: Option<usize>,
    sure: bool,
}

fn item(glyph: &'static str, text: impl Into<String>, note: &str, cmd: usize) -> Item {
    Item { glyph, text: text.into(), note: note.into(), cmd, ..Default::default() }
}

fn label(text: String) -> Item {
    Item { text, label: true, ..Default::default() }
}

fn gap() -> Item {
    Item { gap: true, ..Default::default() }
}

/// The next row that can be chosen, going round at the ends.
fn step(items: &[Item], from: Option<usize>, by: isize) -> Option<usize> {
    let n = items.len() as isize;
    let start = from.map_or(if by > 0 { -1 } else { n }, |i| i as isize);
    (1..=n).map(|k| (start + by * k).rem_euclid(n) as usize).find(|&i| !items[i].gap && !items[i].label)
}

impl App {
    fn item_height(&self, i: &Item) -> i32 {
        self.px(if i.gap { 9 } else if i.label { 26 } else { 31 })
    }

    fn pop_height(&self, items: &[Item]) -> i32 {
        items.iter().map(|i| self.item_height(i)).sum::<i32>() + 2 * self.px(7)
    }

    /// Top edge of a row, before scrolling.
    fn item_top(&self, items: &[Item], i: usize) -> i32 {
        self.px(7) + items[..i].iter().map(|i| self.item_height(i)).sum::<i32>()
    }

    fn item_at(&self, y: i32) -> Option<usize> {
        let p = self.pop.as_ref()?;
        let mut top = self.px(7) - p.scroll;
        for (i, it) in p.items.iter().enumerate() {
            let h = self.item_height(it);
            if y >= top && y < top + h {
                return (!it.gap && !it.label).then_some(i);
            }
            top += h;
        }
        None
    }

    fn scroll_pop(&mut self, by: i32) {
        let Some(mut p) = self.pop.take() else { return };
        p.scroll = (p.scroll + by).clamp(0, (self.pop_height(&p.items) - p.h).max(0));
        self.pop = Some(p);
    }

    fn move_pop(&mut self, by: isize) {
        let Some(p) = self.pop.as_mut() else { return };
        p.sel = step(&p.items, p.sel, by);
        p.keyed = p.sel.is_some();
        let Some(p) = self.pop.as_ref() else { return };
        if let Some(i) = p.sel {
            let (top, pad) = (self.item_top(&p.items, i), self.px(7));
            let bottom = top + self.item_height(&p.items[i]);
            let to = p.scroll.min(top - pad).max(bottom + pad - p.h);
            self.scroll_pop(to - p.scroll);
        }
    }

    /// Width the items need.
    fn pop_width(&self, items: &[Item]) -> i32 {
        unsafe {
            let dc = GetDC(Some(self.hwnd));
            let old = SelectObject(dc, self.font.into());
            let measure = |s: &str| {
                let v: Vec<u16> = s.encode_utf16().collect();
                let mut size = SIZE::default();
                let _ = GetTextExtentPoint32W(dc, &v, &mut size);
                size.cx
            };
            let w = items.iter().map(|i| measure(&i.text) + if i.note.is_empty() { 0 } else { measure(&i.note) + self.px(28) } + if i.switch.is_some() { self.px(44) } else { 0 }).max().unwrap_or(0);
            SelectObject(dc, old);
            ReleaseDC(Some(self.hwnd), dc);
            (w + self.px(66)).clamp(self.px(220), self.px(440))
        }
    }

    fn draw_pop(&self, dc: HDC, w: i32, h: i32) {
        let (Some(p), Some(m)) = (&self.pop, glass::Dib::new(w.max(1), h.max(1))) else { return };
        let u = self.dpi as f32 / 96.0;
        unsafe {
            FillRect(m.dc, &RECT { left: 0, top: 0, right: w, bottom: h }, self.field_brush);
            if let Some(f) = &p.frost {
                let _ = BitBlt(m.dc, 0, 0, w, h, Some(f.dc), 0, 0, SRCCOPY);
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
                r.right - r.left
            };
            let soft = mix(DIM, TEXT, 0.35);
            let mut top = self.px(7) - p.scroll;
            for (i, it) in p.items.iter().enumerate() {
                let r = RECT { left: 0, top, right: w, bottom: top + self.item_height(it) };
                top = r.bottom;
                if r.bottom <= 0 || r.top >= h {
                    continue;
                }
                if it.gap {
                    let y = (r.top + r.bottom) as f32 / 2.0 - u;
                    glass::solid(m.dc, Box2 { x: 16.0 * u, y, w: w as f32 - 32.0 * u, h: 2.0 }, 1.0, rgb(255, 255, 255), 0.12);
                    continue;
                }
                if p.sel == Some(i) {
                    let b = Box2 { x: 7.0 * u, y: r.top as f32 + u, w: w as f32 - 14.0 * u, h: (r.bottom - r.top) as f32 - 2.0 * u };
                    glass::solid(m.dc, b, 11.0 * u, YOU, 0.20);
                    glass::glass(m.dc, b, 11.0 * u, 0.62);
                }
                if it.label {
                    text(&it.text, RECT { left: self.px(18), right: w - self.px(18), ..r }, self.font, soft, DT_LEFT | DT_END_ELLIPSIS);
                    continue;
                }
                let (glyph, tint) = if it.checked { ("\u{E73E}", ME) } else { (it.glyph, if p.sel == Some(i) { YOU } else { soft }) };
                text(glyph, RECT { left: self.px(10), right: self.px(42), ..r }, self.icons, tint, DT_CENTER);
                let mut body = RECT { left: self.px(46), right: w - self.px(20), ..r };
                if let Some(on) = it.switch {
                    let b = Box2 { x: body.right as f32 - 32.0 * u, y: (r.top + r.bottom) as f32 / 2.0 - 9.0 * u, w: 32.0 * u, h: 18.0 * u };
                    glass::solid(m.dc, b, 9.0 * u, if on { YOU } else { DIM }, if on { 0.95 } else { 0.40 });
                    let x = if on { b.x + b.w - 15.0 * u } else { b.x + 3.0 * u };
                    glass::solid(m.dc, Box2 { x, y: b.y + 3.0 * u, w: 12.0 * u, h: 12.0 * u }, 6.0 * u, rgb(255, 255, 255), 0.95);
                    body.right -= self.px(44);
                }
                let note = text(&it.note, body, self.font, soft, DT_LEFT | DT_CALCRECT);
                text(&it.note, body, self.font, soft, DT_RIGHT);
                let end = if note > 0 { body.right - note - self.px(14) } else { body.right };
                text(&it.text, RECT { right: end, ..body }, self.font, TEXT, DT_LEFT | DT_END_ELLIPSIS);
            }
            let _ = BitBlt(dc, 0, 0, w, h, Some(m.dc), 0, 0, SRCCOPY);
            SelectObject(m.dc, GetStockObject(SYSTEM_FONT));
        }
    }
}

/// Show `items` below `anchor` (screen coordinates), or above it when there is no room.
fn show(kind: Kind, tab: usize, items: Vec<Item>, anchor: RECT, right: bool, min_width: i32) {
    close();
    let (main, wnd, w, full) = app(|a| (a.hwnd, a.pop_wnd, a.pop_width(&items).max(min_width), a.pop_height(&items)));
    unsafe {
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST), &mut m);
        let area = m.rcWork;
        let edge = app(|a| a.px(6));
        let (below, above) = (area.bottom - anchor.bottom - 2 * edge, anchor.top - area.top - 2 * edge);
        let up = full > below && above > below;
        let h = full.min(if up { above } else { below }).max(app(|a| a.px(80)));
        let x = if right { anchor.right - w } else { anchor.left }.clamp(area.left + edge, (area.right - w - edge).max(area.left + edge));
        let y = if up { anchor.top - edge - h } else { anchor.bottom + edge };
        // Taken before the popup covers it.
        let frost = glass::frost(x, y, w, h, app(|a| a.dpi as f32 / 96.0));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let pop = Pop { kind, tab, items, sel: None, keyed: false, scroll: 0, h, frost, born: Instant::now(), mouse: (p.x, p.y), site: String::new(), jar: None, sure: false };
        app(|a| {
            a.pop = Some(pop);
            a.pop_on = 0.0;
        });
        let _ = SetLayeredWindowAttributes(wnd, COLORREF(0), 0, LWA_ALPHA);
        let _ = SetWindowPos(wnd, Some(HWND_TOP), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        if !kind.quiet() && GetForegroundWindow() == main {
            let _ = SetActiveWindow(wnd);
            let _ = SetFocus(Some(wnd));
        }
        let _ = InvalidateRect(Some(wnd), None, false);
    }
    redraw(); // fades it in
}

/// Whether a popup was there.
pub fn close() -> bool {
    let Some((wnd, main, menu)) = app(|a| {
        let p = a.pop.take()?;
        a.pop_gone = Some((p.kind, Instant::now()));
        Some((a.pop_wnd, a.hwnd, !p.kind.quiet()))
    }) else {
        return false;
    };
    unsafe {
        if menu && GetActiveWindow() == wnd {
            let _ = SetActiveWindow(main); // hiding the active window could bring up another program
        }
        let _ = ShowWindow(wnd, SW_HIDE);
    }
    true
}

pub fn close_logins() {
    if app(|a| a.pop.as_ref().is_some_and(|p| p.kind == Kind::Logins)) {
        close();
    }
}

pub fn close_ask() {
    if app(|a| a.pop.as_ref().is_some_and(|p| p.kind == Kind::Ask)) {
        close();
    }
}

/// The press that closes a popup also lands on its button, which must not open it again.
pub fn just_closed(kind: Kind) -> bool {
    app(|a| a.pop_gone.is_some_and(|(k, t)| k == kind && t.elapsed() < Duration::from_millis(250)))
}

fn to_screen(r: RECT) -> RECT {
    let hwnd = app(|a| a.hwnd);
    let mut p = POINT { x: r.left, y: r.top };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut p);
    }
    RECT { left: p.x, top: p.y, right: p.x + r.right - r.left, bottom: p.y + r.bottom - r.top }
}

/// The question of the site first in line in the active tab, and its answers. From here on it
/// counts as seen: something asked later is not covered by a click meant for this.
fn question(a: &mut App) -> Vec<Item> {
    let Some(t) = a.tabs.iter_mut().find(|t| t.id == a.active) else { return vec![] };
    let Some(site) = t.asks.first().map(|k| k.site.clone()) else { return vec![] };
    let mut kinds = vec![];
    for k in t.asks.iter_mut().filter(|k| k.site == site) {
        k.seen = true;
        if !kinds.contains(&k.kind) {
            kinds.push(k.kind);
        }
    }
    let mut v = vec![label(format!("{} muốn dùng:", short_site(&site)))];
    v.extend(kinds.iter().map(|&k| label(format!("     •  {}", perm::KINDS[k].2))));
    v.push(gap());
    v.push(item("\u{E73E}", "Cho phép", "", C_ALLOW));
    if !kinds.iter().any(|&k| perm::KINDS[k].0 == "notify") {
        v.push(item("\u{E823}", "Chỉ lần này", "", C_ONCE));
    }
    v.push(item("\u{E711}", "Chặn", "", C_BLOCK));
    v
}

/// The end of a host says whose it is, so a long one loses its beginning.
fn short_site(site: &str) -> String {
    let s = site.strip_prefix("https://").unwrap_or(site);
    match s.chars().count() {
        0..=42 => s.into(),
        n => format!("…{}", s.chars().skip(n - 41).collect::<String>()),
    }
}

/// Ask below the button beside the address.
pub fn ask() {
    let (id, at, items) = app(|a| (a.active, a.pill().map_or(a.field(), |p| p.rect), question(a)));
    if !items.is_empty() {
        show(Kind::Ask, id, items, to_screen(at), true, 0);
    }
}

/// Switches for `site`. Always the same rows, so they can change while the popup is open.
fn site_items(a: &App, site: &str, jar: Option<usize>, sure: bool) -> Vec<Item> {
    let mut v = vec![label(short_site(site))];
    for (i, k) in perm::KINDS.iter().enumerate() {
        let grant = a.grants.iter().find(|g| g.site == site && g.kind == i).map(|g| g.allow);
        let note = match grant {
            Some(_) => "",
            None if a.cfg.may_ask(k.0) => "Hỏi trước",
            None => "Không được hỏi",
        };
        v.push(Item { switch: Some(grant == Some(true)), ..item(k.3, k.2, note, P_KIND + i) });
    }
    v.push(item("\u{E72C}", "Đặt lại quyền của trang này", "", P_RESET));
    v.push(gap());
    v.push(match (jar, sure) {
        (Some(1..), true) => item("\u{E74D}", "Bấm lần nữa để xoá, có thể bị đăng xuất", "", P_JAR),
        _ => item("\u{E74D}", "Xoá cookie của trang này", &jar.map_or("…".into(), |n| n.to_string()), P_JAR),
    });
    if !a.private {
        let note = if a.cfg.cookies == a.cookies { "Mọi trang" } else { "Từ lần mở sau" };
        v.push(Item { switch: Some(a.cfg.cookies == "own"), ..item("\u{EA18}", "Chặn cookie bên thứ ba", note, P_THIRD) });
        v.push(gap());
        v.push(item("\u{E713}", "Quyền của mọi trang", "", C_PERMS));
    }
    v
}

/// Open the switches below the button at the start of the address.
pub fn site() {
    let Some((id, at, site, items, width)) = app(|a| {
        let site = a.site()?;
        let items = site_items(a, &site, None, false);
        Some((a.active, a.site_rect(), site, items, a.px(370)))
    }) else {
        return;
    };
    show(Kind::Site, id, items, to_screen(at), false, width);
    app(|a| {
        if let Some(p) = a.pop.as_mut() {
            p.site = site.clone();
        }
    });
    let _ = perm::jar(id, &site, false);
}

/// Show the switches as they are now, if they are open.
pub fn refresh_site() {
    let open = app(|a| {
        let p = a.pop.as_ref().filter(|p| p.kind == Kind::Site)?;
        let items = site_items(a, &p.site, p.jar, p.sure);
        a.pop.as_mut()?.items = items;
        Some(())
    });
    if open.is_some() {
        repaint();
    }
}

pub fn set_jar(site: &str, n: usize) {
    app(|a| {
        if let Some(p) = a.pop.as_mut().filter(|p| p.kind == Kind::Site && p.site == site) {
            (p.jar, p.sure) = (Some(n), false);
        }
    });
    refresh_site();
}

/// A click on a switch, which leaves the popup open.
fn flip(id: usize, site: &str, cmd: usize) {
    match cmd {
        P_RESET => drop(perm::reset(id, site)),
        P_THIRD => app(|a| {
            let to = if a.cfg.cookies == "own" { "all" } else { "own" };
            a.cfg.set("cookies", to);
            a.save("settings.txt", &a.cfg.to_text());
        }),
        P_JAR => {
            let sure = app(|a| a.pop.as_mut().filter(|p| p.jar.is_some_and(|n| n > 0)).is_some_and(|p| std::mem::replace(&mut p.sure, true)));
            if sure {
                let _ = perm::jar(id, site, true);
            }
        }
        _ => {
            let kind = cmd - P_KIND;
            let on = app(|a| a.grants.iter().any(|g| g.site == site && g.kind == kind && g.allow));
            let _ = perm::switch(id, site, kind, !on);
        }
    }
    refresh_site();
    if cmd == P_THIRD {
        refresh_settings(None);
    }
}

pub fn menu() {
    let pids = processes();
    let gpu: usize = pids.iter().filter(|p| p.1).map(|p| resident_mb(p.0)).sum();
    let total = used_mb();
    let (corner, items) = app(|a| {
        let asked = question(a);
        let t = a.tabs.iter().find(|t| t.id == a.active);
        let url = t.map_or("", |t| &t.url);
        let live = a.tabs.iter().filter(|t| t.wv.is_some()).count();
        let mut v = vec![
            label(format!("Bộ nhớ {total} MB (GPU {gpu} MB)  ·  {live}/{} tab đang chạy", a.tabs.len())),
            gap(),
        ];
        if !asked.is_empty() {
            v.extend(asked); // here the keyboard reaches it
            v.push(gap());
        }
        if let Some(new) = &a.fresh {
            v.push(item("\u{E777}", format!("Mở lại để dùng bản {new}"), "", C_RELAUNCH));
            v.push(gap());
        }
        v.extend([
            item("\u{E710}", "Tab mới", "Ctrl+T", C_NEW),
        ]);
        if !a.private {
            v.push(item("\u{E727}", "Cửa sổ ẩn danh", "Ctrl+Shift+N", C_PRIVATE));
        }
        v.push(item("\u{E7A7}", "Mở lại tab vừa đóng", "Ctrl+Shift+T", C_REOPEN));
        v.push(gap());
        if !a.private {
            let marked = a.marks.iter().any(|m| m.1 == url);
            v.push(Item { checked: marked, ..item("\u{E734}", "Lưu dấu trang", "Ctrl+D", C_BOOKMARK) });
        }
        if !a.marks.is_empty() {
            v.push(item("\u{E728}", "Dấu trang", "\u{203A}", P_MARKS));
        }
        if !a.private {
            v.push(item("\u{E81C}", "Lịch sử", "Ctrl+H", C_HISTORY));
        }
        v.push(item("\u{E896}", "Tải xuống", "Ctrl+J", C_DOWNLOADS));
        if !a.private {
            v.push(item("\u{E8D7}", "Mật khẩu", "", C_PASSWORDS));
            v.push(item("\u{E713}", "Cài đặt", "Ctrl+,", C_SETTINGS)); // high enough to be seen on a small screen
            v.push(item("\u{EA86}", "Extension", if a.exts.is_empty() { "" } else { "\u{203A}" }, if a.exts.is_empty() { C_EXTS } else { P_EXTS }));
        }
        if t.is_some_and(|t| t.wv.is_some()) {
            v.push(gap());
            v.push(item("\u{E721}", "Tìm trong trang", "Ctrl+F", C_FIND));
            v.push(item("\u{E749}", "In", "Ctrl+P", C_PRINT));
        }
        v.push(gap());
        v.push(Item { checked: a.shield.active_on(url), ..item("\u{EA18}", "Chặn quảng cáo ở trang này", "", C_SHIELD) });
        if !a.private {
            v.push(item("\u{E72E}", "Quyền của trang web", "", C_PERMS));
        }
        v.push(Item { checked: t.is_some_and(|t| t.keep), ..item("\u{E706}", "Giữ tab này luôn thức", "", C_KEEP) });
        v.push(item("\u{E708}", "Giải phóng các tab nền ngay", "", C_SLEEP_ALL));
        (a.buttons()[4].1, v)
    });
    show(Kind::Menu, 0, items, to_screen(corner), true, 0);
}

/// The installed extensions: a click opens the popup, or else the options page.
fn exts() {
    let (corner, items) = app(|a| {
        let mut v = vec![item("\u{E72B}", "Quay lại", "", P_MENU), gap()];
        for (i, e) in a.exts.iter().enumerate().take(P_EXTS - C_EXT) {
            let name = e.name.chars().take(60).collect::<String>();
            v.push(item("\u{EA86}", name, if e.on { "" } else { "đang tắt" }, if e.on && !e.page().is_empty() { C_EXT + i } else { C_EXTS }));
        }
        v.extend([gap(), item("\u{E713}", "Quản lý extension", "", C_EXTS)]);
        (a.buttons()[4].1, v)
    });
    show(Kind::Marks, 0, items, to_screen(corner), true, 0);
}

fn marks() {
    let (corner, items) = app(|a| {
        let mut v = vec![item("\u{E72B}", "Quay lại", "", P_MENU), gap()];
        for (i, (title, _)) in a.marks.iter().enumerate() {
            v.push(item("\u{E734}", title.chars().take(80).collect::<String>(), "", C_MARK + i));
        }
        (a.buttons()[4].1, v)
    });
    show(Kind::Marks, 0, items, to_screen(corner), true, 0);
}

/// The accounts saved for this page, then those in `near` under the name of each site,
/// below `field` (client coordinates of the main window).
pub fn logins(id: usize, found: &[vault::Entry], near: &[vault::Entry], field: RECT) {
    let (private, widest) = app(|a| (a.private, a.px(420)));
    let mut v = vec![];
    if !found.is_empty() {
        v.push(label("Tài khoản đã lưu".into()));
    }
    let mut site = "";
    for (i, e) in found.iter().chain(near).take(50).enumerate() {
        if i >= found.len() && e.site != site {
            site = &e.site;
            v.push(label(format!("Đã lưu cho {}", site.trim_start_matches("https://"))));
        }
        let name = if e.user.is_empty() { "(không có tên)" } else { &e.user };
        v.push(item("\u{E8D7}", name, "••••••", C_MARK + e.id as usize));
    }
    if !private {
        v.push(gap());
        v.push(item("\u{E713}", "Quản lý mật khẩu", "", P_MANAGE));
    }
    show(Kind::Logins, id, v, to_screen(field), false, (field.right - field.left).min(widest));
    if let Some((_, wv)) = view(id) {
        unsafe {
            let _ = wv.PostWebMessageAsString(w!("o")); // so the page script reports what should close it
        }
    }
}

fn choose(i: usize) {
    let Some((main, kind, tab, cmd, site)) = app(|a| {
        let p = a.pop.as_ref()?;
        let it = p.items.get(i).filter(|i| !i.gap && !i.label)?;
        // A page could make the list appear right under a click that was meant for something else.
        if p.kind == Kind::Logins && !p.keyed && p.born.elapsed() < Duration::from_millis(350) {
            return None;
        }
        if p.kind == Kind::Ask && (p.tab != a.active || p.born.elapsed() < Duration::from_millis(600)) {
            return None;
        }
        Some((a.hwnd, p.kind, p.tab, it.cmd, p.site.clone()))
    }) else {
        return;
    };
    if kind == Kind::Site && cmd != C_PERMS {
        return flip(tab, &site, cmd);
    }
    close();
    match cmd {
        P_MARKS => marks(),
        P_EXTS => exts(),
        P_MENU => menu(),
        P_MANAGE => open_settings("passwords"),
        _ if kind == Kind::Logins => {
            if active() == tab {
                fill_entry((cmd - C_MARK) as u32);
            }
        }
        _ => unsafe {
            let _ = PostMessageW(Some(main), WM_CMD, WPARAM(cmd), LPARAM(0));
        },
    }
}

/// A key pressed in the page while the account list is open. Returns true when used up.
pub fn key_in_page(id: usize, vk: VIRTUAL_KEY) -> bool {
    if !app(|a| a.pop.as_ref().is_some_and(|p| p.kind == Kind::Logins && p.tab == id)) {
        return false;
    }
    match vk {
        VK_DOWN | VK_UP => {
            app(|a| a.move_pop(if vk == VK_DOWN { 1 } else { -1 }));
            repaint();
            if let Some((_, wv)) = view(id) {
                unsafe {
                    let _ = wv.PostWebMessageAsString(w!("k")); // the page script now hands us Enter
                }
            }
            true
        }
        VK_ESCAPE => close(),
        _ => false,
    }
}

/// Enter in the page. It counts only after real arrow keys, which a page cannot fake.
pub fn enter_in_page(id: usize) {
    let row = app(|a| a.pop.as_ref().filter(|p| p.kind == Kind::Logins && p.tab == id && p.keyed).and_then(|p| p.sel));
    if let Some(i) = row {
        choose(i);
    }
}

fn repaint() {
    let wnd = app(|a| a.pop_wnd);
    unsafe {
        let _ = InvalidateRect(Some(wnd), None, false);
    }
}

pub extern "system" fn pop_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if !APP.with(|a| a.try_borrow().is_ok_and(|a| a.is_some())) {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let y = (lp.0 >> 16 & 0xffff) as i16 as i32;
        match msg {
            WM_MOUSEMOVE => {
                let mut c = POINT::default();
                let _ = GetCursorPos(&mut c);
                let changed = app(|a| {
                    let row = a.item_at(y);
                    // A resting mouse does not choose a row that opens under it.
                    let p = a.pop.as_mut().filter(|p| p.mouse != (c.x, c.y) && p.sel != row)?;
                    (p.sel, p.keyed, p.mouse) = (row, false, (c.x, c.y));
                    Some(())
                });
                if changed.is_some() {
                    repaint();
                }
            }
            WM_MOUSEWHEEL => {
                let notch = (wp.0 >> 16) as i16 as i32;
                app(|a| a.scroll_pop(-notch * a.px(31) * 3 / 120));
                repaint();
            }
            WM_LBUTTONUP => {
                if let Some(i) = app(|a| a.item_at(y)) {
                    choose(i);
                }
            }
            WM_KEYDOWN => match VIRTUAL_KEY(wp.0 as u16) {
                k @ (VK_DOWN | VK_UP | VK_TAB) => {
                    let back = k == VK_UP || k == VK_TAB && GetKeyState(VK_SHIFT.0 as i32) < 0;
                    app(|a| a.move_pop(if back { -1 } else { 1 }));
                    repaint();
                }
                VK_RETURN | VK_SPACE => {
                    if let Some(i) = app(|a| a.pop.as_ref().and_then(|p| p.sel)) {
                        choose(i);
                    }
                }
                VK_LEFT if app(|a| a.pop.as_ref().is_some_and(|p| p.kind == Kind::Marks)) => menu(),
                VK_ESCAPE => drop(close()),
                _ => {}
            },
            WM_SYSKEYDOWN => drop(close()),
            WM_SYSKEYUP => {} // letting go of Alt after Alt+F must not open a system menu
            WM_ACTIVATE if (wp.0 & 0xffff) as u32 == WA_INACTIVE => drop(close()),
            WM_MOUSEACTIVATE if app(|a| a.pop.as_ref().is_none_or(|p| p.kind.quiet())) => return LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                app(|a| a.draw_pop(dc, r.right, r.bottom));
                let _ = EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_hosts_keep_their_end() {
        assert_eq!(short_site("https://meet.google.com"), "meet.google.com");
        assert_eq!(short_site("http://localhost:80"), "http://localhost:80");
        let s = short_site(&format!("https://google.com.{}.evil.example", "a".repeat(80)));
        assert!(s.starts_with('…') && s.ends_with(".evil.example") && s.chars().count() == 42);
    }

    #[test]
    fn arrows_skip_what_cannot_be_chosen() {
        let v = [label("a".into()), item("", "b", "", 1), gap(), item("", "c", "", 2)];
        assert_eq!(step(&v, None, 1), Some(1));
        assert_eq!(step(&v, Some(1), 1), Some(3));
        assert_eq!(step(&v, Some(3), 1), Some(1));
        assert_eq!(step(&v, None, -1), Some(3));
        assert_eq!(step(&v[..1], None, 1), None);
    }
}

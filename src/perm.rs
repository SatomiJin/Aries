//! What a page may use (camera, microphone, notifications...) and the cookies it keeps.
//!
//! The engine's profile remembers the answers, so a site is asked about once. `App::grants` is
//! only a copy of that, for the settings page and to know which tabs must stay awake.
use super::*;

/// (setting, engine kind, name, icon). Anything not listed keeps the engine's own question.
pub const KINDS: [(&str, COREWEBVIEW2_PERMISSION_KIND, &str, &str); 5] = [
    ("camera", COREWEBVIEW2_PERMISSION_KIND_CAMERA, "Camera", "\u{E722}"),
    ("mic", COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, "Micro", "\u{E720}"),
    ("notify", COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS, "Thông báo", "\u{EA8F}"),
    ("location", COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION, "Vị trí", "\u{E81D}"),
    ("clipboard", COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ, "Đọc bộ nhớ tạm", "\u{E8C8}"),
];

/// A question from a page that waits for the user.
pub struct Ask {
    /// Who asks: with embedded pages this is not always the site in the address bar.
    pub site: String,
    /// Place in [`KINDS`].
    pub kind: usize,
    /// It was on screen, so an answer may count for it.
    pub seen: bool,
    args: ICoreWebView2PermissionRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
}

#[derive(Clone)]
pub struct Grant {
    pub site: String,
    pub kind: usize,
    pub allow: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Answer {
    Allow,
    /// Until the page is left.
    Once,
    Block,
    /// No for now; the site may ask again.
    Later,
}

/// A tab that has to keep running in the background: in a call, or allowed to notify.
pub fn needed(grants: &[Grant], lent: bool, url: &str) -> bool {
    lent || vault::site_of(url).is_some_and(|s| grants.iter().any(|g| g.allow && g.site == s && ["camera", "mic", "notify"].contains(&KINDS[g.kind].0)))
}

fn reply(args: &ICoreWebView2PermissionRequestedEventArgs, answer: Answer) -> Res {
    unsafe {
        if let (Answer::Once | Answer::Later, Ok(a)) = (answer, args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()) {
            a.SetSavesInProfile(false)?;
        }
        args.SetState(match answer {
            Answer::Allow | Answer::Once => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            Answer::Block | Answer::Later => COREWEBVIEW2_PERMISSION_STATE_DENY,
        })
    }
}

/// A page wants something it has no answer for yet.
pub fn on_ask(id: usize, args: ICoreWebView2PermissionRequestedEventArgs) -> Res {
    let mut what = COREWEBVIEW2_PERMISSION_KIND::default();
    unsafe { args.PermissionKind(&mut what)? };
    let Some(kind) = KINDS.iter().position(|k| k.1 == what) else { return Ok(()) };
    let Some(site) = vault::site_of(&read_str(|p| unsafe { args.Uri(p) })) else { return reply(&args, Answer::Later) };
    if app(|a| !a.cfg.may_ask(KINDS[kind].0)) {
        return reply(&args, Answer::Later); // not saved: the setting may be turned back on
    }
    // Notifications asked for out of the blue only light up the button beside the address.
    let loud = KINDS[kind].0 != "notify" || read_bool(|b| unsafe { args.IsUserInitiated(b) });
    let deferral = unsafe { args.GetDeferral()? };
    let ask = Ask { site, kind, seen: false, args, deferral };
    if let Some(ask) = app(|a| match a.tabs.iter_mut().find(|t| t.id == id) {
        Some(t) => {
            t.asks.push(ask);
            None
        }
        None => Some(ask),
    }) {
        finish(vec![ask], Answer::Later);
        return Ok(());
    }
    if active() == id {
        relayout();
        if loud && !app(|a| a.minimized) {
            pop::ask();
        }
    }
    Ok(())
}

fn finish(asks: Vec<Ask>, answer: Answer) {
    for a in asks {
        let _ = reply(&a.args, answer);
        unsafe {
            let _ = a.deferral.Complete();
        }
    }
}

/// Answer the site that is first in line in the active tab.
pub fn answer(answer: Answer) {
    let id = active();
    let done = app(|a| {
        let t = a.tabs.iter_mut().find(|t| t.id == id)?;
        let site = t.asks.first()?.site.clone();
        let (done, rest) = std::mem::take(&mut t.asks).into_iter().partition(|k: &Ask| k.site == site && (k.seen || answer == Answer::Later));
        t.asks = rest;
        let done: Vec<Ask> = done;
        t.lent |= answer == Answer::Once && !done.is_empty();
        if matches!(answer, Answer::Allow | Answer::Block) {
            for k in &done {
                a.grants.retain(|g| g.kind != k.kind || g.site != k.site);
                a.grants.push(Grant { site: k.site.clone(), kind: k.kind, allow: answer == Answer::Allow });
            }
        }
        Some(done)
    });
    finish(done.unwrap_or_default(), answer);
    relayout();
    refresh_settings(None);
    if tab(id, |t| !t.asks.is_empty()) == Some(true) {
        pop::ask(); // somebody else is waiting
    }
}

/// The page is going away, and its questions with it.
pub fn cancel(id: usize) {
    let asks = tab(id, |t| {
        t.lent = false;
        std::mem::take(&mut t.asks)
    });
    if let Some(asks) = asks.filter(|a| !a.is_empty()) {
        finish(asks, Answer::Later);
        if active() == id {
            pop::close_ask();
        }
    }
}

fn profile(wv: &ICoreWebView2) -> Res<ICoreWebView2Profile> {
    unsafe { wv.cast::<ICoreWebView2_13>()?.Profile() }
}

/// Read what the profile remembers.
pub fn load(wv: &ICoreWebView2) -> Res {
    let done = GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(|err, list| {
        let (Ok(()), Some(list)) = (err, list) else { return Ok(()) };
        let mut n = 0;
        unsafe { list.Count(&mut n)? };
        let mut found = vec![];
        for i in 0..n {
            let (mut what, mut state) = Default::default();
            let site = unsafe {
                let s = list.GetValueAtIndex(i)?;
                s.PermissionKind(&mut what)?;
                s.PermissionState(&mut state)?;
                vault::site_of(&read_str(|p| s.PermissionOrigin(p)))
            };
            if let (Some(site), Some(kind)) = (site, KINDS.iter().position(|k| k.1 == what)) {
                found.push(Grant { site, kind, allow: state == COREWEBVIEW2_PERMISSION_STATE_ALLOW });
            }
        }
        found.sort_by(|a, b| (&a.site, a.kind).cmp(&(&b.site, b.kind)));
        app(|a| a.grants = found);
        refresh_settings(None);
        pop::refresh_site();
        Ok(())
    }));
    unsafe { profile(wv)?.cast::<ICoreWebView2Profile4>()?.GetNonDefaultPermissionSettings(&done) }
}

/// Change a remembered answer; `state` is allow, block or ask.
pub fn change(wv: &ICoreWebView2, site: &str, key: &str, state: &str) -> Res {
    let kind = KINDS.iter().find(|k| k.0 == key).ok_or(E_INVALIDARG)?.1;
    let state = match state {
        "allow" => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
        "block" => COREWEBVIEW2_PERMISSION_STATE_DENY,
        _ => COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
    };
    let me = wv.clone();
    let done = SetPermissionStateCompletedHandler::create(Box::new(move |_| load(&me)));
    unsafe { profile(wv)?.cast::<ICoreWebView2Profile4>()?.SetPermissionState(kind, &HSTRING::from(site), state, &done) }
}

/// Change an answer from the address bar. A question about the same thing is answered with it.
pub fn switch(id: usize, site: &str, kind: usize, allow: bool) -> Res {
    let Some((_, wv)) = view(id) else { return Ok(()) };
    let asked = tab(id, |t| {
        let (done, rest) = std::mem::take(&mut t.asks).into_iter().partition(|k: &Ask| k.site == site && k.kind == kind);
        t.asks = rest;
        let done: Vec<Ask> = done;
        done
    });
    if let Some(asked) = asked.filter(|a| !a.is_empty()) {
        finish(asked, if allow { Answer::Allow } else { Answer::Block });
        relayout();
    }
    change(&wv, site, KINDS[kind].0, if allow { "allow" } else { "block" })
}

/// Forget every answer given to `site`, so that it has to ask again.
pub fn reset(id: usize, site: &str) -> Res {
    let Some((_, wv)) = view(id) else { return Ok(()) };
    let kinds: Vec<usize> = app(|a| a.grants.iter().filter(|g| g.site == site).map(|g| g.kind).collect());
    kinds.into_iter().try_for_each(|k| change(&wv, site, KINDS[k].0, "ask"))
}

/// Whether a page on `host` gets a cookie of `domain`. Without a leading dot it is for that host alone.
fn sent_to(domain: &str, host: &str) -> bool {
    match domain.strip_prefix('.') {
        Some(d) => host == d || host.strip_suffix(d).is_some_and(|h| h.ends_with('.')),
        None => host == domain,
    }
}

/// Count the cookies `site` can read for its popup, or delete them.
pub fn jar(id: usize, site: &str, wipe: bool) -> Res {
    let Some((_, wv)) = view(id) else { return Ok(()) };
    let site = site.to_string();
    unsafe {
        let jar = profile(&wv)?.cast::<ICoreWebView2Profile5>()?.CookieManager()?;
        let me = jar.clone();
        let done = GetCookiesCompletedHandler::create(Box::new(move |err, list| {
            let (Ok(()), Some(list)) = (err, list) else { return Ok(()) };
            let (mut n, mut left) = (0, 0);
            list.Count(&mut n)?;
            for i in 0..n {
                let c = list.GetValueAtIndex(i)?;
                if !sent_to(&read_str(|p| c.Domain(p)), full_host(&site)) {
                    continue;
                }
                if wipe {
                    me.DeleteCookie(&c)?;
                } else {
                    left += 1;
                }
            }
            pop::set_jar(&site, left);
            Ok(())
        }));
        jar.GetCookies(w!(""), &done)
    }
}

/// Send the settings tab `id` how many cookies each site has, after deleting those of `forget`.
pub fn cookies(id: usize, wv: &ICoreWebView2, forget: Option<String>) -> Res {
    unsafe {
        let jar = profile(wv)?.cast::<ICoreWebView2Profile5>()?.CookieManager()?;
        let me = jar.clone();
        let done = GetCookiesCompletedHandler::create(Box::new(move |err, list| {
            let (Ok(()), Some(list)) = (err, list) else { return Ok(()) };
            let mut n = 0;
            list.Count(&mut n)?;
            let mut sites = std::collections::BTreeMap::<String, u32>::new();
            for i in 0..n {
                let c = list.GetValueAtIndex(i)?;
                let site = read_str(|p| c.Domain(p)).trim_start_matches('.').to_string();
                if forget.as_ref() == Some(&site) {
                    me.DeleteCookie(&c)?;
                } else {
                    *sites.entry(site).or_default() += 1;
                }
            }
            tell(id, serde_json::json!({ "cookies": sites.into_iter().collect::<Vec<_>>() }));
            Ok(())
        }));
        jar.GetCookies(w!(""), &done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_of_a_page() {
        assert!(sent_to("mail.example.com", "mail.example.com") && sent_to(".example.com", "mail.example.com") && sent_to(".example.com", "example.com"));
        assert!(!sent_to("example.com", "mail.example.com") && !sent_to(".example.com", "badexample.com") && !sent_to(".mail.example.com", "example.com"));
    }

    #[test]
    fn only_allowed_calls_and_notifications_keep_a_tab_awake() {
        let g = |site: &str, kind, allow| Grant { site: site.into(), kind, allow };
        let all = [g("https://meet.example", 0, true), g("https://spam.example", 2, false), g("https://map.example", 3, true)];
        assert!(needed(&all, false, "https://meet.example/room?x=1"));
        assert!(!needed(&all, false, "http://meet.example/room"));
        assert!(!needed(&all, false, "https://spam.example/") && !needed(&all, false, "https://map.example/"));
        assert!(needed(&all, true, "https://other.example/") && !needed(&all, false, ""));
    }
}

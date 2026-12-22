//! Read-only calendar sync: Microsoft 365 (device-code OAuth, Microsoft Graph) and Apple iCloud
//! (CalDAV with an app-specific password).
//!
//! Rules this module keeps:
//!  - Nothing here ever writes to a calendar: Graph is asked for Calendars.Read only, and CalDAV
//!    sees PROPFIND and REPORT only.
//!  - Every URL is checked against the provider's host list before it is fetched, redirects too.
//!    A Microsoft bearer token is never sent through a redirect.
//!  - Credentials and the event cache live in a private folder (0700, files 0600, owner and mode
//!    checked on every read), not on the USB-visible storage.
//!  - All network work is on background threads. The pen never waits for HTTP.
//!
//! HTTPS is done by the Kindle's own `curl`, with its request on stdin so that no secret appears
//! in a process list.
use crate::date;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

pub const WORK: usize = 0; // Microsoft 365
pub const PERSONAL: usize = 1; // Apple iCloud
/// Not an account: public holidays worked out on the Kindle (holidays.rs).
pub const HOLIDAYS: usize = 2;
pub const PROVIDER_NAMES: [&str; 2] = ["Microsoft 365", "Apple iCloud"];

const MAX_BYTES: usize = 2 * 1024 * 1024;
const PERIOD: Duration = Duration::from_secs(15 * 60);
const DAYS_BACK: i64 = 14;
const DAYS_AHEAD: i64 = 90;
const MAX_EVENTS: usize = 2000;

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// Stable for the life of the event (a hash of the provider's id): names its notes.
    pub key: String,
    pub day: i32,
    /// Minutes past local midnight; -1 for an all-day event.
    pub start: i32,
    pub end: i32,
    pub title: String,
    pub source: usize,
    /// Which of the account's calendars it is from: a short id and the calendar's name.
    /// Empty for Microsoft, where only the main calendar is read.
    pub cal: String,
    pub cal_name: String,
}

impl Event {
    pub fn all_day(&self) -> bool {
        self.start < 0
    }
    fn to_json(&self) -> Value {
        json!({"key": self.key, "day": self.day, "start": self.start, "end": self.end, "title": self.title, "cal": self.cal, "calname": self.cal_name})
    }
    fn from_json(v: &Value, source: usize) -> Option<Event> {
        let key = v["key"].as_str()?.to_string();
        valid_key(&key).then_some(())?;
        Some(Event {
            key,
            day: v["day"].as_i64()? as i32,
            start: v["start"].as_i64()? as i32,
            end: v["end"].as_i64()? as i32,
            title: clean(v["title"].as_str()?),
            source,
            cal: v["cal"].as_str().filter(|c| valid_key(c)).unwrap_or("").to_string(),
            cal_name: clean(v["calname"].as_str().unwrap_or("")),
        })
    }
}

/// Keys become file names: lower-case letters, digits and '-' only.
pub fn valid_key(k: &str) -> bool {
    !k.is_empty() && k.len() <= 80 && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[derive(Default)]
struct Provider {
    busy: bool,
    last: Option<Instant>,
    status: String,
    events: Vec<Event>,
    /// Network failures in a row: the next try comes sooner than the usual period.
    offline: u32,
}

#[derive(Default)]
struct State {
    dir: Option<PathBuf>,
    /// Ids of the calendars the user has chosen not to see.
    hidden: std::collections::BTreeSet<String>,
    p: [Provider; 2],
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Goes up whenever a status line or the events change: the screen redraws when it sees a new one.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}
fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

// ---- private storage ----

fn owner_only(m: &std::fs::Metadata) -> bool {
    // SAFETY: geteuid only reads the process's ids.
    m.mode() & 0o077 == 0 && m.uid() == unsafe { libc::geteuid() }
}

fn root() -> Result<PathBuf, &'static str> {
    let p = state().lock().unwrap().dir.clone().ok_or("Private storage unavailable")?;
    let mut b = std::fs::DirBuilder::new();
    b.mode(0o700);
    match b.create(&p) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err("Private storage unavailable"),
    }
    let m = std::fs::symlink_metadata(&p).map_err(|_| "Private storage unavailable")?;
    if !m.is_dir() || !owner_only(&m) {
        return Err("Private storage permissions unsafe");
    }
    Ok(p)
}

fn filename(i: usize, cache: bool) -> String {
    format!("{}-{}.json", if i == WORK { "microsoft" } else { "icloud" }, if cache { "cache" } else { "auth" })
}

fn load(i: usize, cache: bool) -> Option<Value> {
    load_named(&filename(i, cache))
}

fn save(i: usize, cache: bool, v: &Value) -> Result<(), &'static str> {
    save_named(&filename(i, cache), v)
}

fn load_named(name: &str) -> Option<Value> {
    let p = root().ok()?.join(name);
    let m = std::fs::symlink_metadata(&p).ok()?;
    if !m.is_file() || !owner_only(&m) || m.len() > MAX_BYTES as u64 {
        return None;
    }
    serde_json::from_slice(&std::fs::read(&p).ok()?).ok()
}

fn save_named(name: &str, v: &Value) -> Result<(), &'static str> {
    let dir = root()?;
    let dest = dir.join(name);
    let tmp = dir.join(format!(".{name}-{}", std::process::id()));
    let bytes = serde_json::to_vec(v).map_err(|_| "Could not encode calendar data")?;
    if bytes.len() > MAX_BYTES {
        return Err("Calendar cache too large");
    }
    let _ = std::fs::remove_file(&tmp);
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &dest)
    };
    write().map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        "Could not write private data"
    })
}

// ---- the app's side ----

fn set_status(i: usize, s: &str) {
    state().lock().unwrap().p[i].status = s.to_string();
    changed();
}

/// Loads the cached events from `private_dir` and starts the background schedule.
pub fn init(private_dir: PathBuf, background: bool) {
    state().lock().unwrap().dir = Some(private_dir);
    let hidden = load_named(HIDDEN_FILE)
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().filter(|c| valid_key(c)).map(str::to_string)).collect()))
        .unwrap_or_default();
    state().lock().unwrap().hidden = hidden;
    for i in 0..2 {
        let events = load(i, true)
            .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|e| Event::from_json(e, i)).collect::<Vec<_>>()))
            .unwrap_or_default();
        let connected = load(i, false).is_some();
        let mut s = state().lock().unwrap();
        s.p[i].events = events;
        s.p[i].status = if connected { "Waiting to sync".into() } else { "Not connected".into() };
    }
    changed();
    if background {
        // One cheap thread decides when a sync is due; each sync runs on a thread of its own.
        thread::spawn(|| loop {
            for i in 0..2 {
                start(i, false);
            }
            thread::sleep(Duration::from_secs(20));
        });
    }
}

pub fn connected(i: usize) -> bool {
    load(i, false).is_some()
}

pub fn status(i: usize) -> String {
    state().lock().unwrap().p[i].status.clone()
}

const HIDDEN_FILE: &str = "hidden-calendars.json";

/// Every cached event of both accounts, without the calendars the user has hidden.
pub fn events() -> Vec<Event> {
    let s = state().lock().unwrap();
    s.p.iter().flat_map(|p| p.events.iter().filter(|e| !s.hidden.contains(&e.cal)).cloned()).collect()
}

/// Puts events in place as if a sync had fetched them (screenshots and tests; no network).
pub fn set_cached(i: usize, events: Vec<Event>) {
    state().lock().unwrap().p[i].events = events;
    changed();
}

/// One of an account's calendars, as the Calendars screen lists them.
#[derive(Clone, Debug, PartialEq)]
pub struct CalendarInfo {
    pub id: String,
    pub name: String,
    pub events: usize,
    pub shown: bool,
}

/// The calendars that have events in the synced period, by name.
pub fn calendars(i: usize) -> Vec<CalendarInfo> {
    let s = state().lock().unwrap();
    let mut out: Vec<CalendarInfo> = Vec::new();
    for e in s.p[i].events.iter().filter(|e| !e.cal.is_empty()) {
        match out.iter_mut().find(|c| c.id == e.cal) {
            Some(c) => c.events += 1,
            None => out.push(CalendarInfo { id: e.cal.clone(), name: e.cal_name.clone(), events: 1, shown: !s.hidden.contains(&e.cal) }),
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
    out
}

/// Shows or hides a calendar. Nothing is fetched again: its events are kept, just not shown.
pub fn toggle_calendar(id: &str) {
    if !valid_key(id) {
        return;
    }
    let list: Vec<String> = {
        let mut s = state().lock().unwrap();
        if !s.hidden.remove(id) {
            s.hidden.insert(id.to_string());
        }
        s.hidden.iter().cloned().collect()
    };
    if save_named(HIDDEN_FILE, &json!(list)).is_err() {
        note("could not save the list of hidden calendars");
    }
    changed();
}

fn valid_guid(s: &str) -> bool {
    s.len() == 36 && s.bytes().enumerate().all(|(i, b)| if [8, 13, 18, 23].contains(&i) { b == b'-' } else { b.is_ascii_hexdigit() })
}
fn printable(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| (32..127).contains(&b))
}

/// Saves an account and starts its first sync. Microsoft: `a` is the Entra application (client)
/// id, `b` the tenant id (may be empty). iCloud: `a` is the Apple Account email, `b` an
/// app-specific password.
pub fn configure(i: usize, a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    if i == WORK && (!valid_guid(a) || (!b.is_empty() && !valid_guid(b))) {
        set_status(i, "Enter valid Entra application and tenant IDs");
        return false;
    }
    if i == PERSONAL && (!printable(a, 160) || !a.contains('@') || !printable(b, 128)) {
        set_status(i, "Enter Apple email and app-specific password");
        return false;
    }
    if state().lock().unwrap().p[i].busy {
        set_status(i, "Connection already in progress");
        return false;
    }
    let v = if i == WORK {
        json!({"client": a, "tenant": if b.is_empty() { "organizations" } else { b }})
    } else {
        json!({"email": a, "password": b})
    };
    if save(i, false, &v).is_err() {
        set_status(i, "Private storage unavailable");
        return false;
    }
    // A changed account must not go on showing the old account's appointments.
    let _ = save(i, true, &json!([]));
    {
        let mut s = state().lock().unwrap();
        s.p[i].events.clear();
        s.p[i].last = None;
    }
    start(i, true);
    true
}

/// The accounts named in a `calendars.conf`: (Microsoft client id, tenant id) and (Apple email,
/// app-specific password), each present only when the file gives what that account needs.
/// Lines are `name = value`; blank lines and lines starting with '#' are skipped.
#[allow(clippy::type_complexity)]
pub fn parse_accounts(text: &str) -> (Option<(String, String)>, Option<(String, String)>) {
    let mut v: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, val)) = line.split_once('=') else { continue };
        // Editors like to add quotes, some of them curly.
        let val = val.trim().trim_matches(['"', '\'', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}']).trim();
        if !val.is_empty() {
            v.insert(k.trim().to_ascii_lowercase().replace('_', "-"), val.to_string());
        }
    }
    let get = |k: &str| v.get(k).cloned();
    let microsoft = get("microsoft-client-id").map(|c| (c, get("microsoft-tenant-id").unwrap_or_default()));
    let apple = get("apple-email").zip(get("apple-password"));
    (microsoft, apple)
}

/// Sets up the accounts a `calendars.conf` names, then deletes the file: it may hold a password
/// and sits on storage any computer can read over USB. Returns whether anything was set up.
pub fn import_file(path: &std::path::Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let (microsoft, apple) = parse_accounts(&text);
    let mut any = false;
    if let Some((client, tenant)) = microsoft {
        let ok = configure(WORK, &client, &tenant);
        eprintln!("planner: calendars.conf: Microsoft 365 {}", if ok { "accepted; sign in with the code on the Calendars screen" } else { "rejected: check the two IDs" });
        any = true;
    }
    if let Some((email, password)) = apple {
        let ok = configure(PERSONAL, &email, &password);
        eprintln!("planner: calendars.conf: Apple iCloud {}", if ok { "accepted" } else { "rejected: check the email and password" });
        any = true;
    }
    if !any {
        eprintln!("planner: calendars.conf names no complete account; left in place");
        return false;
    }
    match std::fs::remove_file(path) {
        Ok(()) => eprintln!("planner: calendars.conf imported and deleted"),
        Err(e) => eprintln!("planner: calendars.conf imported but could NOT be deleted ({e}): delete it yourself"),
    }
    true
}

/// Deletes the local credentials and cache. Does not revoke anything at the provider.
pub fn disconnect(i: usize) -> bool {
    let Ok(dir) = root() else { return false };
    let mut s = state().lock().unwrap();
    if s.p[i].busy {
        return false;
    }
    for cache in [false, true] {
        match std::fs::remove_file(dir.join(filename(i, cache))) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    s.p[i] = Provider { status: "Disconnected".into(), ..Default::default() };
    drop(s);
    changed();
    true
}

/// Sync now.
pub fn refresh() {
    for i in 0..2 {
        state().lock().unwrap().p[i].last = None;
        start(i, false);
    }
}

/// How long to leave between syncs: the usual period, or after network failures 30 s, then
/// doubling to 5 minutes. A Kindle's Wi-Fi is often still reconnecting when the planner starts
/// (it is off while the USB cable is in), and waiting a full period for it would look broken.
fn retry_after(offline: u32) -> Duration {
    match offline {
        0 => PERIOD,
        n => Duration::from_secs((30u64 << (n - 1).min(4)).min(300)),
    }
}

fn start(i: usize, interactive: bool) {
    let Some(cfg) = load(i, false) else { return };
    // Microsoft before its first sign-in has nothing to sync with. The schedule must not start
    // a run then: it would fail, and while it ran it would shut out the sign-in itself.
    if i == WORK && !interactive && text(&cfg, "refresh").is_empty() {
        let mut s = state().lock().unwrap();
        if !s.p[i].busy && s.p[i].status != NEEDS_SIGN_IN {
            s.p[i].status = NEEDS_SIGN_IN.into();
            drop(s);
            changed();
        }
        return;
    }
    {
        let mut s = state().lock().unwrap();
        let wait = retry_after(s.p[i].offline);
        if s.p[i].busy || (!interactive && s.p[i].last.is_some_and(|l| l.elapsed() < wait)) {
            return;
        }
        s.p[i].last = Some(Instant::now());
        s.p[i].busy = true;
        s.p[i].status = "Connecting...".into();
    }
    changed();
    thread::spawn(move || {
        let result = if i == WORK { microsoft(&cfg, interactive) } else { apple(&cfg) };
        // The cache is written before the lock is taken: nothing waits on the disk under it.
        let outcome: Result<Vec<Event>, &'static str> = result.and_then(|mut events| {
            events.truncate(MAX_EVENTS);
            save(i, true, &Value::Array(events.iter().map(Event::to_json).collect()))?;
            Ok(events)
        });
        let status = match &outcome {
            Ok(events) => format!("Synced {} events at {}", events.len(), date::hhmm(date::local_day_minute(date::now_epoch()).1)),
            Err(e) => e.to_string(),
        };
        note(&format!("{}: {status}", PROVIDER_NAMES[i]));
        {
            let mut s = state().lock().unwrap();
            let p = &mut s.p[i];
            p.busy = false;
            p.last = Some(Instant::now());
            // Only a missing network is retried early: a refused password is not hammered.
            p.offline = if status.starts_with("No network") { p.offline + 1 } else { 0 };
            p.status = if p.offline > 0 { format!("{status}; trying again shortly") } else { status };
            // A failed sync keeps the last good events.
            if let Ok(events) = outcome {
                p.events = events;
            }
        }
        changed();
    });
}

// ---- HTTPS ----

/// The host of an https URL with nothing unusual in it (no user, port, or control characters).
fn host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let h = rest.split('/').next()?;
    // iCloud writes its links with https's own port spelled out; any other port is refused.
    let h = h.strip_suffix(":443").unwrap_or(h);
    if h.is_empty() || h.contains(['@', ':', '?', '#']) || url.bytes().any(|b| b <= 32 || b == 127) {
        return None;
    }
    Some(h)
}

/// The scheme and host part of a URL, for the log: never its path or query.
fn shown_host(url: &str) -> String {
    url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/").chars().take(120).collect()
}

fn apple_host(h: &str) -> bool {
    h == "caldav.icloud.com"
        || h.strip_prefix('p')
            .and_then(|s| s.strip_suffix("-caldav.icloud.com"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn allowed(url: &str, i: usize) -> bool {
    host(url).is_some_and(|h| if i == WORK { matches!(h, "login.microsoftonline.com" | "graph.microsoft.com") } else { apple_host(h) })
}

struct Response {
    code: u16,
    body: Vec<u8>,
}

/// A curl config-file string.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t"))
}

fn block_sigpipe() {
    // curl closing its stdin early must not end the whole app with SIGPIPE.
    // SAFETY: the set is initialised by sigemptyset before use; this only changes this thread's mask.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGPIPE);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

fn request(i: usize, method: &str, url: &str, headers: &[String], body: &str, auth: Option<(&str, &str)>) -> Result<Response, &'static str> {
    block_sigpipe();
    let mut url = url.to_string();
    for _ in 0..4 {
        if !allowed(&url, i) {
            note(&format!("{}: refused to contact an unexpected server: {}", PROVIDER_NAMES[i], shown_host(&url)));
            return Err("Unexpected calendar server (see planner.log)");
        }
        let mut config = format!("url = {}\nrequest = {}\n", quote(&url), quote(method));
        for h in headers {
            config.push_str(&format!("header = {}\n", quote(h)));
        }
        if let Some((u, p)) = auth {
            config.push_str(&format!("user = {}\nbasic\n", quote(&format!("{u}:{p}"))));
        }
        if !body.is_empty() {
            config.push_str(&format!("data-binary = {}\n", quote(body)));
        }
        let mut child = Command::new("curl")
            .args(["-q", "--silent", "--show-error", "--proto", "=https", "--connect-timeout", "12", "--max-time", "40"])
            .args(["--max-filesize", "2097152", "--noproxy", "*", "--write-out", "\n%{http_code}\n%{redirect_url}", "--config", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                note(&format!("could not start curl: {e}"));
                "HTTPS unavailable: curl did not start (see planner.log)"
            })?;
        if child.stdin.take().ok_or("HTTPS input unavailable")?.write_all(config.as_bytes()).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("HTTPS input failed");
        }
        let mut out = Vec::new();
        let read = child.stdout.take().ok_or("HTTPS output unavailable")?.take((MAX_BYTES + 2048) as u64).read_to_end(&mut out);
        if read.is_err() || out.len() >= MAX_BYTES + 2048 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Calendar response too large");
        }
        // curl's own complaint (--show-error): a line or two, never the request, so no secret.
        let mut complaint = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.by_ref().take(600).read_to_string(&mut complaint);
        }
        let status = child.wait();
        if !status.as_ref().is_ok_and(|s| s.success()) {
            let code = status.ok().and_then(|s| s.code()).map_or("none".to_string(), |c| c.to_string());
            note(&format!("curl failed (exit {code}) for {}: {}", host(&url).unwrap_or("?"), complaint.trim()));
            return Err(match code.as_str() {
                "6" => "No network: could not look up the calendar server (is Wi-Fi on?)",
                "7" | "28" => "No network: could not reach the calendar server",
                "35" | "51" | "58" | "60" | "77" => "Secure connection failed (see planner.log)",
                _ => "Network request failed (see planner.log)",
            });
        }
        // --write-out appended "\n<status>\n<redirect url>" after the body.
        let a = out.iter().rposition(|&b| b == b'\n').ok_or("Invalid HTTPS response")?;
        let b = out[..a].iter().rposition(|&b| b == b'\n').ok_or("Invalid HTTPS response")?;
        let code = std::str::from_utf8(&out[b + 1..a]).ok().and_then(|s| s.parse::<u16>().ok()).ok_or("Invalid HTTPS status")?;
        let redirect = String::from_utf8_lossy(&out[a + 1..]).to_string();
        out.truncate(b);
        // Only iCloud is followed (it sends accounts to their pNN-caldav host), and the next
        // turn of the loop checks that host again.
        if i == PERSONAL && matches!(code, 301 | 302 | 307 | 308) && !redirect.is_empty() {
            url = redirect;
            continue;
        }
        return Ok(Response { code, body: out });
    }
    Err("Calendar redirect limit")
}

/// A line in planner.log about a sync problem. Never given a token, password or request body.
fn note(msg: &str) {
    let short: String = msg.chars().map(|c| if c.is_control() { ' ' } else { c }).take(500).collect();
    eprintln!("planner: sync: {short}");
}

/// What Microsoft said went wrong: its error code and explanation (which hold no secrets).
fn microsoft_error(step: &str, code: u16, v: &Value) {
    note(&format!("Microsoft {step}: HTTP {code}: {}: {}", text(v, "error"), text(v, "error_description")));
}

fn form(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

// ---- times ----

/// A UTC time as "2026-12-21T09:00:00Z", or as iCalendar's "20261221T090000Z".
fn utc(epoch: i64, basic: bool) -> String {
    let (y, m, d) = date::to_ymd(epoch.div_euclid(86400) as i32);
    let s = epoch.rem_euclid(86400);
    let (hh, mm, ss) = (s / 3600, s / 60 % 60, s % 60);
    if basic {
        format!("{y:04}{m:02}{d:02}T{hh:02}{mm:02}{ss:02}Z")
    } else {
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
    }
}

/// A date-time's fields: (day number, minutes past midnight), as written, in no time zone.
/// `basic` is iCalendar's 20261221T090000; otherwise 2026-12-21T09:00:00.
fn fields(s: &str, basic: bool) -> Option<(i32, i32)> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i32>().ok();
    let (y, m, d) = if basic { (n(0, 4)?, n(4, 6)?, n(6, 8)?) } else { (n(0, 4)?, n(5, 7)?, n(8, 10)?) };
    let (hh, mm) = if basic { (n(9, 11).unwrap_or(0), n(11, 13).unwrap_or(0)) } else { (n(11, 13).unwrap_or(0), n(14, 16).unwrap_or(0)) };
    if !(1970..=2199).contains(&y) || !(1..=12).contains(&m) || d < 1 || d > date::days_in_month(y, m) || !(0..24).contains(&hh) || !(0..60).contains(&mm) {
        return None;
    }
    Some((date::from_ymd(y, m, d), hh * 60 + mm))
}

/// A UTC (day, minute) as the Kindle's local (day, minute).
fn to_local((day, minute): (i32, i32)) -> (i32, i32) {
    date::local_day_minute(day as i64 * 86400 + minute as i64 * 60)
}

fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(120).collect::<String>().trim().to_string()
}

fn key_for(prefix: &str, id: &str) -> String {
    let hex: String = Sha256::digest(id.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("{prefix}-{hex}")
}

/// A timed event from local start and end; shown on its start day.
fn timed(source: usize, key: String, start: (i32, i32), end: Option<(i32, i32)>, title: &str) -> Event {
    let end_min = match end {
        Some((d, m)) if d == start.0 && m > start.1 => m,
        Some((d, _)) if d > start.0 => 24 * 60,
        _ => (start.1 + 60).min(24 * 60),
    };
    Event { key, day: start.0, start: start.1, end: end_min, title: clean(title), source, cal: String::new(), cal_name: String::new() }
}

/// An all-day event on each of its days (`end` is the day after the last, as calendars give it).
fn all_day(source: usize, key: &str, start: i32, end: Option<i32>, title: &str, out: &mut Vec<Event>) {
    let last = end.map_or(start, |e| (e - 1).max(start)).min(start + 30);
    for day in start..=last {
        out.push(Event { key: key.to_string(), day, start: -1, end: -1, title: clean(title), source, cal: String::new(), cal_name: String::new() });
    }
}

// ---- Microsoft 365 ----

const NEEDS_SIGN_IN: &str = "Sign-in not finished: tap Reconnect";
const SCOPES: &str = "https://graph.microsoft.com/Calendars.Read offline_access";

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn post(url: &str, body: &str) -> Result<(u16, Value), &'static str> {
    let r = request(WORK, "POST", url, &["Content-Type: application/x-www-form-urlencoded".into()], body, None)?;
    Ok((r.code, serde_json::from_slice(&r.body).map_err(|_| "Invalid Microsoft response")?))
}

fn microsoft(cfg: &Value, interactive: bool) -> Result<Vec<Event>, &'static str> {
    let client = text(cfg, "client");
    if !valid_guid(client) {
        return Err("Invalid Entra client ID");
    }
    let tenant = match text(cfg, "tenant") {
        "" => "organizations",
        t => t,
    };
    if tenant != "organizations" && !valid_guid(tenant) {
        return Err("Invalid Entra tenant ID");
    }
    let auth = format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0");
    let token_url = format!("{auth}/token");
    let refresh = text(cfg, "refresh");
    let mut token = Value::Null;
    if !refresh.is_empty() {
        let body = format!("client_id={}&grant_type=refresh_token&refresh_token={}&scope={}", form(client), form(refresh), form(SCOPES));
        let (code, t) = post(&token_url, &body)?;
        if code != 200 {
            microsoft_error("token refresh", code, &t);
            return Err("Microsoft sign-in expired or denied; reconnect");
        }
        token = t;
    } else if interactive {
        let (code, d) = post(&format!("{auth}/devicecode"), &format!("client_id={}&scope={}", form(client), form(SCOPES)))?;
        if code != 200 {
            microsoft_error("device code request", code, &d);
            return Err("Microsoft refused the app or tenant ID (see planner.log)");
        }
        let (device, user) = (text(&d, "device_code"), text(&d, "user_code"));
        if !printable(user, 32) || device.is_empty() {
            return Err("Invalid Microsoft device code");
        }
        set_status(WORK, &format!("Go to microsoft.com/devicelogin and enter {user}"));
        let mut interval = d["interval"].as_u64().unwrap_or(5).clamp(5, 30);
        let limit = d["expires_in"].as_u64().unwrap_or(600).clamp(1, 900);
        let begin = Instant::now();
        while begin.elapsed().as_secs() < limit {
            thread::sleep(Duration::from_secs(interval));
            let body = format!(
                "client_id={}&grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code&device_code={}",
                form(client),
                form(device)
            );
            let (code, t) = post(&token_url, &body)?;
            if code == 200 {
                token = t;
                break;
            }
            match text(&t, "error") {
                "authorization_pending" => {}
                "slow_down" => interval = (interval + 5).min(60),
                _ => {
                    microsoft_error("sign-in", code, &t);
                    return Err("Microsoft sign-in denied or expired (see planner.log)");
                }
            }
        }
    } else {
        return Err("Connect Microsoft 365 to sign in");
    }
    let access = text(&token, "access_token");
    if access.is_empty() || access.contains(['\r', '\n']) {
        return Err("Microsoft authorization incomplete");
    }
    let next = text(&token, "refresh_token");
    if !next.is_empty() {
        save(WORK, false, &json!({"client": client, "tenant": tenant, "refresh": next}))?;
    }
    set_status(WORK, "Reading calendar...");
    let now = date::now_epoch();
    let mut url = format!(
        "https://graph.microsoft.com/v1.0/me/calendarView?startDateTime={}&endDateTime={}&%24top=100&%24select=id,subject,start,end,isAllDay,isCancelled",
        form(&utc(now - DAYS_BACK * 86400, false)),
        form(&utc(now + DAYS_AHEAD * 86400, false))
    );
    let mut events = Vec::new();
    for _ in 0..40 {
        // The next-page link comes from the server: it gets the token only if it is Graph's.
        if host(&url) != Some("graph.microsoft.com") {
            return Err("Invalid Microsoft page URL");
        }
        let headers = [format!("Authorization: Bearer {access}"), "Prefer: outlook.timezone=\"UTC\"".into(), "Prefer: IdType=\"ImmutableId\"".into()];
        let r = request(WORK, "GET", &url, &headers, "", None)?;
        if r.code != 200 {
            let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
            note(&format!("Microsoft calendar read: HTTP {}: {}: {}", r.code, text(&v["error"], "code"), text(&v["error"], "message")));
            return Err("Microsoft calendar read failed; check consent (see planner.log)");
        }
        let v: Value = serde_json::from_slice(&r.body).map_err(|_| "Invalid Microsoft response")?;
        for e in v["value"].as_array().ok_or("Invalid Microsoft calendar response")? {
            graph_event(e, &mut events);
        }
        match text(&v, "@odata.nextLink") {
            "" => return Ok(events),
            n => url = n.into(),
        }
    }
    Err("Microsoft calendar has too many result pages")
}

fn graph_event(v: &Value, out: &mut Vec<Event>) {
    if v["isCancelled"].as_bool() == Some(true) {
        return;
    }
    let (Some(id), Some(start)) = (v["id"].as_str(), v["start"]["dateTime"].as_str().and_then(|s| fields(s, false))) else { return };
    let end = v["end"]["dateTime"].as_str().and_then(|s| fields(s, false));
    let title = v["subject"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or("Meeting");
    let key = key_for("ms", id);
    if v["isAllDay"].as_bool().unwrap_or(false) {
        // An all-day event's dates are the days themselves: no zone to convert.
        all_day(WORK, &key, start.0, end.map(|e| e.0), title, out);
    } else if v["start"]["timeZone"].as_str() == Some("UTC") {
        out.push(timed(WORK, key, to_local(start), end.map(to_local), title));
    }
}

// ---- Apple iCloud (CalDAV) ----

const DAV: &str = "DAV:";
const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";

fn href(base: &str, text: &str) -> Result<String, &'static str> {
    let u = if text.starts_with("https://") {
        text.to_string()
    } else if text.starts_with('/') {
        format!("https://{}{}", host(base).ok_or("Invalid CalDAV base")?, text)
    } else {
        return Err("Invalid CalDAV URL");
    };
    if !allowed(&u, PERSONAL) {
        note(&format!("iCloud pointed at an unexpected server: {}", shown_host(&u)));
        return Err("Unexpected iCloud server (see planner.log)");
    }
    Ok(u)
}

fn xml(s: &str) -> Result<roxmltree::Document<'_>, &'static str> {
    roxmltree::Document::parse(s).map_err(|_| "Invalid CalDAV XML")
}

fn dav(url: &str, method: &str, depth: &str, body: &str, email: &str, password: &str) -> Result<String, &'static str> {
    let headers = ["Content-Type: application/xml; charset=utf-8".to_string(), format!("Depth: {depth}")];
    let r = request(PERSONAL, method, url, &headers, body, Some((email, password)))?;
    match r.code {
        200 | 207 => String::from_utf8(r.body).map_err(|_| "Invalid iCloud response"),
        401 | 403 => {
            note(&format!("iCloud {method}: HTTP {}", r.code));
            Err("iCloud refused the email or app-specific password")
        }
        code => {
            note(&format!("iCloud {method} at {}: HTTP {code}", host(url).unwrap_or("?")));
            Err("iCloud calendar read failed (see planner.log)")
        }
    }
}

/// The href inside the first `name` element.
fn child_href(doc: &roxmltree::Document, ns: &str, name: &str) -> Option<String> {
    doc.descendants().find(|n| n.has_tag_name((ns, name)))?.descendants().find(|n| n.has_tag_name((DAV, "href")))?.text().map(str::to_string)
}

fn apple(cfg: &Value) -> Result<Vec<Event>, &'static str> {
    let (email, password) = (text(cfg, "email"), text(cfg, "password"));
    let base = "https://caldav.icloud.com/";
    let s = dav(base, "PROPFIND", "0", r#"<D:propfind xmlns:D="DAV:"><D:prop><D:current-user-principal/></D:prop></D:propfind>"#, email, password)?;
    let principal = href(base, &child_href(&xml(&s)?, DAV, "current-user-principal").ok_or("iCloud principal not found")?)?;
    let s = dav(
        &principal,
        "PROPFIND",
        "0",
        r#"<D:propfind xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><C:calendar-home-set/></D:prop></D:propfind>"#,
        email,
        password,
    )?;
    let home = href(&principal, &child_href(&xml(&s)?, CALDAV, "calendar-home-set").ok_or("iCloud calendar home not found")?)?;
    let s = dav(&home, "PROPFIND", "1", r#"<D:propfind xmlns:D="DAV:"><D:prop><D:resourcetype/><D:displayname/></D:prop></D:propfind>"#, email, password)?;
    let doc = xml(&s)?;
    let mut calendars = Vec::new();
    for response in doc.descendants().filter(|n| n.has_tag_name((DAV, "response"))) {
        if response.descendants().any(|n| n.has_tag_name((CALDAV, "calendar"))) {
            if let Some(path) = response.children().find(|n| n.has_tag_name((DAV, "href"))).and_then(|n| n.text()) {
                let name = response.descendants().find(|n| n.has_tag_name((DAV, "displayname"))).and_then(|n| n.text()).unwrap_or("(unnamed)");
                calendars.push((href(&home, path)?, clean(name)));
            }
        }
    }
    if calendars.is_empty() {
        return Err("No iCloud calendars found");
    }
    if calendars.len() > 32 {
        return Err("Too many iCloud calendars");
    }
    set_status(PERSONAL, "Reading calendars...");
    let now = date::now_epoch();
    let (start, end) = (utc(now - DAYS_BACK * 86400, true), utc(now + DAYS_AHEAD * 86400, true));
    // <C:expand> asks the server to work out repeating events: each occurrence comes back as its own event.
    let query = format!(
        r#"<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><C:calendar-data><C:expand start="{start}" end="{end}"/></C:calendar-data></D:prop><C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT"><C:time-range start="{start}" end="{end}"/></C:comp-filter></C:comp-filter></C:filter></C:calendar-query>"#
    );
    let mut out = Vec::new();
    for (cal, name) in calendars {
        // A collection that takes no events (reminders) answers with an error: skip it.
        let Ok(body) = dav(&cal, "REPORT", "1", &query, email, password) else {
            note(&format!("iCloud calendar \"{name}\": could not be read, skipped"));
            continue;
        };
        let before = out.len();
        let doc = xml(&body)?;
        for n in doc.descendants().filter(|n| n.has_tag_name((CALDAV, "calendar-data"))) {
            if let Some(t) = n.text() {
                ics_events(t, &cal, &mut out);
            }
        }
        let id = key_for("c", &cal);
        for e in &mut out[before..] {
            e.cal = id.clone();
            e.cal_name = name.clone();
        }
        // Which calendars the events came from (names and counts only, never an event's title).
        note(&format!("iCloud calendar \"{name}\": {} events", out.len() - before));
    }
    Ok(out)
}

fn unescape_ical(s: &str) -> String {
    s.replace("\\n", " ").replace("\\N", " ").replace("\\,", ",").replace("\\;", ";").replace("\\\\", "\\")
}

/// A DTSTART or DTEND: an all-day date gives (day, None), a time gives (day, Some(minute)),
/// local. UTC times are converted; a time with a TZID or no zone is taken as the Kindle's own
/// local time, which is right whenever the event was made in the zone the Kindle is set to.
fn ics_time(params: &str, value: &str) -> Option<(i32, Option<i32>)> {
    let f = fields(value, true)?;
    if params.contains("VALUE=DATE") && !params.contains("VALUE=DATE-TIME") || value.len() == 8 {
        return Some((f.0, None));
    }
    let local = if value.ends_with('Z') { to_local(f) } else { f };
    Some((local.0, Some(local.1)))
}

fn ics_events(s: &str, calendar: &str, out: &mut Vec<Event>) {
    // Long lines are folded: a line starting with a space continues the one before.
    let mut lines = Vec::<String>::new();
    for l in s.replace("\r\n", "\n").lines() {
        match (l.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => lines.push(l.to_string()),
        }
    }
    #[derive(Default)]
    struct Ev {
        uid: String,
        rid: String,
        summary: String,
        start: Option<(i32, Option<i32>)>,
        end: Option<(i32, Option<i32>)>,
        cancelled: bool,
    }
    let mut cur: Option<Ev> = None;
    for l in lines {
        if l == "BEGIN:VEVENT" {
            cur = Some(Ev::default());
            continue;
        }
        if l == "END:VEVENT" {
            if let Some(e) = cur.take() {
                let Some((day, minute)) = e.start else { continue };
                if e.cancelled || e.uid.is_empty() {
                    continue;
                }
                let title = if e.summary.trim().is_empty() { "Event" } else { &e.summary };
                // Each occurrence of a repeating event has the same UID and its own RECURRENCE-ID.
                let key = key_for("ic", &format!("{calendar}|{}|{}", e.uid, e.rid));
                match minute {
                    None => all_day(PERSONAL, &key, day, e.end.map(|x| x.0), title, out),
                    Some(m) => out.push(timed(PERSONAL, key, (day, m), e.end.and_then(|(d, m)| Some((d, m?))), title)),
                }
            }
            continue;
        }
        let Some(e) = cur.as_mut() else { continue };
        let Some((k, v)) = l.split_once(':') else { continue };
        let (name, params) = k.split_once(';').unwrap_or((k, ""));
        match name {
            "UID" => e.uid = v.into(),
            "RECURRENCE-ID" => e.rid = v.into(),
            "SUMMARY" => e.summary = unescape_ical(v),
            "STATUS" => e.cancelled = v == "CANCELLED",
            "DTSTART" => e.start = ics_time(params, v),
            "DTEND" => e.end = ics_time(params, v),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_providers_hosts() {
        assert!(allowed("https://p12-caldav.icloud.com/123", PERSONAL));
        assert!(allowed("https://caldav.icloud.com/", PERSONAL));
        assert!(!allowed("https://caldav.icloud.com.evil.org/", PERSONAL));
        assert!(!allowed("https://pxx-caldav.icloud.com/", PERSONAL));
        assert!(!allowed("http://caldav.icloud.com/", PERSONAL));
        assert!(allowed("https://graph.microsoft.com/v1.0/me", WORK));
        assert!(!allowed("https://graph.microsoft.com@evil.org/", WORK));
        assert!(!allowed("https://graph.microsoft.com:8443/", WORK));
        // iCloud's own links name port 443
        assert!(allowed("https://p42-caldav.icloud.com:443/123/calendars/", PERSONAL));
        assert!(!allowed("https://p42-caldav.icloud.com:8443/123/", PERSONAL));
        assert!(!allowed("https://evil.org:443@p42-caldav.icloud.com/", PERSONAL));
        assert_eq!(host("https://p42-caldav.icloud.com:443/1/"), Some("p42-caldav.icloud.com"));
        assert_eq!(shown_host("https://example.org:444/secret/path?x=1"), "https://example.org:444");
        assert!(!allowed("https://caldav.icloud.com/", WORK));
    }

    #[test]
    fn retries_come_sooner_when_offline() {
        assert_eq!(retry_after(0), PERIOD);
        assert_eq!(retry_after(1).as_secs(), 30);
        assert_eq!(retry_after(2).as_secs(), 60);
        assert_eq!(retry_after(4).as_secs(), 240);
        assert_eq!(retry_after(5).as_secs(), 300);
        assert_eq!(retry_after(60).as_secs(), 300);
    }

    #[test]
    fn input_checks() {
        assert!(valid_guid("11111111-2222-3333-4444-555555555555"));
        assert!(!valid_guid("11111111222233334444555555555555"));
        assert_eq!(form("a b&"), "a%20b%26");
        assert!(valid_key("ms-0123abcd") && !valid_key("../x") && !valid_key("A"));
        assert_eq!(utc(1798534800, false), "2026-12-29T09:00:00Z");
        assert_eq!(utc(1798534800, true), "20261229T090000Z");
    }

    #[test]
    fn graph_events() {
        let mut out = Vec::new();
        graph_event(
            &json!({"id": "A", "subject": "Offsite", "isAllDay": true,
                "start": {"dateTime": "2026-12-21T00:00:00.0000000", "timeZone": "UTC"},
                "end": {"dateTime": "2026-12-23T00:00:00.0000000", "timeZone": "UTC"}}),
            &mut out,
        );
        assert_eq!(out.len(), 2, "two days");
        assert_eq!(out[0].day, date::from_ymd(2026, 12, 21));
        assert_eq!(out[1].day, date::from_ymd(2026, 12, 22));
        assert!(out[0].all_day() && out[0].key == out[1].key && valid_key(&out[0].key));

        out.clear();
        graph_event(&json!({"id": "B", "subject": "Gone", "isCancelled": true, "start": {"dateTime": "2026-12-21T09:00:00", "timeZone": "UTC"}}), &mut out);
        graph_event(&json!({"id": "C", "subject": "Zoned", "start": {"dateTime": "2026-12-21T09:00:00", "timeZone": "Pacific Standard Time"}}), &mut out);
        assert!(out.is_empty(), "cancelled, and a time we did not ask for in UTC");

        graph_event(
            &json!({"id": "D", "subject": " ", "start": {"dateTime": "2026-12-21T09:00:00", "timeZone": "UTC"}, "end": {"dateTime": "2026-12-21T09:30:00", "timeZone": "UTC"}}),
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "Meeting");
        assert_eq!(out[0].end - out[0].start, 30);
    }

    #[test]
    fn ical_events() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:one\r\nDTSTART;VALUE=DATE:20261221\r\nDTEND;VALUE=DATE:20261222\r\nSUMMARY:Hello\\,\r\n  world\r\nEND:VEVENT\r\n\
                   BEGIN:VEVENT\r\nUID:two\r\nDTSTART;TZID=Europe/Paris:20261221T140000\r\nDTEND;TZID=Europe/Paris:20261221T153000\r\nSUMMARY:Dentist\r\nEND:VEVENT\r\n\
                   BEGIN:VEVENT\r\nUID:three\r\nSTATUS:CANCELLED\r\nDTSTART:20261221T100000Z\r\nEND:VEVENT\r\nEND:VCALENDAR";
        let mut out = Vec::new();
        ics_events(ics, "https://p01-caldav.icloud.com/1/calendars/home/", &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].title, "Hello, world");
        assert!(out[0].all_day());
        assert_eq!(out[0].day, date::from_ymd(2026, 12, 21));
        assert_eq!((out[1].start, out[1].end), (14 * 60, 15 * 60 + 30));
        assert_eq!(out[1].source, PERSONAL);
        assert_ne!(out[0].key, out[1].key);
    }

    #[test]
    fn accounts_file() {
        let (ms, apple) = parse_accounts(
            "# my calendars\r\nmicrosoft-client-id = 11111111-2222-3333-4444-555555555555\r\nMicrosoft_Tenant_ID=\"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\"\r\n\r\napple-email = me@example.com\napple-password = \u{201c}abcd-efgh-ijkl-mnop\u{201d}\n",
        );
        assert_eq!(ms, Some(("11111111-2222-3333-4444-555555555555".into(), "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into())));
        assert_eq!(apple, Some(("me@example.com".into(), "abcd-efgh-ijkl-mnop".into())));
        // the tenant is optional; an Apple email without its password is not an account
        let (ms, apple) = parse_accounts("microsoft-client-id=11111111-2222-3333-4444-555555555555\napple-email=me@example.com\napple-password=\n");
        assert_eq!(ms, Some(("11111111-2222-3333-4444-555555555555".into(), String::new())));
        assert_eq!(apple, None);
        assert_eq!(parse_accounts("nothing here"), (None, None));
    }

    #[test]
    fn hiding_a_calendar_hides_its_events() {
        let ev = |key: &str, cal: &str, name: &str| Event { key: key.into(), day: 1, start: 0, end: 60, title: "t".into(), source: PERSONAL, cal: cal.into(), cal_name: name.into() };
        set_cached(PERSONAL, vec![ev("ic-1", "c-aa", "Home"), ev("ic-2", "c-aa", "Home"), ev("ic-3", "c-bb", "Spam")]);
        let list = calendars(PERSONAL);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].name.as_str(), list[0].events, list[0].shown), ("Home", 2, true));
        toggle_calendar("c-bb");
        assert!(events().iter().all(|e| e.cal != "c-bb"));
        assert_eq!(events().iter().filter(|e| e.cal == "c-aa").count(), 2);
        assert!(!calendars(PERSONAL)[1].shown, "still listed, so it can be shown again");
        toggle_calendar("c-bb");
        assert_eq!(events().iter().filter(|e| e.source == PERSONAL).count(), 3);
        set_cached(PERSONAL, Vec::new());
    }

    #[test]
    fn old_cache_entries_still_read() {
        let e = Event::from_json(&json!({"key": "ic-00ff", "day": 1, "start": 0, "end": 60, "title": "x"}), PERSONAL).unwrap();
        assert_eq!((e.cal.as_str(), e.cal_name.as_str()), ("", ""));
    }

    #[test]
    fn cache_round_trip() {
        let e = Event { key: "ic-00ff".into(), day: 20000, start: 540, end: 600, title: "Coffee".into(), source: PERSONAL, cal: "c-12ab".into(), cal_name: "Home".into() };
        assert_eq!(Event::from_json(&e.to_json(), PERSONAL), Some(e));
        assert_eq!(Event::from_json(&json!({"key": "../etc", "day": 1, "start": 0, "end": 1, "title": "x"}), WORK), None);
    }
}

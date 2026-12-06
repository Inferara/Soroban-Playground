//! Anonymous usage counts, for reporting how the IDE is used: how many builds, tests, Scout
//! runs, contract interface reads, AI requests, MCP commands and the AI assistant's own
//! commands there were each day (UTC), and how they ended, plus sign-ins and how many
//! different users were signed in each day. Nothing about who: no addresses, keys or user ids,
//! just numbers. (To count different users, the server keeps salted hashes of today's login ids
//! in memory, with a salt it makes at start and never shows; only their number is reported.)
//!
//! The counts live in memory, so they start again from zero when the server restarts, unless
//! `STATS_FILE` names a file to keep them in: it is read at start, and written every minute
//! when something changed and once more when the server stops. The file holds what
//! `/api/stats` answers, nothing else, so someone who was already counted today counts again
//! after a restart.
//!
//! `GET /api/stats` gives the counts to a caller with `Authorization: Bearer <STATS_TOKEN>`;
//! without a STATS_TOKEN set the endpoint isn't there (404). The portal's admins see them at
//! /admin/stats (routes/admin_stats.rs).

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use actix_web::{get, HttpRequest, HttpResponse};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    Build,
    Test,
    Scout,
    Interface,
    AiRequest,
    /// A build, test or audit an MCP client asked for.
    McpCommand,
    /// A build, test or audit the AI assistant ran as one of its tools (part of an AiRequest).
    AiCommand,
    /// A sign-in through the portal that came back to the IDE.
    SignIn,
    /// Only for this module's tests, so they don't share counts with the others.
    #[cfg(test)]
    Probe,
}

impl Event {
    /// All of them, in the order reports show them.
    pub const ALL: &'static [Event] = &[
        Event::Build,
        Event::Test,
        Event::Scout,
        Event::Interface,
        Event::AiRequest,
        Event::AiCommand,
        Event::McpCommand,
        Event::SignIn,
        #[cfg(test)]
        Event::Probe,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Event::Build => "build",
            Event::Test => "test",
            Event::Scout => "scout",
            Event::Interface => "interface",
            Event::AiRequest => "ai_request",
            Event::McpCommand => "mcp_command",
            Event::AiCommand => "ai_command",
            Event::SignIn => "sign_in",
            #[cfg(test)]
            Event::Probe => "probe",
        }
    }
}

/// How it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It ran and succeeded.
    Ok,
    /// It ran and failed (a build error, a failing test, an error answer).
    Failed,
    /// It was refused before it ran: a limit, a full queue, a feature that isn't set up.
    Refused,
    /// The request itself was invalid (missing or malformed fields, files the sandbox won't
    /// take, an unknown workspace or key), so nothing ran.
    Invalid,
    /// The user went away before it finished.
    Abandoned,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counts {
    pub ok: u64,
    pub failed: u64,
    pub refused: u64,
    pub invalid: u64,
    pub abandoned: u64,
}

impl Counts {
    fn add(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Ok => self.ok += 1,
            Outcome::Failed => self.failed += 1,
            Outcome::Refused => self.refused += 1,
            Outcome::Invalid => self.invalid += 1,
            Outcome::Abandoned => self.abandoned += 1,
        }
    }

    pub fn total(&self) -> u64 {
        self.ok + self.failed + self.refused + self.invalid + self.abandoned
    }

    pub fn plus(self, other: Counts) -> Counts {
        Counts {
            ok: self.ok + other.ok,
            failed: self.failed + other.failed,
            refused: self.refused + other.refused,
            invalid: self.invalid + other.invalid,
            abandoned: self.abandoned + other.abandoned,
        }
    }
}

/// How many days are kept, newest first.
const DAYS_KEPT: usize = 400;

#[derive(Default)]
struct Store {
    /// day (days since 1970-01-01, UTC) -> event -> counts
    days: BTreeMap<i64, BTreeMap<Event, Counts>>,
    /// day -> how many different users were signed in
    users: BTreeMap<i64, u64>,
    /// the salted hashes of the users seen on `users_day` (today), to count each once
    users_seen: HashSet<[u8; 32]>,
    users_day: i64,
    /// when the counts read from STATS_FILE started
    since: Option<u64>,
    /// something was counted since STATS_FILE was last written
    changed: bool,
}

impl Store {
    fn record(&mut self, day: i64, event: Event, outcome: Outcome) {
        self.changed = true;
        self.days.entry(day).or_default().entry(event).or_default().add(outcome);
        while self.days.len() > DAYS_KEPT {
            let oldest = *self.days.keys().next().unwrap();
            self.days.remove(&oldest);
        }
    }

    fn record_user(&mut self, day: i64, user: [u8; 32]) {
        if day != self.users_day {
            self.users_seen.clear();
            self.users_day = day;
        }
        if self.users_seen.insert(user) {
            self.changed = true;
            *self.users.entry(day).or_default() += 1;
        }
        while self.users.len() > DAYS_KEPT {
            let oldest = *self.users.keys().next().unwrap();
            self.users.remove(&oldest);
        }
    }
}

static STORE: Lazy<Mutex<Store>> = Lazy::new(Mutex::default);
static USER_SALT: Lazy<String> = Lazy::new(|| uuid::Uuid::new_v4().simple().to_string());
static STARTED: Lazy<u64> = Lazy::new(now_secs);

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// One event in progress: counted once, with the outcome `finish` gives it, or as abandoned if
/// it is dropped first (the user went away, so the code waiting for it never got further).
pub struct Pending {
    event: Event,
    done: bool,
}

impl Pending {
    pub fn new(event: Event) -> Self {
        Pending { event, done: false }
    }

    pub fn finish(mut self, outcome: Outcome) {
        self.done = true;
        record(self.event, outcome);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.done {
            record(self.event, Outcome::Abandoned);
        }
    }
}

/// Counts one event.
pub fn record(event: Event, outcome: Outcome) {
    Lazy::force(&STARTED);
    let day = (now_secs() / 86_400) as i64;
    if let Ok(mut store) = STORE.lock() {
        store.record(day, event, outcome);
    }
}

/// Counts a signed-in user for today, once per day.
pub fn record_user(login_id: i64) {
    Lazy::force(&STARTED);
    let day = (now_secs() / 86_400) as i64;
    let hash: [u8; 32] = Sha256::digest(format!("{}:{login_id}", *USER_SALT).as_bytes()).into();
    if let Ok(mut store) = STORE.lock() {
        store.record_user(day, hash);
    }
}

fn date(day: i64) -> String {
    let (year, month, day) = crate::ai_limits::civil_from_days(day);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The day a `YYYY-MM-DD` date names.
fn day_of(text: &str) -> Option<i64> {
    let mut parts = text.splitn(3, '-');
    let (year, month, day) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let found = crate::ai_limits::days_from_civil(year, month, day);
    // Not the 31st of a short month, and written the one way.
    (date(found) == text).then_some(found)
}

fn timestamp(secs: u64) -> String {
    let (day, secs) = (secs / 86_400, secs % 86_400);
    format!("{}T{:02}:{:02}:{:02}Z", date(day as i64), secs / 3600, secs % 3600 / 60, secs % 60)
}

/// The time a `timestamp` names.
fn time_of(text: &str) -> Option<u64> {
    let (day, time) = text.strip_suffix('Z')?.split_once('T')?;
    let mut parts = time.splitn(3, ':').map(|part| part.parse::<u64>().ok());
    let (hours, minutes, seconds) = (parts.next()??, parts.next()??, parts.next()??);
    let found = u64::try_from(day_of(day)?).ok()? * 86_400 + hours * 3600 + minutes * 60 + seconds;
    (timestamp(found) == text).then_some(found)
}

#[derive(Serialize, Deserialize)]
pub struct Report {
    /// When the counts started (the server's start, or that of the first server whose counts
    /// are in STATS_FILE), UTC.
    pub counting_since: String,
    pub days: BTreeMap<String, BTreeMap<String, Counts>>,
    pub totals: BTreeMap<String, Counts>,
    /// How many different users were signed in, per day.
    #[serde(default)]
    pub signed_in_users: BTreeMap<String, u64>,
}

impl Store {
    /// The counts a report holds. An event this version doesn't know is left out.
    fn from_report(report: &Report) -> Result<Self, String> {
        let day = |text: &str| day_of(text).ok_or_else(|| format!("{text:?} isn't a date"));
        let since = time_of(&report.counting_since).ok_or_else(|| format!("{:?} isn't a time", report.counting_since))?;
        let mut store = Store { since: Some(since), ..Store::default() };
        for (text, events) in &report.days {
            let known = Event::ALL.iter().filter_map(|event| Some((*event, *events.get(event.name())?)));
            store.days.insert(day(text)?, known.collect());
        }
        for (text, count) in &report.signed_in_users {
            store.users.insert(day(text)?, *count);
        }
        Ok(store)
    }
}

fn report(store: &Store, started: u64) -> Report {
    let mut days = BTreeMap::new();
    let mut totals: BTreeMap<String, Counts> = BTreeMap::new();
    for (day, events) in &store.days {
        let mut named = BTreeMap::new();
        for (event, counts) in events {
            named.insert(event.name().to_string(), *counts);
            let total = totals.entry(event.name().to_string()).or_default();
            *total = total.plus(*counts);
        }
        days.insert(date(*day), named);
    }
    let counting_since = timestamp(store.since.unwrap_or(started));
    let signed_in_users = store.users.iter().map(|(day, count)| (date(*day), *count)).collect();
    Report { counting_since, days, totals, signed_in_users }
}

/// The counts now.
pub fn current() -> Option<Report> {
    STORE.lock().ok().map(|store| report(&store, *STARTED))
}

/// What to do with the counts in `path` at start: take them, or why not.
enum Opened {
    Counts(Store),
    /// Nothing there yet.
    Empty,
    /// There is something, and it isn't counts.
    Damaged(String),
}

fn open(path: &Path) -> std::io::Result<Opened> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Opened::Empty),
        Err(e) => return Err(e),
    };
    let counts = serde_json::from_slice::<Report>(&bytes).map_err(|e| e.to_string()).and_then(|r| Store::from_report(&r));
    Ok(match counts {
        Ok(store) => Opened::Counts(store),
        Err(why) => Opened::Damaged(why),
    })
}

/// Writes `report` in place of `path`: whole or not at all.
fn write(path: &Path, report: &Report) -> std::io::Result<()> {
    let mut next = path.as_os_str().to_owned();
    next.push(".next");
    let next = PathBuf::from(next);
    let mut file = std::fs::File::create(&next)?;
    file.write_all(&serde_json::to_vec(report)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&next, path)
}

/// The file the counts are kept in.
pub struct StatsFile {
    path: PathBuf,
    /// Held for a whole save, so two (the minute's and the one at shutdown) run one after the
    /// other: they write the same file on the way, and the later one has the newer counts.
    saving: Mutex<()>,
}

const SAVE_EVERY: Duration = Duration::from_secs(60);

impl StatsFile {
    /// Takes over the counts in `STATS_FILE`, if it is set. A file that can't be used never
    /// stops the server or gets overwritten: a damaged one is put aside (`.damaged-<time>`),
    /// and with one that can't be read at all the counts stay in memory.
    pub fn from_env() -> Option<Self> {
        let path = std::env::var("STATS_FILE").ok().map(|p| p.trim().to_string()).filter(|p| !p.is_empty())?;
        Self::take_over(PathBuf::from(path), &STORE)
    }

    fn at(path: PathBuf) -> Self {
        Self { path, saving: Mutex::new(()) }
    }

    fn take_over(path: PathBuf, counts: &Mutex<Store>) -> Option<Self> {
        Lazy::force(&STARTED);
        match open(&path) {
            Ok(Opened::Empty) => tracing::info!("usage counts: kept in {} from now on", path.display()),
            Ok(Opened::Counts(store)) => {
                tracing::info!("usage counts: {} days read from {}", store.days.len(), path.display());
                *counts.lock().ok()? = store;
            }
            Ok(Opened::Damaged(why)) => {
                let mut aside = path.as_os_str().to_owned();
                aside.push(format!(".damaged-{}", now_secs()));
                tracing::error!("usage counts: {} can't be used ({why}); putting it aside", path.display());
                if let Err(e) = std::fs::rename(&path, &aside) {
                    tracing::error!("usage counts: couldn't put {} aside ({e}); keeping them in memory only", path.display());
                    return None;
                }
            }
            Err(e) => {
                tracing::error!("usage counts: can't read {} ({e}); keeping them in memory only", path.display());
                return None;
            }
        }
        Some(Self::at(path))
    }

    /// Writes the counts if something was counted since the last time.
    pub fn save(&self) {
        self.save_from(&STORE);
    }

    fn save_from(&self, counts: &Mutex<Store>) {
        let _one_at_a_time = self.saving.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Ok(now) = counts.lock().map(|mut store| std::mem::take(&mut store.changed).then(|| report(&store, *STARTED))) else {
            return;
        };
        let Some(now) = now else { return };
        if let Err(e) = write(&self.path, &now) {
            tracing::error!("usage counts: can't write {} ({e})", self.path.display());
            if let Ok(mut store) = counts.lock() {
                store.changed = true; // again next time
            }
        }
    }

    /// Saves every minute, for as long as the process runs.
    pub async fn keep_saving(self: std::sync::Arc<Self>) {
        loop {
            tokio::time::sleep(SAVE_EVERY).await;
            let file = self.clone();
            let _ = tokio::task::spawn_blocking(move || file.save()).await;
        }
    }
}

/// Whether `header` carries `token`, compared without leaking where they differ.
fn authorized(header: Option<&str>, token: &str) -> bool {
    let Some(given) = header.and_then(|value| value.strip_prefix("Bearer ")) else {
        return false;
    };
    let (a, b) = (Sha256::digest(given.trim().as_bytes()), Sha256::digest(token.as_bytes()));
    a.iter().zip(b.iter()).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[get("/api/stats")]
pub async fn stats(req: HttpRequest) -> HttpResponse {
    let token = match std::env::var("STATS_TOKEN") {
        Ok(token) if token.trim().len() >= 32 => token.trim().to_string(),
        _ => return HttpResponse::NotFound().finish(),
    };
    let header = req.headers().get(actix_web::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    if !authorized(header, &token) {
        return HttpResponse::Unauthorized().finish();
    }
    let Some(body) = current() else {
        return HttpResponse::InternalServerError().finish();
    };
    HttpResponse::Ok().insert_header(("Cache-Control", "no-store")).json(body)
}

/// The counts of `event` today, for tests elsewhere that check what a route counted. Each
/// test should look at an event no other test counts, since tests run in parallel.
#[cfg(test)]
pub(crate) fn today(event: Event) -> Counts {
    let day = (now_secs() / 86_400) as i64;
    STORE.lock().unwrap().days.get(&day).and_then(|events| events.get(&event).copied()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_kept_per_day_and_event_with_totals() {
        let mut store = Store::default();
        let day = 20_423; // 2025-12-01
        store.record(day, Event::Build, Outcome::Ok);
        store.record(day, Event::Build, Outcome::Failed);
        store.record(day, Event::Test, Outcome::Refused);
        store.record(day + 1, Event::Build, Outcome::Abandoned);
        let r = report(&store, day as u64 * 86_400 + 3_661);
        assert_eq!(r.counting_since, "2025-12-01T01:01:01Z");
        assert_eq!(r.days["2025-12-01"]["build"], Counts { ok: 1, failed: 1, ..Counts::default() });
        assert_eq!(r.days["2025-12-01"]["test"], Counts { refused: 1, ..Counts::default() });
        assert_eq!(r.days["2025-12-02"]["build"].abandoned, 1);
        assert_eq!(r.totals["build"], Counts { ok: 1, failed: 1, abandoned: 1, ..Counts::default() });
    }

    #[test]
    fn a_pending_event_counts_once_finished_or_abandoned() {
        let before = today(Event::Probe);
        Pending::new(Event::Probe).finish(Outcome::Ok);
        Pending::new(Event::Probe).finish(Outcome::Invalid);
        drop(Pending::new(Event::Probe));
        let after = today(Event::Probe);
        assert_eq!(after.ok - before.ok, 1);
        assert_eq!(after.invalid - before.invalid, 1);
        assert_eq!(after.abandoned - before.abandoned, 1);
        assert_eq!(after.failed + after.refused, before.failed + before.refused);
    }

    #[test]
    fn old_days_are_dropped() {
        let mut store = Store::default();
        for day in 0..(DAYS_KEPT as i64 + 10) {
            store.record(day, Event::Scout, Outcome::Ok);
        }
        assert_eq!(store.days.len(), DAYS_KEPT);
        assert_eq!(*store.days.keys().next().unwrap(), 10);
    }

    #[test]
    fn each_user_counts_once_a_day_and_only_the_number_is_reported() {
        let mut store = Store::default();
        let (ada, bob) = ([1u8; 32], [2u8; 32]);
        store.record_user(20_000, ada);
        store.record_user(20_000, ada);
        store.record_user(20_000, bob);
        store.record_user(20_001, ada);
        let r = report(&store, 20_000 * 86_400);
        assert_eq!(r.signed_in_users.get("2024-10-04"), Some(&2));
        assert_eq!(r.signed_in_users.get("2024-10-05"), Some(&1));
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("0101"), "{json}");
    }

    #[test]
    fn dates_and_times_are_read_back_only_as_they_are_written() {
        for day in [0, 11_016, 19_782, 20_423, 47_540] {
            assert_eq!(day_of(&date(day)), Some(day), "{}", date(day));
        }
        for bad in ["", "2025-12", "2025-02-30", "2025-13-01", "2025-1-01", "2025-12-01x", "-1-01-01", "99999999999-01-01"] {
            assert_eq!(day_of(bad), None, "{bad}");
        }
        assert_eq!(time_of(&timestamp(1_764_576_061)), Some(1_764_576_061));
        for bad in ["", "2025-12-01", "2025-12-01T01:01:01", "2025-12-01T24:00:00Z", "2025-12-01T01:01Z", "2025-12-01T1:01:01Z"] {
            assert_eq!(time_of(bad), None, "{bad}");
        }
    }

    /// A folder of the test's own, removed with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("soropg-stats-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn files(&self) -> Vec<String> {
            let mut names: Vec<_> =
                std::fs::read_dir(&self.0).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn counts_in_a_file_go_on_after_a_restart() {
        let folder = Folder::new();
        let path = folder.0.join("stats.json");
        let first = Mutex::new(Store::default());
        let file = StatsFile::take_over(path.clone(), &first).expect("no file yet is fine");
        file.save_from(&first);
        assert!(folder.files().is_empty(), "nothing counted, nothing written");
        first.lock().unwrap().record(20_000, Event::Build, Outcome::Ok);
        first.lock().unwrap().record_user(20_000, [1; 32]);
        file.save_from(&first);
        assert_eq!(folder.files(), ["stats.json"]);
        let written = std::fs::read(&path).unwrap();
        first.lock().unwrap().since = Some(0);
        file.save_from(&first);
        assert_eq!(std::fs::read(&path).unwrap(), written, "written again only once something is counted");

        let second = Mutex::new(Store::default());
        let file = StatsFile::take_over(path.clone(), &second).unwrap();
        second.lock().unwrap().record(20_000, Event::Build, Outcome::Failed);
        second.lock().unwrap().record(20_001, Event::Scout, Outcome::Refused);
        file.save_from(&second);

        let third = Mutex::new(Store::default());
        StatsFile::take_over(path, &third).unwrap();
        let r = report(&third.lock().unwrap(), u64::MAX / 2);
        assert_eq!(r.counting_since, timestamp(*STARTED), "since the first server");
        assert_eq!(r.days["2024-10-04"]["build"], Counts { ok: 1, failed: 1, ..Counts::default() });
        assert_eq!(r.days["2024-10-05"]["scout"], Counts { refused: 1, ..Counts::default() });
        assert_eq!(r.signed_in_users["2024-10-04"], 1);
    }

    #[test]
    fn what_api_stats_answered_can_be_used_as_the_file() {
        let folder = Folder::new();
        let path = folder.0.join("stats.json");
        // As the server before STATS_FILE answered, with an event a later version might add.
        std::fs::write(
            &path,
            r#"{"counting_since":"2026-12-02T22:00:00Z",
                "days":{"2026-12-03":{"interface":{"ok":2,"failed":0,"refused":0,"invalid":1,"abandoned":0},
                                      "later":{"ok":9,"failed":0,"refused":0,"invalid":0,"abandoned":0}}},
                "totals":{"interface":{"ok":2,"failed":0,"refused":0,"invalid":1,"abandoned":0}},
                "signed_in_users":{"2026-12-03":4}}"#,
        )
        .unwrap();
        let counts = Mutex::new(Store::default());
        StatsFile::take_over(path, &counts).unwrap();
        let r = report(&counts.lock().unwrap(), 0);
        assert_eq!(r.counting_since, "2026-12-02T22:00:00Z");
        assert_eq!(r.totals["interface"], Counts { ok: 2, invalid: 1, ..Counts::default() });
        assert_eq!(r.totals.len(), 1);
        assert_eq!(r.signed_in_users["2026-12-03"], 4);
    }

    #[test]
    fn a_file_that_cant_be_used_is_never_overwritten() {
        for bad in [
            "",
            "not json",
            r#"{"counting_since":"yesterday","days":{},"totals":{}}"#,
            r#"{"counting_since":"2026-12-02T22:00:00Z","days":{"2026-02-30":{}},"totals":{}}"#,
            r#"{"counting_since":"2026-12-02T22:00:00Z","days":{"2026-12-03":{"build":{"ok":-1}}},"totals":{}}"#,
        ] {
            let folder = Folder::new();
            let path = folder.0.join("stats.json");
            std::fs::write(&path, bad).unwrap();
            let counts = Mutex::new(Store::default());
            let file = StatsFile::take_over(path.clone(), &counts).expect("the counts go on in a new file");
            counts.lock().unwrap().record(20_000, Event::Build, Outcome::Ok);
            file.save_from(&counts);
            let names = folder.files();
            assert_eq!(names.len(), 2, "{bad}: {names:?}");
            let aside = names.iter().find(|n| n.starts_with("stats.json.damaged-")).unwrap();
            assert_eq!(std::fs::read_to_string(folder.0.join(aside)).unwrap(), bad);
            assert!(matches!(open(&path), Ok(Opened::Counts(_))));
        }
        // Something that can't be read at all (here, a folder): left alone.
        let folder = Folder::new();
        std::fs::create_dir(folder.0.join("stats.json")).unwrap();
        assert!(StatsFile::take_over(folder.0.join("stats.json"), &Mutex::new(Store::default())).is_none());
        assert_eq!(folder.files(), ["stats.json"]);
    }

    #[test]
    fn a_write_that_fails_is_tried_again() {
        let folder = Folder::new();
        let file = StatsFile::at(folder.0.join("missing").join("stats.json"));
        let counts = Mutex::new(Store::default());
        counts.lock().unwrap().record(20_000, Event::Build, Outcome::Ok);
        file.save_from(&counts);
        std::fs::create_dir(folder.0.join("missing")).unwrap();
        file.save_from(&counts);
        assert!(matches!(open(&file.path), Ok(Opened::Counts(_))));
    }

    #[test]
    fn saves_at_the_same_time_leave_the_newest_counts() {
        let folder = Folder::new();
        let file = StatsFile::at(folder.0.join("stats.json"));
        let counts = Mutex::new(Store::default());
        let start = std::sync::Barrier::new(4);
        for round in 1..=20 {
            std::thread::scope(|threads| {
                for _ in 0..4 {
                    threads.spawn(|| {
                        start.wait();
                        counts.lock().unwrap().record(20_000, Event::Build, Outcome::Ok);
                        file.save_from(&counts);
                    });
                }
            });
            assert!(!counts.lock().unwrap().changed, "a save failed in round {round}");
            let Ok(Opened::Counts(saved)) = open(&file.path) else { panic!("damaged in round {round}") };
            assert_eq!(saved.days[&20_000][&Event::Build].ok, round * 4);
            assert_eq!(folder.files(), ["stats.json"]);
        }
    }

    #[test]
    fn only_the_token_opens_the_counts() {
        let token = "t".repeat(40);
        assert!(authorized(Some(&format!("Bearer {token}")), &token));
        assert!(!authorized(Some(&format!("Bearer {token}x")), &token));
        assert!(!authorized(Some(&token), &token), "no Bearer prefix");
        assert!(!authorized(None, &token));
        assert!(!authorized(Some("Bearer "), &token));
    }
}

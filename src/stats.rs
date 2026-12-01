//! Anonymous usage counts, for reporting how the IDE is used: how many builds, tests, Scout
//! runs, contract interface reads, AI requests and MCP commands there were each day (UTC), and
//! how they ended. Nothing about who: no addresses, keys or user ids, just numbers.
//!
//! The counts live in memory (the namespace has no volume to keep them in), so they start
//! again from zero when the server restarts; whoever needs them over time reads them
//! regularly. `GET /api/stats` gives them to a caller with `Authorization: Bearer
//! <STATS_TOKEN>`; without a STATS_TOKEN set the endpoint isn't there (404).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use actix_web::{get, HttpRequest, HttpResponse};
use once_cell::sync::Lazy;
use serde::Serialize;
use sha2::{Digest, Sha256};

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    Build,
    Test,
    Scout,
    Interface,
    AiRequest,
    McpCommand,
}

impl Event {
    fn name(self) -> &'static str {
        match self {
            Event::Build => "build",
            Event::Test => "test",
            Event::Scout => "scout",
            Event::Interface => "interface",
            Event::AiRequest => "ai_request",
            Event::McpCommand => "mcp_command",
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
    /// It was refused before it ran (a limit, a full queue, an invalid request).
    Refused,
    /// The user went away before it finished.
    Abandoned,
}

#[derive(Debug, Default, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct Counts {
    pub ok: u64,
    pub failed: u64,
    pub refused: u64,
    pub abandoned: u64,
}

impl Counts {
    fn add(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Ok => self.ok += 1,
            Outcome::Failed => self.failed += 1,
            Outcome::Refused => self.refused += 1,
            Outcome::Abandoned => self.abandoned += 1,
        }
    }
}

/// How many days are kept, newest first.
const DAYS_KEPT: usize = 400;

#[derive(Default)]
struct Store {
    /// day (days since 1970-01-01, UTC) -> event -> counts
    days: BTreeMap<i64, BTreeMap<Event, Counts>>,
}

impl Store {
    fn record(&mut self, day: i64, event: Event, outcome: Outcome) {
        self.days.entry(day).or_default().entry(event).or_default().add(outcome);
        while self.days.len() > DAYS_KEPT {
            let oldest = *self.days.keys().next().unwrap();
            self.days.remove(&oldest);
        }
    }
}

static STORE: Lazy<Mutex<Store>> = Lazy::new(Mutex::default);
static STARTED: Lazy<u64> = Lazy::new(now_secs);

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Counts one event.
pub fn record(event: Event, outcome: Outcome) {
    Lazy::force(&STARTED);
    let day = (now_secs() / 86_400) as i64;
    if let Ok(mut store) = STORE.lock() {
        store.record(day, event, outcome);
    }
}

fn date(day: i64) -> String {
    let (year, month, day) = crate::ai_limits::civil_from_days(day);
    format!("{year:04}-{month:02}-{day:02}")
}

#[derive(Serialize)]
struct Report {
    /// When the counts started (the server's start), UTC.
    counting_since: String,
    days: BTreeMap<String, BTreeMap<&'static str, Counts>>,
    totals: BTreeMap<&'static str, Counts>,
}

fn report(store: &Store, started: u64) -> Report {
    let mut days = BTreeMap::new();
    let mut totals: BTreeMap<&'static str, Counts> = BTreeMap::new();
    for (day, events) in &store.days {
        let mut named = BTreeMap::new();
        for (event, counts) in events {
            named.insert(event.name(), *counts);
            let total = totals.entry(event.name()).or_default();
            total.ok += counts.ok;
            total.failed += counts.failed;
            total.refused += counts.refused;
            total.abandoned += counts.abandoned;
        }
        days.insert(date(*day), named);
    }
    let secs = started % 86_400;
    let counting_since = format!(
        "{}T{:02}:{:02}:{:02}Z",
        date((started / 86_400) as i64),
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    );
    Report { counting_since, days, totals }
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
    let body = match STORE.lock() {
        Ok(store) => report(&store, *STARTED),
        Err(_) => return HttpResponse::InternalServerError().finish(),
    };
    HttpResponse::Ok().insert_header(("Cache-Control", "no-store")).json(body)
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
        assert_eq!(r.days["2025-12-01"]["build"], Counts { ok: 1, failed: 1, refused: 0, abandoned: 0 });
        assert_eq!(r.days["2025-12-01"]["test"], Counts { ok: 0, failed: 0, refused: 1, abandoned: 0 });
        assert_eq!(r.days["2025-12-02"]["build"].abandoned, 1);
        assert_eq!(r.totals["build"], Counts { ok: 1, failed: 1, refused: 0, abandoned: 1 });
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
    fn only_the_token_opens_the_counts() {
        let token = "t".repeat(40);
        assert!(authorized(Some(&format!("Bearer {token}")), &token));
        assert!(!authorized(Some(&format!("Bearer {token}x")), &token));
        assert!(!authorized(Some(&token), &token), "no Bearer prefix");
        assert!(!authorized(None, &token));
        assert!(!authorized(Some("Bearer "), &token));
    }
}

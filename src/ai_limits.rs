//! Limits on the AI assistant: how many requests each client may make per UTC day, how many
//! the whole server takes per hour and at once, and how much the server may spend on the model
//! per UTC month.
//!
//! The monthly spend is the sum of OpenRouter's `usage.cost` for every model call this server
//! made. A restart would lose that sum, so the server also reads the key's own `usage_monthly`
//! from OpenRouter (when it starts the first request, then every few minutes) and keeps the
//! larger of the two. Until it has read it once, it takes no AI requests: the spend is unknown.
//!
//! A "client" is the signed-in user (see `auth.rs`). With sign-in off (no `PORTAL_URL`), it is
//! the connection address (see `client_address.rs`), so people behind one address share one
//! daily allowance. The per-client counts live in memory
//! and start over when the server restarts; the monthly spend does not, since it comes back
//! from OpenRouter. A monthly request cap (`monthly_requests`, for a provider that reports no
//! cost) is counted in memory too, so it also starts over on a restart or redeploy: it bounds
//! use between restarts, not per calendar month.
//!
//! The budget is checked before every model call, not only when a request starts, so a request
//! stops as soon as the budget is reached. Calls already in flight can still finish, so the
//! spend can go over the budget by the cost of at most `max_running` calls.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    env,
    sync::{Arc, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

const DAY_SECS: u64 = 24 * 60 * 60;
const HOUR_SECS: u64 = 60 * 60;

/// How long a monthly spend read from OpenRouter is trusted before it is read again.
pub const SPEND_REFRESH_SECS: u64 = 5 * 60;
/// How soon a failed read is tried again.
pub const SPEND_RETRY_SECS: u64 = 30;
/// How long after the start of a UTC month OpenRouter's monthly figure isn't believed.
pub const MONTH_START_GRACE_SECS: u64 = 15 * 60;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AiLimitConfig {
    /// Requests per client per UTC day.
    pub user_daily: u32,
    /// Requests the whole server takes per rolling hour.
    pub global_hourly: usize,
    /// Requests running at once, across all clients (one per client).
    pub max_running: usize,
    /// Model spend per UTC month, in USD.
    pub monthly_budget_usd: f64,
    /// What a model call costs when OpenRouter's answer doesn't say, in USD.
    pub unpriced_call_usd: f64,
    /// For a flat-fee provider that reports no cost (Kimi): requests the whole server takes per
    /// UTC month, in place of the spend budget. `None`: the spend budget applies.
    pub monthly_requests: Option<u32>,
}

impl Default for AiLimitConfig {
    fn default() -> Self {
        Self {
            user_daily: 50,
            global_hourly: 300,
            max_running: 4,
            monthly_budget_usd: 50.0,
            unpriced_call_usd: 0.05,
            monthly_requests: None,
        }
    }
}

impl AiLimitConfig {
    /// Reads `AI_USER_DAILY_REQUESTS`, `AI_GLOBAL_HOURLY_REQUESTS`, `AI_MAX_RUNNING`,
    /// `AI_MONTHLY_BUDGET_USD`, `AI_UNPRICED_CALL_USD` and `AI_MONTHLY_REQUESTS`; unset ones keep
    /// their defaults (`AI_MONTHLY_REQUESTS`: none, see `monthly_requests`).
    /// A value that doesn't parse is an error, so a typo can't quietly lift a limit.
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|name| env::var(name).ok())
    }

    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let defaults = Self::default();
        let count = |name: &str, default: u64| -> Result<u64, String> {
            match get(name) {
                None => Ok(default),
                Some(raw) => match raw.trim().parse::<u64>() {
                    Ok(value) if value > 0 => Ok(value),
                    _ => Err(format!("{name} must be a whole number above 0, not {raw:?}")),
                },
            }
        };
        let usd = |name: &str, default: f64| -> Result<f64, String> {
            match get(name) {
                None => Ok(default),
                Some(raw) => match raw.trim().parse::<f64>() {
                    Ok(value) if value.is_finite() && value > 0.0 => Ok(value),
                    _ => Err(format!("{name} must be an amount in USD above 0, not {raw:?}")),
                },
            }
        };
        Ok(Self {
            user_daily: u32::try_from(count("AI_USER_DAILY_REQUESTS", defaults.user_daily.into())?)
                .map_err(|_| "AI_USER_DAILY_REQUESTS is too large".to_string())?,
            global_hourly: count("AI_GLOBAL_HOURLY_REQUESTS", defaults.global_hourly as u64)? as usize,
            max_running: count("AI_MAX_RUNNING", defaults.max_running as u64)? as usize,
            monthly_budget_usd: usd("AI_MONTHLY_BUDGET_USD", defaults.monthly_budget_usd)?,
            unpriced_call_usd: usd("AI_UNPRICED_CALL_USD", defaults.unpriced_call_usd)?,
            monthly_requests: match get("AI_MONTHLY_REQUESTS") {
                None => None,
                Some(_) => Some(
                    u32::try_from(count("AI_MONTHLY_REQUESTS", 0)?)
                        .map_err(|_| "AI_MONTHLY_REQUESTS is too large".to_string())?,
                ),
            },
        })
    }
}

/// Why a request (or the next model call of one) can't go ahead. `message` is what the user sees.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    DailyLimit { limit: u32, retry_after: u64 },
    BudgetReached { retry_after: u64 },
    BudgetUnknown,
    MonthlyRequests { retry_after: u64 },
    Busy { retry_after: u64 },
    AlreadyRunning,
}

impl Refusal {
    pub fn message(&self) -> String {
        match self {
            Refusal::DailyLimit { limit, .. } => {
                let unit = if *limit == 1 { "request" } else { "requests" };
                format!("You've used today's {limit} AI {unit}. They reset at 00:00 UTC.")
            }
            Refusal::BudgetReached { .. } => "The AI assistant is paused for this month (budget reached). \
                 Building and testing still work."
                .to_string(),
            Refusal::BudgetUnknown => "The AI assistant can't check its monthly budget right now. \
                 Try again in a few minutes."
                .to_string(),
            Refusal::MonthlyRequests { .. } => {
                "The AI assistant has used this month's requests. It's back on the 1st (UTC). \
                 Building and testing still work."
                    .to_string()
            }
            Refusal::Busy { retry_after } => {
                let minutes = retry_after.div_ceil(60).max(1);
                let unit = if minutes == 1 { "minute" } else { "minutes" };
                format!("The AI assistant is busy right now. Try again in {minutes} {unit}.")
            }
            Refusal::AlreadyRunning => {
                "Your previous AI request is still running. Wait for it to finish.".to_string()
            }
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Refusal::DailyLimit { .. } => "ai_daily_limit",
            Refusal::BudgetReached { .. } => "ai_budget_reached",
            Refusal::BudgetUnknown => "ai_budget_unknown",
            Refusal::MonthlyRequests { .. } => "ai_monthly_requests",
            Refusal::Busy { .. } => "ai_busy",
            Refusal::AlreadyRunning => "ai_already_running",
        }
    }

    pub fn retry_after(&self) -> Option<u64> {
        match self {
            Refusal::DailyLimit { retry_after, .. }
            | Refusal::BudgetReached { retry_after }
            | Refusal::MonthlyRequests { retry_after }
            | Refusal::Busy { retry_after } => Some(*retry_after),
            Refusal::BudgetUnknown => Some(SPEND_RETRY_SECS),
            Refusal::AlreadyRunning => None,
        }
    }
}

#[derive(Default)]
struct LimitState {
    /// The UTC day (days since 1970-01-01) the per-client counts are for.
    day: u64,
    user_counts: HashMap<String, u32>,
    /// When each request of the last hour was admitted (Unix seconds).
    recent: VecDeque<u64>,
    /// The UTC month (`year * 12 + month - 1`) the spend is for.
    month: i64,
    spent_usd: f64,
    spend_known: bool,
    /// Requests admitted this month (counted only with a monthly request cap).
    month_requests: u32,
    /// When the spend should next be read from OpenRouter (Unix seconds); 0 = now.
    next_refresh: u64,
    running: HashSet<String>,
}

impl LimitState {
    /// Moves the day and month forward to `now`, clearing what belongs to the old ones. A new
    /// month starts at 0 spent; whether the spend is known doesn't change, since OpenRouter's
    /// monthly usage starts over at the same moment.
    fn roll(&mut self, now: u64) {
        let day = now / DAY_SECS;
        if day != self.day {
            self.day = day;
            self.user_counts.clear();
        }
        let month = month_key(now);
        if month != self.month {
            self.month = month;
            self.spent_usd = 0.0;
            self.month_requests = 0;
        }
        while self.recent.front().is_some_and(|t| now.saturating_sub(*t) >= HOUR_SECS) {
            self.recent.pop_front();
        }
    }
}

pub struct AiLimits {
    config: AiLimitConfig,
    state: Mutex<LimitState>,
}

/// One admitted request. While it exists, the client counts as running; dropping it ends that.
pub struct AiPermit {
    limits: Arc<AiLimits>,
    client: String,
}

impl Drop for AiPermit {
    fn drop(&mut self) {
        self.limits.lock().running.remove(&self.client);
    }
}

impl AiLimits {
    pub fn new(config: AiLimitConfig) -> Arc<Self> {
        Arc::new(Self { config, state: Mutex::new(LimitState::default()) })
    }

    pub fn config(&self) -> AiLimitConfig {
        self.config
    }

    fn lock(&self) -> MutexGuard<'_, LimitState> {
        // The state is a handful of counters; a panic elsewhere can't leave it half-written in
        // a way that matters more than refusing every AI request would.
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Why the budget stops a new request (`admitting`) or the next model call of a running one.
    /// A monthly request cap counts requests, so it only turns new ones away: a request admitted
    /// under the cap may finish.
    fn budget_refusal(&self, state: &LimitState, now: u64, admitting: bool) -> Option<Refusal> {
        if let Some(cap) = self.config.monthly_requests {
            return (admitting && state.month_requests >= cap)
                .then(|| Refusal::MonthlyRequests { retry_after: secs_to_next_month(now) });
        }
        if !state.spend_known {
            return Some(Refusal::BudgetUnknown);
        }
        if state.spent_usd >= self.config.monthly_budget_usd {
            return Some(Refusal::BudgetReached { retry_after: secs_to_next_month(now) });
        }
        None
    }

    /// Admits a new request from `client`, or says why not. The order matters: a request the
    /// budget or the server's load turns away doesn't use up the client's daily allowance.
    pub fn admit(self: &Arc<Self>, client: &str, now: u64) -> Result<AiPermit, Refusal> {
        let mut state = self.lock();
        state.roll(now);
        if let Some(refusal) = self.budget_refusal(&state, now, true) {
            return Err(refusal);
        }
        if state.running.contains(client) {
            return Err(Refusal::AlreadyRunning);
        }
        let used = state.user_counts.get(client).copied().unwrap_or(0);
        if used >= self.config.user_daily {
            return Err(Refusal::DailyLimit {
                limit: self.config.user_daily,
                retry_after: DAY_SECS - now % DAY_SECS,
            });
        }
        if state.recent.len() >= self.config.global_hourly {
            let oldest = state.recent.front().copied().unwrap_or(now);
            return Err(Refusal::Busy { retry_after: (oldest + HOUR_SECS).saturating_sub(now).max(1) });
        }
        if state.running.len() >= self.config.max_running {
            return Err(Refusal::Busy { retry_after: 60 });
        }
        state.user_counts.insert(client.to_string(), used + 1);
        state.recent.push_back(now);
        state.month_requests = state.month_requests.saturating_add(1);
        state.running.insert(client.to_string());
        Ok(AiPermit { limits: Arc::clone(self), client: client.to_string() })
    }

    /// Whether a running request may make its next model call.
    pub fn may_call(&self, now: u64) -> Result<(), Refusal> {
        let mut state = self.lock();
        state.roll(now);
        match self.budget_refusal(&state, now, false) {
            Some(refusal) => Err(refusal),
            None => Ok(()),
        }
    }

    /// Adds what one model call cost. `cost` is OpenRouter's `usage.cost`; when it is missing
    /// or not a sensible number, the call counts as `unpriced_call_usd`. Returns what was added.
    pub fn record_cost(&self, cost: Option<f64>, now: u64) -> f64 {
        if self.config.monthly_requests.is_some() {
            return 0.0;
        }
        let usd = match cost {
            Some(cost) if cost.is_finite() && cost >= 0.0 => cost,
            _ => self.config.unpriced_call_usd,
        };
        let mut state = self.lock();
        state.roll(now);
        state.spent_usd += usd;
        usd
    }

    /// Whether the monthly spend should be read from OpenRouter now. Marks the read as started,
    /// so callers at the same moment don't all go.
    pub fn refresh_due(&self, now: u64) -> bool {
        if self.config.monthly_requests.is_some() {
            return false;
        }
        let mut state = self.lock();
        if now < state.next_refresh {
            return false;
        }
        state.next_refresh = now + SPEND_RETRY_SECS;
        true
    }

    /// Takes the key's `usage_monthly` as OpenRouter reported it. `month` is the UTC month the
    /// read started in: a figure from before a month change is for the old month and is dropped.
    ///
    /// In the first MONTH_START_GRACE_SECS of a month the figure is dropped too: OpenRouter's
    /// clock may not have moved to the new month yet, and the old month's total, kept by the
    /// max below, would hold all month. A server that already knew the spend carries on from
    /// 0 plus its own costs; one that has just started waits for the grace to pass.
    pub fn record_reported_usage(&self, month: i64, usd: f64, now: u64) {
        let mut state = self.lock();
        state.roll(now);
        if month != state.month || !usd.is_finite() || usd < 0.0 {
            return;
        }
        if secs_since_month_start(now) < MONTH_START_GRACE_SECS {
            return;
        }
        state.spent_usd = state.spent_usd.max(usd);
        state.spend_known = true;
        state.next_refresh = now + SPEND_REFRESH_SECS;
    }

    /// The spend so far this month and whether it is known, for the log.
    pub fn spend(&self, now: u64) -> (f64, bool) {
        let mut state = self.lock();
        state.roll(now);
        (state.spent_usd, state.spend_known)
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The UTC month of `unix_secs`, as `year * 12 + month - 1`.
pub fn month_key(unix_secs: u64) -> i64 {
    let (year, month, _) = civil_from_days((unix_secs / DAY_SECS) as i64);
    year * 12 + i64::from(month) - 1
}

fn secs_since_month_start(now: u64) -> u64 {
    let (year, month, _) = civil_from_days((now / DAY_SECS) as i64);
    now.saturating_sub(days_from_civil(year, month, 1) as u64 * DAY_SECS)
}

fn secs_to_next_month(now: u64) -> u64 {
    let (year, month, _) = civil_from_days((now / DAY_SECS) as i64);
    let (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let start = days_from_civil(year, month, 1) as u64 * DAY_SECS;
    start.saturating_sub(now).max(1)
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (H. Hinnant's algorithm).
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-30 12:00:00 UTC.
    const NOV_30_NOON: u64 = 1_795_996_800 + 12 * HOUR_SECS;

    fn limits(config: AiLimitConfig) -> Arc<AiLimits> {
        let limits = AiLimits::new(config);
        limits.record_reported_usage(month_key(NOV_30_NOON), 0.0, NOV_30_NOON);
        limits
    }

    #[test]
    fn dates_convert_both_ways() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days((NOV_30_NOON / DAY_SECS) as i64), (2026, 11, 30));
        for days in -1_000..80_000 {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(secs_to_next_month(NOV_30_NOON), 12 * HOUR_SECS);
        assert_eq!(month_key(NOV_30_NOON), 2026 * 12 + 10);
        assert_eq!(month_key(NOV_30_NOON + 12 * HOUR_SECS), 2026 * 12 + 11);
    }

    #[test]
    fn each_client_gets_its_daily_allowance_until_midnight_utc() {
        let limits = limits(AiLimitConfig { user_daily: 3, ..Default::default() });
        for _ in 0..3 {
            drop(limits.admit("a", NOV_30_NOON).unwrap());
        }
        let refusal = limits.admit("a", NOV_30_NOON).err().unwrap();
        assert_eq!(refusal, Refusal::DailyLimit { limit: 3, retry_after: 12 * HOUR_SECS });
        assert_eq!(refusal.message(), "You've used today's 3 AI requests. They reset at 00:00 UTC.");
        assert!(limits.admit("b", NOV_30_NOON).is_ok(), "another client has its own allowance");
        assert!(limits.admit("a", NOV_30_NOON + 12 * HOUR_SECS).is_ok(), "a new UTC day starts over");
    }

    #[test]
    fn nothing_runs_until_the_monthly_spend_is_known() {
        let limits = AiLimits::new(AiLimitConfig::default());
        assert_eq!(limits.admit("a", NOV_30_NOON).err(), Some(Refusal::BudgetUnknown));
        assert_eq!(limits.may_call(NOV_30_NOON), Err(Refusal::BudgetUnknown));
        limits.record_reported_usage(month_key(NOV_30_NOON), 12.5, NOV_30_NOON);
        assert_eq!(limits.spend(NOV_30_NOON), (12.5, true));
        assert!(limits.admit("a", NOV_30_NOON).is_ok());
    }

    #[test]
    fn the_budget_stops_new_requests_and_the_next_model_call() {
        let limits = limits(AiLimitConfig { monthly_budget_usd: 1.0, ..Default::default() });
        let _running = limits.admit("a", NOV_30_NOON).unwrap();
        assert_eq!(limits.record_cost(Some(0.6), NOV_30_NOON), 0.6);
        assert!(limits.may_call(NOV_30_NOON).is_ok());
        limits.record_cost(Some(0.4), NOV_30_NOON);
        let reached = Refusal::BudgetReached { retry_after: 12 * HOUR_SECS };
        assert_eq!(limits.may_call(NOV_30_NOON), Err(reached.clone()));
        assert_eq!(limits.admit("b", NOV_30_NOON).err(), Some(reached.clone()));
        assert_eq!(
            reached.message(),
            "The AI assistant is paused for this month (budget reached). Building and testing still work."
        );
        // A refused request doesn't use up the client's allowance.
        let limits_b = limits.lock().user_counts.get("b").copied();
        assert_eq!(limits_b, None);
        // A new UTC month starts at 0.
        assert!(limits.may_call(NOV_30_NOON + 12 * HOUR_SECS).is_ok());
        assert_eq!(limits.spend(NOV_30_NOON + 12 * HOUR_SECS), (0.0, true));
    }

    #[test]
    fn a_call_without_a_price_counts_as_the_fallback_amount() {
        let limits = limits(AiLimitConfig { unpriced_call_usd: 0.07, ..Default::default() });
        assert_eq!(limits.record_cost(None, NOV_30_NOON), 0.07);
        assert_eq!(limits.record_cost(Some(f64::NAN), NOV_30_NOON), 0.07);
        assert_eq!(limits.record_cost(Some(-1.0), NOV_30_NOON), 0.07);
        assert!((limits.spend(NOV_30_NOON).0 - 0.21).abs() < 1e-9);
    }

    #[test]
    fn the_reported_usage_never_lowers_the_running_total() {
        let limits = limits(AiLimitConfig::default());
        let month = month_key(NOV_30_NOON);
        limits.record_reported_usage(month, 10.0, NOV_30_NOON);
        limits.record_cost(Some(5.0), NOV_30_NOON);
        limits.record_reported_usage(month, 12.0, NOV_30_NOON);
        assert_eq!(limits.spend(NOV_30_NOON).0, 15.0);
        limits.record_reported_usage(month, 20.0, NOV_30_NOON);
        assert_eq!(limits.spend(NOV_30_NOON).0, 20.0);
        // A figure read in the old month is for the old month.
        let next = NOV_30_NOON + 12 * HOUR_SECS;
        limits.record_reported_usage(month, 30.0, next);
        assert_eq!(limits.spend(next).0, 0.0);
    }

    #[test]
    fn the_first_minutes_of_a_month_dont_take_the_reported_figure() {
        let dec_1 = NOV_30_NOON + 12 * HOUR_SECS;
        let december = month_key(dec_1);
        assert_eq!(secs_since_month_start(dec_1 + 300), 300);

        // A server that knew November's spend carries on from 0 in December.
        let running = limits(AiLimitConfig::default());
        running.record_cost(Some(30.0), NOV_30_NOON);
        running.record_reported_usage(december, 30.0, dec_1 + 300);
        assert_eq!(running.spend(dec_1 + 300), (0.0, true));
        assert!(running.admit("a", dec_1 + 300).is_ok());
        running.record_reported_usage(december, 2.0, dec_1 + MONTH_START_GRACE_SECS);
        assert_eq!(running.spend(dec_1 + MONTH_START_GRACE_SECS), (2.0, true));

        // One that has just started waits until the grace is over.
        let fresh = AiLimits::new(AiLimitConfig::default());
        fresh.record_reported_usage(december, 30.0, dec_1 + 300);
        assert_eq!(fresh.admit("a", dec_1 + 300).err(), Some(Refusal::BudgetUnknown));
        fresh.record_reported_usage(december, 1.0, dec_1 + MONTH_START_GRACE_SECS);
        assert_eq!(fresh.spend(dec_1 + MONTH_START_GRACE_SECS), (1.0, true));
    }

    #[test]
    fn the_spend_is_read_again_after_a_while() {
        let limits = AiLimits::new(AiLimitConfig::default());
        assert!(limits.refresh_due(NOV_30_NOON));
        assert!(!limits.refresh_due(NOV_30_NOON), "a read is already under way");
        assert!(limits.refresh_due(NOV_30_NOON + SPEND_RETRY_SECS), "a failed read is retried");
        limits.record_reported_usage(month_key(NOV_30_NOON), 1.0, NOV_30_NOON + SPEND_RETRY_SECS);
        assert!(!limits.refresh_due(NOV_30_NOON + SPEND_RETRY_SECS + SPEND_REFRESH_SECS - 1));
        assert!(limits.refresh_due(NOV_30_NOON + SPEND_RETRY_SECS + SPEND_REFRESH_SECS));
    }

    #[test]
    fn one_request_per_client_and_a_few_at_once() {
        let limits = limits(AiLimitConfig { max_running: 2, ..Default::default() });
        let a = limits.admit("a", NOV_30_NOON).unwrap();
        assert_eq!(limits.admit("a", NOV_30_NOON).err(), Some(Refusal::AlreadyRunning));
        let _b = limits.admit("b", NOV_30_NOON).unwrap();
        assert_eq!(limits.admit("c", NOV_30_NOON).err(), Some(Refusal::Busy { retry_after: 60 }));
        drop(a);
        assert!(limits.admit("c", NOV_30_NOON).is_ok());
        // AlreadyRunning and Busy refusals don't count against the daily allowance.
        assert_eq!(limits.lock().user_counts.get("c").copied(), Some(1));
    }

    #[test]
    fn a_monthly_request_cap_replaces_the_spend_budget() {
        // No spend read is needed, and none is made: a flat-fee provider reports no cost.
        let limits = AiLimits::new(AiLimitConfig { monthly_requests: Some(2), ..Default::default() });
        assert!(!limits.refresh_due(NOV_30_NOON));
        drop(limits.admit("a", NOV_30_NOON).unwrap());
        assert_eq!(limits.record_cost(Some(100.0), NOV_30_NOON), 0.0, "costs don't count");
        assert!(limits.may_call(NOV_30_NOON).is_ok());
        drop(limits.admit("b", NOV_30_NOON).unwrap());
        let refusal = limits.admit("c", NOV_30_NOON).err().unwrap();
        assert_eq!(refusal, Refusal::MonthlyRequests { retry_after: 12 * HOUR_SECS });
        assert_eq!(refusal.code(), "ai_monthly_requests");
        assert!(refusal.message().contains("this month's requests"), "{}", refusal.message());
        assert!(limits.may_call(NOV_30_NOON).is_ok(), "a request admitted under the cap may finish");
        // A new UTC month starts over.
        assert!(limits.admit("c", NOV_30_NOON + 12 * HOUR_SECS).is_ok());
    }

    #[test]
    fn the_server_takes_only_so_many_requests_an_hour() {
        let limits = limits(AiLimitConfig { global_hourly: 2, ..Default::default() });
        drop(limits.admit("a", NOV_30_NOON).unwrap());
        drop(limits.admit("b", NOV_30_NOON + 600).unwrap());
        let refusal = limits.admit("c", NOV_30_NOON + 900).err().unwrap();
        assert_eq!(refusal, Refusal::Busy { retry_after: 2700 });
        assert_eq!(refusal.message(), "The AI assistant is busy right now. Try again in 45 minutes.");
        assert!(limits.admit("c", NOV_30_NOON + HOUR_SECS).is_ok());
    }

    #[test]
    fn settings_come_from_the_environment_and_bad_values_are_errors() {
        let none = AiLimitConfig::from_lookup(|_| None).unwrap();
        assert_eq!(none, AiLimitConfig::default());
        let set = AiLimitConfig::from_lookup(|name| match name {
            "AI_USER_DAILY_REQUESTS" => Some("20".into()),
            "AI_MONTHLY_BUDGET_USD" => Some("12.5".into()),
            "AI_MONTHLY_REQUESTS" => Some("3000".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(set.user_daily, 20);
        assert_eq!(set.monthly_budget_usd, 12.5);
        assert_eq!(set.monthly_requests, Some(3000));
        for (name, value) in [
            ("AI_USER_DAILY_REQUESTS", "5O"),
            ("AI_USER_DAILY_REQUESTS", "0"),
            ("AI_MONTHLY_BUDGET_USD", "-1"),
            ("AI_MONTHLY_BUDGET_USD", "inf"),
            ("AI_MAX_RUNNING", ""),
            ("AI_MONTHLY_REQUESTS", "0"),
            ("AI_MONTHLY_REQUESTS", "lots"),
        ] {
            let result = AiLimitConfig::from_lookup(|n| (n == name).then(|| value.to_string()));
            assert!(result.is_err(), "{name}={value:?} should be refused");
        }
    }
}

//! Build queue: every sandboxed job (compile, test, Scout, contract interface) waits here for a
//! slot. At most `max_running` jobs run at once (sized to the CPU the sandboxes may use), at most
//! `max_waiting` jobs wait, and each client may have one job running and one waiting. Waiting
//! jobs can watch their position so the page can show "you are 3rd in line".
//!
//! Each client may also start only so many builds, tests and Scout runs: `hourly_per_client` in
//! any hour and `daily_per_client` in any 24 hours (rolling windows, counted when a job is let
//! into the line; contract interface lookups don't count). A client is a signed-in user, or the connection address where no sign-in is needed
//! (see `auth::client_key`). The counts live in memory and start over on a restart.
//!
//! Slots are released by dropping: a `Ticket` dropped while waiting leaves the line (the user
//! closed the page), and a `Permit` dropped when the job ends frees the slot for the next one.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use once_cell::sync::Lazy;
use tokio::sync::{oneshot, watch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueLimits {
    pub max_running: usize,
    pub max_waiting: usize,
    pub max_running_per_client: usize,
    pub max_waiting_per_client: usize,
    /// Jobs a client may start in any hour.
    pub hourly_per_client: usize,
    /// Jobs a client may start in any 24 hours.
    pub daily_per_client: usize,
}

impl QueueLimits {
    /// Reads BUILD_MAX_RUNNING / BUILD_MAX_WAITING (defaults 2 and 20) and BUILD_USER_HOURLY /
    /// BUILD_USER_DAILY (defaults 30 and 300) from the environment.
    pub fn from_env() -> Self {
        let read = |name: &str, default: usize| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(default)
        };
        Self {
            max_running: read("BUILD_MAX_RUNNING", 2),
            max_waiting: read("BUILD_MAX_WAITING", 20),
            max_running_per_client: 1,
            max_waiting_per_client: 1,
            hourly_per_client: read("BUILD_USER_HOURLY", 30),
            daily_per_client: read("BUILD_USER_DAILY", 300),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueError {
    /// The line is full; try again later.
    Full,
    /// This client already has a job waiting.
    ClientBusy,
    /// This client started `limit` jobs in the last hour.
    HourlyLimit { limit: usize },
    /// This client started `limit` jobs in the last 24 hours.
    DailyLimit { limit: usize },
}

impl QueueError {
    pub fn user_message(&self) -> String {
        match self {
            QueueError::Full => "The build queue is full right now. Please try again in a minute.\n".to_string(),
            QueueError::ClientBusy => {
                "You already have a job waiting in the build queue. Wait for it to start, or stop it, before starting another.\n"
                    .to_string()
            }
            QueueError::HourlyLimit { limit } => format!(
                "You've started {limit} builds, tests and Scout runs in the last hour, the most this server allows. Try again a little later.\n"
            ),
            QueueError::DailyLimit { limit } => format!(
                "You've started {limit} builds, tests and Scout runs in the last 24 hours, the most this server allows. Try again tomorrow.\n"
            ),
        }
    }
}

struct Waiter {
    id: u64,
    client: String,
    position: watch::Sender<usize>,
    turn: oneshot::Sender<Permit>,
}

#[derive(Default)]
struct ClientCount {
    running: usize,
    waiting: usize,
}

struct State {
    limits: QueueLimits,
    running: usize,
    waiting: VecDeque<Waiter>,
    clients: HashMap<String, ClientCount>,
    /// When each client's jobs of the last 24 hours were let into the line, oldest first.
    admitted: HashMap<String, VecDeque<u64>>,
    next_id: u64,
}

pub struct BuildQueue {
    state: Mutex<State>,
}

/// A place in line. Await `turn()` to get a `Permit`; watch `position()` meanwhile.
pub struct Ticket {
    id: u64,
    queue: Arc<BuildQueue>,
    position: watch::Receiver<usize>,
    turn: Option<oneshot::Receiver<Permit>>,
}

/// A running slot. Dropping it frees the slot.
pub struct Permit {
    queue: Arc<BuildQueue>,
    client: String,
    released: bool,
}

impl BuildQueue {
    pub fn new(limits: QueueLimits) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                limits,
                running: 0,
                waiting: VecDeque::new(),
                clients: HashMap::new(),
                admitted: HashMap::new(),
                next_id: 1,
            }),
        })
    }

    /// (running, waiting) right now.
    pub fn load(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap();
        (state.running, state.waiting.len())
    }

    /// Joins the line. The job may start at once; `Ticket::turn` resolves when it does.
    pub fn enqueue(self: &Arc<Self>, client: &str) -> Result<Ticket, QueueError> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        self.enqueue_at(client, Some(now))
    }

    /// Joins the line without counting against the hourly and daily allowance: for contract
    /// interface lookups, which run no user code.
    pub fn enqueue_uncounted(self: &Arc<Self>, client: &str) -> Result<Ticket, QueueError> {
        self.enqueue_at(client, None)
    }

    fn enqueue_at(self: &Arc<Self>, client: &str, count_at: Option<u64>) -> Result<Ticket, QueueError> {
        let mut state = self.state.lock().unwrap();
        let limits = state.limits;
        let counts = state.clients.get(client);
        if counts.map(|c| c.waiting).unwrap_or(0) >= limits.max_waiting_per_client {
            return Err(QueueError::ClientBusy);
        }
        if state.waiting.len() >= limits.max_waiting {
            return Err(QueueError::Full);
        }
        if let Some(now) = count_at {
            Self::admit(&mut state, client, now)?;
        }

        let id = state.next_id;
        state.next_id += 1;
        let (position_tx, position_rx) = watch::channel(state.waiting.len() + 1);
        let (turn_tx, turn_rx) = oneshot::channel();
        state.waiting.push_back(Waiter {
            id,
            client: client.to_string(),
            position: position_tx,
            turn: turn_tx,
        });
        state.clients.entry(client.to_string()).or_default().waiting += 1;
        Self::dispatch(self, &mut state);

        Ok(Ticket {
            id,
            queue: Arc::clone(self),
            position: position_rx,
            turn: Some(turn_rx),
        })
    }

    /// Starts as many waiting jobs as the limits allow, oldest first, skipping clients that
    /// already have a job running, then tells everyone still waiting their new position.
    fn dispatch(queue: &Arc<Self>, state: &mut State) {
        let limits = state.limits;
        let mut index = 0;
        while state.running < limits.max_running && index < state.waiting.len() {
            let client_running = state
                .clients
                .get(&state.waiting[index].client)
                .map(|c| c.running)
                .unwrap_or(0);
            if client_running >= limits.max_running_per_client {
                index += 1;
                continue;
            }
            let waiter = state.waiting.remove(index).expect("index in range");
            let counts = state.clients.entry(waiter.client.clone()).or_default();
            counts.waiting -= 1;
            counts.running += 1;
            state.running += 1;
            let permit = Permit {
                queue: Arc::clone(queue),
                client: waiter.client.clone(),
                released: false,
            };
            if let Err(mut permit) = waiter.turn.send(permit) {
                // The ticket was dropped in the meantime: undo without re-entering the lock.
                permit.released = true;
                Self::undo_running(state, &waiter.client);
            }
        }
        for (i, waiter) in state.waiting.iter().enumerate() {
            let _ = waiter.position.send(i + 1);
        }
    }

    /// Counts a job against the client's hourly and daily allowance, or refuses it.
    fn admit(state: &mut State, client: &str, now: u64) -> Result<(), QueueError> {
        const HOUR: u64 = 60 * 60;
        const DAY: u64 = 24 * HOUR;
        let limits = state.limits;
        // Forget the clients with nothing in the last 24 hours, now and then.
        if state.admitted.len() > 4096 {
            state.admitted.retain(|_, times| times.back().is_some_and(|t| now.saturating_sub(*t) < DAY));
        }
        let times = state.admitted.entry(client.to_string()).or_default();
        while times.front().is_some_and(|t| now.saturating_sub(*t) >= DAY) {
            times.pop_front();
        }
        if times.len() >= limits.daily_per_client {
            return Err(QueueError::DailyLimit { limit: limits.daily_per_client });
        }
        let last_hour = times.iter().filter(|t| now.saturating_sub(**t) < HOUR).count();
        if last_hour >= limits.hourly_per_client {
            return Err(QueueError::HourlyLimit { limit: limits.hourly_per_client });
        }
        times.push_back(now);
        Ok(())
    }

    fn undo_running(state: &mut State, client: &str) {
        state.running -= 1;
        if let Some(counts) = state.clients.get_mut(client) {
            counts.running -= 1;
            if counts.running == 0 && counts.waiting == 0 {
                state.clients.remove(client);
            }
        }
    }

    fn release(queue: &Arc<Self>, client: &str) {
        let mut state = queue.state.lock().unwrap();
        Self::undo_running(&mut state, client);
        Self::dispatch(queue, &mut state);
    }

    fn leave(queue: &Arc<Self>, id: u64) {
        let mut state = queue.state.lock().unwrap();
        if let Some(index) = state.waiting.iter().position(|w| w.id == id) {
            let waiter = state.waiting.remove(index).expect("index in range");
            if let Some(counts) = state.clients.get_mut(&waiter.client) {
                counts.waiting -= 1;
                if counts.running == 0 && counts.waiting == 0 {
                    state.clients.remove(&waiter.client);
                }
            }
            Self::dispatch(queue, &mut state);
        }
    }
}

impl Ticket {
    /// 1-based place in line while waiting.
    pub fn position(&mut self) -> &mut watch::Receiver<usize> {
        &mut self.position
    }

    /// A separate receiver for the place in line, to watch while awaiting `turn()`. It closes
    /// when the job leaves the line (it started, or the ticket was dropped).
    pub fn subscribe(&self) -> watch::Receiver<usize> {
        self.position.clone()
    }

    /// Resolves when the job may start. Cancel-safe: dropping the future keeps the ticket.
    pub async fn turn(&mut self) -> Option<Permit> {
        let receiver = self.turn.as_mut()?;
        match receiver.await {
            Ok(permit) => {
                self.turn = None;
                Some(permit)
            }
            Err(_) => None,
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some(mut receiver) = self.turn.take() {
            // A permit may already be on its way; take it so its Drop frees the slot.
            receiver.close();
            if let Ok(permit) = receiver.try_recv() {
                drop(permit);
                return;
            }
            BuildQueue::leave(&self.queue, self.id);
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            BuildQueue::release(&self.queue, &self.client);
        }
    }
}

/// The queue every sandbox job goes through.
pub static BUILD_QUEUE: Lazy<Arc<BuildQueue>> = Lazy::new(|| BuildQueue::new(QueueLimits::from_env()));

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn queue(max_running: usize, max_waiting: usize) -> Arc<BuildQueue> {
        BuildQueue::new(QueueLimits {
            max_running,
            max_waiting,
            max_running_per_client: 1,
            max_waiting_per_client: 1,
            hourly_per_client: 1000,
            daily_per_client: 1000,
        })
    }

    async fn ready(ticket: &mut Ticket) -> Permit {
        tokio::time::timeout(Duration::from_secs(1), ticket.turn())
            .await
            .expect("should start")
            .expect("permit")
    }

    async fn not_ready(ticket: &mut Ticket) {
        assert!(
            tokio::time::timeout(Duration::from_millis(50), ticket.turn()).await.is_err(),
            "should still be waiting"
        );
    }

    #[tokio::test]
    async fn runs_up_to_the_limit_and_queues_the_rest_in_order() {
        let q = queue(2, 10);
        let mut a = q.enqueue("a").unwrap();
        let mut b = q.enqueue("b").unwrap();
        let mut c = q.enqueue("c").unwrap();
        let mut d = q.enqueue("d").unwrap();
        let pa = ready(&mut a).await;
        let _pb = ready(&mut b).await;
        not_ready(&mut c).await;
        assert_eq!(*c.position().borrow(), 1);
        assert_eq!(*d.position().borrow(), 2);
        assert_eq!(q.load(), (2, 2));

        drop(pa);
        let _pc = ready(&mut c).await;
        assert_eq!(*d.position().borrow(), 1);
        not_ready(&mut d).await;
    }

    #[tokio::test]
    async fn each_client_starts_only_so_many_jobs_an_hour_and_a_day() {
        let q = BuildQueue::new(QueueLimits {
            max_running: 10,
            max_waiting: 10,
            max_running_per_client: 1,
            max_waiting_per_client: 1,
            hourly_per_client: 2,
            daily_per_client: 3,
        });
        let start = 1_000_000;
        // Two jobs in the first hour, then the hourly limit.
        drop(q.enqueue_at("alice", Some(start)).unwrap());
        drop(q.enqueue_at("alice", Some(start + 10)).unwrap());
        assert_eq!(q.enqueue_at("alice", Some(start + 20)).err(), Some(QueueError::HourlyLimit { limit: 2 }));
        // A refused job doesn't count, and other clients aren't affected.
        drop(q.enqueue_at("bob", Some(start + 20)).unwrap());
        // An hour after the first, one more fits; then the daily limit.
        drop(q.enqueue_at("alice", Some(start + 3600)).unwrap());
        assert_eq!(q.enqueue_at("alice", Some(start + 2 * 3600)).err(), Some(QueueError::DailyLimit { limit: 3 }));
        // Interface lookups aren't counted or refused.
        drop(q.enqueue_uncounted("alice").unwrap());
        // 24 hours after the first job, its place is free again.
        drop(q.enqueue_at("alice", Some(start + 24 * 3600)).unwrap());
        assert!(QueueError::HourlyLimit { limit: 30 }.user_message().contains("30 builds"));
    }

    #[tokio::test]
    async fn rejects_when_the_line_is_full() {
        let q = queue(1, 2);
        let mut a = q.enqueue("a").unwrap();
        let _pa = ready(&mut a).await;
        let _b = q.enqueue("b").unwrap();
        let _c = q.enqueue("c").unwrap();
        assert_eq!(q.enqueue("d").err(), Some(QueueError::Full));
    }

    #[tokio::test]
    async fn one_running_and_one_waiting_per_client() {
        let q = queue(4, 10);
        let mut first = q.enqueue("alice").unwrap();
        let _p1 = ready(&mut first).await;
        let mut second = q.enqueue("alice").unwrap();
        // Slots are free, but alice already has a job running.
        not_ready(&mut second).await;
        assert_eq!(q.enqueue("alice").err(), Some(QueueError::ClientBusy));
        // Others are not held up behind alice's waiting job.
        let mut bob = q.enqueue("bob").unwrap();
        let _pb = ready(&mut bob).await;

        drop(_p1);
        let _p2 = ready(&mut second).await;
    }

    #[tokio::test]
    async fn leaving_the_line_moves_everyone_up() {
        let q = queue(1, 10);
        let mut a = q.enqueue("a").unwrap();
        let _pa = ready(&mut a).await;
        let b = q.enqueue("b").unwrap();
        let mut c = q.enqueue("c").unwrap();
        assert_eq!(*c.position().borrow(), 2);
        drop(b);
        assert_eq!(*c.position().borrow(), 1);
        assert_eq!(q.load(), (1, 1));
    }

    #[tokio::test]
    async fn a_dropped_ticket_that_was_just_started_frees_its_slot() {
        let q = queue(1, 10);
        let mut a = q.enqueue("a").unwrap();
        let pa = ready(&mut a).await;
        let b = q.enqueue("b").unwrap();
        let mut c = q.enqueue("c").unwrap();
        drop(pa); // b is started, but nobody awaits it...
        drop(b); // ...and it is dropped before taking the permit.
        let _pc = ready(&mut c).await;
        assert_eq!(q.load(), (1, 0));
    }

    #[tokio::test]
    async fn counts_return_to_zero() {
        let q = queue(2, 10);
        {
            let mut a = q.enqueue("a").unwrap();
            let _pa = ready(&mut a).await;
            let _b = q.enqueue("a").unwrap();
        }
        assert_eq!(q.load(), (0, 0));
        assert!(q.state.lock().unwrap().clients.is_empty());
    }
}

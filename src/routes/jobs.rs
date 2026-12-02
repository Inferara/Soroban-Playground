//! Shared plumbing for routes that run a sandbox job: who the client is, and waiting for a
//! build-queue slot while telling the user where they are in line.

use std::time::Duration;

use actix_web::{HttpRequest, HttpResponse};
use bytes::Bytes;
use futures_util::StreamExt;
use tokio::{sync::mpsc, time};
use tokio_stream::wrappers::UnboundedReceiverStream;

use crate::{
    docker::{run_contract_job, Job, JobOutput, Project},
    stats,
    models::{extract_main_source, CompileRequest},
    queue::{BuildQueue, Permit, BUILD_QUEUE},
};

const HEARTBEAT: Duration = Duration::from_secs(25);

/// Turns a compile/test/Scout request into a validated project, or the error response to send
/// (counted as an invalid `job` in the usage counts).
pub fn project_from_request(req: &CompileRequest, job: Job) -> Result<Project, HttpResponse> {
    let project = validate_request(req);
    if project.is_err() {
        stats::record(event_for(job), stats::Outcome::Invalid);
    }
    project
}

fn event_for(job: Job) -> stats::Event {
    match job {
        Job::Build => stats::Event::Build,
        Job::Test => stats::Event::Test,
        Job::Scout => stats::Event::Scout,
    }
}

fn validate_request(req: &CompileRequest) -> Result<Project, HttpResponse> {
    let code = match &req.code {
        Some(code) => code.clone(),
        None => match &req.files {
            Some(files) => extract_main_source(files).ok_or_else(|| {
                HttpResponse::BadRequest().body("No code provided and no src/lib.rs or lib.rs file found")
            })?,
            None => return Err(HttpResponse::BadRequest().body("No code or files provided")),
        },
    };
    Project::prepare(&code, req.files.clone()).map_err(|e| HttpResponse::BadRequest().body(e))
}

/// Runs a contract job for `client` and streams it to the browser as plain text: first the
/// place in the build queue, then the job's own output, then whatever `finish` adds once the
/// job is done. If the browser goes away, the job leaves the queue or its sandbox is stopped.
///
/// `error_prefix` starts a refusal message the way it starts a failed job's output ("Test
/// Errors:" and so on), so the page shows a refused job as failed.
pub fn stream_contract_job<F>(
    client: String,
    job: Job,
    project: Project,
    error_prefix: &'static str,
    finish: F,
) -> HttpResponse
where
    F: FnOnce(&mpsc::UnboundedSender<Bytes>, Result<JobOutput, String>) + Send + 'static,
{
    let (tx, rx) = mpsc::unbounded_channel::<Bytes>();

    let event = event_for(job);
    tokio::spawn(async move {
        let Some(_permit) = wait_for_slot_streaming(&BUILD_QUEUE, &client, &tx, error_prefix).await else {
            // Refused by the queue, or the browser left while waiting.
            stats::record(event, if tx.is_closed() { stats::Outcome::Abandoned } else { stats::Outcome::Refused });
            return;
        };
        let mut heartbeat = time::interval(HEARTBEAT);
        heartbeat.tick().await;
        let run = run_contract_job(job, &project, Some(tx.clone()));
        tokio::pin!(run);
        loop {
            tokio::select! {
                // The browser went away: dropping `run` stops the sandbox.
                _ = tx.closed() => {
                    stats::record(event, stats::Outcome::Abandoned);
                    return;
                }
                _ = heartbeat.tick() => {
                    if tx.send(Bytes::from_static(b" ")).is_err() {
                        stats::record(event, stats::Outcome::Abandoned);
                        return;
                    }
                }
                result = &mut run => {
                    stats::record(event, if result.is_ok() { stats::Outcome::Ok } else { stats::Outcome::Failed });
                    finish(&tx, result);
                    return;
                }
            }
        }
    });

    let stream = UnboundedReceiverStream::new(rx).map(Ok::<Bytes, actix_web::Error>);
    HttpResponse::Ok()
        .content_type("text/plain; charset=utf-8")
        .streaming(stream)
}

/// Identifies who a contract interface lookup belongs to, for the per-client queue limits: the
/// connection address (see `client_address`). The contract explorer works without sign-in.
pub fn client_key(req: &HttpRequest) -> String {
    crate::client_address::client_key(req)
}

/// Who a build, test or Scout run belongs to: the signed-in user (see `auth.rs`), or the
/// connection address when sign-in is off. Without sign-in where it is needed, the 401 to send
/// back, counted as a refused job.
pub async fn signed_in_client(req: &HttpRequest, auth: &crate::auth::AuthState, job: Job) -> Result<String, HttpResponse> {
    auth.require(req).await.inspect_err(|_| stats::record(event_for(job), stats::Outcome::Refused))
}

pub fn queue_position_message(position: usize) -> String {
    match position {
        0 | 1 => "Waiting for a free build slot: you are next in line.\n".to_string(),
        n => format!("Waiting for a free build slot: you are number {n} in line.\n"),
    }
}

/// Joins the build queue and waits for a slot, streaming the place in line to the client.
/// Returns None (and has already told the client why) when the queue refuses the job, or when
/// the client went away while waiting, which also takes the job out of the line.
///
/// `error_prefix` starts the refusal message (for example "Test Errors:"), the same way a
/// failed job's output starts, so the page shows a refused job as failed.
pub async fn wait_for_slot_streaming(
    queue: &std::sync::Arc<BuildQueue>,
    client: &str,
    tx: &mpsc::UnboundedSender<Bytes>,
    error_prefix: &str,
) -> Option<Permit> {
    let mut ticket = match queue.enqueue(client) {
        Ok(ticket) => ticket,
        Err(error) => {
            let _ = tx.send(Bytes::from(format!("{} \n{}", error_prefix, error.user_message())));
            return None;
        }
    };

    let mut heartbeat = time::interval(HEARTBEAT);
    heartbeat.tick().await; // the first tick fires immediately
    let mut position = ticket.subscribe();
    let mut position_open = true;

    // Only talk about the line when the job did not get a slot straight away.
    let started_at_once = tokio::time::timeout(Duration::from_millis(1), ticket.turn()).await;
    if let Ok(permit) = started_at_once {
        let permit = permit?;
        let _ = tx.send(Bytes::from_static(b"Build slot acquired, starting.
"));
        return Some(permit);
    }
    let first = *position.borrow_and_update();
    if tx.send(Bytes::from(queue_position_message(first))).is_err() {
        return None;
    }

    loop {
        tokio::select! {
            permit = ticket.turn() => {
                let permit = permit?;
                if tx.send(Bytes::from_static(b"Build slot acquired, starting.
")).is_err() {
                    return None;
                }
                return Some(permit);
            }
            changed = position.changed(), if position_open => {
                match changed {
                    Ok(()) => {
                        let now = *position.borrow_and_update();
                        if tx.send(Bytes::from(queue_position_message(now))).is_err() {
                            return None;
                        }
                    }
                    // Left the line: the permit is on its way.
                    Err(_) => position_open = false,
                }
            }
            _ = heartbeat.tick() => {
                if tx.send(Bytes::from_static(b" ")).is_err() {
                    return None;
                }
            }
            _ = tx.closed() => {
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_request_counts_as_an_invalid_build() {
        use crate::stats::{today, Event};
        let before = today(Event::Build);
        let empty = CompileRequest { code: None, files: None };
        assert!(project_from_request(&empty, Job::Build).is_err());
        assert_eq!(today(Event::Build).invalid - before.invalid, 1);
    }
    use crate::queue::QueueLimits;

    fn limits(max_running: usize) -> QueueLimits {
        QueueLimits {
            max_running,
            max_waiting: 10,
            max_running_per_client: 1,
            max_waiting_per_client: 1,
            hourly_per_client: 1000,
            daily_per_client: 1000,
        }
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<Bytes>) -> String {
        let mut out = String::new();
        while let Ok(chunk) = rx.try_recv() {
            out.push_str(&String::from_utf8_lossy(&chunk));
        }
        out
    }

    #[tokio::test]
    async fn starts_at_once_when_a_slot_is_free() {
        let queue = BuildQueue::new(limits(1));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let permit = wait_for_slot_streaming(&queue, "a", &tx, "Build Errors:").await;
        assert!(permit.is_some());
        let out = drain(&mut rx);
        assert!(!out.contains("in line"), "no queue message when nobody waits: {out}");
        assert!(out.contains("starting"));
    }

    #[tokio::test]
    async fn reports_the_place_in_line_then_starts() {
        let queue = BuildQueue::new(limits(1));
        let (tx_a, _rx_a) = mpsc::unbounded_channel();
        let first = wait_for_slot_streaming(&queue, "a", &tx_a, "Build Errors:").await.unwrap();

        let (tx_b, mut rx_b) = mpsc::unbounded_channel();
        let q = queue.clone();
        let waiting = tokio::spawn(async move { wait_for_slot_streaming(&q, "b", &tx_b, "Build Errors:").await.is_some() });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(drain(&mut rx_b).contains("next in line"));

        drop(first);
        assert!(tokio::time::timeout(Duration::from_secs(1), waiting).await.unwrap().unwrap());
        assert!(drain(&mut rx_b).contains("starting"));
    }

    #[tokio::test]
    async fn refuses_with_a_message_when_full() {
        let queue = BuildQueue::new(QueueLimits { max_waiting: 1, ..limits(1) });
        let (tx, _rx) = mpsc::unbounded_channel();
        let _running = wait_for_slot_streaming(&queue, "a", &tx, "Build Errors:").await.unwrap();
        let _waiting = queue.enqueue("b").unwrap();

        let (tx_c, mut rx_c) = mpsc::unbounded_channel();
        assert!(wait_for_slot_streaming(&queue, "c", &tx_c, "Test Errors:").await.is_none());
        let out = drain(&mut rx_c);
        assert!(out.contains("queue is full"));
        // The page marks a run as failed when it sees the route's error prefix.
        assert!(out.starts_with("Test Errors:"), "{out}");
    }

    #[tokio::test]
    async fn a_client_that_goes_away_leaves_the_line() {
        let queue = BuildQueue::new(limits(1));
        let (tx_a, _rx_a) = mpsc::unbounded_channel();
        let _first = wait_for_slot_streaming(&queue, "a", &tx_a, "Build Errors:").await.unwrap();

        let (tx_b, rx_b) = mpsc::unbounded_channel();
        let q = queue.clone();
        let waiting = tokio::spawn(async move { wait_for_slot_streaming(&q, "b", &tx_b, "Build Errors:").await.is_some() });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(queue.load(), (1, 1));

        drop(rx_b); // the browser closed the page
        assert!(!tokio::time::timeout(Duration::from_secs(1), waiting).await.unwrap().unwrap());
        assert_eq!(queue.load(), (1, 0));
    }
}

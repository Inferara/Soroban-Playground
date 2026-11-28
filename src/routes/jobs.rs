//! Shared plumbing for routes that run a sandbox job: who the client is, and waiting for a
//! build-queue slot while telling the user where they are in line.

use std::time::Duration;

use actix_web::HttpRequest;
use bytes::Bytes;
use tokio::{sync::mpsc, time};

use crate::queue::{BuildQueue, Permit};

const HEARTBEAT: Duration = Duration::from_secs(25);

/// Identifies who a job belongs to, for the per-client queue limits. Until sign-in exists this
/// is the client address as seen by the server (behind the ingress, the first X-Forwarded-For
/// entry it sets).
pub fn client_key(req: &HttpRequest) -> String {
    let info = req.connection_info();
    let address = info.realip_remote_addr().unwrap_or("unknown");
    // Strip a port so one browser opening several connections counts once.
    match address.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.chars().all(|c| c.is_ascii_digit()) => {
            host.to_string()
        }
        _ => address.trim_start_matches('[').trim_end_matches(']').to_string(),
    }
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
pub async fn wait_for_slot_streaming(
    queue: &std::sync::Arc<BuildQueue>,
    client: &str,
    tx: &mpsc::UnboundedSender<Bytes>,
) -> Option<Permit> {
    let mut ticket = match queue.enqueue(client) {
        Ok(ticket) => ticket,
        Err(error) => {
            let _ = tx.send(Bytes::from_static(error.user_message().as_bytes()));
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
    use crate::queue::QueueLimits;

    fn limits(max_running: usize) -> QueueLimits {
        QueueLimits {
            max_running,
            max_waiting: 10,
            max_running_per_client: 1,
            max_waiting_per_client: 1,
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
        let permit = wait_for_slot_streaming(&queue, "a", &tx).await;
        assert!(permit.is_some());
        let out = drain(&mut rx);
        assert!(!out.contains("in line"), "no queue message when nobody waits: {out}");
        assert!(out.contains("starting"));
    }

    #[tokio::test]
    async fn reports_the_place_in_line_then_starts() {
        let queue = BuildQueue::new(limits(1));
        let (tx_a, _rx_a) = mpsc::unbounded_channel();
        let first = wait_for_slot_streaming(&queue, "a", &tx_a).await.unwrap();

        let (tx_b, mut rx_b) = mpsc::unbounded_channel();
        let q = queue.clone();
        let waiting = tokio::spawn(async move { wait_for_slot_streaming(&q, "b", &tx_b).await.is_some() });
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
        let _running = wait_for_slot_streaming(&queue, "a", &tx).await.unwrap();
        let _waiting = queue.enqueue("b").unwrap();

        let (tx_c, mut rx_c) = mpsc::unbounded_channel();
        assert!(wait_for_slot_streaming(&queue, "c", &tx_c).await.is_none());
        assert!(drain(&mut rx_c).contains("queue is full"));
    }

    #[tokio::test]
    async fn a_client_that_goes_away_leaves_the_line() {
        let queue = BuildQueue::new(limits(1));
        let (tx_a, _rx_a) = mpsc::unbounded_channel();
        let _first = wait_for_slot_streaming(&queue, "a", &tx_a).await.unwrap();

        let (tx_b, rx_b) = mpsc::unbounded_channel();
        let q = queue.clone();
        let waiting = tokio::spawn(async move { wait_for_slot_streaming(&q, "b", &tx_b).await.is_some() });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(queue.load(), (1, 1));

        drop(rx_b); // the browser closed the page
        assert!(!tokio::time::timeout(Duration::from_secs(1), waiting).await.unwrap().unwrap());
        assert_eq!(queue.load(), (1, 0));
    }
}

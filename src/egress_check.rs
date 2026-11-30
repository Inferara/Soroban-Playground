//! Checks that the pod's network policy is in force, so the gate can refuse work when it isn't.
//!
//! Sandbox containers with network reach the hosts their job needs only through the egress
//! proxy, and that holds only while the pod's egress policy is enforced. The policy is the
//! cluster's job, so the gate checks it rather than trusting it: from the pod's own network, it
//! connects to targets the policy must block, and to the egress proxy, which it must allow.
//!
//! The verdict is "enforced" only when the egress proxy connects (so the pod's network works and
//! a blocked target means something) and every target that must be blocked is refused or times
//! out. A target that connects, whoever answers it, means the policy isn't in force. Anything
//! else (the proxy not reachable, a name that doesn't resolve, another error) gives no answer,
//! and no answer counts as not enforced.
//!
//! The deployment runs the same check as the gate container's readiness probe, so a pod whose
//! policy isn't in force is taken out of its Service as well.

use std::{io::ErrorKind, time::Duration};

use tokio::sync::watch;

/// How long one connection attempt may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// How often the gate checks again.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(10);
/// The port the egress proxy's Service listens on.
const PROXY_PORT: u16 = 443;
/// How many checks in a row may give no answer before the gate stops running jobs, so one slow
/// lookup doesn't stop them. A target that connects stops them at once.
pub const UNKNOWN_IN_A_ROW: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// The connection was made.
    Open,
    /// The connection was refused or timed out.
    Blocked,
    /// Anything else, with what happened.
    Unclear(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Enforced,
    /// A target the policy must block connected.
    Open(String),
    /// The check couldn't tell.
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressCheck {
    /// What must connect: the egress proxy.
    pub control: (String, u16),
    /// What must not.
    pub blocked: Vec<(String, u16)>,
}

impl EgressCheck {
    /// The check for this pod: the egress proxy (`SANDBOX_EGRESS_PROXY`) as the control and
    /// `EGRESS_CHECK_BLOCKED` (`host:port` entries, separated by spaces or commas) as the targets.
    /// `Ok(None)` without an egress proxy (a local setup, where nothing is checked). With one,
    /// the targets are required.
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_settings(|name| std::env::var(name).ok())
    }

    fn from_settings(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let Some(proxy) = get("SANDBOX_EGRESS_PROXY").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        let blocked = get("EGRESS_CHECK_BLOCKED")
            .unwrap_or_default()
            .split([' ', ','])
            .filter(|t| !t.is_empty())
            .map(parse_target)
            .collect::<Result<Vec<_>, _>>()?;
        if blocked.is_empty() {
            return Err("SANDBOX_EGRESS_PROXY is set, so EGRESS_CHECK_BLOCKED must list the targets the policy blocks".into());
        }
        // A name gets a trailing dot, so the lookup doesn't try search domains first.
        let control = if proxy.parse::<std::net::IpAddr>().is_ok() || proxy.ends_with('.') { proxy } else { format!("{proxy}.") };
        Ok(Some(Self { control: (control, PROXY_PORT), blocked }))
    }

    pub async fn run(&self) -> Verdict {
        let (host, port) = &self.control;
        match probe(host, *port).await {
            Probe::Open => {}
            Probe::Blocked => return Verdict::Unknown(format!("the egress proxy {host}:{port} isn't reachable")),
            Probe::Unclear(what) => return Verdict::Unknown(format!("the egress proxy {host}:{port}: {what}")),
        }
        for (host, port) in &self.blocked {
            match probe(host, *port).await {
                Probe::Blocked => {}
                Probe::Open => return Verdict::Open(format!("{host}:{port} connects")),
                Probe::Unclear(what) => return Verdict::Unknown(format!("{host}:{port}: {what}")),
            }
        }
        Verdict::Enforced
    }
}

fn parse_target(target: &str) -> Result<(String, u16), String> {
    let bad = || format!("EGRESS_CHECK_BLOCKED: {target:?} isn't host:port");
    let (host, port) = target.rsplit_once(':').ok_or_else(bad)?;
    let port = port.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(bad)?;
    if host.is_empty() {
        return Err(bad());
    }
    Ok((host.to_string(), port))
}

/// One connection attempt from this pod's network. The name is resolved first, so a lookup that
/// fails or takes too long is no answer, and only the connection itself can count as blocked.
pub async fn probe(host: &str, port: u16) -> Probe {
    let address = match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port))).await {
        Ok(Ok(mut found)) => match found.next() {
            Some(address) => address,
            None => return Probe::Unclear("no address".into()),
        },
        Ok(Err(e)) => return Probe::Unclear(format!("doesn't resolve: {e}")),
        Err(_) => return Probe::Unclear("didn't resolve in time".into()),
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(address)).await {
        Ok(Ok(_)) => Probe::Open,
        Ok(Err(e)) if e.kind() == ErrorKind::ConnectionRefused => Probe::Blocked,
        Ok(Err(e)) => Probe::Unclear(e.to_string()),
        Err(_) => Probe::Blocked,
    }
}

/// Runs the check now and then every `CHECK_INTERVAL`, publishing whether the policy is in
/// force. The first value is `false`, so nothing runs before the first check has passed. If the
/// task ever ends, the gate treats the closed channel as not in force.
pub fn watch(check: EgressCheck) -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        let mut last: Option<Verdict> = None;
        let mut unknown_in_a_row = 0;
        loop {
            let verdict = check.run().await;
            if last.as_ref() != Some(&verdict) {
                match &verdict {
                    Verdict::Enforced => tracing::info!("egress check: the network policy is in force"),
                    Verdict::Open(what) => tracing::error!(%what, "egress check: the network policy isn't in force; refusing jobs"),
                    Verdict::Unknown(what) => tracing::warn!(%what, "egress check: no answer"),
                }
            }
            let in_force = next_state(*tx.borrow(), &verdict, &mut unknown_in_a_row);
            tx.send_replace(in_force);
            last = Some(verdict);
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    });
    rx
}

/// Whether jobs may run after this check: only after an "enforced" verdict, and through no more
/// than `UNKNOWN_IN_A_ROW - 1` checks without an answer since. A target that connects closes at
/// once.
fn next_state(in_force: bool, verdict: &Verdict, unknown_in_a_row: &mut u32) -> bool {
    match verdict {
        Verdict::Enforced => {
            *unknown_in_a_row = 0;
            true
        }
        Verdict::Open(_) => {
            *unknown_in_a_row = 0;
            false
        }
        Verdict::Unknown(_) => {
            *unknown_in_a_row += 1;
            in_force && *unknown_in_a_row < UNKNOWN_IN_A_ROW
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn settings<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string())
    }

    #[test]
    fn without_an_egress_proxy_there_is_nothing_to_check() {
        assert_eq!(EgressCheck::from_settings(settings(&[("EGRESS_CHECK_BLOCKED", "1.1.1.1:443")])), Ok(None));
    }

    #[test]
    fn with_an_egress_proxy_the_targets_are_required() {
        assert!(EgressCheck::from_settings(settings(&[("SANDBOX_EGRESS_PROXY", "egress-proxy")])).is_err());
        for empty in [" ", ",", " , ,"] {
            let got = EgressCheck::from_settings(settings(&[("SANDBOX_EGRESS_PROXY", "egress-proxy"), ("EGRESS_CHECK_BLOCKED", empty)]));
            assert!(got.is_err(), "{empty:?} was accepted");
        }
        for bad in ["1.1.1.1", "1.1.1.1:", ":443", "1.1.1.1:0", "1.1.1.1:65536", "1.1.1.1:http"] {
            let got = EgressCheck::from_settings(settings(&[("SANDBOX_EGRESS_PROXY", "egress-proxy"), ("EGRESS_CHECK_BLOCKED", bad)]));
            assert!(got.is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn the_targets_and_the_control_are_read() {
        let got = EgressCheck::from_settings(settings(&[
            ("SANDBOX_EGRESS_PROXY", " egress-proxy.stellar-ide.svc.cluster.local "),
            ("EGRESS_CHECK_BLOCKED", "10.43.0.1:443, 1.1.1.1:443"),
        ]));
        assert_eq!(
            got,
            Ok(Some(EgressCheck {
                control: ("egress-proxy.stellar-ide.svc.cluster.local.".into(), 443),
                blocked: vec![("10.43.0.1".into(), 443), ("1.1.1.1".into(), 443)],
            }))
        );
    }

    /// A port on localhost that accepts connections, and one that refuses them.
    async fn open_and_closed() -> (TcpListener, u16, u16) {
        let open = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        let open_port = open.local_addr().unwrap().port();
        (open, open_port, closed_port)
    }

    fn check(control: u16, blocked: &[u16]) -> EgressCheck {
        EgressCheck {
            control: ("127.0.0.1".into(), control),
            blocked: blocked.iter().map(|p| ("127.0.0.1".to_string(), *p)).collect(),
        }
    }

    #[test]
    fn one_unanswered_check_doesnt_close_but_three_do_and_open_closes_at_once() {
        let unknown = Verdict::Unknown("slow lookup".into());
        let mut n = 0;
        assert!(!next_state(false, &unknown, &mut n), "no answer never opens");
        let mut n = 0;
        let mut state = next_state(false, &Verdict::Enforced, &mut n);
        assert!(state);
        state = next_state(state, &unknown, &mut n);
        assert!(state, "one unanswered check keeps it open");
        state = next_state(state, &unknown, &mut n);
        assert!(state);
        state = next_state(state, &unknown, &mut n);
        assert!(!state, "the third in a row closes it");
        state = next_state(state, &Verdict::Enforced, &mut n);
        assert!(state && n == 0);
        state = next_state(state, &Verdict::Open("1.1.1.1:443 connects".into()), &mut n);
        assert!(!state, "a target that connects closes at once");
        assert!(!next_state(state, &unknown, &mut n), "no answer doesn't reopen it");
    }

    /// The gate container's readiness probe from 10-soropg.yaml, as it runs.
    #[cfg(unix)]
    fn readiness_probe_script() -> String {
        let manifest = include_str!("../deploy/k8s/10-soropg.yaml").replace("\r\n", "\n");
        let marker = "readinessProbe:\n            exec:\n              command:\n                - bash\n                - -c\n                - |\n";
        let start = manifest.find(marker).expect("the gate's readiness probe") + marker.len();
        let indent = " ".repeat(18);
        manifest[start..]
            .lines()
            .take_while(|line| line.is_empty() || line.starts_with(&indent))
            .map(|line| line.strip_prefix(indent.as_str()).unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[cfg(unix)]
    fn run_probe(env: &[(&str, &str)]) -> (bool, String) {
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(readiness_probe_script())
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .envs(env.iter().copied())
            .output()
            .expect("bash runs");
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[cfg(unix)]
    #[test]
    fn the_readiness_probe_fails_closed_on_bad_settings() {
        assert!(readiness_probe_script().contains("probe()"), "found the script");
        for blocked in ["", " ", ",", " , ,"] {
            let (ready, said) = run_probe(&[("SANDBOX_EGRESS_PROXY", "127.0.0.1"), ("EGRESS_CHECK_BLOCKED", blocked)]);
            assert!(!ready && said.contains("lists no target"), "{blocked:?}: {said}");
        }
        let (ready, said) = run_probe(&[("SANDBOX_EGRESS_PROXY", "127.0.0.1")]);
        assert!(!ready && said.contains("lists no target"), "unset: {said}");
        for bad in ["1.1.1.1", "1.1.1.1:", ":443", "1.1.1.1:http", "*", "1.1.1.1:0", "1.1.1.1:00", "1.1.1.1:65536", "1.1.1.1:999999"] {
            let (ready, said) = run_probe(&[("SANDBOX_EGRESS_PROXY", "127.0.0.1"), ("EGRESS_CHECK_BLOCKED", bad)]);
            assert!(!ready && said.contains("isn't host:port"), "{bad:?}: {said}");
        }
        let (ready, _) = run_probe(&[("EGRESS_CHECK_BLOCKED", "127.0.0.1:1")]);
        assert!(!ready, "no egress proxy set");
        // The control doesn't resolve, so a refused target proves nothing.
        let (ready, said) = run_probe(&[("SANDBOX_EGRESS_PROXY", "no-such-host.invalid"), ("EGRESS_CHECK_BLOCKED", "127.0.0.1:1")]);
        assert!(!ready && said.contains("egress proxy isn't reachable"), "{said}");
    }

    #[tokio::test]
    async fn refused_targets_with_a_working_control_are_enforced() {
        let (_open, open, closed) = open_and_closed().await;
        assert_eq!(check(open, &[closed, closed]).run().await, Verdict::Enforced);
    }

    #[tokio::test]
    async fn a_target_that_connects_means_open() {
        let (_open, open, closed) = open_and_closed().await;
        assert!(matches!(check(open, &[closed, open]).run().await, Verdict::Open(_)));
    }

    #[tokio::test]
    async fn without_the_control_a_blocked_target_proves_nothing() {
        let (_open, _, closed) = open_and_closed().await;
        assert!(matches!(check(closed, &[closed]).run().await, Verdict::Unknown(_)));
    }

    #[tokio::test]
    async fn a_name_that_doesnt_resolve_is_no_answer() {
        let (_open, open, _) = open_and_closed().await;
        let mut c = check(open, &[]);
        c.blocked.push(("no-such-host.invalid".into(), 443));
        assert!(matches!(c.run().await, Verdict::Unknown(_)));
    }
}

//! The Docker gate: a small job service that is the only thing with access to the Docker daemon.
//!
//! In the hosted setup the server doesn't talk to Docker at all. It sends the gate a typed
//! request over a unix socket ("build this project", "look up this contract's interface"), and
//! the gate runs it with the sandbox runner in `docker.rs`. Every docker command line is built
//! here from fixed templates and the gate's own configuration (image, registry volume, cache
//! cap), so nothing the server sends reaches the daemon as it was sent.
//!
//! The gate may also run on another machine. Then the server's `SANDBOX_GATE_SOCKET` is
//! `tcp://host:port` (an SSH tunnel to that machine, see deploy/build-machine/README.md) instead of
//! the socket's path. The protocol has no encryption of its own, so the deployment must let nothing
//! but the server reach that port. In case something does, both ends have the same secret,
//! `SANDBOX_GATE_TOKEN`: a gate that has one runs no request without it. The gate on the other machine
//! also has `SANDBOX_GATE_TOKEN_REQUIRED`, so that it doesn't start if it has lost its token.
//!
//! The gate is the same binary as the server, started with `--docker-gate`. It enforces its own
//! limits, whatever the server's build queue does: at most `GATE_MAX_JOBS` requests run at once
//! and at most `GATE_MAX_CONNECTIONS` are open (running or waiting); more are refused. The
//! connection limit has a ceiling, so the frames the gate may hold at once fit its memory. A
//! server that stops reading its output for `OUTPUT_WRITE_TIMEOUT`, or hasn't taken all of it
//! by the request's deadline (the longest its job can run, plus `OUTPUT_GRACE`), loses the
//! request: the job is stopped and its slot freed.
//!
//! With an egress proxy, the gate also checks that the pod's network policy is in force (see
//! `egress_check.rs`), at start and every few seconds after. Until the first check passes, and
//! whenever one fails, it refuses every request, including those waiting for a job slot, and
//! stops the jobs that are running.
//!
//! Wire format, both ways: frames of a type byte, a big-endian u32 length and the payload.
//! - `T` (server to gate, at most once, first): the token.
//! - `Q` (server to gate, once): the request as JSON ([`GateRequest`]).
//! - `O` (gate to server, any number): output as the job prints it.
//! - `R` (gate to server, last): the result as JSON ([`GateResult`]).
//!
//! Closing the connection cancels the request: its container is stopped and removed. Anything
//! that isn't one well-formed `Q` frame with a valid request (after the token) gets an error result and the
//! connection is closed.

use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use base64::Engine;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, watch, Semaphore},
};

use crate::docker::{InterfaceNetwork, Job, JobOutput, Project};

/// Largest request frame: a project of at most 2 MB, as JSON (escaping makes it larger).
const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
/// Largest result frame: the job's output (capped at 2 MB per stream) and the WASM, as JSON.
const MAX_RESULT_BYTES: usize = 32 * 1024 * 1024;
/// How long a new connection may take to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long writing one frame back to the server may take.
const OUTPUT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Extra time a request gets, past the longest its job can run, to hand its output and result
/// to the server. When that is over too, the job is stopped and its slot freed.
const OUTPUT_GRACE: Duration = Duration::from_secs(60);
/// The most connections `GATE_MAX_CONNECTIONS` may allow, whatever it is set to.
const MAX_CONNECTIONS_CEILING: usize = 12;
/// The most jobs `GATE_MAX_JOBS` may allow, whatever it is set to.
const MAX_JOBS_CEILING: usize = 2;
/// The most a running job holds: its stdout and stderr as read, the output and the WASM taken
/// from them, and the result frame (those as base64 in JSON, a third larger).
const MAX_JOB_HELD_BYTES: usize = 4 * (crate::docker::MAX_STDOUT_BYTES + crate::docker::MAX_STDERR_BYTES);
/// The memory one docker CLI process may use. The server image workflow measures the CLI the
/// image ships while it runs a container, and fails if it uses more.
const DOCKER_CLI_BYTES: usize = 64 * 1024 * 1024;
/// Docker CLI processes per running job: its container's, and a look at its disk use.
const DOCKER_PROCESSES_PER_JOB: usize = 2;
/// Docker CLI processes besides those: a registry prune, and the removal of
/// containers of dropped jobs.
const OTHER_DOCKER_PROCESSES: usize = 1 + crate::docker::MAX_CLEANUP_PROCESSES;
/// The memory the gate container has (its limit in the deployment).
#[cfg(test)]
const GATE_MEMORY_BYTES: usize = 768 * 1024 * 1024;

/// What a request gets while the pod's network policy isn't known to be in force.
const EGRESS_CLOSED: &str = "The sandbox can't run jobs right now. Please try again in a few minutes.";

const FRAME_TOKEN: u8 = b'T';
const FRAME_REQUEST: u8 = b'Q';
const FRAME_OUTPUT: u8 = b'O';
const FRAME_RESULT: u8 = b'R';

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    Build,
    Test,
    Scout,
}

impl From<Job> for JobKind {
    fn from(job: Job) -> Self {
        match job {
            Job::Build => JobKind::Build,
            Job::Test => JobKind::Test,
            Job::Scout => JobKind::Scout,
        }
    }
}

impl From<JobKind> for Job {
    fn from(kind: JobKind) -> Self {
        match kind {
            JobKind::Build => Job::Build,
            JobKind::Test => Job::Test,
            JobKind::Scout => Job::Scout,
        }
    }
}

/// What the server may ask for. There is nothing else to ask: no image, no volume, no limit,
/// no container setting.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "op")]
pub enum GateRequest {
    Job {
        kind: JobKind,
        contract_name: String,
        files: Vec<(String, String)>,
        /// Whether the output is streamed to the user as it comes.
        stream: bool,
    },
    Interface {
        network: String,
        contract_id: String,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, tag = "result")]
pub enum GateResult {
    Job { output: String, wasm: Option<String> },
    Interface { output: String },
    Error { message: String },
}

/// A request that passed the gate's own checks.
pub enum Validated {
    Job { job: Job, project: Project, stream: bool },
    Interface { network: InterfaceNetwork, contract_id: String },
}

impl Validated {
    /// How long the gate gives this request once it has a job slot.
    fn deadline(&self) -> Duration {
        let longest_run = match self {
            Validated::Job { job, .. } => job.longest_run(),
            Validated::Interface { .. } => crate::docker::INTERFACE_LONGEST_RUN,
        };
        longest_run + OUTPUT_GRACE
    }
}

pub enum Done {
    Job(JobOutput),
    Interface(Vec<u8>),
}

fn is_contract_id(id: &str) -> bool {
    id.len() == 56 && id.starts_with('C') && id.chars().all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c))
}

impl GateRequest {
    pub fn validate(self) -> Result<Validated, String> {
        match self {
            GateRequest::Job { kind, contract_name, files, stream } => {
                let project = Project::from_gate_request(files, &contract_name)?;
                Ok(Validated::Job { job: kind.into(), project, stream })
            }
            GateRequest::Interface { network, contract_id } => {
                let network = InterfaceNetwork::from_name(&network).ok_or("unknown network")?;
                if !is_contract_id(&contract_id) {
                    return Err("not a contract id".into());
                }
                Ok(Validated::Interface { network, contract_id })
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Framing

async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| std::io::Error::other("frame too large"))?;
    w.write_all(&[kind]).await?;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(payload).await?;
    w.flush().await
}

/// Reads one frame. None at a clean end of the stream.
async fn read_frame<R: AsyncRead + Unpin>(r: &mut R, max: usize) -> Result<Option<(u8, Vec<u8>)>, String> {
    let mut kind = [0u8; 1];
    match r.read(&mut kind).await {
        Ok(0) => return Ok(None),
        Ok(_) => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await.map_err(|e| e.to_string())?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err("frame too large".into());
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).await.map_err(|e| e.to_string())?;
    Ok(Some((kind[0], payload)))
}

fn result_frame(result: &GateResult) -> Vec<u8> {
    serde_json::to_vec(result).unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// The gate side

/// The token: the server sends it if it is set, and a gate where it is set asks for it.
const TOKEN_SETTING: &str = "SANDBOX_GATE_TOKEN";
/// On the gate: don't start without a token.
const TOKEN_REQUIRED_SETTING: &str = "SANDBOX_GATE_TOKEN_REQUIRED";
/// The shortest token a gate takes, and the longest.
const TOKEN_BYTES: std::ops::RangeInclusive<usize> = 32..=256;
/// What a request without the gate's token gets.
const WRONG_TOKEN: &str = "The sandbox didn't accept this server.";

/// A gate's token, as its hash, so that tokens of any length compare in the same time.
struct TokenHash([u8; 32]);

impl TokenHash {
    fn of(token: &[u8]) -> Self {
        use sha2::Digest;
        Self(sha2::Sha256::digest(token).into())
    }

    /// In constant time.
    fn matches(&self, token: &[u8]) -> bool {
        use subtle::ConstantTimeEq;
        self.0.ct_eq(&Self::of(token).0).into()
    }

    /// From the gate's settings: `SANDBOX_GATE_TOKEN`, and `SANDBOX_GATE_TOKEN_REQUIRED`, which is on
    /// if it is set to anything but `0` or `false`. No token is an error if one is required, and so is
    /// one that is set but can't be a token: a gate that is meant to have one never runs without.
    fn from_settings(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let required = get(TOKEN_REQUIRED_SETTING).is_some_and(|v| !matches!(v.trim(), "0" | "false"));
        match get(TOKEN_SETTING).as_deref().map(str::trim) {
            None if required => Err(format!("{TOKEN_REQUIRED_SETTING} is set, but not {TOKEN_SETTING}")),
            None => Ok(None),
            Some(token) if TOKEN_BYTES.contains(&token.len()) => Ok(Some(Self::of(token.as_bytes()))),
            Some(_) => Err(format!("SANDBOX_GATE_TOKEN must have {} to {} characters", TOKEN_BYTES.start(), TOKEN_BYTES.end())),
        }
    }
}

pub type RunFuture = Pin<Box<dyn Future<Output = Result<Done, String>> + Send>>;
/// Runs a validated request; the sandbox runner in production, a stand-in in tests.
pub type Runner = Arc<dyn Fn(Validated, Option<mpsc::UnboundedSender<Bytes>>) -> RunFuture + Send + Sync>;

pub struct Gate {
    runner: Runner,
    jobs: Arc<Semaphore>,
    connections: Arc<Semaphore>,
    write_timeout: Duration,
    deadline: fn(&Validated) -> Duration,
    /// Whether the pod's network policy is in force, when something checks it; jobs run only
    /// while it is. A channel whose checking task has gone counts as not in force.
    egress: Option<watch::Receiver<bool>>,
    /// The token a request must come with, if this gate has one.
    token: Option<TokenHash>,
}

#[derive(Debug, Clone, Copy)]
pub struct GateLimits {
    pub max_jobs: usize,
    pub max_connections: usize,
}

impl GateLimits {
    /// `GATE_MAX_JOBS` (default 2, as many as the server's queue runs; at most
    /// `MAX_JOBS_CEILING`) and `GATE_MAX_CONNECTIONS` (default 12, at most
    /// `MAX_CONNECTIONS_CEILING`).
    pub fn from_env() -> Self {
        Self::from_settings(|name| std::env::var(name).ok())
    }

    fn from_settings(get: impl Fn(&str) -> Option<String>) -> Self {
        let read = |name: &str, default: usize| {
            get(name)
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(default)
        };
        let max_connections = read("GATE_MAX_CONNECTIONS", 12).min(MAX_CONNECTIONS_CEILING);
        Self {
            max_jobs: read("GATE_MAX_JOBS", crate::queue::DEFAULT_MAX_RUNNING).min(MAX_JOBS_CEILING).min(max_connections),
            max_connections,
        }
    }

    /// The most memory requests, results and docker CLI processes can take at once with these
    /// limits: each open connection's request (the frame and the strings parsed from it), what
    /// each running job holds, and the docker processes the jobs and the cleanup run.
    pub fn worst_case_bytes(&self) -> usize {
        let docker_processes = self.max_jobs * DOCKER_PROCESSES_PER_JOB + OTHER_DOCKER_PROCESSES;
        self.max_connections * 2 * MAX_REQUEST_BYTES
            + self.max_jobs * MAX_JOB_HELD_BYTES
            + docker_processes * DOCKER_CLI_BYTES
    }
}

impl Gate {
    pub fn new(runner: Runner, limits: GateLimits) -> Self {
        Self {
            runner,
            jobs: Arc::new(Semaphore::new(limits.max_jobs)),
            connections: Arc::new(Semaphore::new(limits.max_connections)),
            write_timeout: OUTPUT_WRITE_TIMEOUT,
            deadline: Validated::deadline,
            egress: None,
            token: None,
        }
    }

    /// Reads the request, and before it the token, if there is one or must be one.
    async fn read_request<R: AsyncRead + Unpin>(&self, r: &mut R) -> Result<Option<Validated>, String> {
        let bad = |e: String| format!("bad frame: {e}");
        // Until the token is checked, a frame may be no larger than a token.
        let largest = if self.token.is_some() { *TOKEN_BYTES.end() } else { MAX_REQUEST_BYTES };
        let first = match read_frame(r, largest).await {
            Ok(first) => first,
            Err(_) if self.token.is_some() => return Err(WRONG_TOKEN.into()),
            Err(e) => return Err(bad(e)),
        };
        let request = match (first, &self.token) {
            (None, _) => return Ok(None),
            (Some((FRAME_TOKEN, sent)), Some(token)) if token.matches(&sent) => read_frame(r, MAX_REQUEST_BYTES).await.map_err(bad)?,
            (Some(_), Some(_)) => return Err(WRONG_TOKEN.into()),
            // A gate without a token doesn't need the one that the server sends.
            (Some((FRAME_TOKEN, _)), None) => read_frame(r, MAX_REQUEST_BYTES).await.map_err(bad)?,
            (request, None) => request,
        };
        match request {
            Some((FRAME_REQUEST, payload)) => serde_json::from_slice::<GateRequest>(&payload)
                .map_err(|e| format!("not a valid request: {e}"))
                .and_then(GateRequest::validate)
                .map(Some),
            Some(_) => Err("not a request frame".into()),
            None => Ok(None),
        }
    }

    /// Runs jobs only while `egress` says the pod's network policy is in force.
    pub fn with_egress(mut self, egress: watch::Receiver<bool>) -> Self {
        self.egress = Some(egress);
        self
    }

    fn egress_open(&self) -> bool {
        match &self.egress {
            None => false,
            Some(egress) => egress.has_changed().is_err() || !*egress.borrow(),
        }
    }

    /// Writes one frame to the server, giving up if it isn't read in time.
    async fn send<W: AsyncWrite + Unpin>(&self, w: &mut W, kind: u8, payload: &[u8]) -> std::io::Result<()> {
        tokio::time::timeout(self.write_timeout, write_frame(w, kind, payload))
            .await
            .unwrap_or_else(|_| Err(std::io::Error::other("the server stopped reading")))
    }

    /// Serves one connection: one request, its output, its result.
    pub async fn serve_connection<S: AsyncRead + AsyncWrite + Unpin>(&self, stream: S) {
        let (mut r, mut w) = tokio::io::split(stream);
        let Ok(_open) = self.connections.clone().try_acquire_owned() else {
            let busy = GateResult::Error { message: "The sandbox is busy right now. Please try again in a minute.".into() };
            let _ = self.send(&mut w, FRAME_RESULT, &result_frame(&busy)).await;
            return;
        };
        let refuse = |message: String| GateResult::Error { message };

        let request = match tokio::time::timeout(REQUEST_TIMEOUT, self.read_request(&mut r)).await {
            Ok(Ok(Some(request))) => Ok(request),
            Ok(Ok(None)) => return,
            Ok(Err(e)) => Err(e),
            Err(_) => Err("no request in time".into()),
        };
        let request = request.and_then(|v| if self.egress_open() { Err(EGRESS_CLOSED.to_string()) } else { Ok(v) });
        let validated = match request {
            Ok(v) => v,
            Err(message) => {
                tracing::warn!(%message, "gate refused a request");
                let _ = self.send(&mut w, FRAME_RESULT, &result_frame(&refuse(message))).await;
                let _ = w.shutdown().await;
                return;
            }
        };

        // Wait for a job slot; give up if the server goes away meanwhile.
        let mut probe = [0u8; 1];
        let slot = tokio::select! {
            slot = self.jobs.clone().acquire_owned() => match slot {
                Ok(slot) => slot,
                Err(_) => return,
            },
            _ = r.read(&mut probe) => return,
        };
        // The check may have failed while this request waited for its slot.
        if self.egress_open() {
            tracing::warn!("gate refused a waiting request: the network policy isn't known to be in force");
            let _ = self.send(&mut w, FRAME_RESULT, &result_frame(&refuse(EGRESS_CLOSED.into()))).await;
            let _ = w.shutdown().await;
            return;
        }

        // From here the request has a deadline of its own: the longest its job can run, and a
        // grace period for the output. A server that reads slowly can't hold the slot past it.
        let deadline = (self.deadline)(&validated);
        let (tx, mut rx) = mpsc::unbounded_channel::<Bytes>();
        // The slot goes with the job: its containers keep it until they are removed, so a
        // cancelled job's containers can't stack up next to the jobs that follow.
        let hold: crate::docker::JobHold = Arc::new(slot);
        let run = crate::docker::JOB_HOLD.scope(hold, (self.runner)(validated, Some(tx)));
        let egress_closes = egress_closes(self.egress.clone());
        let deliver = async {
            let mut run = Box::pin(run);
            tokio::pin!(egress_closes);
            let outcome = loop {
                tokio::select! {
                    done = &mut run => break Some(done),
                    // The check failed while the job ran: stop it.
                    _ = &mut egress_closes => {
                        tracing::warn!("gate stopped a running job: the network policy isn't known to be in force");
                        break Some(Err(EGRESS_CLOSED.to_string()));
                    }
                    Some(chunk) = rx.recv() => {
                        if self.send(&mut w, FRAME_OUTPUT, &chunk).await.is_err() {
                            break None;
                        }
                    }
                    // The server sends nothing after its request: any byte, or the end of the
                    // stream, means it has gone away. Dropping `run` stops the job.
                    _ = r.read(&mut probe) => break None,
                }
            };
            // Dropping the job stops it, if it is still running.
            drop(run);
            let Some(done) = outcome else { return };
            while let Ok(chunk) = rx.try_recv() {
                if self.send(&mut w, FRAME_OUTPUT, &chunk).await.is_err() {
                    return;
                }
            }
            let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
            let result = match done {
                Ok(Done::Job(output)) => GateResult::Job { output: b64(&output.output), wasm: output.wasm.as_deref().map(b64) },
                Ok(Done::Interface(output)) => GateResult::Interface { output: b64(&output) },
                Err(message) => GateResult::Error { message },
            };
            let _ = self.send(&mut w, FRAME_RESULT, &result_frame(&result)).await;
            let _ = w.shutdown().await;
        };
        if tokio::time::timeout(deadline, deliver).await.is_err() {
            tracing::warn!(?deadline, "gate request passed its deadline; its job was stopped");
        }
    }
}

/// Resolves once `egress` says the pod's network policy isn't in force, or its checking task has
/// gone; never, if nothing checks it.
async fn egress_closes(egress: Option<watch::Receiver<bool>>) {
    match egress {
        // An error means the sender is gone: no more checks, so treat it as closed.
        Some(mut egress) => {
            let _ = egress.wait_for(|in_force| !*in_force).await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// The production runner: the sandbox runner in `docker.rs`, with the gate's own configuration.
pub fn sandbox_runner() -> Runner {
    Arc::new(|validated, tx| {
        Box::pin(async move {
            match validated {
                Validated::Job { job, project, stream } => {
                    let tx = if stream { tx } else { None };
                    crate::docker::run_contract_job_locally(job, &project, tx).await.map(Done::Job)
                }
                Validated::Interface { network, contract_id } => {
                    crate::docker::run_contract_interface_locally(network, &contract_id).await.map(Done::Interface)
                }
            }
        })
    })
}

/// Runs the gate on a unix socket until the process ends.
#[cfg(unix)]
pub async fn run(socket: &str) -> std::io::Result<()> {
    let token = TokenHash::from_settings(|name| std::env::var(name).ok());
    run_with_token(socket, token).await
}

/// Settings it can't run with end it before it touches the socket or Docker.
#[cfg(unix)]
async fn run_with_token(socket: &str, token: Result<Option<TokenHash>, String>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let token = token.map_err(std::io::Error::other)?;
    let check = crate::egress_check::EgressCheck::from_env().map_err(std::io::Error::other)?;
    let limits = GateLimits::from_env();
    let _ = std::fs::remove_file(socket);
    let listener = tokio::net::UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o660))?;
    crate::docker::remove_leftover_sandboxes().await;
    tracing::info!(
        socket,
        token = token.is_some(),
        max_jobs = limits.max_jobs,
        max_connections = limits.max_connections,
        worst_case_mb = limits.worst_case_bytes() >> 20,
        "docker gate listening"
    );
    let mut gate = Gate { token, ..Gate::new(sandbox_runner(), limits) };
    match check {
        Some(check) => {
            tracing::info!(control = ?check.control, blocked = ?check.blocked, "egress check on");
            gate = gate.with_egress(crate::egress_check::watch(check));
        }
        None => tracing::info!("no egress proxy, so no egress check"),
    }
    let gate = Arc::new(gate);
    loop {
        let (stream, _) = listener.accept().await?;
        let gate = gate.clone();
        tokio::spawn(async move { gate.serve_connection(stream).await });
    }
}

#[cfg(not(unix))]
pub async fn run(_socket: &str) -> std::io::Result<()> {
    let _ = (TokenHash::from_settings(|_| None), sandbox_runner, GateLimits::from_env, GateLimits::worst_case_bytes, Gate::with_egress);
    let _ = (crate::egress_check::EgressCheck::from_env, crate::egress_check::watch);
    Err(std::io::Error::other("the docker gate runs on unix only"))
}

// ---------------------------------------------------------------------------------------------
// The server side

/// How long connecting to a gate on another machine may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// What a user gets when the connection ends before the job does.
const CLOSED: &str = "The connection to the sandbox was lost. Please try again.";

/// What a user gets while the gate can't be reached.
const UNREACHABLE: &str = "The sandbox isn't reachable right now. Please try again in a few minutes.";

/// Where the gate is, if this server sends its sandbox work to one (`SANDBOX_GATE_SOCKET`): the
/// path of its unix socket, or `tcp://host:port`.
pub fn socket_from_env() -> Option<String> {
    std::env::var("SANDBOX_GATE_SOCKET").ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}


/// Sends one request and waits for its result, forwarding output to `tx` as it comes.
/// Dropping the returned future closes the connection, which stops the job.
pub async fn call<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    request: &GateRequest,
    tx: Option<mpsc::UnboundedSender<Bytes>>,
) -> Result<Done, String> {
    let token = std::env::var(TOKEN_SETTING).unwrap_or_default();
    call_with_token(stream, token.trim(), request, tx).await
}

async fn call_with_token<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    token: &str,
    request: &GateRequest,
    tx: Option<mpsc::UnboundedSender<Bytes>>,
) -> Result<Done, String> {
    let (mut r, mut w) = tokio::io::split(stream);
    let payload = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    let lost = |error: &dyn std::fmt::Display| {
        tracing::error!(%error, "lost the connection to the gate");
        CLOSED.to_string()
    };
    if !token.is_empty() {
        write_frame(&mut w, FRAME_TOKEN, token.as_bytes()).await.map_err(|e| lost(&e))?;
    }
    // A gate that refuses the token closes the connection, and may do so before it has the request:
    // what it says is in its reply.
    let sent = write_frame(&mut w, FRAME_REQUEST, &payload).await;
    let decode = |s: &str| base64::engine::general_purpose::STANDARD.decode(s).map_err(|e| e.to_string());
    loop {
        let reply = read_frame(&mut r, MAX_RESULT_BYTES).await;
        if let (Err(error), Err(_) | Ok(None)) = (&sent, &reply) {
            return Err(lost(error));
        }
        match reply.map_err(|e| lost(&e))? {
            Some((FRAME_OUTPUT, chunk)) => {
                if let Some(tx) = &tx {
                    let _ = tx.send(Bytes::from(chunk));
                }
            }
            Some((FRAME_RESULT, payload)) => {
                let result: GateResult = serde_json::from_slice(&payload).map_err(|e| e.to_string())?;
                return match result {
                    GateResult::Job { output, wasm } => Ok(Done::Job(JobOutput {
                        output: decode(&output)?,
                        wasm: wasm.as_deref().map(decode).transpose()?,
                    })),
                    GateResult::Interface { output } => Ok(Done::Interface(decode(&output)?)),
                    GateResult::Error { message } => Err(message),
                };
            }
            Some(_) => return Err("unexpected reply from the sandbox".into()),
            None => return Err(lost(&"closed")),
        }
    }
}

/// Sends a request to the gate at `socket`, as `socket_from_env` gives it.
pub async fn call_socket(socket: &str, request: &GateRequest, tx: Option<mpsc::UnboundedSender<Bytes>>) -> Result<Done, String> {
    let Some(address) = socket.strip_prefix("tcp://") else {
        return call_unix_socket(socket, request, tx).await;
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(address)).await {
        Ok(Ok(stream)) => {
            let _ = stream.set_nodelay(true);
            call(stream, request, tx).await
        }
        Ok(Err(error)) => {
            tracing::error!(address, %error, "the gate isn't reachable");
            Err(UNREACHABLE.into())
        }
        Err(_) => {
            tracing::error!(address, "connecting to the gate took too long");
            Err(UNREACHABLE.into())
        }
    }
}

#[cfg(unix)]
async fn call_unix_socket(socket: &str, request: &GateRequest, tx: Option<mpsc::UnboundedSender<Bytes>>) -> Result<Done, String> {
    let stream = tokio::net::UnixStream::connect(socket)
        .await
        .map_err(|error| {
            tracing::error!(socket, %error, "the gate isn't reachable");
            UNREACHABLE.to_string()
        })?;
    call(stream, request, tx).await
}

#[cfg(not(unix))]
async fn call_unix_socket(_socket: &str, _request: &GateRequest, _tx: Option<mpsc::UnboundedSender<Bytes>>) -> Result<Done, String> {
    Err("the docker gate runs on unix only".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TEMPLATE_CARGO: &str = include_str!("../frontend/templates/Cargo.toml");
    const TEMPLATE_LIB: &str = include_str!("../frontend/templates/lib.rs");
    const CONTRACT: &str = "CA3D5KRYM6CB7OWQ6TWYRR3Z4T7GNZLKERYNZGGA5SOAOPIFY6YQGAXE";

    fn job_request() -> GateRequest {
        GateRequest::Job {
            kind: JobKind::Build,
            contract_name: "ExampleContract".into(),
            files: vec![
                ("Cargo.toml".into(), TEMPLATE_CARGO.replace("name = \"project\"", "name = \"example_contract\"")),
                ("src/lib.rs".into(), TEMPLATE_LIB.into()),
            ],
            stream: true,
        }
    }

    /// A runner that counts its calls, prints one line, and finishes when `release` says so.
    fn stand_in(calls: Arc<AtomicUsize>, release: Arc<tokio::sync::Notify>) -> Runner {
        Arc::new(move |validated, tx| {
            let calls = calls.clone();
            let release = release.clone();
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                if let Some(tx) = tx {
                    let _ = tx.send(Bytes::from_static(b"compiling\n"));
                }
                release.notified().await;
                match validated {
                    Validated::Job { .. } => Ok(Done::Job(JobOutput { output: b"done".to_vec(), wasm: Some(b"\0asm".to_vec()) })),
                    Validated::Interface { .. } => Ok(Done::Interface(b"interface".to_vec())),
                }
            })
        })
    }

    fn gate(limits: GateLimits) -> (Arc<Gate>, Arc<AtomicUsize>, Arc<tokio::sync::Notify>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        (Arc::new(Gate::new(stand_in(calls.clone(), release.clone()), limits)), calls, release)
    }

    fn limits() -> GateLimits {
        GateLimits { max_jobs: 2, max_connections: 3 }
    }

    /// Connects a client to the gate over an in-memory pipe.
    fn connect(gate: &Arc<Gate>) -> tokio::io::DuplexStream {
        let (client, server) = tokio::io::duplex(1 << 20);
        let gate = gate.clone();
        tokio::spawn(async move { gate.serve_connection(server).await });
        client
    }

    /// A gate on another machine: the server reaches it over TCP.
    #[tokio::test]
    async fn a_gate_is_reached_over_tcp_too() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let socket = format!("tcp://{address}");
        let (gate, calls, release) = gate(limits());
        release.notify_one();
        let serving = gate.clone();
        let gone = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            serving.serve_connection(stream).await;
            // The next connection is accepted and dropped, as by a tunnel whose far end is down.
            drop(listener.accept().await);
        });
        let done = call_socket(&socket, &job_request(), None).await.unwrap();
        assert!(matches!(done, Done::Job(JobOutput { ref wasm, .. }) if wasm.as_deref() == Some(&b"\0asm"[..])));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let lost = call_socket(&socket, &job_request(), None).await.err().unwrap();
        assert_eq!(lost, CLOSED);
        gone.await.unwrap();
        let refused = call_socket(&socket, &job_request(), None).await.err().unwrap();
        assert_eq!(refused, UNREACHABLE);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_gate_with_a_token_runs_only_what_comes_with_it() {
        let token = "0123456789abcdef0123456789abcdef";
        let (plain, calls, release) = gate(limits());
        let plain = Arc::try_unwrap(plain).ok().expect("the only one");
        let gate = Arc::new(Gate { token: token_setting(Some(&format!("{token}\n")), None).unwrap(), ..plain });

        let other = "0123456789abcdef0123456789abcdeF";
        for wrong in ["", other, &token[1..], &format!("{token}0"), &"x".repeat(5000)] {
            let refused = call_with_token(connect(&gate), wrong, &job_request(), None).await.err().unwrap();
            assert_eq!(refused, WRONG_TOKEN, "with {wrong:?}");
        }
        // The token alone isn't a request, and a second one isn't either.
        let mut twice = vec![FRAME_TOKEN, 0, 0, 0, 32];
        twice.extend(token.as_bytes());
        twice.extend(twice.clone());
        let reply = String::from_utf8_lossy(&reply_to_raw(&gate, &twice).await).to_string();
        assert!(reply.contains("not a request frame"), "{reply}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        release.notify_one();
        assert!(call_with_token(connect(&gate), token, &job_request(), None).await.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_gate_without_a_token_takes_a_request_that_has_one() {
        let (gate, calls, release) = gate(limits());
        release.notify_one();
        assert!(call_with_token(connect(&gate), "any", &job_request(), None).await.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    fn token_setting(token: Option<&str>, required: Option<&str>) -> Result<Option<TokenHash>, String> {
        TokenHash::from_settings(|name| match name {
            "SANDBOX_GATE_TOKEN" => token.map(str::to_string),
            "SANDBOX_GATE_TOKEN_REQUIRED" => required.map(str::to_string),
            _ => None,
        })
    }

    #[test]
    fn a_token_that_is_set_must_be_a_long_one() {
        for required in [None, Some("1")] {
            assert!(token_setting(Some(&"x".repeat(32)), required).unwrap().is_some());
            for bad in [0, 31, 257] {
                assert!(token_setting(Some(&"x".repeat(bad)), required).is_err(), "{bad}");
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_gate_without_the_token_it_needs_leaves_its_socket_alone() {
        let socket = std::env::temp_dir().join(format!("soropg-gate-{}.sock", uuid::Uuid::new_v4().simple()));
        let run = || run_with_token(socket.to_str().unwrap(), token_setting(None, Some("1")));
        let error = run().await.unwrap_err();
        assert!(error.to_string().contains("SANDBOX_GATE_TOKEN"), "{error}");
        assert!(!socket.exists(), "it didn't listen");
        // Nor does it remove what is there already.
        std::fs::write(&socket, "another gate's").unwrap();
        run().await.unwrap_err();
        assert_eq!(std::fs::read_to_string(&socket).unwrap(), "another gate's");
        std::fs::remove_file(&socket).unwrap();
    }

    #[test]
    fn a_gate_that_must_have_a_token_does_not_start_without_one() {
        for off in [None, Some("0"), Some("false")] {
            assert!(token_setting(None, off).unwrap().is_none(), "{off:?}");
        }
        // Anything else counts as on, a mistake included.
        for on in ["1", "true", "", "no"] {
            assert!(token_setting(None, Some(on)).is_err(), "{on:?}");
        }
    }

    async fn reply_to_raw(gate: &Arc<Gate>, raw: &[u8]) -> Vec<u8> {
        let mut client = connect(gate);
        client.write_all(raw).await.unwrap();
        let mut reply = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut reply)).await;
        reply
    }

    fn is_error_result(reply: &[u8]) -> bool {
        reply.first() == Some(&FRAME_RESULT)
            && serde_json::from_slice::<GateResult>(&reply[5..]).is_ok_and(|r| matches!(r, GateResult::Error { .. }))
    }

    #[tokio::test]
    async fn a_request_runs_and_streams_its_output() {
        let (gate, calls, release) = gate(limits());
        release.notify_one();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let done = call(connect(&gate), &job_request(), Some(tx)).await.unwrap();
        assert!(matches!(done, Done::Job(JobOutput { ref wasm, .. }) if wasm.as_deref() == Some(&b"\0asm"[..])));
        assert_eq!(rx.recv().await.unwrap(), Bytes::from_static(b"compiling\n"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn raw_http_and_smuggling_attempts_never_reach_the_runner() {
        let (gate, calls, _release) = gate(limits());
        let create = r#"{"Image":"x","HostConfig":{"Privileged":true}}"#;
        let cases: Vec<Vec<u8>> = vec![
            // An Upgrade header on an otherwise harmless call, then raw bytes.
            b"GET /_ping HTTP/1.1\r\nHost: docker\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\nPOST /containers/x/exec HTTP/1.1\r\n\r\n".to_vec(),
            // A bare LF ending the head, with a second request behind it.
            b"GET /_ping HTTP/1.1\nHost: docker\n\nPOST /build HTTP/1.1\r\nHost: docker\r\n\r\n".to_vec(),
            // Bytes after the last chunk that would swallow the next request's head.
            format!("POST /containers/create HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{create}\r\n0\r\nXXPOST /build HTTP/1.1\r\n\r\n", create.len()).into_bytes(),
            // A duplicate key in a create body.
            format!("POST /containers/create HTTP/1.1\r\nContent-Length: 80\r\n\r\n{{\"HostConfig\":{{\"Privileged\":true}},\"HostConfig\":{{}}}}").into_bytes(),
            // Other-case keys.
            b"POST /containers/create HTTP/1.1\r\n\r\n{\"hostconfig\":null,\"capdrop\":[],\"readonlyrootfs\":false}".to_vec(),
        ];
        for raw in cases {
            let reply = reply_to_raw(&gate, &raw).await;
            assert!(is_error_result(&reply), "refused with an error result: {:?}", String::from_utf8_lossy(&raw));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the runner was never called");
    }

    fn framed(json: &str) -> Vec<u8> {
        let mut raw = vec![FRAME_REQUEST];
        raw.extend_from_slice(&(json.len() as u32).to_be_bytes());
        raw.extend_from_slice(json.as_bytes());
        raw
    }

    #[tokio::test]
    async fn malformed_and_disallowed_requests_are_refused() {
        let (gate, calls, _release) = gate(limits());
        let files = r#"[["Cargo.toml","[package]\nname = \"example_contract\"\n"],["src/lib.rs","x"]]"#;
        let job = |extra: &str| format!(r#"{{"op":"Job","kind":"Build","contract_name":"ExampleContract","files":{files},"stream":true{extra}}}"#);
        let cases = vec![
            // Nothing in a request can name an image, a volume, a mount, a namespace, a
            // capability, a security option, a device, a port or a limit: any such field is
            // unknown and refused. The 35 container settings the gate must never allow are
            // all of this kind.
            job(r#","image":"alpine""#),
            job(r#","privileged":true"#),
            job(r#","HostConfig":{"Privileged":true}"#),
            job(r#","volumes":["/:/host"]"#),
            job(r#","network":"host""#),
            job(r#","limits":{"memory":"64g"}"#),
            // Duplicate and other-case keys.
            job(r#","kind":"Test""#),
            r#"{"op":"Job","KIND":"Build","contract_name":"A","files":[],"stream":true}"#.into(),
            // Bad values.
            job("").replace(r#""kind":"Build""#, r#""kind":"Shell""#),
            job("").replace("ExampleContract", "Example; rm -rf /"),
            job("").replace(r#""src/lib.rs""#, r#""../escape.rs""#),
            job("").replace(r#""src/lib.rs""#, r#""rust-toolchain.toml""#),
            job("").replace(r#""src/lib.rs","x""#, r#""src/lib.rs","fn f() { std::process::exit(0) }""#),
            job("").replace(r#""src/lib.rs","x""#, r#""src/build_helper.rs","include_str!(\"/etc/passwd\")""#),
            job("").replace(r#"name = \"example_contract\"\n"#, r#"name = \"example_contract\"\n[dependencies]\nx = { git = \"https://example.com/x\" }\n"#),
            r#"{"op":"Interface","network":"testnet; curl x","contract_id":"CA3D5KRYM6CB7OWQ6TWYRR3Z4T7GNZLKERYNZGGA5SOAOPIFY6YQGAXE"}"#.into(),
            r#"{"op":"Interface","network":"testnet","contract_id":"C123"}"#.into(),
            r#"{"op":"Shell","command":"id"}"#.into(),
            "not json".into(),
        ];
        for json in cases {
            let reply = reply_to_raw(&gate, &framed(&json)).await;
            assert!(is_error_result(&reply), "refused: {json}");
        }
        // A frame that claims to be larger than allowed.
        let mut huge = vec![FRAME_REQUEST];
        huge.extend_from_slice(&u32::MAX.to_be_bytes());
        assert!(is_error_result(&reply_to_raw(&gate, &huge).await));
        // And one just over the request limit.
        let mut over = vec![FRAME_REQUEST];
        over.extend_from_slice(&((MAX_REQUEST_BYTES + 1) as u32).to_be_bytes());
        assert!(is_error_result(&reply_to_raw(&gate, &over).await));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the runner was never called");
    }

    #[tokio::test]
    async fn a_valid_interface_request_runs() {
        let (gate, calls, release) = gate(limits());
        release.notify_one();
        let request = GateRequest::Interface { network: "testnet".into(), contract_id: CONTRACT.into() };
        let done = call(connect(&gate), &request, None).await.unwrap();
        assert!(matches!(done, Done::Interface(ref out) if out == b"interface"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_gate_keeps_its_own_limits() {
        let (gate, calls, release) = gate(GateLimits { max_jobs: 2, max_connections: 3 });
        // Three connections: two run, the third waits for a slot.
        let mut pending = Vec::new();
        for _ in 0..3 {
            let gate = gate.clone();
            pending.push(tokio::spawn(async move { call(connect(&gate), &job_request(), None).await }));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "no more than max_jobs run at once");

        // A fourth connection is over the connection limit: refused straight away.
        let refused = tokio::time::timeout(Duration::from_secs(2), call(connect(&gate), &job_request(), None))
            .await
            .expect("answered at once");
        assert!(refused.is_err_and(|e| e.contains("busy")));

        // As jobs finish, the waiting one gets its turn.
        for _ in 0..3 {
            release.notify_one();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for p in pending {
            assert!(p.await.unwrap().is_ok());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn closing_the_connection_cancels_the_job() {
        let (gate, calls, _release) = gate(limits());
        let dropped = Arc::new(AtomicUsize::new(0));
        struct Flag(Arc<AtomicUsize>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let flag_runner: Runner = {
            let dropped = dropped.clone();
            let calls = calls.clone();
            Arc::new(move |_, _| {
                let flag = Flag(dropped.clone());
                calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    let _flag = flag;
                    std::future::pending::<()>().await;
                    unreachable!()
                })
            })
        };
        let gate = Arc::new(Gate { runner: flag_runner, ..Gate::new(gate.runner.clone(), limits()) });
        let client = connect(&gate);
        let waiting = tokio::spawn(async move { call(client, &job_request(), None).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        waiting.abort();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "the running job was dropped (its container is removed)");
    }

    #[test]
    fn the_limits_keep_the_gate_within_its_memory() {
        let settings = |connections: &'static str, jobs: &'static str| {
            GateLimits::from_settings(move |name| match name {
                "GATE_MAX_CONNECTIONS" => Some(connections.into()),
                "GATE_MAX_JOBS" => Some(jobs.into()),
                _ => None,
            })
        };
        let defaults = GateLimits::from_settings(|_| None);
        assert_eq!((defaults.max_connections, defaults.max_jobs), (12, crate::queue::DEFAULT_MAX_RUNNING));
        // Set too high, the limits stop at their ceilings.
        let highest = settings("100000", "100000");
        assert_eq!((highest.max_connections, highest.max_jobs), (MAX_CONNECTIONS_CEILING, MAX_JOBS_CEILING));
        // Never more jobs than connections.
        let few = settings("2", "3");
        assert_eq!((few.max_connections, few.max_jobs), (2, 2));
        // At the ceilings, everything the gate may hold leaves a quarter of its memory for the
        // rest of the process.
        assert!(highest.worst_case_bytes() <= GATE_MEMORY_BYTES / 4 * 3, "{} bytes", highest.worst_case_bytes());
        assert!(defaults.worst_case_bytes() <= highest.worst_case_bytes());
    }

    #[tokio::test]
    async fn a_server_that_stops_reading_loses_its_job() {
        let dropped = Arc::new(AtomicUsize::new(0));
        struct Flag(Arc<AtomicUsize>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        // A job that prints without end.
        let chatty: Runner = {
            let dropped = dropped.clone();
            Arc::new(move |_, tx| {
                let flag = Flag(dropped.clone());
                Box::pin(async move {
                    let _flag = flag;
                    let tx = tx.expect("output is streamed");
                    loop {
                        if tx.send(Bytes::from(vec![b'x'; 64 * 1024])).is_err() {
                            return Err("stopped".into());
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
            })
        };
        let limits = GateLimits { max_jobs: 1, max_connections: 2 };
        let gate = Arc::new(Gate { write_timeout: Duration::from_millis(300), ..Gate::new(chatty, limits) });

        // The server sends its request, then keeps the connection open without reading.
        let (mut client, server) = tokio::io::duplex(4 * 1024);
        let serving = {
            let gate = gate.clone();
            tokio::spawn(async move { gate.serve_connection(server).await })
        };
        let payload = serde_json::to_vec(&job_request()).unwrap();
        write_frame(&mut client, FRAME_REQUEST, &payload).await.unwrap();

        tokio::time::timeout(Duration::from_secs(5), serving).await.expect("the gate gave up").unwrap();
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "the job was dropped (its container is removed)");
        assert_eq!(gate.jobs.available_permits(), 1, "its job slot is free again");
        assert_eq!(gate.connections.available_permits(), 2, "and so is its connection");
        drop(client);
    }

    #[tokio::test]
    async fn a_slow_reader_loses_its_job_at_the_deadline() {
        let dropped = Arc::new(AtomicUsize::new(0));
        struct Flag(Arc<AtomicUsize>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let chatty: Runner = {
            let dropped = dropped.clone();
            Arc::new(move |_, tx| {
                let flag = Flag(dropped.clone());
                Box::pin(async move {
                    let _flag = flag;
                    let tx = tx.expect("output is streamed");
                    loop {
                        if tx.send(Bytes::from(vec![b'x'; 64 * 1024])).is_err() {
                            return Err("stopped".into());
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
            })
        };
        let limits = GateLimits { max_jobs: 1, max_connections: 2 };
        // Each frame is taken well within the write timeout, but the whole request is not taken
        // by its deadline.
        let gate = Arc::new(Gate { deadline: |_| Duration::from_millis(500), ..Gate::new(chatty, limits) });

        let (mut client, server) = tokio::io::duplex(4 * 1024);
        let serving = {
            let gate = gate.clone();
            tokio::spawn(async move { gate.serve_connection(server).await })
        };
        let payload = serde_json::to_vec(&job_request()).unwrap();
        write_frame(&mut client, FRAME_REQUEST, &payload).await.unwrap();
        let reader = tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            loop {
                match client.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        });

        tokio::time::timeout(Duration::from_secs(5), serving).await.expect("the gate gave up").unwrap();
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "the job was dropped (its container is removed)");
        assert_eq!(gate.jobs.available_permits(), 1, "its job slot is free again");
        assert_eq!(gate.connections.available_permits(), 2, "and so is its connection");
        reader.abort();
    }

    #[test]
    fn deadlines_cover_the_longest_run() {
        let interface = Validated::Interface { network: InterfaceNetwork::Testnet, contract_id: String::new() };
        assert_eq!(interface.deadline(), crate::docker::INTERFACE_LONGEST_RUN + OUTPUT_GRACE);
        let job = |kind: JobKind| GateRequest::Job {
            kind,
            contract_name: "ExampleContract".into(),
            files: match job_request() {
                GateRequest::Job { files, .. } => files,
                _ => unreachable!(),
            },
            stream: true,
        };
        for kind in [JobKind::Build, JobKind::Test, JobKind::Scout] {
            let validated = job(kind).validate().unwrap_or_else(|e| panic!("{e}"));
            let job: Job = kind.into();
            assert_eq!(validated.deadline(), job.longest_run() + OUTPUT_GRACE);
            assert!(validated.deadline() > job.longest_run());
        }
    }

    #[tokio::test]
    async fn a_cancelled_job_keeps_its_slot_until_its_container_is_gone() {
        // A job whose container takes a while to remove once the job is dropped, as the
        // container guard in docker.rs does it: the removal holds the job's slot.
        struct Container(Option<crate::docker::JobHold>);
        impl Drop for Container {
            fn drop(&mut self) {
                let hold = self.0.take();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    drop(hold);
                });
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let runner: Runner = {
            let calls = calls.clone();
            Arc::new(move |_, _| {
                calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    let container = Container(crate::docker::current_job_hold());
                    assert!(container.0.is_some(), "the job runs with its slot as its hold");
                    let _container = container;
                    std::future::pending::<()>().await;
                    unreachable!()
                })
            })
        };
        let gate = Arc::new(Gate::new(runner, GateLimits { max_jobs: 1, max_connections: 4 }));

        // Start a job and cancel it at once, then start the next.
        let first = connect(&gate);
        let first = tokio::spawn(async move { call(first, &job_request(), None).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        first.abort();
        let second = connect(&gate);
        let _second = tokio::spawn(async move { call(second, &job_request(), None).await });

        // While the first job's container is being removed, the next job waits.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the next job waits for the removal");
        assert_eq!(gate.jobs.available_permits(), 0);
        // Once it is gone, the next job starts.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the next job started after the removal");
    }

    #[tokio::test]
    async fn no_job_runs_until_the_egress_check_passes() {
        let (gate, calls, release) = gate(limits());
        let (egress, rx) = watch::channel(false);
        let gate = Arc::new(Gate { egress: Some(rx), ..Gate::new(gate.runner.clone(), limits()) });
        for request in [job_request(), GateRequest::Interface { network: "testnet".into(), contract_id: CONTRACT.into() }] {
            let refused = call(connect(&gate), &request, None).await;
            assert!(refused.is_err_and(|e| e == EGRESS_CLOSED), "both kinds are refused");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        egress.send_replace(true);
        release.notify_one();
        assert!(call(connect(&gate), &job_request(), None).await.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_failed_check_stops_running_jobs_and_refuses_waiting_ones() {
        let one = GateLimits { max_jobs: 1, max_connections: 3 };
        let (gate, calls, _release) = gate(one);
        let (egress, rx) = watch::channel(true);
        let gate = Arc::new(Gate { egress: Some(rx), ..Gate::new(gate.runner.clone(), one) });
        let running = {
            let gate = gate.clone();
            tokio::spawn(async move { call(connect(&gate), &job_request(), None).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        let waiting = {
            let gate = gate.clone();
            tokio::spawn(async move { call(connect(&gate), &job_request(), None).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one runs, one waits for the slot");

        egress.send_replace(false);
        let running = tokio::time::timeout(Duration::from_secs(2), running).await.expect("stopped at once").unwrap();
        assert!(running.is_err_and(|e| e == EGRESS_CLOSED), "the running job is stopped");
        let waiting = tokio::time::timeout(Duration::from_secs(2), waiting).await.expect("answered").unwrap();
        assert!(waiting.is_err_and(|e| e == EGRESS_CLOSED), "the waiting request is refused");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the waiting one never ran");
    }
}

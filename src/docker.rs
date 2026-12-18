//! Runs contract jobs (build, test, Scout) and contract-interface lookups in throwaway Docker
//! containers.
//!
//! Every container is isolated the same way:
//! - no host directories are mounted: the project goes in as a tar on stdin and is unpacked
//!   into a tmpfs `/workspace`; a built WASM comes back base64-encoded on stdout;
//! - no container can change the image: one that runs no project code has a read-only root
//!   filesystem, and a job's own changes go to its container's layer, which is removed with it;
//! - non-root user, all capabilities dropped, no privilege escalation, a process limit, and
//!   CPU, memory (swap off) and time limits;
//! - jobs that run project code (build, test, Scout) have no network. Dependencies are fetched
//!   first in a separate container that does have network but runs no project code
//!   (`cargo fetch` does not run build scripts or macros);
//! - the crate registry cache is shared, but mounted read-only wherever project code runs;
//! - every job starts from the image's `/target`, with the template dependencies pre-built, and
//!   its build output stays in its own container, so no job sees that of another. Only `/target`
//!   and the usual temporary directories are the job user's to write to; the tools, the toolchains
//!   and the rest of the image belong to root;
//! - projects may only use crates.io dependencies, projects are size-limited, and the shared
//!   registry cache is pruned when it grows past its cap.
//!
//! The content checks below (`is_safe_file_content`) only reject obviously unsuitable files;
//! the container isolation is what keeps jobs apart.

use std::{
    collections::HashMap,
    path::{Component, Path},
    process::Stdio,
    time::Duration,
};

use bytes::Bytes;
use regex::Regex;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};

pub const WASM_BASE64_START: &str = "<<<SOROBAN_WASM_BASE64_START>>>";
pub const WASM_BASE64_END: &str = "<<<SOROBAN_WASM_BASE64_END>>>";

const DEFAULT_JOB_TIMEOUT_SECS: u64 = 300;
const DEFAULT_SCOUT_TIMEOUT_SECS: u64 = 300;
const FETCH_TIMEOUT_SECS: u64 = 120;
const INTERFACE_TIMEOUT_SECS: u64 = 60;

/// The user id the sandbox image runs jobs as (created in Dockerfile.sandbox).
const SANDBOX_USER: &str = "10001:10001";

/// The Rust toolchain every sandbox container uses, whatever the project asks for. It must be
/// the dated nightly installed in Dockerfile.sandbox (ARG RUST_NIGHTLY); a test checks that.
const SANDBOX_TOOLCHAIN: &str = "nightly-2026-11-25";

/// Scout runs on the dated nightly its detectors are built for (ARG SCOUT_NIGHTLY in
/// Dockerfile.sandbox); it picks its detectors by the active toolchain.
const SCOUT_TOOLCHAIN: &str = "nightly-2025-09-18";

/// soroban-sdk 30's build script stops unless `stellar contract build` runs it, which it knows by
/// this variable. Scout compiles a contract without stellar-cli, to look at it rather than to
/// build it, so a Scout job sets the variable itself: to the version in the image (ARG
/// STELLAR_CLI_VERSION in Dockerfile.sandbox); a test checks that.
const SCOUT_STELLAR_CLI_VERSION: &str = "STELLAR_CLI_VERSION=30.0.1";

/// The Scout job. Scout hides two failures behind a clean-looking report, so the script turns
/// them into errors:
/// - without its dylint driver (built into the image, see Dockerfile.sandbox) Scout's analysis
///   can't run, yet Scout prints "0 findings";
/// - a contract that doesn't compile with Scout's toolchain is listed as "Compilation errors",
///   or nothing at all is analysed, and Scout still exits 0.
const SCOUT_SCRIPT: &str = concat!(
    "driver=\"$DYLINT_DRIVER_PATH/$RUSTUP_TOOLCHAIN-$(rustc -vV | sed -n 's/^host: //p')/dylint-driver\"; ",
    "if [ ! -x \"$driver\" ]; then ",
    "echo \"", "Scout couldn't analyse this contract: its analyzer isn't installed correctly on this server.", "\"; ",
    "exit 1; fi; ",
    // The status is kept in a file: the job script sets no pipefail, and `set -e` must not end
    // the script before the checks below.
    "{ status=0; ",
    "CARGO_BUILD_JOBS=2 cargo scout-audit --debug -v --scout-source /scout-audit --local-detectors /scout-audit/nightly || status=$?; ",
    "echo \"$status\" > \"${TMPDIR:-/tmp}/scout-status\"; } 2>&1 | ",
    // Scout asks crates.io for a newer Scout first, and a job has no network: its error (and
    // the cause on the next line) would look like a failed audit.
    "sed -u -e '/Failed to check for scout updates/d' -e '/Caused by: Failed to connect to crates.io API/d' ",
    // Its cargo is older than [lints.cargo], which the template's Cargo.toml uses.
    "-e '/unused manifest key `lints.cargo`/d' -e '/consider passing `-Zcargo-lints`/d' | tee \"${TMPDIR:-/tmp}/scout-output\"; ",
    // Only Scout's own words count: its summary row for a crate ("| name | Compilation errors |")
    // and its whole "Nothing was analyzed" line, colours removed. The same phrase quoted from
    // the contract's source by the compiler doesn't.
    "plain=$(sed 's/\\x1b\\[[0-9;]*m//g' \"${TMPDIR:-/tmp}/scout-output\"); ",
    "if printf '%s\\n' \"$plain\" | grep -qE '^\\|[^|]*\\| *Compilation errors *\\|' ",
    "|| printf '%s\\n' \"$plain\" | grep -qxF 'Nothing was analyzed. Check your build system for errors.'; then ",
    "echo \"", "Scout couldn't analyse this contract: it doesn't compile with the Rust toolchain Scout uses, ",
    "so the report above is incomplete. Build and Test aren't affected.", "\"; ",
    "exit 1; fi; ",
    "if [ \"$(cat \"${TMPDIR:-/tmp}/scout-status\")\" != 0 ]; then ",
    "echo \"", "Scout couldn't finish the audit; see the output above.", "\"; ",
    "exit 1; fi"
);

/// Most output a sandbox job may produce. Beyond this the job is stopped. The stdout limit
/// is for the base64 WASM; the stderr limit is for the build log, which is also all that is
/// streamed to the page.
pub(crate) const MAX_STDOUT_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_STDERR_BYTES: usize = 2 * 1024 * 1024;

/// The most files, and the most bytes in all files together, a project may have.
const MAX_PROJECT_FILES: usize = 100;
const MAX_PROJECT_BYTES: usize = 2 * 1024 * 1024;

/// Default size cap of the shared registry cache, in MB (`SANDBOX_REGISTRY_MAX_MB`), and how
/// often at most it is checked (`SANDBOX_REGISTRY_PRUNE_SECS`).
const DEFAULT_REGISTRY_MAX_MB: u64 = 5120;
const DEFAULT_REGISTRY_PRUNE_SECS: u64 = 600;
const PRUNE_TIMEOUT_SECS: u64 = 120;
/// Past this share of its cap, the registry cache is pruned even if jobs must wait for it.
const REGISTRY_FORCE_PRUNE_PERCENT: u64 = 150;

/// Jobs hold this shared from their fetch to the end of the job; pruning the registry cache
/// needs it exclusively. While jobs run, pruning is left to the next job that starts with
/// nothing else running, unless the cache is far past its cap (see `prune_registry_if_idle`).
static REGISTRY_IN_USE: once_cell::sync::Lazy<tokio::sync::RwLock<()>> =
    once_cell::sync::Lazy::new(|| tokio::sync::RwLock::new(()));
static LAST_PRUNE_CHECK: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// The crate versions the sandbox image is built with (Dockerfile.sandbox uses the same file), for
/// both templates. Every project gets it as its Cargo.lock: without one, Cargo takes the newest
/// version of everything, and each crate released since the image was built makes a job compile
/// that crate and all that depends on it again. It doesn't limit a project: Cargo adds what the
/// manifest names beyond this, and moves a crate the manifest wants in another version.
const TEMPLATE_LOCK: &str = include_str!("template.Cargo.lock");
const LOCK_FILE: &str = "Cargo.lock";

/// How much of the log a stopped job still returns when its output was not streamed.
const STOPPED_JOB_LOG_TAIL_BYTES: usize = 32 * 1024;

/// Manifest keys that would take a dependency from anywhere but crates.io.
const NON_CRATES_IO_KEYS: &[&str] = &["git", "path", "registry", "registry-index", "branch", "tag", "rev"];
const DEPENDENCY_TABLES: &[&str] = &[
    "dependencies",
    "dev-dependencies",
    "dev_dependencies",
    "build-dependencies",
    "build_dependencies",
];

/// File names a project may not contain: they would choose the toolchain the sandbox runs.
const FORBIDDEN_FILE_NAMES: &[&str] = &["rust-toolchain", "rust-toolchain.toml"];

/// Dotfiles that projects commonly have and no job reads: they are left out of the job instead
/// of failing it. Any other name that starts with a dot is refused, since such files can change
/// what a tool does (`.cargo/config.toml`). `KEPT_DOTFILES` in frontend/js/workspace-import.js
/// is the same list.
const SKIPPED_DOTFILES: &[&str] = &[".gitignore", ".gitattributes", ".editorconfig"];

/// How the name of a licence file starts, in lower case (`LICENSE`, `License-MIT`, `notice.txt`).
const LICENCE_FILE_NAMES: &[&str] = &["license", "licence", "copying", "notice"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Build,
    Test,
    Scout,
}

impl Job {
    fn command(self) -> &'static str {
        match self {
            Job::Build => "stellar contract build",
            Job::Test => "cargo test",
            Job::Scout => SCOUT_SCRIPT,
        }
    }

    fn toolchain(self) -> &'static str {
        match self {
            Job::Scout => SCOUT_TOOLCHAIN,
            _ => SANDBOX_TOOLCHAIN,
        }
    }

    fn timeout(self) -> Duration {
        match self {
            Job::Scout => env_secs("SCOUT_TIMEOUT_SECS", DEFAULT_SCOUT_TIMEOUT_SECS),
            _ => env_secs("BUILD_TIMEOUT_SECS", DEFAULT_JOB_TIMEOUT_SECS),
        }
    }

    /// The longest a job request can take within its own limits. The worst order: this job
    /// checks the registry cache's size, finds it far past its cap, waits for the longest job
    /// running to finish, prunes (and removes the prune container if that failed), then
    /// fetches and runs. A job that waits behind another job's prune waits for less.
    pub fn longest_run(self) -> Duration {
        let size_check = Duration::from_secs(PRUNE_TIMEOUT_SECS);
        let prune = Duration::from_secs(PRUNE_TIMEOUT_SECS) + REMOVE_INTERVAL * REMOVE_ATTEMPTS;
        let fetch = Duration::from_secs(FETCH_TIMEOUT_SECS);
        let longest_other = fetch + Job::Build.timeout().max(Job::Scout.timeout());
        size_check + longest_other + prune + fetch + self.timeout()
    }
}

/// The longest an interface lookup can take within its own limits.
pub const INTERFACE_LONGEST_RUN: Duration = Duration::from_secs(INTERFACE_TIMEOUT_SECS);

/// Docker CLI processes that remove containers of dropped jobs may run at once, so cancelled
/// jobs can't start an unbounded number of them.
pub(crate) const MAX_CLEANUP_PROCESSES: usize = 2;
static CLEANUP_PROCESSES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_CLEANUP_PROCESSES);

/// What a finished job produced. `output` is everything the job printed; `wasm` is the built
/// contract for `Job::Build`.
#[derive(Debug, Default)]
pub struct JobOutput {
    pub output: Vec<u8>,
    pub wasm: Option<Vec<u8>>,
}

/// Where the sandbox containers come from and which volumes they use. All overridable through
/// the environment so the hosted setup can point at its own image and volumes.
#[derive(Debug, Clone)]
pub struct SandboxConfig {
    pub image: String,
    pub registry_volume: String,
    /// The registry cache is pruned back below this size (MB) when it has grown past it.
    pub registry_max_mb: u64,
    /// How often at most the registry cache size is checked.
    pub registry_prune_every: Duration,
    /// The egress proxy (`SANDBOX_EGRESS_PROXY`, a name or an IPv4 address). When set, a
    /// container with network reaches the hosts its job needs only through it.
    pub egress_proxy: Option<String>,
}

impl SandboxConfig {
    pub fn from_env() -> Self {
        let read = |name: &str, default: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_string())
        };
        Self {
            image: read("SANDBOX_IMAGE", "wasm_sandbox:latest"),
            registry_volume: read("SANDBOX_REGISTRY_VOLUME", "soropg-registry"),
            registry_max_mb: read("SANDBOX_REGISTRY_MAX_MB", "")
                .parse()
                .ok()
                .filter(|mb| *mb > 0)
                .unwrap_or(DEFAULT_REGISTRY_MAX_MB),
            registry_prune_every: env_secs("SANDBOX_REGISTRY_PRUNE_SECS", DEFAULT_REGISTRY_PRUNE_SECS),
            egress_proxy: Some(read("SANDBOX_EGRESS_PROXY", "")).filter(|v| !v.is_empty()),
        }
    }
}

/// The hosts the fetch step downloads from: crates.io's sparse index and its crate files.
pub const FETCH_HOSTS: &[&str] = &["index.crates.io", "static.crates.io"];

/// `--add-host` arguments that send `hosts` to the egress proxy, when one is configured.
/// Without one, the container resolves names itself.
async fn egress_args(config: &SandboxConfig, hosts: &[&str]) -> Result<Vec<String>, String> {
    let Some(proxy) = config.egress_proxy.as_deref() else {
        return Ok(Vec::new());
    };
    Ok(add_host_args(hosts, resolve_egress_proxy(proxy).await?))
}

async fn resolve_egress_proxy(proxy: &str) -> Result<std::net::Ipv4Addr, String> {
    if let Ok(ip) = proxy.parse::<std::net::Ipv4Addr>() {
        return Ok(ip);
    }
    let found = tokio::time::timeout(Duration::from_secs(10), tokio::net::lookup_host((proxy, 0)))
        .await
        .map_err(|_| "the egress proxy's address didn't resolve in time".to_string())?
        .map_err(|e| format!("the egress proxy's address didn't resolve: {e}"))?;
    found
        .filter_map(|a| match a.ip() {
            std::net::IpAddr::V4(ip) => Some(ip),
            std::net::IpAddr::V6(_) => None,
        })
        .next()
        .ok_or_else(|| "the egress proxy has no IPv4 address".to_string())
}

fn add_host_args(hosts: &[&str], ip: std::net::Ipv4Addr) -> Vec<String> {
    hosts.iter().flat_map(|host| ["--add-host".to_string(), format!("{host}:{ip}")]).collect()
}

fn env_secs(name: &str, default: u64) -> Duration {
    let secs = std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default);
    Duration::from_secs(secs)
}

fn timeout_message(timeout: Duration) -> String {
    format!(
        "The job took longer than {} seconds and was stopped. Large test suites are best run locally with stellar-cli.",
        timeout.as_secs()
    )
}

fn container_name() -> String {
    format!("soropg-{}", uuid::Uuid::new_v4().simple())
}

/// Stops the named sandbox container if the job ends any way other than normally: a timeout,
/// or the request being dropped because the user went away. Without this the container would
/// keep using CPU after its build-queue slot was handed to the next job.
/// What a job holds until every container it started is gone, removal included. The gate
/// puts the job's slot here, so a cancelled job's containers count against the job limit
/// until they are removed.
pub type JobHold = std::sync::Arc<dyn std::any::Any + Send + Sync>;

tokio::task_local! {
    pub static JOB_HOLD: JobHold;
}

/// The hold of the job this task runs, if any.
pub fn current_job_hold() -> Option<JobHold> {
    JOB_HOLD.try_with(|hold| hold.clone()).ok()
}

struct ContainerGuard {
    name: String,
    armed: bool,
    /// Kept until the container is gone.
    hold: Option<JobHold>,
}

impl ContainerGuard {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            armed: true,
            hold: current_job_hold(),
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    #[cfg(test)]
    fn disarmed(mut self) -> Self {
        self.disarm();
        self
    }
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let name = self.name.clone();
        let hold = self.hold.take();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    remove_container_until_gone(&name).await;
                    drop(hold);
                });
            }
            Err(_) => {
                let _ = blocking_docker_command()
                    .args(["rm", "--force", "--volumes", &name])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

fn docker_command() -> tokio::process::Command {
    tokio::process::Command::new("docker")
}

fn blocking_docker_command() -> std::process::Command {
    std::process::Command::new("docker")
}

/// Label on every sandbox container, so leftovers can be found after a restart.
const SANDBOX_LABEL: &str = "soropg.sandbox=1";

/// How often, and how far apart, to try removing a container. Keeps trying for a while because
/// the Docker daemon may still be creating it when the job is dropped.
const REMOVE_ATTEMPTS: u32 = 15;
const REMOVE_INTERVAL: Duration = Duration::from_secs(2);

async fn container_exists(name: &str) -> Option<bool> {
    let output = docker_command()
        .args(["ps", "--all", "--quiet", "--filter", &format!("name=^{}$", name)])
        .output()
        .await
        .ok()?;
    output
        .status
        .success()
        .then(|| !String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

async fn remove_container_until_gone(name: &str) {
    let mut gone_checks = 0;
    for _ in 0..REMOVE_ATTEMPTS {
        {
            let _process = CLEANUP_PROCESSES.acquire().await;
            let _ = docker_command()
                .args(["rm", "--force", "--volumes", name])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
        tokio::time::sleep(REMOVE_INTERVAL).await;
        let exists = {
            let _process = CLEANUP_PROCESSES.acquire().await;
            container_exists(name).await
        };
        match exists {
            // Gone twice in a row: the daemon is not still creating it.
            Some(false) => {
                gone_checks += 1;
                if gone_checks >= 2 {
                    return;
                }
            }
            _ => gone_checks = 0,
        }
    }
    tracing::error!(container = %name, "could not remove sandbox container; it may still be running");
}

/// Removes sandbox containers left over from an earlier run of the server (a crash or a
/// restart), which would otherwise keep using CPU outside the build queue, and the volumes that jobs
/// had until December 2026.
pub async fn remove_leftover_sandboxes() {
    remove_leftover_containers().await;
    let _ = docker_command()
        .args(["volume", "prune", "--force", "--filter", &format!("label={}", SANDBOX_LABEL)])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

async fn remove_leftover_containers() {
    let output = match docker_command()
        .args(["ps", "--all", "--quiet", "--filter", &format!("label={}", SANDBOX_LABEL)])
        .output()
        .await
    {
        Ok(output) if output.status.success() => output,
        _ => {
            tracing::warn!("could not list leftover sandbox containers");
            return;
        }
    };
    let ids: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    if ids.is_empty() {
        return;
    }
    tracing::info!(count = ids.len(), "removing leftover sandbox containers");
    let _ = docker_command()
        .args(["rm", "--force", "--volumes"])
        .args(&ids)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// Wraps a sandbox script so the container stops itself even if the server is gone: a little
/// longer than the server-side limit, which normally fires first.
fn self_limited(script: String, timeout: Duration) -> Vec<String> {
    vec![
        "timeout".to_string(),
        "--signal=KILL".to_string(),
        (timeout.as_secs() + 30).to_string(),
        "bash".to_string(),
        "-c".to_string(),
        script,
    ]
}

/// Resource and isolation settings for one container.
struct Limits {
    network: bool,
    read_only_root: bool,
    cpus: &'static str,
    memory: &'static str,
    pids: &'static str,
}

/// A job that compiles the templates' dependencies itself needs 2.0 GB for the tests (two rustc,
/// each on its own stellar-xdr), and more to keep the files it reads in memory: it is killed at
/// 2 GB.
///
/// Its root filesystem isn't read-only: `/target` is the image's own, and copying its 4 GB to a
/// volume for every job would take longer than the job.
const JOB_LIMITS: Limits = Limits {
    network: false,
    read_only_root: false,
    cpus: "2",
    memory: "3g",
    pids: "512",
};

/// The disk space a job may use: what it writes to its container's own layer, `/target` included. A
/// job that compiles all of a template's dependencies itself writes about 0.5 GB.
const JOB_DISK_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// How often a running job's disk use is looked at.
const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(2);
/// A job whose disk use isn't known for this long is stopped, so one can't avoid the limit by
/// writing files that Docker can't count, or not in time.
const DISK_CHECK_PATIENCE: Duration = Duration::from_secs(30);

const FETCH_LIMITS: Limits = Limits {
    network: true,
    read_only_root: true,
    cpus: "1",
    memory: "1g",
    pids: "256",
};

const PRUNE_LIMITS: Limits = Limits {
    network: false,
    read_only_root: true,
    cpus: "1",
    memory: "256m",
    pids: "64",
};

const INTERFACE_LIMITS: Limits = Limits {
    network: true,
    read_only_root: true,
    cpus: "1",
    memory: "512m",
    pids: "128",
};

/// The `docker run` arguments shared by every sandbox container, up to (not including) the
/// volumes, environment and image.
fn isolation_args(name: &str, limits: &Limits, toolchain: &str) -> Vec<String> {
    [
        "run",
        "--rm",
        "--interactive",
        "--name",
        name,
        "--label",
        SANDBOX_LABEL,
        "--user",
        SANDBOX_USER,
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        if limits.read_only_root { "--read-only" } else { "--read-only=false" },
        "--tmpfs",
        "/tmp:rw,exec,nosuid,nodev,size=1g,mode=1777",
        "--tmpfs",
        "/workspace:rw,exec,nosuid,nodev,size=256m,mode=1777",
        "--pids-limit",
        limits.pids,
        "--cpus",
        limits.cpus,
        "--memory",
        limits.memory,
        "--memory-swap",
        limits.memory,
        "--network",
        if limits.network { "bridge" } else { "none" },
        "--env",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain(std::iter::once(format!("RUSTUP_TOOLCHAIN={}", toolchain)))
    .collect()
}

/// Printed at the end of a failed job if the kernel killed one of its processes for going over
/// the job's memory limit; all the job itself says then is that a process got SIGKILL.
macro_rules! out_of_memory_note {
    () => {
        "The job ran out of memory (a job may use 3 GB). A project with many dependencies is best built locally with stellar-cli."
    };
}
#[cfg(test)]
const OUT_OF_MEMORY_NOTE: &str = out_of_memory_note!();

/// Shell prologue run inside every job container: a private CARGO_HOME whose registry is the
/// read-only shared cache, then the project unpacked from stdin.
const JOB_PROLOGUE: &str = concat!(
    "set -eu; ",
    // The container's own cgroup; the note leaves the job's exit status as it is.
    "trap 'if [ $? -ne 0 ] && grep -qs \"^oom_kill [1-9]\" /sys/fs/cgroup/memory.events; then echo \"",
    out_of_memory_note!(),
    "\" >&2; fi' EXIT; ",
    "mkdir -p /tmp/cargo-home/bin /tmp/home /workspace/project; ",
    // Scout looks for rustup in $CARGO_HOME/bin.
    "ln -s /usr/local/cargo/bin/rustup /tmp/cargo-home/bin/rustup; ",
    "ln -s /cargo-registry/registry /tmp/cargo-home/registry; ",
    "if [ -d /cargo-registry/git ]; then ln -s /cargo-registry/git /tmp/cargo-home/git; fi; ",
    "tar -x -C /workspace/project; ",
    "cd /workspace/project; "
);

fn job_script(job: Job, wasm_name: &str) -> String {
    match job {
        // Everything the build prints goes to stderr (streamed to the user); stdout carries
        // only the WASM, so nothing the project prints can be mistaken for it.
        Job::Build => format!(
            concat!(
                "{prologue}",
                "{{ {command}; }} 1>&2; ",
                "wasm=/target/wasm32v1-none/release/{wasm_name}.wasm; ",
                "if [ ! -f \"$wasm\" ]; then ",
                "wasm=\"$(ls -t /target/wasm32v1-none/release/*.wasm 2>/dev/null | grep -v '\\.optimized\\.wasm$' | head -n 1)\"; ",
                "fi; ",
                "if [ -z \"$wasm\" ] || [ ! -f \"$wasm\" ]; then echo 'No WASM artifact was produced.' >&2; exit 1; fi; ",
                "echo \"Built $(basename \"$wasm\") ($(stat -c %s \"$wasm\") bytes)\" >&2; ",
                "printf '%s\\n' '{start}'; base64 -w0 \"$wasm\"; printf '\\n%s\\n' '{end}'"
            ),
            prologue = JOB_PROLOGUE,
            command = job.command(),
            wasm_name = wasm_name,
            start = WASM_BASE64_START,
            end = WASM_BASE64_END,
        ),
        Job::Test | Job::Scout => format!("{}{{ {}; }} 1>&2", JOB_PROLOGUE, job.command()),
    }
}

const FETCH_SCRIPT: &str = concat!(
    "set -eu; ",
    // Nothing in the shared registry needs to be executable: cleared before the fetch and again
    // on the way out, whether or not the fetch succeeded.
    "strip_exec() { find /cargo-registry/registry /cargo-registry/git -type f -perm /111 -exec chmod a-x {} + 2>/dev/null || true; }; ",
    "trap strip_exec EXIT; ",
    "strip_exec; ",
    "mkdir -p /workspace/project; ",
    "tar -x -C /workspace/project; ",
    "cd /workspace/project; ",
    // Call the pinned toolchain's cargo directly rather than through the rustup proxy.
    "\"$(rustup which cargo)\" fetch --quiet 1>&2"
);

/// Keeps the shared cache under REGISTRY_MAX_MB. Does nothing while the cache is within the cap;
/// past it, removes the oldest unpacked crates (and their downloads) until the cache is below
/// 80% of the cap, except the ones the image came with. Runs only while no job uses the
/// registry; a crate a later project needs is fetched again. REGISTRY_DIR and
/// REGISTRY_BASELINE are only set by tests.
const PRUNE_SCRIPT: &str = concat!(
    "set -eu; ",
    r#"reg=${REGISTRY_DIR:-/cargo-registry}; baseline=${REGISTRY_BASELINE:-/opt/registry-baseline.txt}; "#,
    r#"used=$(du -sk "$reg" 2>/dev/null | cut -f1); max=$((REGISTRY_MAX_MB * 1024)); "#,
    r#"if [ "$used" -gt "$max" ]; then "#,
    r#"echo "Pruning the crate cache ($((used / 1024)) MB)"; "#,
    r#"keep=$(cat "$baseline" 2>/dev/null || true); "#,
    r#"find "$reg/registry/src" -mindepth 2 -maxdepth 2 -type d -printf '%T@ %p\n' | sort -n | "#,
    r#"while read -r _ dir; do "#,
    r#"[ "$used" -le $((max * 8 / 10)) ] && break; "#,
    r#"crate=${dir##*/}; "#,
    r#"if printf '%s\n' "$keep" | grep -qxF -- "$crate"; then continue; fi; "#,
    r#"index=${dir%/*}; index=${index##*/}; "#,
    r#"file=$reg/registry/cache/$index/$crate.crate; "#,
    r#"size=$(du -skc "$dir" "$file" 2>/dev/null | tail -n 1 | cut -f1); "#,
    r#"rm -rf "$dir" "$file"; used=$((used - size)); "#,
    r#"done; fi"#
);

/// A validated project, ready to be sent into a container.
#[derive(Debug, Clone)]
pub struct Project {
    /// Relative path -> content, already normalised (e.g. lib.rs -> src/lib.rs).
    files: Vec<(String, String)>,
    contract_name: String,
    /// Tests only: send toolchain files into the container instead of dropping them, to show
    /// that they have no effect there either.
    #[cfg(test)]
    send_toolchain_files: bool,
}

impl Project {
    /// Validates the submitted files and works out the contract name.
    pub fn prepare(code: &str, files: Option<HashMap<String, String>>) -> Result<Self, String> {
        if !is_safe_file_content(code) {
            return Err("Unsafe code content detected in main file".to_string());
        }
        let contract_name = extract_contract_name(code).unwrap_or_else(|| "project".to_string());

        let files_map = files.ok_or_else(|| "Files are required but not provided".to_string())?;
        if files_map.len() > MAX_PROJECT_FILES {
            return Err(format!("A project may have at most {} files.", MAX_PROJECT_FILES));
        }
        let total_bytes: usize = files_map.iter().map(|(path, content)| path.len() + content.len()).sum();
        if total_bytes > MAX_PROJECT_BYTES {
            return Err(format!(
                "A project may be at most {} MB in total.",
                MAX_PROJECT_BYTES / (1024 * 1024)
            ));
        }
        let custom_cargo = files_map
            .get("Cargo.toml")
            .ok_or_else(|| "Cargo.toml file is required but not provided".to_string())?;
        if !is_safe_file_content(custom_cargo) {
            return Err("Unsafe content detected in Cargo.toml".to_string());
        }
        check_dependency_sources("Cargo.toml", custom_cargo)?;

        let package_name = to_snake_case(&contract_name);
        let updated_cargo =
            custom_cargo.replace("name = \"project\"", &format!("name = \"{}\"", package_name));

        let mut out = vec![("Cargo.toml".to_string(), updated_cargo)];
        let mut filenames: Vec<_> = files_map.keys().cloned().collect();
        filenames.sort();
        for filename in filenames {
            if filename == "Cargo.toml" || filename == "Cargo.lock" || filename.ends_with("/Cargo.lock") {
                continue;
            }
            // What isn't checked isn't sent: these stay out of the job, not just out of the checks.
            if is_skipped_dotfile(&filename) || is_documentation(&filename) {
                continue;
            }
            let target_path = legacy_workspace_path(&filename, &files_map);
            if !is_safe_relative_path(&target_path) {
                return Err(format!(
                    "Invalid filename: {target_path}\nRemove {target_path} from the workspace and try again."
                ));
            }
            if is_forbidden_file(&target_path) {
                return Err(format!(
                    "{target_path} is not supported here: the playground always uses its own Rust toolchain.\n\
                     Remove {target_path} from the workspace and try again."
                ));
            }
            let content = &files_map[&filename];
            if !is_safe_file_content(content) {
                return Err(format!(
                    "Unsafe content detected in file: {filename}\nChange or remove {filename} and try again."
                ));
            }
            if is_manifest(&target_path) {
                check_dependency_sources(&target_path, content)?;
            }
            out.push((target_path, content.clone()));
        }

        Ok(Self {
            files: out,
            contract_name,
            #[cfg(test)]
            send_toolchain_files: false,
        })
    }

    /// Builds a project directly from files, without the content checks. For tests of the
    /// isolation itself, which must hold even for content the checks would reject.
    #[cfg(test)]
    pub fn unchecked(files: Vec<(String, String)>, contract_name: &str) -> Self {
        Self {
            files,
            contract_name: contract_name.to_string(),
            send_toolchain_files: false,
        }
    }

    /// Like `unchecked`, and toolchain files are sent into the container as well.
    #[cfg(test)]
    pub fn unchecked_with_toolchain_files(files: Vec<(String, String)>, contract_name: &str) -> Self {
        Self {
            send_toolchain_files: true,
            ..Self::unchecked(files, contract_name)
        }
    }

    #[cfg(test)]
    fn sends_toolchain_files(&self) -> bool {
        self.send_toolchain_files
    }

    #[cfg(not(test))]
    fn sends_toolchain_files(&self) -> bool {
        false
    }

    /// A project as the gate receives it from the server: already prepared, checked again here
    /// for everything that matters to the sandbox (paths, toolchain files, sizes, file contents,
    /// dependency sources, the contract name, which ends up in the job's script).
    pub fn from_gate_request(files: Vec<(String, String)>, contract_name: &str) -> Result<Self, String> {
        let name_ok = !contract_name.is_empty()
            && contract_name.len() <= 64
            && contract_name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !name_ok {
            return Err("not a contract name".into());
        }
        if files.len() > MAX_PROJECT_FILES {
            return Err(format!("A project may have at most {} files.", MAX_PROJECT_FILES));
        }
        let total: usize = files.iter().map(|(p, c)| p.len() + c.len()).sum();
        if total > MAX_PROJECT_BYTES {
            return Err(format!("A project may be at most {} MB in total.", MAX_PROJECT_BYTES / (1024 * 1024)));
        }
        let package_name_line = format!("name = \"{}\"", to_snake_case(contract_name));
        let mut seen = std::collections::HashSet::new();
        for (path, content) in &files {
            if !is_safe_relative_path(path) {
                return Err(format!("Invalid filename: {}", path));
            }
            if !seen.insert(path.as_str()) {
                return Err(format!("Duplicate file: {}", path));
            }
            if is_forbidden_file(path) {
                return Err(format!("{} is not supported here.", path));
            }
            // The same text the server checked: its Cargo.toml as it was before `prepare` filled
            // in the package name.
            let checked = if path == "Cargo.toml" {
                std::borrow::Cow::Owned(content.replace(&package_name_line, "name = \"project\""))
            } else {
                std::borrow::Cow::Borrowed(content.as_str())
            };
            if !is_safe_file_content(&checked) {
                return Err(format!("Unsafe content detected in file: {}", path));
            }
            if is_manifest(path) {
                check_dependency_sources(path, content)?;
            }
        }
        if !files.iter().any(|(p, _)| p == "Cargo.toml") {
            return Err("Cargo.toml file is required but not provided".into());
        }
        Ok(Self {
            files,
            contract_name: contract_name.to_string(),
            #[cfg(test)]
            send_toolchain_files: false,
        })
    }

    pub fn wasm_name(&self) -> String {
        to_snake_case(&self.contract_name)
    }

    fn tar(&self) -> Result<Vec<u8>, String> {
        self.tar_with(|_, content| content)
    }

    /// What the fetch step gets: the manifests as they are, every other file present but empty,
    /// so Cargo sees the same targets without any project code being there.
    fn manifests_tar(&self) -> Result<Vec<u8>, String> {
        self.tar_with(|path, content| if is_manifest(path) { content } else { "" })
    }

    fn tar_with<'a>(&'a self, content_for: impl Fn(&str, &'a str) -> &'a str) -> Result<Vec<u8>, String> {
        // Files carry the time they are sent, so Cargo always sees them as newer than any build
        // output the job starts with.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut builder = tar::Builder::new(Vec::new());
        let mut append = |path: &str, content: &str| {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mtime(now);
            // Never executable, whatever the project intends.
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, path, content.as_bytes())
                .map_err(|e| e.to_string())
        };
        for (path, content) in &self.files {
            if !is_safe_relative_path(path) {
                return Err(format!("Invalid filename: {}", path));
            }
            // A project's own lock file is never used (see TEMPLATE_LOCK).
            if file_name(path) == LOCK_FILE {
                continue;
            }
            let content = if is_forbidden_file(path) {
                if !self.sends_toolchain_files() {
                    continue;
                }
                content.as_str()
            } else {
                content_for(path, content)
            };
            append(path, content)?;
        }
        append(LOCK_FILE, TEMPLATE_LOCK)?;
        builder.into_inner().map_err(|e| e.to_string())
    }
}

struct ContainerRun {
    success: bool,
    status: String,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Starts a container, feeds it `stdin`, streams its stderr to `tx` (if given) and collects
/// both streams. Kills the container on timeout or when the caller drops the future.
async fn run_container(
    args: Vec<String>,
    stdin: Vec<u8>,
    name: &str,
    timeout: Duration,
    tx: Option<mpsc::UnboundedSender<Bytes>>,
) -> Result<ContainerRun, String> {
    run_process("docker", args, stdin, name, timeout, tx, OutputLimits::default()).await
}

#[derive(Debug, Clone, Copy)]
struct OutputLimits {
    stdout: usize,
    stderr: usize,
}

impl Default for OutputLimits {
    fn default() -> Self {
        Self {
            stdout: MAX_STDOUT_BYTES,
            stderr: MAX_STDERR_BYTES,
        }
    }
}

/// What a stream has produced so far; shared so it can still be read if the job is stopped.
type Collected = std::sync::Arc<std::sync::Mutex<Vec<u8>>>;

fn take_collected(collected: &Collected) -> Vec<u8> {
    std::mem::take(&mut *collected.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Reads a stream into `collected` up to `limit` bytes, forwarding what it reads to `tx` if
/// given. Reports on `overflow` and stops as soon as the limit is passed.
async fn collect_capped<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
    tx: Option<mpsc::UnboundedSender<Bytes>>,
    overflow: mpsc::UnboundedSender<&'static str>,
    stream: &'static str,
    collected: Collected,
) {
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                {
                    let mut collected = collected.lock().unwrap_or_else(|e| e.into_inner());
                    if collected.len() + n > limit {
                        let _ = overflow.send(stream);
                        break;
                    }
                    collected.extend_from_slice(&chunk[..n]);
                }
                if let Some(tx) = &tx {
                    let _ = tx.send(Bytes::copy_from_slice(&chunk[..n]));
                }
            }
        }
    }
}

/// The bytes in a container's own layer; None if Docker doesn't say (no such container, or it
/// couldn't count them).
async fn container_layer_bytes(name: &str) -> Option<u64> {
    let output = docker_command()
        .args(["container", "inspect", "--size", "--format", "{{.SizeRw}}", name])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    // Docker says -1 when it couldn't count them, which isn't a u64.
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// Looks at a job's disk use (`measure`) every `interval`. Ends only when the job has to be stopped,
/// with what to tell the user: it is over `limit`, or its use has not been known for `patience`.
async fn watch_disk_use<M, F>(mut measure: M, limit: u64, interval: Duration, patience: Duration) -> String
where
    M: FnMut() -> F,
    F: std::future::Future<Output = Option<u64>>,
{
    let mut known = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(interval).await;
        match tokio::time::timeout_at(known + patience, measure()).await {
            Ok(Some(bytes)) if bytes > limit => {
                tracing::warn!(bytes, limit, "stopped a job that used too much disk space");
                return format!("The job used more than {} MB of disk space and was stopped.", limit / (1024 * 1024));
            }
            Ok(Some(_)) => known = tokio::time::Instant::now(),
            _ if known.elapsed() >= patience => {
                tracing::warn!("stopped a job whose disk use isn't known");
                return "The job was stopped because its disk use could not be checked. Please try again.".into();
            }
            _ => {}
        }
    }
}

async fn run_process(
    program: &str,
    args: Vec<String>,
    stdin: Vec<u8>,
    name: &str,
    timeout: Duration,
    tx: Option<mpsc::UnboundedSender<Bytes>>,
    limits: OutputLimits,
) -> Result<ContainerRun, String> {
    let mut guard = ContainerGuard::new(name);
    let mut command = if program == "docker" {
        docker_command()
    } else {
        tokio::process::Command::new(program)
    };
    let mut child = command
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Could not start the sandbox: {}", e))?;

    let mut child_stdin = child.stdin.take().ok_or("Failed to open sandbox stdin")?;
    let stdout = child.stdout.take().ok_or("Failed to capture stdout")?;
    let stderr = child.stderr.take().ok_or("Failed to capture stderr")?;

    let feed = tokio::spawn(async move {
        let _ = child_stdin.write_all(&stdin).await;
        let _ = child_stdin.shutdown().await;
    });
    let streamed = tx.is_some();
    let (overflow_tx, mut overflow_rx) = mpsc::unbounded_channel::<&'static str>();
    let stdout_buf = Collected::default();
    let stderr_buf = Collected::default();
    let stdout_task = tokio::spawn(collect_capped(
        stdout,
        limits.stdout,
        None,
        overflow_tx.clone(),
        "stdout",
        stdout_buf.clone(),
    ));
    let stderr_task = tokio::spawn(collect_capped(
        stderr,
        limits.stderr,
        tx,
        overflow_tx,
        "stderr",
        stderr_buf.clone(),
    ));

    let status = tokio::select! {
        waited = tokio::time::timeout(timeout, child.wait()) => match waited {
            Ok(result) => result.map_err(|e| e.to_string())?,
            Err(_) => {
                feed.abort();
                stdout_task.abort();
                stderr_task.abort();
                if streamed {
                    // The user has already seen the log.
                    return Err(timeout_message(timeout));
                }
                let log = take_collected(&stderr_buf);
                let tail = &log[log.len().saturating_sub(STOPPED_JOB_LOG_TAIL_BYTES)..];
                return Err(format!(
                    "{}\nLast output before it was stopped:\n{}",
                    timeout_message(timeout),
                    String::from_utf8_lossy(tail)
                ));
            }
        },
        Some(stream) = overflow_rx.recv() => {
            feed.abort();
            stdout_task.abort();
            stderr_task.abort();
            // Dropping `child` and `guard` stops the container.
            return Err(format!(
                "The job wrote more output than allowed (on {}) and was stopped.",
                stream
            ));
        }
    };
    guard.disarm();
    let _ = feed.await;
    let _ = stdout_task.await;
    let _ = stderr_task.await;
    let stdout = take_collected(&stdout_buf);
    let stderr = take_collected(&stderr_buf);

    Ok(ContainerRun {
        success: status.success(),
        status: status.to_string(),
        stdout,
        stderr,
    })
}

/// This start's turn to check the registry cache size, taken from `LAST_PRUNE_CHECK`. Unless
/// it is kept, it is handed back when dropped, so a job that goes away while waiting for the
/// registry (or in the middle of a prune) doesn't put off the next check.
struct PruneCheckClaim {
    keep: bool,
}

impl PruneCheckClaim {
    /// Claims the check if it is due; None if another start checked less than `every` ago.
    fn take(every: Duration) -> Option<Self> {
        let mut last = LAST_PRUNE_CHECK.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|at| at.elapsed() < every) {
            return None;
        }
        // Claimed now, so concurrent starts don't all check.
        *last = Some(std::time::Instant::now());
        Some(Self { keep: false })
    }

    /// The check is done: the next one is due after the interval.
    fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for PruneCheckClaim {
    fn drop(&mut self) {
        if !self.keep {
            *LAST_PRUNE_CHECK.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
}

/// Prunes the registry cache if it is due and no job is using the registry. While other jobs
/// run it does not wait, and the next start tries again, unless the cache is more than
/// `REGISTRY_FORCE_PRUNE_PERCENT` of its cap: then this job waits for the running jobs to
/// finish (new jobs wait behind it), prunes, and the queue goes on. A failed prune only leaves
/// the cache larger.
async fn prune_registry_if_idle(config: &SandboxConfig) {
    let Some(mut claim) = PruneCheckClaim::take(config.registry_prune_every) else {
        return;
    };
    let exclusive = match REGISTRY_IN_USE.try_write() {
        Ok(exclusive) => exclusive,
        Err(_) => {
            let size_kb = registry_size_kb(config).await;
            let cap_kb = config.registry_max_mb * 1024;
            match size_kb {
                Some(kb) if kb > cap_kb * REGISTRY_FORCE_PRUNE_PERCENT / 100 => {
                    tracing::info!(size_mb = kb / 1024, "registry cache far past its cap; pruning once running jobs finish");
                    // Fair lock: jobs that start from now on wait behind this.
                    REGISTRY_IN_USE.write().await
                }
                // Within the cap: nothing to do until the next check.
                Some(kb) if kb <= cap_kb => {
                    claim.keep();
                    return;
                }
                // Over the cap, or unknown: the next start tries again (the claim is released).
                _ => return,
            }
        }
    };
    let config = config.clone();
    hold_until_done(exclusive, claim, async move { prune_registry(&config).await }).await;
}

/// Runs `work` holding the registry exclusively, in a task of its own: if the job that started
/// it goes away, the work still runs to its end and the lock is released only then. The check
/// counts as done once the work has finished.
async fn hold_until_done<F>(
    exclusive: tokio::sync::RwLockWriteGuard<'static, ()>,
    mut claim: PruneCheckClaim,
    work: F,
) where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let task = tokio::spawn(async move {
        work.await;
        claim.keep();
        drop(exclusive);
    });
    let _ = task.await;
}

/// Prunes the registry cache in a container of its own, and makes sure that container is gone
/// before returning.
async fn prune_registry(config: &SandboxConfig) {
    let name = container_name();
    let mut args = isolation_args(&name, &PRUNE_LIMITS, SANDBOX_TOOLCHAIN);
    args.extend(
        [
            "--volume".to_string(),
            format!("{}:/cargo-registry", config.registry_volume),
            "--env".to_string(),
            format!("REGISTRY_MAX_MB={}", config.registry_max_mb),
            config.image.clone(),
        ]
        .into_iter(),
    );
    let timeout = Duration::from_secs(PRUNE_TIMEOUT_SECS);
    args.extend(self_limited(PRUNE_SCRIPT.to_string(), timeout));
    match run_container(args, Vec::new(), &name, timeout, None).await {
        Ok(run) if run.success => {
            let said = String::from_utf8_lossy(&run.stdout);
            if !said.trim().is_empty() {
                tracing::info!(message = %said.trim(), "registry cache pruned");
            }
        }
        Ok(run) => tracing::warn!(status = %run.status, stderr = %String::from_utf8_lossy(&run.stderr), "registry prune failed"),
        Err(error) => {
            tracing::warn!(%error, "registry prune failed");
            // Stopped (timeout or output limit): wait until the container is really gone.
            remove_container_until_gone(&name).await;
        }
    }
}

/// The registry cache's size in KB, read in a container that only looks at it.
async fn registry_size_kb(config: &SandboxConfig) -> Option<u64> {
    let name = container_name();
    let mut args = isolation_args(&name, &PRUNE_LIMITS, SANDBOX_TOOLCHAIN);
    args.extend(
        [
            // Only ever the image that is already there.
            "--pull".to_string(),
            "never".to_string(),
            "--volume".to_string(),
            format!("{}:/cargo-registry:ro", config.registry_volume),
            config.image.clone(),
        ]
        .into_iter(),
    );
    let timeout = Duration::from_secs(PRUNE_TIMEOUT_SECS);
    args.extend(self_limited("du -sk /cargo-registry 2>/dev/null | cut -f1".to_string(), timeout));
    let run = run_container(args, Vec::new(), &name, timeout, None).await.ok()?;
    if !run.success {
        return None;
    }
    String::from_utf8_lossy(&run.stdout).trim().parse().ok()
}

/// Downloads the project's dependencies into the shared registry cache. Runs with network but
/// without running any project code.
async fn fetch_dependencies(
    config: &SandboxConfig,
    tar: &[u8],
    tx: Option<mpsc::UnboundedSender<Bytes>>,
) -> Result<(), String> {
    let name = container_name();
    let mut args = isolation_args(&name, &FETCH_LIMITS, SANDBOX_TOOLCHAIN);
    args.extend(egress_args(config, FETCH_HOSTS).await?);
    args.extend(
        [
            "--volume".to_string(),
            format!("{}:/cargo-registry", config.registry_volume),
            "--env".to_string(),
            "CARGO_HOME=/cargo-registry".to_string(),
            "--env".to_string(),
            "HOME=/tmp".to_string(),
            config.image.clone(),
        ]
        .into_iter(),
    );
    let fetch_timeout = Duration::from_secs(FETCH_TIMEOUT_SECS);
    args.extend(self_limited(FETCH_SCRIPT.to_string(), fetch_timeout));
    let streamed = tx.is_some();
    let run = run_container(args, tar.to_vec(), &name, fetch_timeout, tx).await?;
    if run.success {
        Ok(())
    } else if streamed {
        Err(format!("Fetching dependencies failed ({})", run.status))
    } else {
        Err(format!(
            "Fetching dependencies failed ({})\n{}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        ))
    }
}

/// Runs a build, test or Scout job: through the gate when one is configured
/// (`SANDBOX_GATE_SOCKET`), otherwise here. Streams the job's output to `tx` while it runs (if
/// given) and returns everything it printed plus, for builds, the WASM.
pub async fn run_contract_job(
    job: Job,
    project: &Project,
    tx: Option<mpsc::UnboundedSender<Bytes>>,
) -> Result<JobOutput, String> {
    if let Some(socket) = crate::gate::socket_from_env() {
        let request = crate::gate::GateRequest::Job {
            kind: job.into(),
            contract_name: project.contract_name.clone(),
            files: project.files.clone(),
            stream: tx.is_some(),
        };
        return match crate::gate::call_socket(&socket, &request, tx).await? {
            crate::gate::Done::Job(output) => Ok(output),
            crate::gate::Done::Interface(_) => Err("unexpected reply from the sandbox".into()),
        };
    }
    run_contract_job_locally(job, project, tx).await
}

/// Runs a job with the sandbox runner in this process (the gate, or a server with no gate).
pub async fn run_contract_job_locally(
    job: Job,
    project: &Project,
    tx: Option<mpsc::UnboundedSender<Bytes>>,
) -> Result<JobOutput, String> {
    run_contract_job_with(&SandboxConfig::from_env(), job, project, tx).await
}

/// The only volume a job container gets: the shared registry cache, read-only.
fn job_volume_args(config: &SandboxConfig) -> Vec<String> {
    vec!["--volume".to_string(), format!("{}:/cargo-registry:ro", config.registry_volume)]
}

pub async fn run_contract_job_with(
    config: &SandboxConfig,
    job: Job,
    project: &Project,
    tx: Option<mpsc::UnboundedSender<Bytes>>,
) -> Result<JobOutput, String> {
    let tar = project.tar()?;
    prune_registry_if_idle(config).await;
    // Held until the job is over, so the registry is never pruned under it.
    let _registry = REGISTRY_IN_USE.read().await;
    fetch_dependencies(config, &project.manifests_tar()?, tx.clone()).await?;

    let name = container_name();
    let mut args = isolation_args(&name, &JOB_LIMITS, job.toolchain());
    args.extend(job_volume_args(config));
    if job == Job::Scout {
        args.extend(["--env".to_string(), SCOUT_STELLAR_CLI_VERSION.to_string()]);
    }
    args.extend(
        [
            "--env".to_string(),
            "CARGO_HOME=/tmp/cargo-home".to_string(),
            "--env".to_string(),
            "CARGO_TARGET_DIR=/target".to_string(),
            "--env".to_string(),
            "CARGO_NET_OFFLINE=true".to_string(),
            "--env".to_string(),
            "HOME=/tmp/home".to_string(),
            config.image.clone(),
        ]
        .into_iter(),
    );
    args.extend(self_limited(job_script(job, &project.wasm_name()), job.timeout()));

    let streamed = tx.is_some();
    let run = tokio::select! {
        run = run_container(args, tar, &name, job.timeout(), tx) => run?,
        // Dropping the run stops the container.
        stopped = watch_disk_use(|| container_layer_bytes(&name), JOB_DISK_BYTES, DISK_CHECK_INTERVAL, DISK_CHECK_PATIENCE) => return Err(stopped),
    };
    let mut output = run.stderr;
    if !run.success {
        if streamed {
            // The output has already been streamed to the user.
            return Err(format!("Sandbox exited with status: {}", run.status));
        }
        return Err(format!(
            "Sandbox exited with status: {}\n{}",
            run.status,
            String::from_utf8_lossy(&output)
        ));
    }

    let wasm = if job == Job::Build {
        let wasm = extract_wasm(&run.stdout)
            .ok_or_else(|| "The build finished but returned no WASM.".to_string())?;
        Some(wasm)
    } else {
        output.extend_from_slice(&run.stdout);
        None
    };
    Ok(JobOutput { output, wasm })
}

/// The networks a contract interface can be looked up on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceNetwork {
    Testnet,
    Futurenet,
    Mainnet,
}

impl InterfaceNetwork {
    /// The page's names for the networks ("public" is mainnet).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "testnet" => Some(Self::Testnet),
            "futurenet" => Some(Self::Futurenet),
            "public" | "mainnet" => Some(Self::Mainnet),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Testnet => "testnet",
            Self::Futurenet => "futurenet",
            Self::Mainnet => "public",
        }
    }

    /// Why a lookup on this network can't run here, if it can't: with an egress proxy, only the
    /// networks whose RPC host the deployment allows (testnet and mainnet) are offered.
    fn unavailable(self, config: &SandboxConfig) -> Option<String> {
        match (self, config.egress_proxy.is_some()) {
            (Self::Futurenet, true) => Some("Futurenet isn't available on this server".to_string()),
            _ => None,
        }
    }

    /// The RPC host a lookup on this network connects to (for testnet, the CLI's default).
    fn rpc_host(self) -> &'static str {
        match self {
            Self::Testnet => "soroban-testnet.stellar.org",
            Self::Futurenet => "rpc-futurenet.stellar.org",
            Self::Mainnet => "mainnet.sorobanrpc.com",
        }
    }

    fn cli_args(self) -> &'static str {
        match self {
            Self::Testnet => "testnet",
            Self::Futurenet => "futurenet --rpc-url https://rpc-futurenet.stellar.org --network-passphrase \"Test SDF Future Network ; October 2022\"",
            Self::Mainnet => "mainnet --rpc-url https://mainnet.sorobanrpc.com --network-passphrase \"Public Global Stellar Network ; September 2015\"",
        }
    }
}

/// Looks up a deployed contract's interface: through the gate when one is configured
/// (`SANDBOX_GATE_SOCKET`), otherwise here.
pub async fn run_contract_interface(network: InterfaceNetwork, contract_id: &str) -> Result<Vec<u8>, String> {
    if let Some(socket) = crate::gate::socket_from_env() {
        let request = crate::gate::GateRequest::Interface {
            network: network.name().to_string(),
            contract_id: contract_id.to_string(),
        };
        return match crate::gate::call_socket(&socket, &request, None).await? {
            crate::gate::Done::Interface(output) => Ok(output),
            crate::gate::Done::Job(_) => Err("unexpected reply from the sandbox".into()),
        };
    }
    run_contract_interface_locally(network, contract_id).await
}

/// Looks up a deployed contract's interface. Needs network (Stellar RPC); runs no project code.
/// The contract id must already be checked (the gate checks it; so does the interface route).
pub async fn run_contract_interface_locally(network: InterfaceNetwork, contract_id: &str) -> Result<Vec<u8>, String> {
    if !(contract_id.len() == 56 && contract_id.chars().all(|c| c.is_ascii_alphanumeric())) {
        return Err("not a contract id".into());
    }
    let network_args = network.cli_args();
    let config = SandboxConfig::from_env();
    if let Some(reason) = network.unavailable(&config) {
        return Err(reason);
    }
    let name = container_name();
    let mut args = isolation_args(&name, &INTERFACE_LIMITS, SANDBOX_TOOLCHAIN);
    args.extend(egress_args(&config, &[network.rpc_host()]).await?);
    args.extend(
        [
            "--env".to_string(),
            "HOME=/tmp".to_string(),
            config.image.clone(),
        ]
        .into_iter(),
    );
    let interface_timeout = Duration::from_secs(INTERFACE_TIMEOUT_SECS);
    args.extend(self_limited(
        format!(
            "stellar contract info interface --network {} --contract-id {}",
            network_args, contract_id
        ),
        interface_timeout,
    ));
    let run = run_container(args, Vec::new(), &name, interface_timeout, None).await?;
    let mut combined = run.stdout;
    combined.extend_from_slice(&run.stderr);
    if run.success {
        Ok(combined)
    } else {
        Err(format!(
            "Sandbox exited with status: {}\n{}",
            run.status,
            String::from_utf8_lossy(&combined)
        ))
    }
}

fn extract_wasm(stdout: &[u8]) -> Option<Vec<u8>> {
    use base64::Engine;
    let text = std::str::from_utf8(stdout).ok()?;
    let start = text.find(WASM_BASE64_START)? + WASM_BASE64_START.len();
    let end = start + text[start..].find(WASM_BASE64_END)?;
    let encoded: String = text[start..end].chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(encoded).ok()
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_forbidden_file(path: &str) -> bool {
    FORBIDDEN_FILE_NAMES.contains(&file_name(path))
}

/// One of SKIPPED_DOTFILES, at the top or in a folder that a project may have.
fn is_skipped_dotfile(path: &str) -> bool {
    SKIPPED_DOTFILES.contains(&file_name(path))
        && path.rsplit_once('/').is_none_or(|(folder, _)| is_safe_relative_path(folder))
}

/// A file for people: Markdown, a README, or a licence by its usual name, in capitals or not. No job
/// needs one, and its text may well have words that `is_safe_file_content` refuses. Any other file
/// (`notes.txt`, `data.json`, `README.toml`) is sent, and so it is checked.
fn is_documentation(path: &str) -> bool {
    if !is_safe_relative_path(path) {
        return false;
    }
    let name = file_name(path).to_ascii_lowercase();
    if name.ends_with(".md") || name == "copying.lesser" {
        return true;
    }
    let name = [".txt", ".rst"].iter().find_map(|ending| name.strip_suffix(ending)).unwrap_or(&name);
    name == "readme"
        || LICENCE_FILE_NAMES.iter().filter_map(|licence| name.strip_prefix(licence)).any(|rest| {
            // `license-apache-2.0` ends in a version, `license-check.rs` in what makes it something else.
            let version_or_none = rest.rsplit_once('.').is_none_or(|(_, end)| end.chars().all(|c| c.is_ascii_digit()));
            rest.is_empty() || (rest.starts_with('-') && version_or_none)
        })
}

fn is_manifest(path: &str) -> bool {
    file_name(path) == "Cargo.toml"
}

/// Accepts a manifest only if every dependency it declares comes from crates.io: the fetch step
/// downloads exactly those, and nothing else.
fn check_dependency_sources(path: &str, manifest: &str) -> Result<(), String> {
    let manifest: toml::Table = manifest
        .parse()
        .map_err(|e| format!("{} is not valid TOML: {}", path, e))?;
    for key in ["patch", "replace"] {
        if manifest.contains_key(key) {
            return Err(format!(
                "{}: [{}] is not supported here; only crates.io dependencies are.",
                path, key
            ));
        }
    }

    let mut tables: Vec<(String, &toml::Value)> = Vec::new();
    for key in DEPENDENCY_TABLES {
        if let Some(deps) = manifest.get(*key) {
            tables.push((key.to_string(), deps));
        }
    }
    if let Some(targets) = manifest.get("target") {
        let targets = targets
            .as_table()
            .ok_or_else(|| format!("{}: [target] must be a table.", path))?;
        for (cfg, target) in targets {
            for key in DEPENDENCY_TABLES {
                if let Some(deps) = target.get(*key) {
                    tables.push((format!("target.{}.{}", cfg, key), deps));
                }
            }
        }
    }
    if let Some(deps) = manifest.get("workspace").and_then(|w| w.get("dependencies")) {
        tables.push(("workspace.dependencies".to_string(), deps));
    }

    for (table, deps) in tables {
        let deps = deps
            .as_table()
            .ok_or_else(|| format!("{}: [{}] must be a table.", path, table))?;
        for (name, spec) in deps {
            let Some(spec) = spec.as_table() else { continue };
            if let Some(key) = NON_CRATES_IO_KEYS.iter().find(|key| spec.contains_key(**key)) {
                return Err(format!(
                    "{}: dependency `{}` in [{}] uses `{}`; only crates.io dependencies are supported here.",
                    path, name, table, key
                ));
            }
        }
    }
    Ok(())
}

fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    // Every segment must be a plain name: `Path::components` would quietly drop "." and empty
    // segments, so check the text itself.
    if path
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == ".." || segment.contains('\\'))
    {
        return false;
    }

    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return false;
    }

    let mut saw_segment = false;
    for component in candidate.components() {
        match component {
            Component::Normal(segment) => {
                let segment = match segment.to_str() {
                    Some(value) => value,
                    None => return false,
                };
                if segment.starts_with('.') || segment.starts_with('-') {
                    return false;
                }
                if !segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
                {
                    return false;
                }
                saw_segment = true;
            }
            _ => return false,
        }
    }

    saw_segment
}

fn legacy_workspace_path(path: &str, files: &HashMap<String, String>) -> String {
    match path {
        "lib.rs" if !files.contains_key("src/lib.rs") => "src/lib.rs".to_string(),
        "test.rs" if !files.contains_key("src/test.rs") => "src/test.rs".to_string(),
        _ => path.to_string(),
    }
}

fn is_safe_file_content(content: &str) -> bool {
    let suspicious_patterns = [
        "std::process::",
        "Command::",
        "system(",
        "exec(",
        "/bin/",
        "/usr/bin/",
        "unsafe",
        "#[no_mangle]",
        "extern \"C\"",
        "asm!",
        "include_str!",
        "include_bytes!",
        "env!",
        "std::env::",
        "std::fs::",
        "std::net::",
        "tokio::process::",
        "tokio::fs::",
        "actix_web::",
        "reqwest::",
        "hyper::",
    ];
    !suspicious_patterns
        .iter()
        .any(|&pattern| content.contains(pattern))
}

fn to_snake_case(s: &str) -> String {
    let mut result = String::new();
    let mut prev_is_lowercase = false;

    for (i, ch) in s.chars().enumerate() {
        if ch.is_uppercase() {
            if i > 0 && prev_is_lowercase {
                result.push('_');
            }
            result.push(ch.to_lowercase().next().unwrap());
            prev_is_lowercase = false;
        } else {
            result.push(ch);
            prev_is_lowercase = ch.is_lowercase();
        }
    }

    result
}

fn extract_contract_name(code: &str) -> Option<String> {
    let code_without_comments = code
        .lines()
        .map(|line| {
            if let Some(pos) = line.find("//") {
                &line[..pos]
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let re = Regex::new(r#"#\[\s*contract\s*\]\s*pub\s+struct\s+([A-Za-z0-9_]+)\s*;"#).ok()?;
    re.captures(&code_without_comments)
        .and_then(|cap| cap.get(1))
        .map(|m| m.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Academy's lesson projects (frontend/academy) are sent to the sandbox like any
    /// workspace, so the content check must accept them, comments included.
    #[test]
    fn the_academy_lessons_pass_the_content_check() {
        let lessons = [
            include_str!("../frontend/academy/security-missing-admin-auth/src/lib.rs"),
            include_str!("../frontend/academy/security-missing-admin-auth/src/test.rs"),
            include_str!("../frontend/academy/security-reinitialization/src/lib.rs"),
            include_str!("../frontend/academy/security-reinitialization/src/test.rs"),
            include_str!("../frontend/academy/security-silent-math-failures/src/lib.rs"),
            include_str!("../frontend/academy/security-silent-math-failures/src/test.rs"),
        ];
        for (i, source) in lessons.iter().enumerate() {
            assert!(is_safe_file_content(source), "lesson file {i} is refused by the content check");
        }
        let on_disk = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/academy"))
            .unwrap()
            .count();
        assert_eq!(on_disk * 2, lessons.len(), "a lesson was added: list its files here too");
    }

    #[test]
    fn each_kind_of_job_has_its_own_timeout() {
        assert_eq!(Job::Test.timeout(), Duration::from_secs(DEFAULT_JOB_TIMEOUT_SECS));
        assert_eq!(Job::Scout.timeout(), Duration::from_secs(DEFAULT_SCOUT_TIMEOUT_SECS));
    }

    #[test]
    fn container_names_are_unique_and_docker_safe() {
        let a = container_name();
        let b = container_name();
        assert_ne!(a, b);
        assert!(a.starts_with("soropg-"));
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }

    #[test]
    fn every_container_is_isolated() {
        let job = isolation_args("x", &JOB_LIMITS, SANDBOX_TOOLCHAIN).join(" ");
        for expected in [
            "--user 10001:10001",
            "--cap-drop ALL",
            "--security-opt no-new-privileges",
            "--pids-limit 512",
            "--cpus 2",
            "--memory 3g",
            "--memory-swap 3g",
            "--network none",
        ] {
            assert!(job.contains(expected), "missing {expected} in {job}");
        }
        assert!(!job.contains("/host-tmp"));
        assert!(!job.contains("--privileged"));
        assert!(isolation_args("x", &FETCH_LIMITS, SANDBOX_TOOLCHAIN).join(" ").contains("--network bridge"));
        // Only a job, which builds in the image's own /target, has a root filesystem it can write to.
        assert!(job.contains("--read-only=false "), "{job}");
        for limits in [&FETCH_LIMITS, &PRUNE_LIMITS, &INTERFACE_LIMITS] {
            let args = isolation_args("x", limits, SANDBOX_TOOLCHAIN).join(" ");
            assert!(args.contains("--read-only "), "{args}");
        }
    }

    #[test]
    fn containers_are_labelled_and_stop_themselves() {
        let args = isolation_args("x", &JOB_LIMITS, SANDBOX_TOOLCHAIN).join(" ");
        assert!(args.contains("--label soropg.sandbox=1"));
        let limited = self_limited("cargo test".to_string(), Duration::from_secs(180));
        assert_eq!(limited, vec!["timeout", "--signal=KILL", "210", "bash", "-c", "cargo test"]);
    }

    #[test]
    fn every_container_pins_the_toolchain() {
        for limits in [&JOB_LIMITS, &FETCH_LIMITS, &INTERFACE_LIMITS] {
            let args = isolation_args("x", limits, SANDBOX_TOOLCHAIN).join(" ");
            assert!(args.contains(&format!("--env RUSTUP_TOOLCHAIN={}", SANDBOX_TOOLCHAIN)), "{args}");
        }
        assert_eq!(Job::Build.toolchain(), SANDBOX_TOOLCHAIN);
        assert_eq!(Job::Test.toolchain(), SANDBOX_TOOLCHAIN);
        assert_eq!(Job::Scout.toolchain(), SCOUT_TOOLCHAIN);
        assert!(FETCH_SCRIPT.contains("rustup which cargo"));
    }

    #[test]
    fn the_pinned_toolchain_is_the_one_in_the_image() {
        let dockerfile = include_str!("../Dockerfile.sandbox");
        let expected = format!("ARG RUST_NIGHTLY={}", SANDBOX_TOOLCHAIN);
        assert!(
            dockerfile.lines().any(|line| line.trim_end() == expected),
            "Dockerfile.sandbox must install {SANDBOX_TOOLCHAIN}"
        );
        assert!(SANDBOX_TOOLCHAIN.starts_with("nightly-20"), "a dated toolchain, never a bare channel");
        let scout = format!("ARG SCOUT_NIGHTLY={}", SCOUT_TOOLCHAIN.trim_start_matches("nightly-"));
        assert!(
            dockerfile.lines().any(|line| line.trim_end() == scout),
            "Dockerfile.sandbox must build Scout for {SCOUT_TOOLCHAIN}"
        );
        let stellar = format!("ARG {SCOUT_STELLAR_CLI_VERSION}");
        assert!(
            dockerfile.lines().any(|line| line.trim_end() == stellar),
            "Dockerfile.sandbox must install the stellar-cli of {SCOUT_STELLAR_CLI_VERSION}"
        );
    }

    #[test]
    fn toolchain_files_are_rejected_and_never_sent() {
        for name in ["rust-toolchain", "rust-toolchain.toml", "sub/rust-toolchain.toml"] {
            let mut files = HashMap::new();
            files.insert("Cargo.toml".to_string(), "[package]\nname = \"project\"\n".to_string());
            files.insert("src/lib.rs".to_string(), "#[contract]\npub struct A;".to_string());
            files.insert(name.to_string(), "[toolchain]\nchannel = \"stable\"\n".to_string());
            let error = Project::prepare("#[contract]\npub struct A;", Some(files)).unwrap_err();
            assert!(error.contains("toolchain"), "{error}");
        }
        let project = Project::unchecked(
            vec![
                ("Cargo.toml".into(), "m".into()),
                ("rust-toolchain.toml".into(), "t".into()),
            ],
            "A",
        );
        for tar in [project.tar().unwrap(), project.manifests_tar().unwrap()] {
            let names = tar_entries(&tar).into_iter().map(|(n, _, _)| n).collect::<Vec<_>>();
            assert_eq!(names, vec!["Cargo.toml", "Cargo.lock"]);
        }
    }

    #[test]
    fn the_fetch_step_gets_manifests_and_empty_stubs_only() {
        let project = Project::unchecked(
            vec![
                ("Cargo.toml".into(), "[package]".into()),
                ("build.rs".into(), "fn main() { do_things() }".into()),
                ("src/lib.rs".into(), "code".into()),
                ("member/Cargo.toml".into(), "[package] member".into()),
            ],
            "A",
        );
        let entries = tar_entries(&project.manifests_tar().unwrap());
        assert_eq!(
            entries.iter().map(|(n, c, _)| (n.as_str(), c.as_str())).collect::<Vec<_>>(),
            vec![
                ("Cargo.toml", "[package]"),
                ("build.rs", ""),
                ("src/lib.rs", ""),
                ("member/Cargo.toml", "[package] member"),
                ("Cargo.lock", TEMPLATE_LOCK),
            ]
        );
        assert!(entries.iter().all(|(_, _, mode)| mode & 0o111 == 0), "nothing executable");
    }

    #[test]
    fn every_project_gets_the_image_s_crate_versions() {
        let project = Project::unchecked(
            vec![
                ("Cargo.toml".into(), "[package]".into()),
                ("Cargo.lock".into(), "the project's own".into()),
                ("member/Cargo.lock".into(), "a member's own".into()),
            ],
            "A",
        );
        for tar in [project.tar().unwrap(), project.manifests_tar().unwrap()] {
            let locks: Vec<_> = tar_entries(&tar).into_iter().filter(|(name, _, _)| name.ends_with("Cargo.lock")).collect();
            assert_eq!(locks.len(), 1, "{locks:?}");
            assert_eq!((locks[0].0.as_str(), locks[0].1.as_str()), ("Cargo.lock", TEMPLATE_LOCK));
        }
    }

    #[test]
    fn the_crate_versions_come_from_crates_io_and_cover_both_templates() {
        let lock: toml::Table = TEMPLATE_LOCK.parse().expect("TEMPLATE_LOCK is TOML");
        let mut sdks = Vec::new();
        for package in lock["package"].as_array().expect("packages") {
            let name = package["name"].as_str().expect("a name");
            match package.get("source").and_then(|s| s.as_str()) {
                Some(source) => assert_eq!(source, "registry+https://github.com/rust-lang/crates.io-index", "{name}"),
                None => assert!(name.starts_with("template_"), "{name} has no source"),
            }
            if name == "soroban-sdk" {
                sdks.push(package["version"].as_str().expect("a version").to_string());
            }
        }
        for major in ["28.", "30."] {
            assert!(sdks.iter().any(|v| v.starts_with(major)), "soroban-sdk {major}x in {sdks:?}");
        }
    }

    #[test]
    fn the_hosted_jobs_fit_into_dind_s_memory() {
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/deploy/k8s/10-soropg.yaml")).unwrap();
        // The value on the first line that has `key`, from the first line that has `after`.
        let value = |after: &str, key: &str| -> u64 {
            let from = &manifest[manifest.find(after).unwrap_or_else(|| panic!("{after} in the manifest"))..];
            let text = from.lines().find_map(|line| line.trim().strip_prefix(key)).unwrap_or_else(|| panic!("{key} after {after}"));
            text.trim().trim_matches('"').trim_end_matches("Mi").parse().unwrap_or_else(|_| panic!("{key} {text}"))
        };
        let jobs = value("- name: GATE_MAX_JOBS", "value:");
        assert_eq!(jobs, value("- name: BUILD_MAX_RUNNING", "value:"), "the server's queue and the gate run as many jobs");
        // dind is the first container in the manifest, so the first limits are its.
        let dind_mb = value("limits:", "memory:");
        let job_mb = JOB_LIMITS.memory.strip_suffix('g').unwrap().parse::<u64>().unwrap() * 1024;
        assert!(jobs * job_mb + 1024 <= dind_mb, "{jobs} jobs of {job_mb} MB and the daemon in dind's {dind_mb} MB");
    }

    #[test]
    fn a_job_says_when_it_ran_out_of_memory() {
        let limit = JOB_LIMITS.memory.strip_suffix('g').expect("whole gigabytes");
        assert!(OUT_OF_MEMORY_NOTE.contains(&format!("may use {} GB", limit)), "{OUT_OF_MEMORY_NOTE}");
        for job in [Job::Build, Job::Test, Job::Scout] {
            let script = job_script(job, "a");
            assert!(script.contains("trap"), "{script}");
            assert!(script.contains("memory.events") && script.contains("ran out of memory"), "{script}");
        }
    }

    #[test]
    fn scout_runs_without_its_update_check() {
        // Jobs have no network, so Scout's check for a newer Scout always fails; the audit
        // doesn't depend on it.
        assert!(SCOUT_SCRIPT.contains("sed -u"));
        assert!(SCOUT_SCRIPT.contains("/Failed to check for scout updates/d"));
        assert!(SCOUT_SCRIPT.contains("| tee \"${TMPDIR:-/tmp}/scout-output\""));
    }

    fn tar_entries(tar: &[u8]) -> Vec<(String, String, u32)> {
        use std::io::Read;
        let mut archive = tar::Archive::new(tar);
        archive
            .entries()
            .unwrap()
            .map(|e| {
                let mut e = e.unwrap();
                let name = e.path().unwrap().to_string_lossy().to_string();
                let mode = e.header().mode().unwrap();
                let mut content = String::new();
                e.read_to_string(&mut content).unwrap();
                (name, content, mode)
            })
            .collect()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_past_the_limit_stops_the_job() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let limits = OutputLimits { stdout: 1024, stderr: 1024 };
        let result = run_process(
            "sh",
            vec!["-c".into(), "head -c 100000 /dev/zero >&2; sleep 30".into()],
            Vec::new(),
            "soropg-test-not-a-container",
            Duration::from_secs(20),
            Some(tx),
            limits,
        )
        .await;
        let error = result.err().expect("overflow is an error");
        assert!(error.contains("more output than allowed"), "{error}");
        let mut streamed = 0;
        while let Ok(chunk) = rx.try_recv() {
            streamed += chunk.len();
        }
        assert!(streamed <= 1024, "streamed {streamed} bytes");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_within_the_limit_is_kept() {
        let result = run_process(
            "sh",
            vec!["-c".into(), "printf out; printf err >&2".into()],
            Vec::new(),
            "soropg-test-not-a-container",
            Duration::from_secs(20),
            None,
            OutputLimits::default(),
        )
        .await
        .unwrap();
        assert!(result.success);
        assert_eq!(result.stdout, b"out");
        assert_eq!(result.stderr, b"err");
    }

    #[tokio::test]
    async fn containers_with_network_reach_only_their_hosts_through_the_egress_proxy() {
        let mut config = SandboxConfig {
            image: "img".into(),
            registry_volume: "reg".into(),
            registry_max_mb: 1,
            registry_prune_every: Duration::ZERO,
            egress_proxy: None,
        };
        assert!(egress_args(&config, FETCH_HOSTS).await.unwrap().is_empty());
        config.egress_proxy = Some("10.43.7.8".into());
        assert_eq!(
            egress_args(&config, FETCH_HOSTS).await.unwrap().join(" "),
            "--add-host index.crates.io:10.43.7.8 --add-host static.crates.io:10.43.7.8"
        );
        assert_eq!(
            egress_args(&config, &[InterfaceNetwork::Testnet.rpc_host()]).await.unwrap().join(" "),
            "--add-host soroban-testnet.stellar.org:10.43.7.8"
        );
        config.egress_proxy = Some("no-such-egress-proxy.invalid".into());
        assert!(egress_args(&config, FETCH_HOSTS).await.is_err(), "a proxy that doesn't resolve fails the job");
    }

    #[test]
    fn futurenet_lookups_are_refused_behind_the_egress_proxy() {
        let mut config = SandboxConfig {
            image: "img".into(),
            registry_volume: "reg".into(),
            registry_max_mb: 1,
            registry_prune_every: Duration::ZERO,
            egress_proxy: None,
        };
        for network in [InterfaceNetwork::Testnet, InterfaceNetwork::Futurenet, InterfaceNetwork::Mainnet] {
            assert_eq!(network.unavailable(&config), None, "{network:?} without a proxy");
        }
        config.egress_proxy = Some("10.43.7.8".into());
        assert_eq!(InterfaceNetwork::Testnet.unavailable(&config), None);
        assert_eq!(InterfaceNetwork::Mainnet.unavailable(&config), None);
        assert_eq!(
            InterfaceNetwork::Futurenet.unavailable(&config).as_deref(),
            Some("Futurenet isn't available on this server")
        );
    }

    #[test]
    fn interface_lookups_connect_to_their_networks_rpc_host() {
        for network in [InterfaceNetwork::Futurenet, InterfaceNetwork::Mainnet] {
            assert!(network.cli_args().contains(&format!("https://{}", network.rpc_host())), "{network:?}");
        }
        // Testnet uses the CLI's default RPC URL, https://soroban-testnet.stellar.org/.
        assert_eq!(InterfaceNetwork::Testnet.cli_args(), "testnet");
    }

    #[test]
    fn a_job_gets_no_volume_but_the_read_only_registry() {
        let config = SandboxConfig {
            image: "img".into(),
            registry_volume: "reg".into(),
            registry_max_mb: 1,
            registry_prune_every: Duration::ZERO,
            egress_proxy: None,
        };
        let args = job_volume_args(&config).join(" ");
        assert_eq!(args, "--volume reg:/cargo-registry:ro");
    }

    #[test]
    fn tar_entries_carry_the_time_they_are_sent() {
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let project = Project::unchecked(vec![("src/lib.rs".into(), "x".into())], "A");
        for tar in [project.tar().unwrap(), project.manifests_tar().unwrap()] {
            let mut archive = tar::Archive::new(tar.as_slice());
            for entry in archive.entries().unwrap() {
                let mtime = entry.unwrap().header().mtime().unwrap();
                assert!(mtime >= before && mtime <= before + 60, "mtime {mtime}, now {before}");
            }
        }
    }

    fn project_files(cargo: &str) -> HashMap<String, String> {
        let mut files = HashMap::new();
        files.insert("Cargo.toml".to_string(), cargo.to_string());
        files.insert("src/lib.rs".to_string(), "#[contract]\npub struct A;".to_string());
        files
    }

    #[tokio::test]
    async fn containers_keep_the_hold_of_the_job_that_started_them() {
        assert!(ContainerGuard::new("soropg-none").disarmed().hold.is_none());
        let hold: JobHold = std::sync::Arc::new(());
        let guard = JOB_HOLD.scope(hold.clone(), async { ContainerGuard::new("soropg-none").disarmed() }).await;
        assert!(guard.hold.as_ref().is_some_and(|h| std::sync::Arc::ptr_eq(h, &hold)));
        drop(guard);
        assert_eq!(std::sync::Arc::strong_count(&hold), 1, "a finished container lets go of it");
    }

    #[test]
    fn the_gate_accepts_what_the_server_prepared() {
        // UnsafeVault becomes the package name unsafe_vault, which the content check would
        // refuse if it ran on the filled-in Cargo.toml.
        for code in ["#[contract]\npub struct UnsafeVault;", "#[contract]\npub struct Vault;"] {
            let mut files = HashMap::new();
            files.insert("Cargo.toml".to_string(), include_str!("../frontend/templates/Cargo.toml").to_string());
            files.insert("src/lib.rs".to_string(), code.to_string());
            let project = Project::prepare(code, Some(files)).unwrap();
            let again = Project::from_gate_request(project.files.clone(), &project.contract_name).unwrap();
            assert_eq!(again.wasm_name(), project.wasm_name());
        }
        // Content the server refuses is still refused by the gate.
        let mut files = HashMap::new();
        files.insert("Cargo.toml".to_string(), include_str!("../frontend/templates/Cargo.toml").to_string());
        files.insert("src/lib.rs".to_string(), "fn f() { std::process::exit(0) }".to_string());
        let files: Vec<(String, String)> = files.into_iter().collect();
        assert!(Project::from_gate_request(files, "A").is_err());
    }

    #[test]
    fn projects_are_size_limited() {
        let mut files = project_files("[package]\nname = \"project\"\n");
        for i in 0..MAX_PROJECT_FILES {
            files.insert(format!("src/m{i}.rs"), String::new());
        }
        let error = Project::prepare("#[contract]\npub struct A;", Some(files)).unwrap_err();
        assert!(error.contains("at most 100 files"), "{error}");

        let mut files = project_files("[package]\nname = \"project\"\n");
        files.insert("src/big.rs".to_string(), "x".repeat(MAX_PROJECT_BYTES));
        let error = Project::prepare("#[contract]\npub struct A;", Some(files)).unwrap_err();
        assert!(error.contains("at most 2 MB"), "{error}");
    }

    #[test]
    fn the_templates_pass_the_dependency_check() {
        for cargo in [
            include_str!("../frontend/templates/Cargo.toml"),
            include_str!("../frontend/templates/sdk30/Cargo.toml"),
        ] {
            Project::prepare("#[contract]\npub struct A;", Some(project_files(cargo))).unwrap();
        }
    }

    #[test]
    fn only_crates_io_dependencies_are_accepted() {
        let rejected = [
            ("[dependencies]\nx = { git = \"https://example.com/x\" }", "`git`"),
            ("[dependencies]\nx = { path = \"../x\" }", "`path`"),
            ("[dependencies]\nx = { version = \"1\", registry = \"other\" }", "`registry`"),
            ("[dependencies]\nx = { version = \"1\", registry-index = \"sparse+https://example.com/index/\" }", "`registry-index`"),
            ("[dev-dependencies]\nx = { git = \"https://example.com/x\" }", "dev-dependencies"),
            ("[build-dependencies]\nx = { path = \"x\" }", "build-dependencies"),
            ("[target.'cfg(unix)'.dependencies]\nx = { git = \"https://example.com/x\" }", "target.cfg(unix).dependencies"),
            ("[workspace.dependencies]\nx = { git = \"https://example.com/x\" }", "workspace.dependencies"),
            ("[patch.crates-io]\nx = { version = \"1\" }", "[patch]"),
            ("[replace]\n\"x:1.0.0\" = { version = \"1\" }", "[replace]"),
            ("[dependencies", "not valid TOML"),
        ];
        for (extra, expected) in rejected {
            let cargo = format!("[package]\nname = \"project\"\n\n{extra}\n");
            let error = Project::prepare("#[contract]\npub struct A;", Some(project_files(&cargo)))
                .expect_err(extra);
            assert!(error.contains(expected), "{extra}: {error}");
        }

        // A member manifest is checked the same way.
        let mut files = project_files("[package]\nname = \"project\"\n");
        files.insert("member/Cargo.toml".to_string(), "[dependencies]\nx = { git = \"https://example.com/x\" }".to_string());
        let error = Project::prepare("#[contract]\npub struct A;", Some(files)).unwrap_err();
        assert!(error.contains("member/Cargo.toml"), "{error}");

        let accepted = "[package]\nname = \"project\"\n\n[dependencies]\na = \"1\"\nb = { version = \"2\", features = [\"x\"] }\n";
        Project::prepare("#[contract]\npub struct A;", Some(project_files(accepted))).unwrap();
    }

    #[test]
    fn the_fetch_clears_exec_bits_whatever_happens() {
        let trap = FETCH_SCRIPT.find("trap strip_exec EXIT").expect("trap");
        let fetch = FETCH_SCRIPT.find("fetch --quiet").expect("fetch");
        assert!(trap < fetch, "the trap is set before the fetch can fail");
        assert!(FETCH_SCRIPT.contains("strip_exec; mkdir"), "also cleared before the fetch");
        assert!(PRUNE_SCRIPT.contains("REGISTRY_MAX_MB"));
        assert!(PRUNE_SCRIPT.contains("/opt/registry-baseline.txt"));
    }

    /// Tests that use the process-wide registry lock and prune claim take turns.
    static PRUNE_TEST_TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn the_registry_is_not_pruned_while_a_job_uses_it() {
        let _turn = PRUNE_TEST_TURN.lock().await;
        let config = SandboxConfig {
            // Not a real image: a prune that ran would fail, and nothing here may get that far.
            image: "soropg-test-no-such-image".into(),
            registry_volume: "soropg-test-no-such-volume".into(),
            registry_max_mb: 1,
            registry_prune_every: Duration::ZERO,
            egress_proxy: None,
        };
        let job = REGISTRY_IN_USE.read().await;
        let started = std::time::Instant::now();
        prune_registry_if_idle(&config).await;
        assert!(started.elapsed() < Duration::from_secs(20), "the prune must not wait for the job");
        assert!(LAST_PRUNE_CHECK.lock().unwrap().is_none(), "the next start tries again");
        drop(job);
    }

    #[tokio::test]
    async fn a_start_that_goes_away_while_waiting_to_prune_hands_the_check_back() {
        let _turn = PRUNE_TEST_TURN.lock().await;
        *LAST_PRUNE_CHECK.lock().unwrap() = None;
        let job = REGISTRY_IN_USE.read().await;

        // What a start does when the cache is far past its cap: claim the check, then wait
        // for the running jobs. Here it is given up while it waits.
        let waiting = async {
            let claim = PruneCheckClaim::take(Duration::from_secs(600)).expect("the check is due");
            let _exclusive = REGISTRY_IN_USE.write().await;
            drop(claim);
        };
        assert!(tokio::time::timeout(Duration::from_millis(200), waiting).await.is_err(), "it waited");
        assert!(LAST_PRUNE_CHECK.lock().unwrap().is_none(), "the next start can check right away");

        // A finished check is kept for the interval.
        let mut claim = PruneCheckClaim::take(Duration::from_secs(600)).expect("the check is due");
        claim.keep();
        drop(claim);
        assert!(PruneCheckClaim::take(Duration::from_secs(600)).is_none(), "not due again yet");
        *LAST_PRUNE_CHECK.lock().unwrap() = None;
        drop(job);
    }

    #[tokio::test]
    async fn a_prune_keeps_the_registry_until_it_is_done_even_if_its_job_goes_away() {
        let _turn = PRUNE_TEST_TURN.lock().await;
        *LAST_PRUNE_CHECK.lock().unwrap() = None;
        let claim = PruneCheckClaim::take(Duration::from_secs(600)).expect("the check is due");
        let exclusive = REGISTRY_IN_USE.try_write().expect("nothing else uses the registry");
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let pruning = hold_until_done(exclusive, claim, async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let _ = done_tx.send(());
        });

        // The job that started the prune goes away early.
        assert!(tokio::time::timeout(Duration::from_millis(50), pruning).await.is_err());
        assert!(REGISTRY_IN_USE.try_read().is_err(), "the prune still holds the registry");

        done_rx.await.expect("the prune ran to its end");
        let _job = tokio::time::timeout(Duration::from_secs(2), REGISTRY_IN_USE.read())
            .await
            .expect("the registry is free once the prune is done");
        assert!(LAST_PRUNE_CHECK.lock().unwrap().is_some(), "the finished check is kept");
        *LAST_PRUNE_CHECK.lock().unwrap() = None;
    }

    /// Runs the prune script on a made-up registry: the baseline crate `base-1` (oldest,
    /// 1000 KB) and the crates `a-1` (800 KB), `b-1` (800 KB) and `c-1` (100 KB, newest).
    /// Returns what it printed and the crates left.
    #[cfg(unix)]
    fn prune_fake_registry(max_mb: u64) -> (String, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("soropg-prune-{}", uuid::Uuid::new_v4().simple()));
        let setup = r#"set -eu
for c in base-1:1000:2001-01-01 a-1:800:2002-01-01 b-1:800:2003-01-01 c-1:100:2004-01-01; do
  name=${c%%:*}; rest=${c#*:}; kb=${rest%%:*}; when=${rest#*:}
  mkdir -p "$1/registry/src/idx/$name" "$1/registry/cache/idx"
  head -c $((kb * 1024)) /dev/zero > "$1/registry/src/idx/$name/blob"
  printf x > "$1/registry/cache/idx/$name.crate"
  touch -d "$when" "$1/registry/src/idx/$name"
done
echo base-1 > "$1/baseline.txt""#;
        let made = std::process::Command::new("bash")
            .args(["-c", setup, "setup"])
            .arg(&dir)
            .status()
            .unwrap();
        assert!(made.success());
        let run = std::process::Command::new("bash")
            .args(["-c", PRUNE_SCRIPT])
            .env("REGISTRY_DIR", &dir)
            .env("REGISTRY_BASELINE", dir.join("baseline.txt"))
            .env("REGISTRY_MAX_MB", max_mb.to_string())
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        let mut left: Vec<String> = std::fs::read_dir(dir.join("registry/src/idx"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        for name in &left {
            assert!(dir.join(format!("registry/cache/idx/{name}.crate")).exists(), "{name}'s download stays");
        }
        let _ = std::fs::remove_dir_all(&dir);
        (String::from_utf8_lossy(&run.stdout).to_string(), left)
    }

    /// Runs the Scout job script with stand-ins for `rustc` and `cargo`: `cargo` prints `said`
    /// and exits with `status`; the dylint driver exists if `driver` is set. Returns whether the
    /// script succeeded and what it printed.
    #[cfg(unix)]
    fn run_scout_script(driver: bool, said: &str, status: i32) -> (bool, String) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("soropg-scout-{}", uuid::Uuid::new_v4().simple()));
        let bin = dir.join("bin");
        let drivers = dir.join("drivers");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(drivers.join("nightly-x-test-host")).unwrap();
        let tool = |name: &str, body: String| {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        tool("rustc", "echo 'host: test-host'".to_string());
        tool("cargo", format!("cat <<'EOF'\n{said}\nEOF\nexit {status}"));
        if driver {
            let path = drivers.join("nightly-x-test-host/dylint-driver");
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = std::process::Command::new("bash")
            .args(["-c", &format!("set -eu; {SCOUT_SCRIPT}")])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("DYLINT_DRIVER_PATH", &drivers)
            .env("RUSTUP_TOOLCHAIN", "nightly-x")
            .env("TMPDIR", &dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let printed = String::from_utf8_lossy(&run.stdout).to_string() + &String::from_utf8_lossy(&run.stderr);
        (run.status.success(), printed)
    }

    #[cfg(unix)]
    #[test]
    fn scout_leaves_out_what_the_contract_did_not_cause() {
        let (ok, said) = run_scout_script(
            true,
            "[ERROR] Failed to check for scout updates
Caused by: Failed to connect to crates.io API
             warning: unused manifest key `lints.cargo` (may be supported in a future version)

             consider passing `-Zcargo-lints` to enable this feature.
             warning: a finding
| project | Analyzed | 1 | 0 | 0 | 0 |",
            0,
        );
        assert!(ok, "{said}");
        assert_eq!(said.trim(), "warning: a finding
| project | Analyzed | 1 | 0 | 0 | 0 |");
    }

    #[cfg(unix)]
    #[test]
    fn a_scout_run_that_could_not_analyse_is_an_error_not_a_clean_report() {
        let clean = "| project | Analyzed | 0 | 0 | 0 | 0 |";
        let (ok, said) = run_scout_script(true, clean, 0);
        assert!(ok, "a real clean report passes: {said}");
        assert!(said.contains(clean));

        let (ok, said) = run_scout_script(false, clean, 0);
        assert!(!ok);
        assert!(said.contains("its analyzer isn't installed correctly"), "{said}");
        assert!(!said.contains(clean), "Scout doesn't run without its driver: {said}");

        // Scout colours its table; the row still counts.
        let coloured = "| \x1b[mproject\x1b[39;49m | \x1b[31mCompilation errors\x1b[39;49m | N/A | N/A |";
        let (ok, said) = run_scout_script(true, coloured, 0);
        assert!(!ok);
        assert!(said.contains("doesn't compile with the Rust toolchain Scout uses"), "{said}");

        // The same words quoted from the contract by the compiler are not Scout's verdict.
        let quoted = "12 |     // Compilation errors | Nothing was analyzed. Check your build system for errors.\n\
                      warning: Nothing was analyzed. Check your build system for errors.\n\
                      | project | Analyzed | 0 | 0 | 0 | 0 |";
        let (ok, said) = run_scout_script(true, quoted, 0);
        assert!(ok, "{said}");

        let (ok, said) = run_scout_script(true, "Nothing was analyzed. Check your build system for errors.", 1);
        assert!(!ok);
        assert!(said.contains("doesn't compile with the Rust toolchain Scout uses"), "{said}");

        let (ok, said) = run_scout_script(true, "something else went wrong", 3);
        assert!(!ok);
        assert!(said.contains("Scout couldn't finish the audit"), "{said}");
    }

    #[cfg(unix)]
    #[test]
    fn under_the_cap_nothing_is_pruned() {
        let (said, left) = prune_fake_registry(10);
        assert_eq!(said, "");
        assert_eq!(left, vec!["a-1", "b-1", "base-1", "c-1"]);
    }

    #[cfg(unix)]
    #[test]
    fn over_the_cap_the_oldest_go_until_80_percent() {
        // About 2.7 MB against a 2 MB cap: a-1 and b-1 go (down to about 1.1 MB, below the
        // 1.6 MB mark); the baseline crate and the newest crate stay.
        let (said, left) = prune_fake_registry(2);
        assert!(said.contains("Pruning"), "{said}");
        assert_eq!(left, vec!["base-1", "c-1"]);
    }

    #[test]
    fn path_segments_must_be_plain_names() {
        for bad in [
            "src/lib.rs/.",
            "rust-toolchain.toml/.",
            "Cargo.toml/.",
            "src//lib.rs",
            "./src/lib.rs",
            "src/./lib.rs",
            "src/lib.rs/",
            "/src/lib.rs",
            "src/../lib.rs",
            "src\\lib.rs",
            ".",
        ] {
            assert!(!is_safe_relative_path(bad), "{bad} must be rejected");
            let mut files = project_files("[package]\nname = \"project\"\n");
            files.insert(bad.to_string(), "x".to_string());
            assert!(
                Project::prepare("#[contract]\npub struct A;", Some(files)).is_err(),
                "{bad} must be rejected by prepare"
            );
        }
        for good in ["src/lib.rs", "Cargo.toml", "member/Cargo.toml", "src/a_b-c.rs"] {
            assert!(is_safe_relative_path(good), "{good} is fine");
        }
    }

    /// The template with `extra` files, prepared as the routes and MCP do it.
    fn prepare_with(extra: &[&str], content: &str) -> Result<Project, String> {
        let lib = include_str!("../frontend/templates/lib.rs");
        let mut files = project_files(include_str!("../frontend/templates/Cargo.toml"));
        files.insert("src/lib.rs".to_string(), lib.to_string());
        for path in extra {
            files.insert(path.to_string(), content.to_string());
        }
        Project::prepare(lib, Some(files))
    }

    #[test]
    fn git_and_editor_files_are_left_out_of_a_job() {
        let names = |project: &Project| {
            [project.tar().unwrap(), project.manifests_tar().unwrap()]
                .iter()
                .map(|tar| tar_entries(tar).into_iter().map(|(name, _, _)| name).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        };
        let plain = prepare_with(&[], "").unwrap();
        let extra = [
            ".gitignore",
            ".gitattributes",
            ".editorconfig",
            "src/.gitignore",
            "contracts/token/.gitattributes",
            "contracts/token/.editorconfig",
        ];
        // "/bin/" is a usual line in a .gitignore, and no other file may contain it.
        let project = prepare_with(&extra, "/target\n/bin/\n").expect("the project is accepted");
        assert_eq!(project.files, plain.files);
        assert_eq!(names(&project), names(&plain));
        // What the server sends to the gate passes there; the gate itself takes no dotfile.
        Project::from_gate_request(project.files.clone(), "ExampleContract").expect("the gate accepts it");
        for path in extra {
            let mut files = project.files.clone();
            files.push((path.to_string(), "/target\n".to_string()));
            assert!(Project::from_gate_request(files, "ExampleContract").is_err(), "{path}");
        }
    }

    #[test]
    fn other_dotfiles_are_refused_by_name_with_what_to_do() {
        for path in [
            ".env",
            ".gitmodules",
            ".gitignore.bak",
            ".GITIGNORE",
            ".cargo/config.toml",
            "a/.cargo/config.toml",
            ".git/config",
            "a/.git/config",
            ".gitignore/config.toml",
            // Not a way into a folder that is refused.
            ".cargo/.gitignore",
            "a/.cargo/.gitignore",
            "../.gitignore",
            "/.gitignore",
            "src//.gitignore",
            "src/../.gitignore",
            "src\\.gitignore",
        ] {
            // Whatever is in the file, the name is what's wrong with it.
            for content in ["x", "/bin/sh"] {
                let error = prepare_with(&[path], content).expect_err(path);
                assert!(error.contains(&format!("Remove {path} from the workspace and try again.")), "{error}");
            }
        }
        let error = prepare_with(&["rust-toolchain.toml"], "x").unwrap_err();
        assert!(error.contains("Remove rust-toolchain.toml from the workspace"), "{error}");
    }

    #[test]
    fn documentation_is_left_out_of_a_job_and_everything_else_is_checked() {
        let text = "Without this flag the math is unsafe.\n";
        let plain = prepare_with(&[], "").unwrap();
        let documentation = [
            "README.md",
            "readme.MD",
            "README",
            "Readme",
            "README.txt",
            "docs/readme.rst",
            "CONTINUE-LOCALLY.md",
            "docs/notes.md",
            "LICENSE",
            "LICENSE-MIT",
            "LICENSE-APACHE-2.0",
            "LICENCE.txt",
            "License",
            "license.txt",
            "license-mit",
            "COPYING",
            "COPYING.LESSER",
            "contracts/token/NOTICE",
        ];
        // Left out whatever it says, so the job is the same with and without it.
        for content in [text, "harmless"] {
            let project = prepare_with(&documentation, content).expect("the project is accepted");
            assert_eq!(project.files, plain.files);
        }

        for path in [
            "src/extra.rs",
            "build.rs",
            "notes.txt",
            "data.json",
            "README.rs",
            "readme.rs",
            "README.toml",
            "README.json",
            "README.md.rs",
            "README.txt.rs",
            "README-build",
            "notes.rst",
            "md",
            "src/md.rs",
            "LICENSE.rs",
            "LICENSE-check.rs",
            "LICENSES",
            "LICENSE.toml",
            "license.rs",
            "license-mit.rs",
            "LICENSE-MIT.toml",
            "COPYING.LESSER.rs",
        ] {
            let error = prepare_with(&[path], text).expect_err(path);
            assert!(error.contains(&format!("Change or remove {path} and try again.")), "{error}");
            let sent = prepare_with(&[path], "harmless").expect(path);
            assert!(sent.files.iter().any(|(sent, _)| sent == path), "{path} is checked, so it is sent");
        }
        let member = format!("# {text}[package]\nname = \"member\"\n");
        assert!(prepare_with(&["member/Cargo.toml"], &member).is_err());
        // Not a way around the rule for names.
        for path in [".cargo/README.md", "a/.git/LICENSE", ".notes.md", ".md", "../README.md", "a//README.md"] {
            let error = prepare_with(&[path], text).expect_err(path);
            assert!(error.contains(&format!("Remove {path} from the workspace")), "{error}");
        }
    }

    #[test]
    fn prune_limits_have_no_network() {
        assert!(isolation_args("x", &PRUNE_LIMITS, SANDBOX_TOOLCHAIN).join(" ").contains("--network none"));
    }

    #[tokio::test]
    async fn a_job_is_stopped_when_it_uses_too_much_disk_space_or_that_is_not_known() {
        let ms = Duration::from_millis;
        let over_after = |sizes: Vec<Option<u64>>| {
            let mut sizes = sizes.into_iter();
            move || std::future::ready(sizes.next().expect("it was stopped by now"))
        };
        let mb = 1024 * 1024;
        // At the limit is fine, and so is a check or two without an answer.
        let sizes = over_after(vec![None, Some(0), None, Some(5 * mb), Some(5 * mb + 1)]);
        let stopped = watch_disk_use(sizes, 5 * mb, ms(1), Duration::from_secs(60)).await;
        assert_eq!(stopped, "The job used more than 5 MB of disk space and was stopped.");

        // No answer, again and again.
        let stopped = watch_disk_use(|| std::future::ready(None), 5 * mb, ms(1), ms(50)).await;
        assert!(stopped.contains("could not be checked"), "{stopped}");
        // A check that never ends.
        let stopped = watch_disk_use(std::future::pending, 5 * mb, ms(1), ms(50)).await;
        assert!(stopped.contains("could not be checked"), "{stopped}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_stopped_job_still_returns_its_log_when_it_was_not_streamed() {
        let error = run_process(
            "sh",
            vec!["-c".into(), "echo compiling-something >&2; sleep 30".into()],
            Vec::new(),
            "soropg-test-not-a-container",
            Duration::from_secs(2),
            None,
            OutputLimits::default(),
        )
        .await
        .err()
        .expect("timeout is an error");
        assert!(error.contains("longer than 2 seconds"), "{error}");
        assert!(error.contains("compiling-something"), "{error}");

        let (tx, _rx) = mpsc::unbounded_channel();
        let error = run_process(
            "sh",
            vec!["-c".into(), "echo compiling-something >&2; sleep 30".into()],
            Vec::new(),
            "soropg-test-not-a-container",
            Duration::from_secs(2),
            Some(tx),
            OutputLimits::default(),
        )
        .await
        .err()
        .expect("timeout is an error");
        assert!(!error.contains("compiling-something"), "streamed logs are not repeated: {error}");
    }

    /// verify.sh runs Scout on the known-bad contract through the IDE's own endpoint, so the
    /// contract must pass the same checks any submitted project does.
    #[test]
    fn the_known_bad_contract_for_the_scout_check_is_accepted_like_any_project() {
        let lib = include_str!("../frontend/templates/scout-check/lib.rs");
        let mut files = HashMap::new();
        files.insert("Cargo.toml".to_string(), include_str!("../frontend/templates/Cargo.toml").to_string());
        files.insert("src/lib.rs".to_string(), lib.to_string());
        Project::prepare(lib, Some(files)).expect("the IDE accepts the known-bad contract");
    }

    #[test]
    fn project_rejects_unsafe_paths_and_normalises_legacy_names() {
        let mut files = HashMap::new();
        files.insert("Cargo.toml".to_string(), "[package]\nname = \"project\"\n".to_string());
        files.insert("lib.rs".to_string(), "#[contract]\npub struct MyToken;".to_string());
        let project = Project::prepare("#[contract]\npub struct MyToken;", Some(files.clone())).unwrap();
        assert_eq!(project.wasm_name(), "my_token");
        assert!(project.files.iter().any(|(p, _)| p == "src/lib.rs"));
        assert!(project.files.iter().any(|(p, c)| p == "Cargo.toml" && c.contains("name = \"my_token\"")));

        files.insert("../escape.rs".to_string(), "x".to_string());
        assert!(Project::prepare("#[contract]\npub struct MyToken;", Some(files)).is_err());
    }

    #[test]
    fn project_tar_contains_exactly_the_files_and_the_lock() {
        let project = Project::unchecked(
            vec![
                ("Cargo.toml".into(), "a".into()),
                ("src/lib.rs".into(), "bb".into()),
            ],
            "Thing",
        );
        let tar = project.tar().unwrap();
        let mut archive = tar::Archive::new(&tar[..]);
        let names: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["Cargo.toml", "src/lib.rs", "Cargo.lock"]);
    }

    #[test]
    fn wasm_is_read_only_from_between_the_markers() {
        use base64::Engine;
        let bytes = vec![0u8, 97, 115, 109, 1, 0, 0, 0];
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let stdout = format!("{WASM_BASE64_START}\n{encoded}\n{WASM_BASE64_END}\n");
        assert_eq!(extract_wasm(stdout.as_bytes()), Some(bytes));
        assert_eq!(extract_wasm(b"no markers"), None);
    }

    #[test]
    fn build_script_keeps_stdout_for_the_wasm_only() {
        let script = job_script(Job::Build, "my_token");
        assert!(script.contains("{ stellar contract build; } 1>&2"));
        assert!(script.contains("/target/wasm32v1-none/release/my_token.wasm"));
        let test = job_script(Job::Test, "x");
        assert!(test.ends_with("{ cargo test; } 1>&2"));
    }
}

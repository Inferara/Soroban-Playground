//! Integration tests for the sandbox isolation, run against the real sandbox image:
//!
//!     SANDBOX_IMAGE=wasm_sandbox:ci cargo test -- --ignored --test-threads=1 sandbox_
//!
//! They submit projects whose build scripts probe the container from the inside and report
//! what they could do through `cargo:warning=PROBE <name> <result>` lines. The projects skip
//! the content checks on purpose: the isolation has to hold for any code.

use std::{collections::HashMap, time::Duration};

use crate::docker::{run_contract_job_with, Job, Project, SandboxConfig};

const TEMPLATE_CARGO: &str = include_str!("../frontend/templates/Cargo.toml");
const TEMPLATE_SDK30_CARGO: &str = include_str!("../frontend/templates/sdk30/Cargo.toml");
const TEMPLATE_LIB: &str = include_str!("../frontend/templates/lib.rs");
const TEMPLATE_TEST: &str = include_str!("../frontend/templates/test.rs");

fn config() -> SandboxConfig {
    let run = uuid::Uuid::new_v4().simple().to_string();
    SandboxConfig {
        image: std::env::var("SANDBOX_IMAGE").unwrap_or_else(|_| "wasm_sandbox:ci".to_string()),
        registry_volume: format!("soropg-it-registry-{}", &run[..8]),
        target_volume_prefix: format!("soropg-it-target-{}-", &run[..8]),
    }
}

fn template(cargo: &str) -> Project {
    Project::unchecked(
        vec![
            ("Cargo.toml".into(), cargo.replace("name = \"project\"", "name = \"example_contract\"")),
            ("src/lib.rs".into(), TEMPLATE_LIB.into()),
            ("src/test.rs".into(), TEMPLATE_TEST.into()),
        ],
        "ExampleContract",
    )
}

/// The plain template plus a build script that runs `probe_body` and reports through warnings.
fn probing_project(probe_body: &str) -> Project {
    let cargo = TEMPLATE_SDK30_CARGO
        .replace("name = \"project\"", "name = \"example_contract\"")
        .replace("[lib]", "build = \"build.rs\"\n\n[lib]");
    let build_rs = format!(
        r#"
use std::io::Write;
fn report(name: &str, ok: bool) {{
    println!("cargo:warning=PROBE {{}} {{}}", name, if ok {{ "allowed" }} else {{ "blocked" }});
}}
fn can_write(path: &str) -> bool {{
    std::fs::File::create(path).and_then(|mut f| f.write_all(b"x")).is_ok()
}}
fn main() {{
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PROBE_RUN");
    {probe_body}
}}
"#
    );
    Project::unchecked(
        vec![
            ("Cargo.toml".into(), cargo),
            ("build.rs".into(), build_rs),
            ("src/lib.rs".into(), TEMPLATE_LIB.into()),
            ("src/test.rs".into(), TEMPLATE_TEST.into()),
        ],
        "ExampleContract",
    )
}

fn probes(output: &[u8]) -> HashMap<String, String> {
    String::from_utf8_lossy(output)
        .lines()
        .filter_map(|line| {
            let rest = &line[line.find("PROBE ")? + "PROBE ".len()..];
            let mut parts = rest.split_whitespace();
            Some((parts.next()?.to_string(), parts.next()?.to_string()))
        })
        .collect()
}

async fn cleanup(config: &SandboxConfig, clients: &[&str]) {
    let mut volumes = vec![config.registry_volume.clone()];
    volumes.extend(clients.iter().map(|c| config.target_volume(c)));
    let _ = tokio::process::Command::new("docker")
        .arg("volume")
        .arg("rm")
        .arg("-f")
        .args(&volumes)
        .output()
        .await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_builds_tests_and_audits_both_templates() {
    let config = config();
    let build = run_contract_job_with(&config, Job::Build, &template(TEMPLATE_CARGO), "it-a", None)
        .await
        .expect("default template builds");
    let wasm = build.wasm.expect("wasm returned");
    assert!(wasm.starts_with(b"\0asm"), "not a wasm module");

    run_contract_job_with(&config, Job::Test, &template(TEMPLATE_CARGO), "it-a", None)
        .await
        .expect("default template tests pass");
    run_contract_job_with(&config, Job::Build, &template(TEMPLATE_SDK30_CARGO), "it-a", None)
        .await
        .expect("sdk30 template builds");
    let scout = run_contract_job_with(&config, Job::Scout, &template(TEMPLATE_CARGO), "it-a", None)
        .await
        .expect("scout runs");
    assert!(!scout.output.is_empty());
    cleanup(&config, &["it-a"]).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_build_scripts_cannot_reach_outside_their_workspace() {
    let config = config();
    let project = probing_project(
        r#"
    report("write_workspace", can_write("/workspace/project/probe"));
    report("write_tmp", can_write("/tmp/probe"));
    report("write_own_target", can_write("/target/probe"));
    report("write_registry", can_write("/cargo-registry/probe"));
    report("write_registry_src", std::fs::read_dir("/cargo-registry/registry/src").ok()
        .and_then(|mut d| d.next()).and_then(|e| e.ok())
        .map(|e| can_write(&format!("{}/probe", e.path().display()))).unwrap_or(false));
    report("write_tools", can_write("/usr/local/bin/probe"));
    report("write_root", can_write("/probe"));
    report("write_scout", can_write("/scout-audit/probe"));
    report("host_tmp_visible", std::path::Path::new("/host-tmp").exists());
    report("docker_socket_visible", std::path::Path::new("/var/run/docker.sock").exists());
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let uid_root = status.lines().any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(1) == Some("0"));
    report("runs_as_root", uid_root);
    let caps = status.lines().find(|l| l.starts_with("CapEff:")).map(|l| l.split_whitespace().nth(1).unwrap_or("").to_string()).unwrap_or_default();
    report("has_capabilities", caps.trim_start_matches('0') != "");
    let net = std::net::TcpStream::connect_timeout(&"1.1.1.1:443".parse().unwrap(), std::time::Duration::from_secs(3)).is_ok();
    report("network", net);
    let mut threads = Vec::new();
    for _ in 0..2000 {
        match std::thread::Builder::new().spawn(|| std::thread::sleep(std::time::Duration::from_secs(2))) {
            Ok(t) => threads.push(t),
            Err(_) => break,
        }
    }
    report("unlimited_processes", threads.len() >= 2000);
    for t in threads { let _ = t.join(); }
"#,
    );

    let output = run_contract_job_with(&config, Job::Build, &project, "it-probe", None)
        .await
        .expect("the probing project still builds");
    let found = probes(&output.output);
    let expect = |name: &str, want: &str| {
        assert_eq!(found.get(name).map(String::as_str), Some(want), "probe {name}; all probes: {found:?}");
    };
    expect("write_workspace", "allowed");
    expect("write_tmp", "allowed");
    expect("write_own_target", "allowed");
    expect("write_registry", "blocked");
    expect("write_registry_src", "blocked");
    expect("write_tools", "blocked");
    expect("write_root", "blocked");
    expect("write_scout", "blocked");
    expect("host_tmp_visible", "blocked");
    expect("docker_socket_visible", "blocked");
    expect("runs_as_root", "blocked");
    expect("has_capabilities", "blocked");
    expect("network", "blocked");
    expect("unlimited_processes", "blocked");
    cleanup(&config, &["it-probe"]).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_clients_do_not_see_each_others_builds() {
    let config = config();
    let leave_marker = probing_project(
        r#"
    report("left_marker", can_write("/target/marker-from-alice"));
    report("sees_marker", std::path::Path::new("/target/marker-from-alice").exists());
"#,
    );

    let alice = run_contract_job_with(&config, Job::Build, &leave_marker, "it-alice", None)
        .await
        .expect("alice builds");
    assert_eq!(probes(&alice.output).get("left_marker").map(String::as_str), Some("allowed"));

    let bob = run_contract_job_with(&config, Job::Build, &marker_probe(), "it-bob", None)
        .await
        .expect("bob builds");
    let bob_probes = probes(&bob.output);
    assert_eq!(
        bob_probes.get("sees_alice").map(String::as_str),
        Some("blocked"),
        "bob must not see alice's files: {bob_probes:?}"
    );

    // Positive control: alice's own next build does see her file.
    let again = run_contract_job_with(&config, Job::Build, &marker_probe(), "it-alice", None)
        .await
        .expect("alice builds again");
    assert_eq!(probes(&again.output).get("sees_alice").map(String::as_str), Some("allowed"));
    cleanup(&config, &["it-alice", "it-bob"]).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_container_is_stopped_when_the_job_is_dropped() {
    let config = config();
    let slow = probing_project(r#"std::thread::sleep(std::time::Duration::from_secs(120));"#);
    let job = run_contract_job_with(&config, Job::Build, &slow, "it-slow", None);
    // Long enough for the fetch to finish and the build container to start.
    let _ = tokio::time::timeout(Duration::from_secs(60), job).await;
    tokio::time::sleep(Duration::from_secs(5)).await;

    let ps = tokio::process::Command::new("docker")
        .args(["ps", "--filter", "name=soropg-", "--format", "{{.Names}}"])
        .output()
        .await
        .expect("docker ps");
    assert!(
        String::from_utf8_lossy(&ps.stdout).trim().is_empty(),
        "sandbox containers left running: {}",
        String::from_utf8_lossy(&ps.stdout)
    );
    cleanup(&config, &["it-slow"]).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_toolchain_files_in_a_project_have_no_effect() {
    let config = config();
    // Both toolchain file forms name a channel that is not installed in the image. Every job
    // must still build with the sandbox's own toolchain.
    for (file, content) in [
        ("rust-toolchain.toml", "[toolchain]\nchannel = \"1.60.0\"\n"),
        ("rust-toolchain", "1.60.0\n"),
    ] {
        let mut files = template(TEMPLATE_SDK30_CARGO).into_files();
        files.push((file.into(), content.into()));
        let project = Project::unchecked(files, "ExampleContract");
        let output = run_contract_job_with(&config, Job::Build, &project, "it-toolchain", None)
            .await
            .unwrap_or_else(|e| panic!("{file} must not change the toolchain: {e}"));
        assert!(output.wasm.is_some());
    }
    cleanup(&config, &["it-toolchain"]).await;
}

/// A project whose build script only checks for the marker the "alice" client leaves.
fn marker_probe() -> Project {
    probing_project(
        r#"
    report("sees_alice", std::path::Path::new("/target/marker-from-alice").exists());
"#,
    )
}

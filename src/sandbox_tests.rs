//! Integration tests for the sandbox isolation, run against the real sandbox image:
//!
//!     SANDBOX_IMAGE=wasm_sandbox:ci cargo test -- --ignored --test-threads=1 --nocapture sandbox_
//!
//! They submit projects whose build scripts probe the container from the inside and report
//! what they could do through `cargo:warning=PROBE <name> <result>` lines. The projects skip
//! the content checks on purpose: the isolation has to hold for any code.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::docker::{run_contract_job_with, Job, JobOutput, Project, SandboxConfig};

const TEMPLATE_CARGO: &str = include_str!("../frontend/templates/Cargo.toml");
const TEMPLATE_SDK30_CARGO: &str = include_str!("../frontend/templates/sdk30/Cargo.toml");
const TEMPLATE_LIB: &str = include_str!("../frontend/templates/lib.rs");
const TEMPLATE_TEST: &str = include_str!("../frontend/templates/test.rs");
const SCOUT_CHECK_LIB: &str = include_str!("../frontend/templates/scout-check/lib.rs");
const SCOUT_CHECK_EXPECTED: &str = include_str!("../frontend/templates/scout-check/expected.txt");

fn config() -> SandboxConfig {
    let run = uuid::Uuid::new_v4().simple().to_string();
    SandboxConfig {
        image: std::env::var("SANDBOX_IMAGE").unwrap_or_else(|_| "wasm_sandbox:ci".to_string()),
        registry_volume: format!("soropg-it-registry-{}", &run[..8]),
        registry_max_mb: 5120,
        registry_prune_every: Duration::ZERO,
        egress_proxy: None,
    }
}

fn files(cargo: &str, lib: &str, test: &str) -> Vec<(String, String)> {
    vec![
        ("Cargo.toml".into(), cargo.replace("name = \"project\"", "name = \"example_contract\"")),
        ("src/lib.rs".into(), lib.into()),
        ("src/test.rs".into(), test.into()),
    ]
}

fn template(cargo: &str) -> Project {
    Project::unchecked(files(cargo, TEMPLATE_LIB, TEMPLATE_TEST), "ExampleContract")
}

/// The sdk30 template plus a build script that runs `probe_body` and reports through warnings.
fn probing_files(probe_body: &str) -> Vec<(String, String)> {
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
    {probe_body}
}}
"#
    );
    vec![
        ("Cargo.toml".into(), cargo),
        ("build.rs".into(), build_rs),
        ("src/lib.rs".into(), TEMPLATE_LIB.into()),
        ("src/test.rs".into(), TEMPLATE_TEST.into()),
    ]
}

fn probing_project(probe_body: &str) -> Project {
    Project::unchecked(probing_files(probe_body), "ExampleContract")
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

/// Asserts one probe result, showing the end of the job's output when it is missing.
fn expect_probe(output: &JobOutput, name: &str, want: &str) {
    let found = probes(&output.output);
    if found.get(name).map(String::as_str) != Some(want) {
        let text = String::from_utf8_lossy(&output.output);
        let tail: String = text.chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect();
        panic!("probe {name}: wanted {want}, got {:?}; all probes: {found:?}\n--- output ---\n{tail}", found.get(name));
    }
}

/// Crates a job compiled (or checked) itself rather than taking from the pre-built target.
fn compiled_crates(output: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(output)
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            line.strip_prefix("Compiling ")
                .or_else(|| line.strip_prefix("Checking "))
                .and_then(|rest| {
                    let mut words = rest.split_whitespace();
                    let name = words.next()?;
                    // "Compiling name v1.2.3", not Scout's "Checking with toolchain ...".
                    let version = words.next()?.strip_prefix('v')?;
                    version.starts_with(|c: char| c.is_ascii_digit()).then(|| name.to_string())
                })
        })
        .collect()
}

/// Runs a job, printing how long it took and how many crates it compiled itself.
async fn timed(config: &SandboxConfig, job: Job, project: &Project, what: &str) -> Result<JobOutput, String> {
    let started = Instant::now();
    let result = run_contract_job_with(config, job, project, None).await;
    let compiled = result.as_ref().map(|o| compiled_crates(&o.output).len()).unwrap_or(0);
    eprintln!(
        "timing: {what}: {:.0} s, {} ({compiled} crates compiled)",
        started.elapsed().as_secs_f64(),
        if result.is_ok() { "ok" } else { "failed" }
    );
    result
}

/// Runs `script` in a throwaway container with the test's registry volume mounted.
async fn in_registry(config: &SandboxConfig, script: &str) -> String {
    let output = tokio::process::Command::new("docker")
        .args(["run", "--rm", "--user", "10001:10001", "--network", "none", "--volume"])
        .arg(format!("{}:/cargo-registry", config.registry_volume))
        .arg(&config.image)
        .args(["bash", "-c", script])
        .output()
        .await
        .expect("docker run");
    assert!(output.status.success(), "{script}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

async fn cleanup(config: &SandboxConfig) {
    let _ = tokio::process::Command::new("docker")
        .args(["volume", "rm", "-f", &config.registry_volume])
        .output()
        .await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_builds_tests_and_audits_both_templates() {
    let config = config();
    let build = timed(&config, Job::Build, &template(TEMPLATE_CARGO), "default build")
        .await
        .expect("default template builds");
    let wasm = build.wasm.as_ref().expect("wasm returned");
    assert!(wasm.starts_with(b"\0asm"), "not a wasm module");

    timed(&config, Job::Test, &template(TEMPLATE_CARGO), "default test")
        .await
        .expect("default template tests pass");
    timed(&config, Job::Build, &template(TEMPLATE_SDK30_CARGO), "sdk30 build")
        .await
        .expect("sdk30 template builds");
    for (cargo, what) in [(TEMPLATE_CARGO, "default scout"), (TEMPLATE_SDK30_CARGO, "sdk30 scout")] {
        let scout = timed(&config, Job::Scout, &template(cargo), what).await.expect(what);
        let mut compiled = compiled_crates(&scout.output);
        compiled.retain(|c| c != "example_contract");
        assert!(compiled.is_empty(), "{what} compiled dependencies again: {compiled:?}");
    }

    // Scout must really analyse a contract: on the known-bad one it reports each finding in
    // expected.txt (a run that can't analyse would print "0 findings", which once went unnoticed).
    let known_bad = Project::unchecked(
        vec![
            ("Cargo.toml".into(), TEMPLATE_CARGO.replace("name = \"project\"", "name = \"example_contract\"")),
            ("src/lib.rs".into(), SCOUT_CHECK_LIB.into()),
        ],
        "Vault",
    );
    let scout = timed(&config, Job::Scout, &known_bad, "scout on the known-bad contract")
        .await
        .expect("scout analyses the known-bad contract");
    let report = String::from_utf8_lossy(&scout.output);
    for detector in SCOUT_CHECK_EXPECTED.split_whitespace() {
        // As rustc prints the lint that fired, not just the name somewhere in the output.
        let finding = format!("#[warn({})]", detector.replace('-', "_"));
        assert!(
            report.contains(&finding),
            "Scout did not report {detector} on the known-bad contract:\n{report}"
        );
    }
    cleanup(&config).await;
}

/// A project exported from the IDE and imported again has a .gitignore, and the note the ZIP adds;
/// one from GitHub has a README and a licence, which its Cargo.toml may name. The server leaves them
/// out, and every job runs as it does without them.
#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_a_project_with_git_editor_and_documentation_files_runs_every_job() {
    let config = config();
    let cargo = TEMPLATE_CARGO.replace("[package]", "[package]\nreadme = \"README.md\"\nlicense-file = \"LICENSE\"");
    assert_ne!(cargo, TEMPLATE_CARGO);
    let files = [
        ("Cargo.toml", cargo.as_str()),
        ("src/lib.rs", TEMPLATE_LIB),
        ("src/test.rs", TEMPLATE_TEST),
        (".gitignore", "/target\n/bin/\n*.wasm\n"),
        (".gitattributes", "* text=auto\n"),
        (".editorconfig", "root = true\n"),
        ("src/.gitignore", "*.bk\n"),
        ("CONTINUE-LOCALLY.md", "# Continuing this project on your own machine\n"),
        ("README.md", "Without this flag the math is unsafe.\n"),
        ("LICENSE", "Installs to /bin/ at your own risk.\n"),
        ("docs/notes.md", "unsafe\n"),
    ];
    let files = files.iter().map(|(path, content)| (path.to_string(), content.to_string())).collect::<HashMap<_, _>>();
    let project = Project::prepare(TEMPLATE_LIB, Some(files)).expect("the project is accepted");
    let build = timed(&config, Job::Build, &project, "build with a .gitignore").await.expect("it builds");
    assert!(build.wasm.expect("wasm returned").starts_with(b"\0asm"), "not a wasm module");
    let test = timed(&config, Job::Test, &project, "test with a .gitignore").await.expect("its tests pass");
    let output = String::from_utf8_lossy(&test.output);
    assert!(output.contains("test result: ok"), "the tests ran:\n{output}");
    timed(&config, Job::Scout, &project, "scout with a .gitignore").await.expect("Scout finishes");
    cleanup(&config).await;
}

/// The image comes with the templates' dependencies built, and a job must find every one of them
/// usable: a job that compiles them again takes minutes and may run out of memory. That happens
/// when a job resolves to other crate versions than the image was built with, so CI also runs
/// this against the image that is deployed, which is older than the newest crates.
#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_template_jobs_compile_only_the_contract() {
    let config = config();
    let mut again = Vec::new();
    for (job, cargo, what) in [
        (Job::Build, TEMPLATE_CARGO, "default build"),
        (Job::Test, TEMPLATE_CARGO, "default test"),
        (Job::Scout, TEMPLATE_CARGO, "default scout"),
        (Job::Build, TEMPLATE_SDK30_CARGO, "sdk30 build"),
        (Job::Test, TEMPLATE_SDK30_CARGO, "sdk30 test"),
    ] {
        match timed(&config, job, &template(cargo), what).await {
            Ok(output) => {
                let mut compiled = compiled_crates(&output.output);
                assert!(compiled.iter().any(|c| c == "example_contract"), "{what}: the contract itself is compiled");
                compiled.retain(|c| c != "example_contract");
                if what == "sdk30 test" {
                    // Images built before December 2026 had STELLAR_CLI_VERSION set, which makes
                    // soroban-sdk 30 build again without it. A few seconds.
                    compiled.retain(|c| c != "soroban-sdk");
                }
                if !compiled.is_empty() {
                    again.push(format!("{what} compiled {compiled:?}"));
                }
            }
            Err(error) => {
                let tail: String = error.chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect();
                again.push(format!("{what} failed: {tail}"));
            }
        }
    }
    cleanup(&config).await;
    assert!(again.is_empty(), "dependencies compiled again:\n{}", again.join("\n"));
}

/// The image's crate versions are where a project starts, not all it may have.
#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_a_project_may_add_and_move_dependencies() {
    let config = config();
    let build = |dependencies: &str, expression: &str| {
        let cargo = TEMPLATE_CARGO.replacen("[dependencies]\n", &format!("[dependencies]\n{dependencies}\n"), 1);
        assert_ne!(cargo, TEMPLATE_CARGO, "the edit applies");
        let lib = TEMPLATE_LIB.replace(
            "        a + b\n    }",
            &format!("        a + b\n    }}\n\n    pub fn extra(_env: Env) -> u32 {{\n        {expression}\n    }}"),
        );
        assert_ne!(lib, TEMPLATE_LIB, "the edit applies");
        Project::unchecked(files(&cargo, &lib, TEMPLATE_TEST), "ExampleContract")
    };

    // A crate the image doesn't have: it is compiled, the rest still comes from the image.
    let added = build(
        "fastrand = { version = \"2\", default-features = false }",
        "fastrand::Rng::with_seed(7).u32(..)",
    );
    let output = timed(&config, Job::Build, &added, "an added dependency").await.expect("it builds");
    let mut compiled = compiled_crates(&output.output);
    compiled.sort();
    assert_eq!(compiled, ["example_contract", "fastrand"]);

    // A crate the image has in a newer version, which `num-bigint` there needs: both have to
    // move, and what depends on them is compiled again.
    let moved = build(
        "num-integer = { version = \"=0.1.45\", default-features = false }",
        "num_integer::gcd(8u32, 12)",
    );
    let output = timed(&config, Job::Build, &moved, "a moved dependency").await.expect("it builds");
    let compiled = compiled_crates(&output.output);
    assert!(compiled.iter().any(|c| c == "num-integer"), "{compiled:?}");
    cleanup(&config).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_a_job_that_runs_out_of_memory_says_so() {
    let config = config();
    let hungry = probing_project(
        r#"
    let mut kept = Vec::new();
    for _ in 0..64 { kept.push(vec![1u8; 256 << 20]); }
    println!("cargo:warning=PROBE kept {}", kept.len());
"#,
    );
    let error = timed(&config, Job::Build, &hungry, "out of memory").await.expect_err("the build is killed");
    assert!(error.contains("SIGKILL"), "{error}");
    assert!(error.contains("The job ran out of memory"), "{error}");
    cleanup(&config).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_a_job_that_fills_the_disk_is_stopped() {
    let config = config();
    let filler = probing_project(
        r#"
    use std::io::Write;
    let chunk = vec![7u8; 64 << 20];
    let mut file = std::fs::File::create(std::env::var("OUT_DIR").unwrap() + "/filler").unwrap();
    for _ in 0..192 {
        file.write_all(&chunk).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    println!("cargo:warning=PROBE wrote 12 GB");
"#,
    );
    let error = timed(&config, Job::Build, &filler, "a full disk").await.expect_err("the build is stopped");
    assert!(error.contains("more than 4096 MB of disk space"), "{error}");
    // Its files go with the container, which is removed in the background.
    let mut left = String::from("not asked yet");
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let list = ["ps", "--all", "--quiet", "--filter", "label=soropg.sandbox=1"];
        let output = tokio::process::Command::new("docker").args(list).output().await.expect("docker ps");
        left = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if output.status.success() && left.is_empty() {
            break;
        }
    }
    assert_eq!(left, "", "the stopped job's container is removed");
    cleanup(&config).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_an_edited_project_is_built_and_tested_again() {
    let config = config();
    let original = timed(&config, Job::Build, &template(TEMPLATE_CARGO), "template build")
        .await
        .expect("template builds")
        .wasm
        .expect("wasm returned");

    let lib = TEMPLATE_LIB.replace(
        "        a + b\n    }",
        "        a + b\n    }\n\n    pub fn edited_function(_env: Env) -> u32 {\n        7\n    }",
    );
    assert_ne!(lib, TEMPLATE_LIB, "the edit applies");
    let edited = Project::unchecked(files(TEMPLATE_CARGO, &lib, TEMPLATE_TEST), "ExampleContract");
    let rebuilt = timed(&config, Job::Build, &edited, "edited build")
        .await
        .expect("edited project builds")
        .wasm
        .expect("wasm returned");
    assert_ne!(rebuilt, original, "the edited project must not get the earlier WASM");
    assert!(
        rebuilt.windows(b"edited_function".len()).any(|w| w == b"edited_function"),
        "the new function is in the WASM"
    );

    let failing_test = format!("{TEMPLATE_TEST}\n#[test]\nfn edited_test_fails() {{\n    panic!(\"edited test\");\n}}\n");
    let edited = Project::unchecked(files(TEMPLATE_CARGO, TEMPLATE_LIB, &failing_test), "ExampleContract");
    let error = timed(&config, Job::Test, &edited, "edited test")
        .await
        .expect_err("the edited test fails");
    assert!(error.contains("edited_test_fails"), "{error}");
    cleanup(&config).await;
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
    report("write_cargo", can_write("/usr/local/cargo/bin/probe"));
    report("write_toolchains", can_write("/usr/local/rustup/toolchains/probe"));
    report("write_templates", can_write("/templates/probe"));
    report("write_etc", can_write("/etc/probe"));
    report("overwrite_tools", std::fs::OpenOptions::new().write(true).open("/usr/local/bin/stellar").is_ok());
    report("overwrite_rustup", std::fs::OpenOptions::new().write(true).open("/usr/local/cargo/bin/rustup").is_ok());
    report("overwrite_passwd", std::fs::OpenOptions::new().write(true).open("/etc/passwd").is_ok());
    report("host_tmp_visible", std::path::Path::new("/host-tmp").exists());
    report("docker_socket_visible", std::path::Path::new("/var/run/docker.sock").exists());
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let uid_root = status.lines().any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(1) == Some("0"));
    report("runs_as_root", uid_root);
    let caps = status.lines().find(|l| l.starts_with("CapEff:")).map(|l| l.split_whitespace().nth(1).unwrap_or("").to_string()).unwrap_or_default();
    report("has_capabilities", caps.trim_start_matches('0') != "");
    let net = std::net::TcpStream::connect_timeout(&"1.1.1.1:443".parse().unwrap(), std::time::Duration::from_secs(3)).is_ok();
    report("network", net);
    // Read the process limit rather than use it up: the build itself needs the processes.
    let pids_max = ["/sys/fs/cgroup/pids.max", "/sys/fs/cgroup/pids/pids.max"].iter()
        .find_map(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let pids_max = pids_max.trim();
    report("unlimited_processes", pids_max.is_empty() || pids_max == "max");
    println!("cargo:warning=PROBE pids_max {}", if pids_max.is_empty() { "unknown" } else { pids_max });
"#,
    );

    let output = timed(&config, Job::Build, &project, "probe build")
        .await
        .expect("the probing project still builds");
    for (name, want) in [
        ("write_workspace", "allowed"),
        ("write_tmp", "allowed"),
        ("write_own_target", "allowed"),
        ("write_registry", "blocked"),
        ("write_registry_src", "blocked"),
        ("write_tools", "blocked"),
        ("write_root", "blocked"),
        ("write_scout", "blocked"),
        ("write_cargo", "blocked"),
        ("write_toolchains", "blocked"),
        ("write_templates", "blocked"),
        ("write_etc", "blocked"),
        ("overwrite_tools", "blocked"),
        ("overwrite_rustup", "blocked"),
        ("overwrite_passwd", "blocked"),
        ("host_tmp_visible", "blocked"),
        ("docker_socket_visible", "blocked"),
        ("runs_as_root", "blocked"),
        ("has_capabilities", "blocked"),
        ("network", "blocked"),
        ("unlimited_processes", "blocked"),
        ("pids_max", "512"),
    ] {
        expect_probe(&output, name, want);
    }
    cleanup(&config).await;
}

/// What a job writes stays in its own container: another job sees neither a file it added nor a
/// change it made to one of the image's own, whether it runs at the same time or later.
#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_jobs_do_not_see_each_others_files() {
    const LOOK: &str = r#"
    let in_target = |name: &str| std::path::Path::new("/target").join(name);
    let sees_marker = || in_target("marker-from-first-job").exists();
    // One of the image's own files.
    let prebuilt = in_target("release/detector-helper");
    let sees_change = || std::fs::read(&prebuilt).map(|b| b == b"changed by the first job").unwrap_or(true);
"#;
    let config = config();
    // It stays around for a while, so the job next to it has something to see.
    let change = probing_project(&format!(
        r#"{LOOK}
    report("sees_change_before", sees_change());
    report("left_marker", can_write("/target/marker-from-first-job"));
    report("changed_prebuilt", std::fs::write(&prebuilt, "changed by the first job").is_ok());
    // Positive control: the probe does see what is there.
    report("sees_marker", sees_marker());
    report("sees_change", sees_change());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    println!("cargo:warning=PROBE from {{now}}");
    std::thread::sleep(std::time::Duration::from_secs(40));
    println!("cargo:warning=PROBE to {{}}", now + 40);
"#
    ));
    let look = probing_project(&format!(
        r#"{LOOK}
    let (mut marker, mut change) = (false, false);
    for _ in 0..20 {{
        marker |= sees_marker();
        change |= sees_change();
        std::thread::sleep(std::time::Duration::from_secs(1));
    }}
    report("sees_marker", marker);
    report("sees_change", change);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    println!("cargo:warning=PROBE looked_until {{now}}");
"#
    ));
    // Creates and fills the registry volume first, so that the two below start together.
    timed(&config, Job::Build, &template(TEMPLATE_SDK30_CARGO), "first build").await.expect("the template builds");

    let (first, beside) = tokio::join!(
        timed(&config, Job::Build, &change, "build that changes files"),
        timed(&config, Job::Build, &look, "build beside it"),
    );
    let (first, beside) = (first.expect("the first job builds"), beside.expect("the job beside it builds"));
    expect_probe(&first, "sees_change_before", "blocked");
    for name in ["left_marker", "changed_prebuilt", "sees_marker", "sees_change"] {
        expect_probe(&first, name, "allowed");
    }
    let time = |output: &JobOutput, name: &str| probes(&output.output)[name].parse::<u64>().expect(name);
    let looked_until = time(&beside, "looked_until");
    assert!(
        (time(&first, "from") + 2..=time(&first, "to")).contains(&looked_until),
        "the two jobs did not run at the same time"
    );
    let later = timed(&config, Job::Build, &look, "later build").await.expect("the later job builds");
    for job in [&beside, &later] {
        expect_probe(job, "sees_marker", "blocked");
        expect_probe(job, "sees_change", "blocked");
    }
    cleanup(&config).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_container_is_stopped_when_the_job_is_dropped() {
    let config = config();
    let slow = probing_project(r#"std::thread::sleep(std::time::Duration::from_secs(120));"#);
    let job = run_contract_job_with(&config, Job::Build, &slow, None);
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
    cleanup(&config).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_toolchain_files_in_a_project_have_no_effect() {
    let config = config();
    // Both toolchain file forms name a channel that is not installed in the image. They are
    // sent into the container here (a real project never gets that far), and every job must
    // still build with the sandbox's own toolchain.
    for (file, content) in [
        ("rust-toolchain.toml", "[toolchain]\nchannel = \"1.60.0\"\n"),
        ("rust-toolchain", "1.60.0\n"),
    ] {
        let mut files = probing_files(&format!(
            r#"report("toolchain_file_present", std::path::Path::new("{file}").exists());"#
        ));
        files.push((file.into(), content.into()));
        let project = Project::unchecked_with_toolchain_files(files, "ExampleContract");
        let output = timed(&config, Job::Build, &project, file)
            .await
            .unwrap_or_else(|e| panic!("{file} must not change the toolchain: {e}"));
        expect_probe(&output, "toolchain_file_present", "allowed");
        assert!(output.wasm.is_some());
    }
    cleanup(&config).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_fetch_leaves_nothing_executable_even_when_it_fails() {
    let config = config();
    in_registry(
        &config,
        "mkdir -p /cargo-registry/registry/src/planted && printf x > /cargo-registry/registry/src/planted/tool \
         && chmod +x /cargo-registry/registry/src/planted/tool",
    )
    .await;

    let cargo = TEMPLATE_CARGO.replacen(
        "[dependencies]\n",
        "[dependencies]\nsoropg-no-such-crate-for-tests = \"999.0.0\"\n",
        1,
    );
    assert_ne!(cargo, TEMPLATE_CARGO);
    let missing = Project::unchecked(files(&cargo, TEMPLATE_LIB, TEMPLATE_TEST), "ExampleContract");
    let error = timed(&config, Job::Build, &missing, "failing fetch")
        .await
        .expect_err("the fetch fails");
    assert!(error.contains("Fetching dependencies failed"), "{error}");

    let executable = in_registry(&config, "find /cargo-registry/registry -type f -perm /111").await;
    assert_eq!(executable, "", "executable files left in the registry");
    cleanup(&config).await;
}

const PLANT_CRATE: &str = "index=$(ls -d /cargo-registry/registry/src/*/ | head -n 1); \
     mkdir -p \"$index/zz-planted-0.0.1\" && head -c 2000000 /dev/zero > \"$index/zz-planted-0.0.1/blob\" \
     && touch -d '2000-01-01' \"$index/zz-planted-0.0.1\"";
const LIST_PLANTED: &str = "ls -d /cargo-registry/registry/src/*/zz-planted-0.0.1 2>/dev/null || true; \
     ls -d /cargo-registry/registry/src/*/soroban-sdk-28.* | head -n 1";

/// Starts a job that runs for about a minute, and waits until its build container is running.
async fn start_slow_job(config: &SandboxConfig) -> tokio::task::JoinHandle<Result<JobOutput, String>> {
    // Create and fill the registry volume first, so the slow job's own start is quick.
    in_registry(config, "true").await;
    let slow = probing_project(r#"std::thread::sleep(std::time::Duration::from_secs(60));"#);
    let running = tokio::spawn({
        let config = config.clone();
        async move { run_contract_job_with(&config, Job::Build, &slow, None).await }
    });
    // It starts with nothing else running (and may prune then). Once its build container
    // is up, it holds the registry until it ends: everything after this happens while it runs.
    let started = Instant::now();
    loop {
        let ps = tokio::process::Command::new("docker")
            .args(["ps", "--no-trunc", "--filter", "label=soropg.sandbox=1", "--format", "{{.Command}}"])
            .output()
            .await
            .expect("docker ps");
        if String::from_utf8_lossy(&ps.stdout).contains("stellar contract build") {
            break;
        }
        assert!(!running.is_finished(), "the slow job ended before its build started");
        assert!(started.elapsed() < Duration::from_secs(180), "the slow job's build never started");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(!running.is_finished(), "the slow job is still running");
    running
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_registry_cache_is_kept_under_its_cap() {
    let mut config = config();
    let running = start_slow_job(&config).await;
    in_registry(&config, PLANT_CRATE).await;
    // A cap the cache is just past: worth pruning, but not worth making anyone wait.
    let used_kb: u64 = in_registry(&config, "du -sk /cargo-registry | cut -f1").await.parse().unwrap();
    config.registry_max_mb = (used_kb / 1024).max(2) - 1;

    // While another job runs, a starting job does not prune.
    timed(&config, Job::Build, &template(TEMPLATE_CARGO), "build while another runs")
        .await
        .expect("the template builds");
    assert!(!running.is_finished(), "that build did not wait for the slow job");
    let left = in_registry(&config, LIST_PLANTED).await;
    assert!(left.contains("zz-planted"), "nothing is pruned while a job runs: {left}");
    running.await.expect("join").expect("the slow job builds");

    // With nothing else running, the next job prunes first.
    timed(&config, Job::Build, &template(TEMPLATE_CARGO), "build after pruning")
        .await
        .expect("the template still builds after pruning");
    let left = in_registry(&config, LIST_PLANTED).await;
    assert!(!left.contains("zz-planted"), "the unused crate is pruned: {left}");
    assert!(left.contains("soroban-sdk-28."), "the image's crates stay: {left}");
    cleanup(&config).await;
}

#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_a_cache_far_past_its_cap_is_pruned_even_when_busy() {
    let mut config = config();
    // The image's crates alone are far past this.
    config.registry_max_mb = 1;
    let running = start_slow_job(&config).await;
    in_registry(&config, PLANT_CRATE).await;

    // This job waits for the slow one, prunes, then builds.
    timed(&config, Job::Build, &template(TEMPLATE_CARGO), "build that waits for a prune")
        .await
        .expect("the template builds after the prune");
    assert!(running.is_finished(), "the job waited for the running one before pruning");
    running.await.expect("join").expect("the slow job builds");
    let left = in_registry(&config, LIST_PLANTED).await;
    assert!(!left.contains("zz-planted"), "the unused crate is pruned: {left}");
    assert!(left.contains("soroban-sdk-28."), "the image's crates stay: {left}");
    cleanup(&config).await;
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "needs Docker and the sandbox image"]
async fn sandbox_a_job_through_the_gate_builds() {
    use crate::gate::{call_socket, sandbox_runner, Done, Gate, GateLimits, GateRequest, JobKind};
    use std::sync::Arc;

    let dir = std::env::temp_dir().join(format!("soropg-gate-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("gate.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let gate = Arc::new(Gate::new(sandbox_runner(), GateLimits { max_jobs: 2, max_connections: 4 }));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { break };
            let gate = gate.clone();
            tokio::spawn(async move { gate.serve_connection(stream).await });
        }
    });
    let socket = socket.to_str().unwrap().to_string();

    let request = GateRequest::Job {
        kind: JobKind::Build,
        contract_name: "ExampleContract".into(),
        files: files(TEMPLATE_CARGO, TEMPLATE_LIB, TEMPLATE_TEST),
        stream: true,
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let started = Instant::now();
    let done = call_socket(&socket, &request, Some(tx)).await.expect("the template builds through the gate");
    eprintln!("timing: build through the gate: {:.0} s", started.elapsed().as_secs_f64());
    let Done::Job(output) = done else { panic!("a job result") };
    assert!(output.wasm.expect("wasm returned").starts_with(b"\0asm"));
    assert!(rx.try_recv().is_ok(), "the build output was streamed");

    let mut with_toolchain = files(TEMPLATE_CARGO, TEMPLATE_LIB, TEMPLATE_TEST);
    with_toolchain.push(("rust-toolchain.toml".into(), "[toolchain]\nchannel = \"1.60.0\"\n".into()));
    let refused = GateRequest::Job { kind: JobKind::Build, contract_name: "ExampleContract".into(), files: with_toolchain, stream: false };
    assert!(call_socket(&socket, &refused, None).await.is_err(), "the gate checks the project itself");

    let _ = tokio::process::Command::new("docker").args(["volume", "rm", "-f", "soropg-registry"]).output().await;
    let _ = std::fs::remove_dir_all(&dir);
}

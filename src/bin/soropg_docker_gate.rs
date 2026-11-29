//! soropg-docker-gate: a Docker API proxy that lets through only the calls the server makes.
//!
//! The server talks to this gate's unix socket instead of the Docker daemon's. Each request is
//! checked before it goes on to the daemon:
//!
//! - `GET`/`HEAD /_ping`, `GET /version`, `GET /info`, `GET /containers/json`;
//! - `POST /containers/create`, only for a sandbox container exactly as the server creates it:
//!   the pinned sandbox image, the sandbox user and label, all capabilities dropped,
//!   `no-new-privileges`, a read-only root, no host namespaces, devices or bind mounts, only
//!   the registry volume, an anonymous labelled `/target` volume and tmpfs on `/tmp` and
//!   `/workspace`, and resource limits no larger than a job's;
//! - `attach`, `start`, `wait`, inspect and remove, only for containers with the sandbox label;
//! - inspecting the pinned sandbox image;
//! - pruning volumes with the sandbox label.
//!
//! Everything else is refused with 403. After a refused request the connection is closed.
//!
//! Environment: `SANDBOX_IMAGE` (required), `GATE_LISTEN` (default
//! `/var/run/gate/docker.sock`), `GATE_UPSTREAM` (default `/var/run/docker/docker.sock`),
//! `GATE_REGISTRY_VOLUME_PREFIX` (default `soropg-registry`).

mod policy {
    use serde_json::{Map, Value};

    pub const SANDBOX_LABEL_KEY: &str = "soropg.sandbox";
    const SANDBOX_USER: &str = "10001:10001";
    const MAX_MEMORY: i64 = 2 * 1024 * 1024 * 1024;
    const MAX_NANO_CPUS: i64 = 2_000_000_000;
    const MAX_PIDS: i64 = 512;
    pub const MAX_BODY: usize = 1024 * 1024;

    pub struct Policy {
        pub sandbox_image: String,
        pub registry_volume_prefix: String,
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum Decision {
        Allow,
        /// Allowed if the named container carries the sandbox label.
        AllowIfSandbox(String),
        Deny(String),
    }

    fn deny(reason: impl Into<String>) -> Decision {
        Decision::Deny(reason.into())
    }

    /// Splits a request target into its path (without the API version prefix) and its query.
    /// Refuses anything that could be read differently here and by the daemon.
    fn split_target(target: &str) -> Result<(String, Vec<(String, String)>), String> {
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p, q),
            None => (target, ""),
        };
        if !path.starts_with('/')
            || path.contains("//")
            || path.contains("/../")
            || path.ends_with("/..")
            || path.contains("/./")
            || path.contains('%')
            || path.contains('\\')
            || path.chars().any(|c| c.is_control() || c == ' ' || c == '#')
        {
            return Err(format!("unusual request path {path}"));
        }
        let path = strip_version(path);
        let mut params = Vec::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            params.push((percent_decode(k)?, percent_decode(v)?));
        }
        Ok((path.to_string(), params))
    }

    fn strip_version(path: &str) -> &str {
        let Some(rest) = path.strip_prefix("/v") else { return path };
        let Some(slash) = rest.find('/') else { return path };
        let version = &rest[..slash];
        let mut parts = version.split('.');
        let ok = matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None)
            if !a.is_empty() && !b.is_empty() && a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()));
        if ok {
            &rest[slash..]
        } else {
            path
        }
    }

    fn percent_decode(s: &str) -> Result<String, String> {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'%' => {
                    let hex = s.get(i + 1..i + 3).ok_or("bad escape in query")?;
                    out.push(u8::from_str_radix(hex, 16).map_err(|_| "bad escape in query")?);
                    i += 3;
                }
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        String::from_utf8(out).map_err(|_| "query is not UTF-8".to_string())
    }

    fn is_container_ref(s: &str) -> bool {
        !s.is_empty()
            && s.len() <= 128
            && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
    }

    fn is_sandbox_name(s: &str) -> bool {
        s.strip_prefix("soropg-")
            .is_some_and(|hex| hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
    }

    /// Null, false, zero, an empty string, an empty array or an object with no keys. (An object
    /// with keys is never empty: in maps such as Volumes or Sysctls the keys are the settings.)
    fn is_empty(v: &Value) -> bool {
        match v {
            Value::Null => true,
            Value::Bool(b) => !b,
            Value::Number(n) => n.as_f64() == Some(0.0),
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
        }
    }

    /// An object whose fields, if present, are all empty; for the CLI's default structs.
    fn is_default_struct(v: &Value, fields: &[&str]) -> bool {
        match v {
            Value::Null => true,
            Value::Object(o) => o.iter().all(|(k, v)| fields.contains(&k.as_str()) && is_empty(v)),
            _ => false,
        }
    }

    fn only_sandbox_label(v: Option<&Value>) -> bool {
        match v {
            Some(Value::Object(labels)) => {
                labels.len() == 1 && labels.get(SANDBOX_LABEL_KEY).and_then(Value::as_str) == Some("1")
            }
            _ => false,
        }
    }

    fn int_in(v: Option<&Value>, low: i64, high: i64) -> bool {
        v.and_then(Value::as_i64).is_some_and(|n| n >= low && n <= high)
    }

    impl Policy {
        pub fn decide(&self, method: &str, target: &str, body: &[u8]) -> Decision {
            let (path, query) = match split_target(target) {
                Ok(split) => split,
                Err(reason) => return deny(reason),
            };
            let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            match (method, segments.as_slice()) {
                ("GET" | "HEAD", ["_ping"]) => Decision::Allow,
                ("GET", ["version"]) | ("GET", ["info"]) => Decision::Allow,
                ("GET", ["containers", "json"]) => Decision::Allow,
                ("POST", ["containers", "create"]) => self.check_create(&query, body),
                ("POST", ["containers", id, "attach" | "start" | "wait"]) if is_container_ref(id) => {
                    Decision::AllowIfSandbox(id.to_string())
                }
                ("GET", ["containers", id, "json"]) if is_container_ref(id) => Decision::AllowIfSandbox(id.to_string()),
                ("DELETE", ["containers", id]) if is_container_ref(id) => Decision::AllowIfSandbox(id.to_string()),
                ("GET", ["images", .., "json"]) if segments.len() >= 3 => {
                    let name = &path["/images/".len()..path.len() - "/json".len()];
                    if name == self.sandbox_image {
                        Decision::Allow
                    } else {
                        deny(format!("image {name} is not the sandbox image"))
                    }
                }
                ("POST", ["volumes", "prune"]) => {
                    let filters = query.iter().find(|(k, _)| k == "filters").map(|(_, v)| v.as_str());
                    let wanted: Value = serde_json::json!({ "label": { "soropg.sandbox=1": true } });
                    match filters.map(serde_json::from_str::<Value>) {
                        Some(Ok(f)) if f == wanted && query.len() == 1 => Decision::Allow,
                        _ => deny("volume prune must be limited to the sandbox label"),
                    }
                }
                _ => deny(format!("{method} {path} is not a call the server makes")),
            }
        }

        fn check_create(&self, query: &[(String, String)], body: &[u8]) -> Decision {
            match query {
                [(k, name)] if k == "name" && is_sandbox_name(name) => {}
                _ => return deny("a container must be created with a sandbox name and nothing else in the query"),
            }
            if body.len() > MAX_BODY {
                return deny("create body too large");
            }
            let config: Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(_) => return deny("create body is not JSON"),
            };
            let Some(config) = config.as_object() else { return deny("create body is not an object") };
            match self.check_config(config) {
                Ok(()) => Decision::Allow,
                Err(reason) => deny(reason),
            }
        }

        fn check_config(&self, c: &Map<String, Value>) -> Result<(), String> {
            if c.get("Image").and_then(Value::as_str) != Some(self.sandbox_image.as_str()) {
                return Err("only the sandbox image may be run".into());
            }
            if c.get("User").and_then(Value::as_str) != Some(SANDBOX_USER) {
                return Err(format!("containers must run as {SANDBOX_USER}"));
            }
            if !only_sandbox_label(c.get("Labels")) {
                return Err("containers must carry the sandbox label and no other".into());
            }
            for (key, value) in c {
                let ok = match key.as_str() {
                    "Image" | "User" | "Labels" | "HostConfig" | "NetworkingConfig" => true,
                    "Hostname" | "Domainname" | "WorkingDir" => value.is_string() || value.is_null(),
                    "AttachStdin" | "AttachStdout" | "AttachStderr" | "Tty" | "OpenStdin" | "StdinOnce" => {
                        value.is_boolean()
                    }
                    "Env" | "Cmd" => match value {
                        Value::Null => true,
                        Value::Array(items) => items.iter().all(Value::is_string),
                        _ => false,
                    },
                    _ => is_empty(value),
                };
                if !ok {
                    return Err(format!("{key} is not allowed here"));
                }
            }
            if !c.get("NetworkingConfig").map_or(true, |n| is_default_struct(n, &["EndpointsConfig"])) {
                return Err("custom networking is not allowed".into());
            }
            let Some(host) = c.get("HostConfig").and_then(Value::as_object) else {
                return Err("HostConfig is required".into());
            };
            self.check_host_config(host)
        }

        fn check_host_config(&self, h: &Map<String, Value>) -> Result<(), String> {
            if h.get("ReadonlyRootfs") != Some(&Value::Bool(true)) {
                return Err("the root filesystem must be read-only".into());
            }
            let drops_all = h
                .get("CapDrop")
                .and_then(Value::as_array)
                .is_some_and(|caps| caps.iter().any(|c| c.as_str().is_some_and(|c| c.eq_ignore_ascii_case("ALL"))));
            if !drops_all {
                return Err("all capabilities must be dropped".into());
            }
            if h.get("SecurityOpt") != Some(&serde_json::json!(["no-new-privileges"])) {
                return Err("security options must be exactly no-new-privileges".into());
            }
            if !matches!(h.get("NetworkMode").and_then(Value::as_str), Some("none" | "bridge")) {
                return Err("network must be none or bridge".into());
            }
            if !int_in(h.get("PidsLimit"), 1, MAX_PIDS) {
                return Err("a process limit is required".into());
            }
            if !int_in(h.get("Memory"), 1, MAX_MEMORY) || h.get("MemorySwap") != h.get("Memory") {
                return Err("a memory limit with swap off is required".into());
            }
            if !int_in(h.get("NanoCpus"), 1, MAX_NANO_CPUS) {
                return Err("a CPU limit is required".into());
            }
            for (key, value) in h {
                let ok = match key.as_str() {
                    "ReadonlyRootfs" | "CapDrop" | "SecurityOpt" | "NetworkMode" | "PidsLimit" | "Memory"
                    | "MemorySwap" | "NanoCpus" => true,
                    "AutoRemove" => value.is_boolean(),
                    "ConsoleSize" => value.as_array().is_some_and(|a| a.iter().all(Value::is_number)),
                    "MemorySwappiness" => value.is_null() || value.as_i64() == Some(-1),
                    "RestartPolicy" => {
                        matches!(value.get("Name").and_then(Value::as_str), None | Some("" | "no"))
                            && value.get("MaximumRetryCount").map_or(true, is_empty)
                    }
                    "Binds" => self.binds_ok(value),
                    "Mounts" => mounts_ok(value),
                    "Tmpfs" => value.as_object().is_some_and(|t| {
                        t.iter().all(|(path, opts)| (path == "/tmp" || path == "/workspace") && opts.is_string())
                    }),
                    // Empty lists here would unmask /proc and /sys paths: only the default (null).
                    "MaskedPaths" | "ReadonlyPaths" => value.is_null(),
                    "LogConfig" => is_default_struct(value, &["Type", "Config"]),
                    _ => is_empty(value),
                };
                if !ok {
                    return Err(format!("HostConfig.{key} is not allowed here"));
                }
            }
            Ok(())
        }

        fn binds_ok(&self, value: &Value) -> bool {
            let Some(binds) = value.as_array() else { return value.is_null() };
            binds.iter().all(|b| {
                let Some(b) = b.as_str() else { return false };
                let mut parts = b.split(':');
                let (Some(volume), Some(target)) = (parts.next(), parts.next()) else { return false };
                let mode_ok = match (parts.next(), parts.next()) {
                    (None, None) => true,
                    (Some("ro"), None) => true,
                    _ => false,
                };
                mode_ok
                    && target == "/cargo-registry"
                    && volume.starts_with(&self.registry_volume_prefix)
                    && volume.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            })
        }
    }

    /// Only the anonymous, labelled `/target` volume.
    fn mounts_ok(value: &Value) -> bool {
        let Some(mounts) = value.as_array() else { return value.is_null() };
        mounts.iter().all(|m| {
            let Some(m) = m.as_object() else { return false };
            m.iter().all(|(key, v)| match key.as_str() {
                "Type" => v.as_str() == Some("volume"),
                "Target" => v.as_str() == Some("/target"),
                "VolumeOptions" => v.as_object().is_some_and(|o| {
                    o.iter().all(|(k, v)| match k.as_str() {
                        "Labels" => only_sandbox_label(Some(v)),
                        "DriverConfig" => is_default_struct(v, &["Name", "Options"]),
                        _ => is_empty(v),
                    }) && only_sandbox_label(o.get("Labels"))
                }),
                _ => is_empty(v),
            }) && m.get("Type").and_then(Value::as_str) == Some("volume")
                && m.get("Target").and_then(Value::as_str) == Some("/target")
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const IMAGE: &str = "ghcr.io/inferara/soropg-sandbox@sha256:c524aedcd3153106f207ec951903ec75ea9b877da8cd37002660ccc774381564";
        const NAME: &str = "soropg-0123456789abcdef0123456789abcdef";

        fn policy() -> Policy {
            Policy { sandbox_image: IMAGE.into(), registry_volume_prefix: "soropg-registry".into() }
        }

        /// What `docker run` (CLI 27) sends for a job container, as captured from the CLI.
        fn job_body() -> Value {
            let body = r#"{
                "Hostname": "", "Domainname": "", "User": "10001:10001",
                "AttachStdin": true, "AttachStdout": true, "AttachStderr": true, "Tty": false,
                "OpenStdin": true, "StdinOnce": true,
                "Env": ["RUSTUP_TOOLCHAIN=nightly-2026-11-25", "CARGO_HOME=/tmp/cargo-home"],
                "Cmd": ["timeout", "--signal=KILL", "210", "bash", "-c", "echo hi"],
                "Image": "IMAGE_PLACEHOLDER", "Volumes": {}, "WorkingDir": "", "Entrypoint": null, "OnBuild": null,
                "Labels": {"soropg.sandbox": "1"},
                "HostConfig": {
                    "Binds": ["soropg-registry-c524aedcd315:/cargo-registry:ro"],
                    "ContainerIDFile": "", "LogConfig": {"Type": "", "Config": {}},
                    "NetworkMode": "none", "PortBindings": {},
                    "RestartPolicy": {"Name": "no", "MaximumRetryCount": 0},
                    "AutoRemove": true, "VolumeDriver": "", "VolumesFrom": null, "ConsoleSize": [0, 0],
                    "CapAdd": null, "CapDrop": ["ALL"], "CgroupnsMode": "", "Dns": [], "DnsOptions": [],
                    "DnsSearch": [], "ExtraHosts": null, "GroupAdd": null, "IpcMode": "", "Cgroup": "",
                    "Links": null, "OomScoreAdj": 0, "PidMode": "", "Privileged": false,
                    "PublishAllPorts": false, "ReadonlyRootfs": true, "SecurityOpt": ["no-new-privileges"],
                    "Tmpfs": {"/tmp": "rw,exec,nosuid,nodev,size=1g,mode=1777", "/workspace": "rw,exec,nosuid,nodev,size=256m,mode=1777"},
                    "UTSMode": "", "UsernsMode": "", "ShmSize": 0, "Isolation": "", "CpuShares": 0,
                    "Memory": 2147483648, "NanoCpus": 2000000000, "CgroupParent": "", "BlkioWeight": 0,
                    "BlkioWeightDevice": [], "BlkioDeviceReadBps": [], "BlkioDeviceWriteBps": [],
                    "BlkioDeviceReadIOps": [], "BlkioDeviceWriteIOps": [], "CpuPeriod": 0, "CpuQuota": 0,
                    "CpuRealtimePeriod": 0, "CpuRealtimeRuntime": 0, "CpusetCpus": "", "CpusetMems": "",
                    "Devices": [], "DeviceCgroupRules": null, "DeviceRequests": null, "MemoryReservation": 0,
                    "MemorySwap": 2147483648, "MemorySwappiness": -1, "OomKillDisable": false,
                    "PidsLimit": 512, "Ulimits": [], "CpuCount": 0, "CpuPercent": 0, "IOMaximumIOps": 0,
                    "IOMaximumBandwidth": 0,
                    "Mounts": [{"Type": "volume", "Target": "/target",
                                "VolumeOptions": {"Labels": {"soropg.sandbox": "1"}, "DriverConfig": {}}}],
                    "MaskedPaths": null, "ReadonlyPaths": null
                },
                "NetworkingConfig": {"EndpointsConfig": {}}
            }"#;
            serde_json::from_str(&body.replace("IMAGE_PLACEHOLDER", IMAGE)).expect("valid fixture")
        }

        fn create(body: &Value) -> Decision {
            policy().decide("POST", &format!("/v1.47/containers/create?name={NAME}"), body.to_string().as_bytes())
        }

        fn with(change: impl FnOnce(&mut Value)) -> Value {
            let mut body = job_body();
            change(&mut body);
            body
        }

        #[test]
        fn the_calls_the_server_makes_are_allowed() {
            let p = policy();
            assert_eq!(create(&job_body()), Decision::Allow);
            let fetch = with(|b| {
                b["HostConfig"]["NetworkMode"] = "bridge".into();
                b["HostConfig"]["Binds"] = serde_json::json!(["soropg-registry-c524aedcd315:/cargo-registry"]);
                b["HostConfig"].as_object_mut().unwrap().remove("Mounts");
                b["HostConfig"]["Tmpfs"] = serde_json::json!({"/tmp": "rw"});
            });
            assert_eq!(create(&fetch), Decision::Allow);
            let id = "a".repeat(64);
            for (method, target) in [
                ("HEAD", "/_ping".to_string()),
                ("GET", "/v1.47/info".to_string()),
                ("GET", "/v1.47/containers/json?all=1&filters=%7B%22label%22%3A%7B%22soropg.sandbox%3D1%22%3Atrue%7D%7D".to_string()),
                ("GET", format!("/v1.47/images/{IMAGE}/json")),
                ("POST", "/v1.47/volumes/prune?filters=%7B%22label%22%3A%7B%22soropg.sandbox%3D1%22%3Atrue%7D%7D".to_string()),
            ] {
                assert_eq!(p.decide(method, &target, b""), Decision::Allow, "{method} {target}");
            }
            for (method, target) in [
                ("POST", format!("/v1.47/containers/{id}/attach?stderr=1&stdin=1&stdout=1&stream=1")),
                ("POST", format!("/v1.47/containers/{id}/wait?condition=removed")),
                ("POST", format!("/v1.47/containers/{id}/start")),
                ("GET", format!("/v1.47/containers/{id}/json")),
                ("DELETE", format!("/v1.47/containers/{NAME}?force=1&v=1")),
            ] {
                assert!(matches!(p.decide(method, &target, b""), Decision::AllowIfSandbox(_)), "{method} {target}");
            }
        }

        #[test]
        fn forbidden_container_settings_are_refused() {
            let cases: Vec<(&str, Value)> = vec![
                ("privileged", with(|b| b["HostConfig"]["Privileged"] = true.into())),
                ("cap add", with(|b| b["HostConfig"]["CapAdd"] = serde_json::json!(["SYS_ADMIN"]))),
                ("no cap drop", with(|b| b["HostConfig"]["CapDrop"] = serde_json::json!([]))),
                ("device", with(|b| b["HostConfig"]["Devices"] = serde_json::json!([{"PathOnHost": "/dev/kvm", "PathInContainer": "/dev/kvm", "CgroupPermissions": "rwm"}]))),
                ("device request", with(|b| b["HostConfig"]["DeviceRequests"] = serde_json::json!([{"Count": -1}]))),
                ("device cgroup rule", with(|b| b["HostConfig"]["DeviceCgroupRules"] = serde_json::json!(["a *:* rwm"]))),
                ("host pid", with(|b| b["HostConfig"]["PidMode"] = "host".into())),
                ("host ipc", with(|b| b["HostConfig"]["IpcMode"] = "host".into())),
                ("host uts", with(|b| b["HostConfig"]["UTSMode"] = "host".into())),
                ("host userns", with(|b| b["HostConfig"]["UsernsMode"] = "host".into())),
                ("host cgroupns", with(|b| b["HostConfig"]["CgroupnsMode"] = "host".into())),
                ("host network", with(|b| b["HostConfig"]["NetworkMode"] = "host".into())),
                ("container network", with(|b| b["HostConfig"]["NetworkMode"] = "container:other".into())),
                ("seccomp off", with(|b| b["HostConfig"]["SecurityOpt"] = serde_json::json!(["no-new-privileges", "seccomp=unconfined"]))),
                ("apparmor off", with(|b| b["HostConfig"]["SecurityOpt"] = serde_json::json!(["apparmor=unconfined"]))),
                ("no no-new-privileges", with(|b| b["HostConfig"]["SecurityOpt"] = serde_json::json!([]))),
                ("unmasked paths", with(|b| b["HostConfig"]["MaskedPaths"] = serde_json::json!([]))),
                ("writable proc", with(|b| b["HostConfig"]["ReadonlyPaths"] = serde_json::json!([]))),
                ("writable root", with(|b| b["HostConfig"]["ReadonlyRootfs"] = false.into())),
                ("host bind", with(|b| b["HostConfig"]["Binds"] = serde_json::json!(["/:/host"]))),
                ("registry elsewhere", with(|b| b["HostConfig"]["Binds"] = serde_json::json!(["soropg-registry-x:/etc"]))),
                ("other volume", with(|b| b["HostConfig"]["Binds"] = serde_json::json!(["other:/cargo-registry"]))),
                ("bind mount", with(|b| b["HostConfig"]["Mounts"] = serde_json::json!([{"Type": "bind", "Source": "/", "Target": "/target"}]))),
                ("named target volume", with(|b| b["HostConfig"]["Mounts"][0]["Source"] = "shared".into())),
                ("target elsewhere", with(|b| b["HostConfig"]["Mounts"][0]["Target"] = "/etc".into())),
                ("volume driver options", with(|b| b["HostConfig"]["Mounts"][0]["VolumeOptions"]["DriverConfig"] = serde_json::json!({"Name": "local", "Options": {"type": "none", "o": "bind", "device": "/"}}))),
                ("tmpfs elsewhere", with(|b| b["HostConfig"]["Tmpfs"]["/etc"] = "rw".into())),
                ("volumes from", with(|b| b["HostConfig"]["VolumesFrom"] = serde_json::json!(["other"]))),
                ("ports", with(|b| b["HostConfig"]["PortBindings"] = serde_json::json!({"80/tcp": [{"HostPort": "80"}]}))),
                ("runtime", with(|b| b["HostConfig"]["Runtime"] = "runc-unsafe".into())),
                ("sysctls", with(|b| b["HostConfig"]["Sysctls"] = serde_json::json!({"net.ipv4.ip_forward": "1"}))),
                ("cgroup parent", with(|b| b["HostConfig"]["CgroupParent"] = "/".into())),
                ("no pids limit", with(|b| b["HostConfig"]["PidsLimit"] = (-1).into())),
                ("too much memory", with(|b| { b["HostConfig"]["Memory"] = (64i64 << 30).into(); b["HostConfig"]["MemorySwap"] = (64i64 << 30).into(); })),
                ("swap", with(|b| b["HostConfig"]["MemorySwap"] = (-1).into())),
                ("too many cpus", with(|b| b["HostConfig"]["NanoCpus"] = 8_000_000_000i64.into())),
                ("oom kill off", with(|b| b["HostConfig"]["OomKillDisable"] = true.into())),
                ("restart", with(|b| b["HostConfig"]["RestartPolicy"]["Name"] = "always".into())),
                ("unknown host field", with(|b| b["HostConfig"]["SomethingNew"] = "x".into())),
                ("other image", with(|b| b["Image"] = "alpine".into())),
                ("root user", with(|b| b["User"] = "0".into())),
                ("no user", with(|b| { b.as_object_mut().unwrap().remove("User"); })),
                ("no label", with(|b| b["Labels"] = serde_json::json!({}))),
                ("extra label", with(|b| b["Labels"]["x"] = "y".into())),
                ("entrypoint", with(|b| b["Entrypoint"] = serde_json::json!(["/bin/sh"]))),
                ("declared volume", with(|b| b["Volumes"] = serde_json::json!({"/data": {}}))),
                ("custom network", with(|b| b["NetworkingConfig"] = serde_json::json!({"EndpointsConfig": {"other": {"IPAMConfig": {"IPv4Address": "10.0.0.5"}}}}))),
                ("no host config", with(|b| { b.as_object_mut().unwrap().remove("HostConfig"); })),
                ("map with empty values", with(|b| b["HostConfig"]["Sysctls"] = serde_json::json!({"kernel.domainname": ""}))),
                ("log driver", with(|b| b["HostConfig"]["LogConfig"] = serde_json::json!({"Type": "syslog", "Config": {"syslog-address": "udp://10.0.0.1:514"}}))),
                ("named endpoint", with(|b| b["NetworkingConfig"] = serde_json::json!({"EndpointsConfig": {"host": {}}}))),
                ("exposed port", with(|b| b["ExposedPorts"] = serde_json::json!({"8080/tcp": {}}))),
            ];
            for (what, body) in cases {
                assert!(matches!(create(&body), Decision::Deny(_)), "{what} must be refused");
            }
        }

        #[test]
        fn create_needs_a_sandbox_name() {
            let p = policy();
            let body = job_body().to_string();
            for target in [
                "/containers/create",
                "/containers/create?name=other",
                "/containers/create?name=soropg-ABCDEF0123456789abcdef0123456789",
                &format!("/containers/create?name={NAME}&platform=linux"),
            ] {
                assert!(matches!(p.decide("POST", target, body.as_bytes()), Decision::Deny(_)), "{target}");
            }
            assert!(matches!(p.decide("POST", &format!("/containers/create?name={NAME}"), b"not json"), Decision::Deny(_)));
        }

        #[test]
        fn other_calls_are_refused() {
            let p = policy();
            for (method, target) in [
                ("POST", "/images/create?fromImage=alpine&tag=latest"),
                ("GET", "/images/json"),
                ("GET", "/images/alpine/json"),
                ("DELETE", "/images/alpine"),
                ("POST", "/build"),
                ("POST", "/containers/abc/exec"),
                ("POST", "/exec/abc/start"),
                ("POST", "/containers/abc/update"),
                ("POST", "/containers/abc/archive"),
                ("PUT", "/containers/abc/archive?path=/"),
                ("GET", "/containers/abc/export"),
                ("POST", "/containers/abc/commit"),
                ("POST", "/containers/abc/rename?name=x"),
                ("POST", "/volumes/create"),
                ("DELETE", "/volumes/soropg-registry"),
                ("POST", "/volumes/prune"),
                ("POST", "/volumes/prune?filters=%7B%7D"),
                ("POST", "/networks/create"),
                ("POST", "/plugins/pull"),
                ("POST", "/swarm/init"),
                ("POST", "/system/prune"),
                ("GET", "/events"),
                ("POST", "/session"),
                ("GET", "/containers/../images/alpine/json"),
                ("GET", "/containers/abc%2F..%2Fx/json"),
                ("GET", "//containers/json"),
                ("GET", "http://docker/containers/json"),
            ] {
                assert!(matches!(p.decide(method, target, b""), Decision::Deny(_)), "{method} {target}");
            }
        }

        #[test]
        fn version_prefix_is_stripped_only_when_it_is_one() {
            assert_eq!(strip_version("/v1.47/info"), "/info");
            assert_eq!(strip_version("/info"), "/info");
            assert_eq!(strip_version("/vx/info"), "/vx/info");
        }
    }
}

#[cfg(unix)]
mod gate {
    use std::{io, path::PathBuf, sync::Arc};

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{
            unix::{OwnedReadHalf, OwnedWriteHalf},
            UnixListener, UnixStream,
        },
        sync::Mutex,
    };

    use super::policy::{Decision, Policy, MAX_BODY, SANDBOX_LABEL_KEY};

    const MAX_HEAD: usize = 64 * 1024;

    pub async fn run(listen: PathBuf, upstream: PathBuf, policy: Policy) -> io::Result<()> {
        let _ = std::fs::remove_file(&listen);
        let listener = UnixListener::bind(&listen)?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&listen, std::fs::Permissions::from_mode(0o660))?;
        }
        eprintln!("soropg-docker-gate: listening on {}", listen.display());
        let policy = Arc::new(policy);
        let upstream = Arc::new(upstream);
        loop {
            let (client, _) = listener.accept().await?;
            let policy = policy.clone();
            let upstream = upstream.clone();
            tokio::spawn(async move {
                if let Err(e) = handle(client, &upstream, &policy).await {
                    if e.kind() != io::ErrorKind::BrokenPipe && e.kind() != io::ErrorKind::ConnectionReset {
                        eprintln!("soropg-docker-gate: connection error: {e}");
                    }
                }
            });
        }
    }

    struct Request {
        method: String,
        target: String,
        upgrade: bool,
        /// The bytes to forward: head and body exactly as received.
        raw: Vec<u8>,
        body: Vec<u8>,
    }

    /// Reads one request from the client. None at a clean end of the connection.
    async fn read_request(reader: &mut OwnedReadHalf, buf: &mut Vec<u8>) -> io::Result<Option<Result<Request, String>>> {
        let head_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() > MAX_HEAD {
                return Ok(Some(Err("request head too large".into())));
            }
            let mut chunk = [0u8; 16 * 1024];
            let n = reader.read(&mut chunk).await?;
            if n == 0 {
                return Ok(None);
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut parsed = httparse::Request::new(&mut headers);
        match parsed.parse(&buf[..head_end]) {
            Ok(httparse::Status::Complete(_)) => {}
            _ => return Ok(Some(Err("malformed request".into()))),
        }
        let method = parsed.method.unwrap_or("").to_string();
        let target = parsed.path.unwrap_or("").to_string();
        let mut content_length: Option<usize> = None;
        let mut chunked = false;
        let mut upgrade = false;
        for h in parsed.headers.iter() {
            let value = String::from_utf8_lossy(h.value).trim().to_ascii_lowercase();
            if h.name.eq_ignore_ascii_case("content-length") {
                let Ok(n) = value.parse::<usize>() else { return Ok(Some(Err("bad content-length".into()))) };
                if content_length.is_some_and(|m| m != n) {
                    return Ok(Some(Err("conflicting content-length".into())));
                }
                content_length = Some(n);
            } else if h.name.eq_ignore_ascii_case("transfer-encoding") {
                if value != "chunked" {
                    return Ok(Some(Err("unsupported transfer-encoding".into())));
                }
                chunked = true;
            } else if h.name.eq_ignore_ascii_case("upgrade") {
                upgrade = true;
            }
        }
        if chunked && content_length.is_some() {
            return Ok(Some(Err("both content-length and chunked".into())));
        }

        let mut raw: Vec<u8> = buf.drain(..head_end).collect();
        let mut body = Vec::new();
        if let Some(n) = content_length {
            if n > MAX_BODY {
                return Ok(Some(Err("request body too large".into())));
            }
            fill(reader, buf, n).await?;
            body = buf.drain(..n).collect();
            raw.extend_from_slice(&body);
        } else if chunked {
            loop {
                let line_end = loop {
                    if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
                        break pos;
                    }
                    if buf.len() > 1024 {
                        return Ok(Some(Err("bad chunk".into())));
                    }
                    fill(reader, buf, buf.len() + 1).await?;
                };
                let size_text = String::from_utf8_lossy(&buf[..line_end]).to_string();
                let size_text = size_text.split(';').next().unwrap_or("").trim().to_string();
                let Ok(size) = usize::from_str_radix(&size_text, 16) else { return Ok(Some(Err("bad chunk size".into()))) };
                if body.len() + size > MAX_BODY {
                    return Ok(Some(Err("request body too large".into())));
                }
                fill(reader, buf, line_end + 2 + size + 2).await?;
                let chunk: Vec<u8> = buf.drain(..line_end + 2 + size + 2).collect();
                body.extend_from_slice(&chunk[line_end + 2..line_end + 2 + size]);
                raw.extend_from_slice(&chunk);
                if size == 0 {
                    break; // no trailers from the docker CLI
                }
            }
        }
        Ok(Some(Ok(Request { method, target, upgrade, raw, body })))
    }

    async fn fill(reader: &mut OwnedReadHalf, buf: &mut Vec<u8>, want: usize) -> io::Result<()> {
        while buf.len() < want {
            let mut chunk = [0u8; 16 * 1024];
            let n = reader.read(&mut chunk).await?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok(())
    }

    async fn respond(client: &Mutex<OwnedWriteHalf>, status: &str, message: &str) -> io::Result<()> {
        let body = serde_json::json!({ "message": message }).to_string();
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut w = client.lock().await;
        w.write_all(head.as_bytes()).await?;
        w.write_all(body.as_bytes()).await?;
        w.shutdown().await
    }

    /// Some(true) if the container exists and carries the sandbox label, Some(false) if it
    /// exists without it, None if there is no such container.
    async fn is_sandbox_container(upstream: &PathBuf, id: &str) -> io::Result<Option<bool>> {
        let mut conn = UnixStream::connect(upstream).await?;
        let request = format!("GET /containers/{id}/json HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n");
        conn.write_all(request.as_bytes()).await?;
        let mut response = Vec::new();
        conn.read_to_end(&mut response).await?;
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut parsed = httparse::Response::new(&mut headers);
        let head_len = match parsed.parse(&response) {
            Ok(httparse::Status::Complete(n)) => n,
            _ => return Ok(Some(false)),
        };
        match parsed.code {
            Some(404) => return Ok(None),
            Some(200) => {}
            _ => return Ok(Some(false)),
        }
        let chunked = parsed.headers.iter().any(|h| {
            h.name.eq_ignore_ascii_case("transfer-encoding") && String::from_utf8_lossy(h.value).to_ascii_lowercase().contains("chunked")
        });
        let raw_body = &response[head_len..];
        let body = if chunked { dechunk(raw_body) } else { raw_body.to_vec() };
        let info: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        Ok(Some(info["Config"]["Labels"][SANDBOX_LABEL_KEY].as_str() == Some("1")))
    }

    fn dechunk(mut data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
            let size_text = String::from_utf8_lossy(&data[..pos]).to_string();
            let Ok(size) = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16) else { break };
            if size == 0 || data.len() < pos + 2 + size {
                break;
            }
            out.extend_from_slice(&data[pos + 2..pos + 2 + size]);
            data = &data[(pos + 2 + size + 2).min(data.len())..];
        }
        out
    }

    async fn handle(client: UnixStream, upstream_path: &PathBuf, policy: &Policy) -> io::Result<()> {
        let upstream = UnixStream::connect(upstream_path).await?;
        let (mut client_r, client_w) = client.into_split();
        let (mut upstream_r, mut upstream_w) = upstream.into_split();
        let client_w = Arc::new(Mutex::new(client_w));

        // Responses go back as they come, unchanged.
        let back = {
            let client_w = client_w.clone();
            tokio::spawn(async move {
                let mut chunk = vec![0u8; 64 * 1024];
                loop {
                    let n = match upstream_r.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    if client_w.lock().await.write_all(&chunk[..n]).await.is_err() {
                        break;
                    }
                }
                let _ = client_w.lock().await.shutdown().await;
            })
        };

        let mut buf = Vec::new();
        loop {
            let request = match read_request(&mut client_r, &mut buf).await? {
                None => break,
                Some(Ok(r)) => r,
                Some(Err(reason)) => {
                    eprintln!("soropg-docker-gate: refused: {reason}");
                    respond(&client_w, "400 Bad Request", &format!("soropg-docker-gate: {reason}")).await?;
                    break;
                }
            };
            let decision = match policy.decide(&request.method, &request.target, &request.body) {
                Decision::AllowIfSandbox(id) => match is_sandbox_container(upstream_path, &id).await? {
                    Some(true) => Decision::Allow,
                    Some(false) => Decision::Deny(format!("container {id} is not a sandbox container")),
                    None => {
                        respond(&client_w, "404 Not Found", &format!("No such container: {id}")).await?;
                        break;
                    }
                },
                other => other,
            };
            if let Decision::Deny(reason) = decision {
                eprintln!("soropg-docker-gate: refused {} {}: {reason}", request.method, request.target);
                respond(&client_w, "403 Forbidden", &format!("soropg-docker-gate: not allowed: {reason}")).await?;
                break;
            }
            upstream_w.write_all(&request.raw).await?;
            if request.upgrade {
                // An attach stream: from here on the connection carries raw bytes both ways.
                upstream_w.write_all(&buf).await?;
                buf.clear();
                let _ = tokio::io::copy(&mut client_r, &mut upstream_w).await;
                let _ = upstream_w.shutdown().await;
                break;
            }
        }
        let _ = upstream_w.shutdown().await;
        let _ = back.await;
        Ok(())
    }
}

#[cfg(unix)]
#[tokio::main]
async fn main() {
    let env = |name: &str, default: &str| {
        std::env::var(name).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| default.to_string())
    };
    let sandbox_image = env("SANDBOX_IMAGE", "");
    if sandbox_image.is_empty() {
        eprintln!("soropg-docker-gate: SANDBOX_IMAGE is required");
        std::process::exit(2);
    }
    let policy = policy::Policy {
        sandbox_image,
        registry_volume_prefix: env("GATE_REGISTRY_VOLUME_PREFIX", "soropg-registry"),
    };
    let listen = env("GATE_LISTEN", "/var/run/gate/docker.sock").into();
    let upstream = env("GATE_UPSTREAM", "/var/run/docker/docker.sock").into();
    if let Err(e) = gate::run(listen, upstream, policy).await {
        eprintln!("soropg-docker-gate: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("soropg-docker-gate runs on unix only");
    std::process::exit(2);
}

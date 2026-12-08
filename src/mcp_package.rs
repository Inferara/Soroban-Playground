//! The MCP server package this IDE serves, and the oldest one it still works with.
//!
//! The package (scripts/pack-mcp.sh) is named after its own content:
//! `/mcp/soropg-mcp-<first 12 hex characters of its sha256>.tgz`, next to a `current.json` that
//! names that file with its full sha256 and its version. npx keeps the first install it made
//! for a package address and asks the server for that address on every run, so:
//! - the address changes only when the package does, not with every deploy;
//! - any earlier package address (and the plain `/mcp/soropg-mcp.tgz`) keeps answering, with
//!   the current package: a client that already has an older one installed keeps running it,
//!   and a new install gets the current one, so no deploy stops a configured client;
//! - when an older package must not be used any more, `MCP_MIN_VERSION` (for example `0.2.0`)
//!   makes the MCP API refuse packages below it. The package sends its version with every call
//!   (`X-SoroPG-MCP-Version`); the refusal says which command to paste instead. The server
//!   doesn't start with a minimum above the version it serves, which would refuse everyone.

use std::path::{Path, PathBuf};

use actix_files::NamedFile;
use actix_web::{get, http::StatusCode, web, HttpRequest, HttpResponse};
use once_cell::sync::Lazy;
use regex::Regex;
use sha2::{Digest, Sha256};

/// Where the server image puts the package (frontend/mcp, served from the site root).
const PACKAGE_DIR: &str = "./frontend/mcp";

/// The header the package sends its version in.
pub const VERSION_HEADER: &str = "X-SoroPG-MCP-Version";

static PACKAGE_NAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"^soropg-mcp(-[0-9a-f]{12})?\.tgz$").unwrap());

type Version = (u64, u64, u64);

/// The package this server serves.
#[derive(Debug, Clone, PartialEq)]
struct Package {
    file: String,
    version: Option<Version>,
}

fn sha256_hex(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("can't read {}: {error}", path.display()))?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

/// The package in `dir`: the one current.json names, after checking its content against the
/// sha256 there and against its own name. Without a current.json (a local run that copied a
/// package in by hand), a single `soropg-mcp*.tgz`, with no version known. Ok(None) when there is
/// no package at all; an error when there is one but it isn't the built one.
fn load(dir: &Path) -> Result<Option<Package>, String> {
    let manifest_path = dir.join("current.json");
    if manifest_path.exists() {
        let raw = std::fs::read_to_string(&manifest_path)
            .map_err(|error| format!("can't read {}: {error}", manifest_path.display()))?;
        let manifest: serde_json::Value =
            serde_json::from_str(&raw).map_err(|error| format!("{} isn't valid JSON: {error}", manifest_path.display()))?;
        let field = |name: &str| manifest.get(name).and_then(|value| value.as_str()).unwrap_or_default().to_string();
        let (file, sha256, version) = (field("file"), field("sha256"), field("version"));
        if !PACKAGE_NAME.is_match(&file) {
            return Err(format!("current.json names {file:?}, which isn't a package file name"));
        }
        let actual = sha256_hex(&dir.join(&file))?;
        if actual != sha256 {
            return Err(format!("{file} doesn't match the sha256 in current.json"));
        }
        if let Some(name_hash) = file.strip_prefix("soropg-mcp-").and_then(|rest| rest.strip_suffix(".tgz")) {
            if !actual.starts_with(name_hash) {
                return Err(format!("{file} isn't named after its content (sha256 {actual})"));
            }
        }
        let version = parse_version(&version).ok_or_else(|| format!("current.json has no valid version: {version:?}"))?;
        return Ok(Some(Package { file, version: Some(version) }));
    }
    let names: Vec<String> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| PACKAGE_NAME.is_match(name))
            .collect(),
        Err(_) => return Ok(None),
    };
    match names.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(Package { file: one.clone(), version: None })),
        _ => Err(format!("{} has several packages ({}) and no current.json naming one", dir.display(), names.join(", "))),
    }
}

static CURRENT: Lazy<Option<Package>> = Lazy::new(|| load(Path::new(PACKAGE_DIR)).ok().flatten());

/// "1.2.3" as numbers; None for anything else.
fn parse_version(raw: &str) -> Option<Version> {
    let mut parts = raw.trim().split('.').map(|part| part.parse::<u64>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

fn min_version_setting() -> Option<String> {
    std::env::var("MCP_MIN_VERSION").ok().filter(|raw| !raw.trim().is_empty())
}

static MIN_VERSION: Lazy<Option<Version>> = Lazy::new(|| min_version_setting().as_deref().and_then(parse_version));

/// Whether the server can serve MCP as configured: the package (if any) is the built one, and
/// a MCP_MIN_VERSION is valid and no higher than the package's version. main() calls this
/// before it starts, and stops on an error.
fn check(loaded: Result<Option<Package>, String>, min: Option<&str>) -> Result<(), String> {
    let loaded = loaded.map_err(|error| format!("the MCP package can't be served: {error}"))?;
    let Some(raw) = min else { return Ok(()) };
    let min = parse_version(raw).ok_or_else(|| format!("MCP_MIN_VERSION {raw:?} isn't a version like 0.2.0"))?;
    let served_package = loaded.ok_or("MCP_MIN_VERSION is set, but this server has no MCP package to serve")?;
    let served = served_package.version.ok_or_else(|| {
        format!("MCP_MIN_VERSION is set, but the version of {} is unknown (no current.json)", served_package.file)
    })?;
    if min > served {
        return Err(format!(
            "MCP_MIN_VERSION {}.{}.{} is above the MCP package this server serves ({}.{}.{}): every client would be refused",
            min.0, min.1, min.2, served.0, served.1, served.2
        ));
    }
    Ok(())
}

pub fn check_startup() -> Result<(), String> {
    check(load(Path::new(PACKAGE_DIR)), min_version_setting().as_deref())
}

/// The current package's path on this server, for /api/features and the setup command.
pub fn current_path() -> Option<String> {
    CURRENT.as_ref().map(|current| format!("/mcp/{}", current.file))
}

/// Any package address, current or earlier, answers with the current package.
#[get("/mcp/{name}")]
pub async fn package(req: HttpRequest, name: web::Path<String>) -> actix_web::Result<HttpResponse> {
    let current = match (PACKAGE_NAME.is_match(&name), CURRENT.as_ref()) {
        (true, Some(current)) => current,
        _ => return Ok(HttpResponse::NotFound().finish()),
    };
    let file = NamedFile::open_async(PathBuf::from(PACKAGE_DIR).join(&current.file)).await?;
    Ok(file
        .set_content_type("application/gzip".parse().unwrap())
        .use_last_modified(false)
        .into_response(&req))
}

/// The refusal for a package older than `min`, or None when `sent` is new enough.
fn check_version(sent: Option<&str>, min: Option<Version>, command: &str) -> Option<String> {
    let min = min?;
    let sent_version = sent.and_then(parse_version);
    if sent_version.is_some_and(|version| version >= min) {
        return None;
    }
    let have = match sent_version {
        Some((a, b, c)) => format!("version {a}.{b}.{c}"),
        None => "a version that doesn't say which it is".to_string(),
    };
    Some(format!(
        "This IDE needs SoroPG MCP server {}.{}.{} or newer, and this is {have}. In your MCP client's config, \
         replace the command with: {command} (also shown under AI > MCP Setup in the IDE), then restart the client.",
        min.0, min.1, min.2
    ))
}

/// The setup command with the package at `path`, at this server's address as the client
/// reached it: scheme and host from the request, which behind the ingress come from its
/// forwarded headers (Forwarded, X-Forwarded-Proto, X-Forwarded-Host). npm 12 only installs a
/// package from an address with --allow-remote; older ones ignore it.
fn command_for(req: &HttpRequest, path: &str) -> String {
    let info = req.connection_info();
    format!("npx -y --allow-remote=root --package={}://{}{} soropg-mcp", info.scheme(), info.host(), path)
}

/// The setup command for this server, as /api/features gives it (`mcpSetupCommand`, so the
/// address the refusal names can be checked on a live server); None without a package.
pub fn setup_command(req: &HttpRequest) -> Option<String> {
    current_path().map(|path| command_for(req, &path))
}

/// For the MCP API routes the package calls: refuse a package older than MCP_MIN_VERSION.
pub fn require_supported_client(req: &HttpRequest) -> Result<(), HttpResponse> {
    let sent = req.headers().get(VERSION_HEADER).and_then(|value| value.to_str().ok());
    let command = setup_command(req).unwrap_or_else(|| command_for(req, "/mcp/soropg-mcp.tgz"));
    match check_version(sent, *MIN_VERSION, &command) {
        None => Ok(()),
        Some(message) => Err(HttpResponse::build(StatusCode::UPGRADE_REQUIRED).json(serde_json::json!({ "error": message }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = "npx -y --allow-remote=root --package=https://ide.example/mcp/soropg-mcp-0123456789ab.tgz soropg-mcp";

    /// A directory with `files` in it, removed when dropped.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str, files: &[(&str, &[u8])]) -> Self {
            let dir = std::env::temp_dir().join(format!("soropg-mcp-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (file, bytes) in files {
                std::fs::write(dir.join(file), bytes).unwrap();
            }
            TempDir(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn named(bytes: &[u8]) -> (String, String) {
        let sha = hex::encode(Sha256::digest(bytes));
        (format!("soropg-mcp-{}.tgz", &sha[..12]), sha)
    }

    fn manifest(file: &str, sha: &str, version: &str) -> Vec<u8> {
        serde_json::json!({ "file": file, "sha256": sha, "version": version }).to_string().into_bytes()
    }

    #[test]
    fn package_names() {
        for ok in ["soropg-mcp.tgz", "soropg-mcp-0123456789ab.tgz"] {
            assert!(PACKAGE_NAME.is_match(ok), "{ok}");
        }
        for bad in ["soropg-mcp-0123456789AB.tgz", "soropg-mcp-0123.tgz", "../soropg-mcp.tgz", "soropg-mcp.tgz.map", "current.json"] {
            assert!(!PACKAGE_NAME.is_match(bad), "{bad}");
        }
    }

    #[test]
    fn the_package_is_the_one_current_json_names_and_hashes() {
        let (new_name, new_sha) = named(b"new");
        let (old_name, _) = named(b"old");
        let dir = TempDir::new(
            "manifest",
            &[(&new_name, b"new"), (&old_name, b"old"), ("current.json", &manifest(&new_name, &new_sha, "0.2.0"))],
        );
        assert_eq!(load(&dir.0), Ok(Some(Package { file: new_name.clone(), version: Some((0, 2, 0)) })));

        // A file that doesn't match the manifest, or isn't named after its content, isn't served.
        std::fs::write(dir.0.join(&new_name), b"changed").unwrap();
        assert!(load(&dir.0).unwrap_err().contains("doesn't match the sha256"));
        std::fs::write(dir.0.join(&new_name), b"new").unwrap();
        std::fs::write(dir.0.join("current.json"), manifest(&old_name, &new_sha, "0.2.0")).unwrap();
        assert!(load(&dir.0).is_err());
        std::fs::write(dir.0.join("current.json"), manifest(&new_name, &new_sha, "two")).unwrap();
        assert!(load(&dir.0).unwrap_err().contains("no valid version"));
    }

    #[test]
    fn without_current_json_one_package_is_served_and_several_are_an_error() {
        let empty = TempDir::new("empty", &[]);
        assert_eq!(load(&empty.0), Ok(None));
        let one = TempDir::new("one", &[("soropg-mcp.tgz", b"x")]);
        assert_eq!(load(&one.0), Ok(Some(Package { file: "soropg-mcp.tgz".into(), version: None })));
        let two = TempDir::new("two", &[("soropg-mcp-0123456789ab.tgz", b"a"), ("soropg-mcp-ba9876543210.tgz", b"b")]);
        assert!(load(&two.0).unwrap_err().contains("several packages"));
    }

    #[test]
    fn the_server_doesnt_start_with_a_minimum_it_cant_serve() {
        let served = || Ok(Some(Package { file: "soropg-mcp-0123456789ab.tgz".into(), version: Some((0, 2, 0)) }));
        assert_eq!(check(served(), None), Ok(()));
        assert_eq!(check(served(), Some("0.2.0")), Ok(()));
        assert_eq!(check(served(), Some("0.1.5")), Ok(()));
        assert!(check(served(), Some("0.3.0")).unwrap_err().contains("every client would be refused"));
        assert!(check(served(), Some("latest")).unwrap_err().contains("isn't a version"));
        assert!(check(Ok(None), Some("0.2.0")).unwrap_err().contains("no MCP package"));
        let unversioned = Ok(Some(Package { file: "soropg-mcp.tgz".into(), version: None }));
        assert!(check(unversioned, Some("0.2.0")).unwrap_err().contains("unknown"));
        assert!(check(Err("bad".into()), None).unwrap_err().contains("can't be served"));
        assert_eq!(check(Ok(None), None), Ok(()), "no package and no minimum: MCP setup just has no command");
    }

    #[test]
    fn the_command_names_the_address_the_client_used_behind_the_ingress() {
        use actix_web::test::TestRequest;
        let path = "/mcp/soropg-mcp-0123456789ab.tgz";
        let behind_ingress = TestRequest::default()
            .insert_header(("Host", "ide.example"))
            .insert_header(("X-Forwarded-Proto", "https"))
            .to_http_request();
        assert_eq!(
            command_for(&behind_ingress, path),
            "npx -y --allow-remote=root --package=https://ide.example/mcp/soropg-mcp-0123456789ab.tgz soropg-mcp"
        );
        let forwarded = TestRequest::default()
            .insert_header(("Host", "internal:8080"))
            .insert_header(("Forwarded", "proto=https;host=ide.example"))
            .to_http_request();
        assert!(command_for(&forwarded, path).starts_with("npx -y --allow-remote=root --package=https://ide.example/mcp/"));
        let direct = TestRequest::default().insert_header(("Host", "127.0.0.1:3003")).to_http_request();
        assert!(command_for(&direct, path).starts_with("npx -y --allow-remote=root --package=http://127.0.0.1:3003/mcp/"));
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version(" 1.10.3 "), Some((1, 10, 3)));
        for bad in ["", "1.2", "1.2.3.4", "v1.2.3", "1.2.x"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn without_a_minimum_every_package_is_accepted() {
        assert_eq!(check_version(None, None, CMD), None);
        assert_eq!(check_version(Some("0.0.1"), None, CMD), None);
    }

    #[test]
    fn an_older_or_unversioned_package_gets_the_command_to_paste() {
        let min = Some((0, 2, 0));
        assert_eq!(check_version(Some("0.2.0"), min, CMD), None);
        assert_eq!(check_version(Some("0.10.0"), min, CMD), None);
        let refused = check_version(Some("0.1.9"), min, CMD).unwrap();
        assert!(refused.contains("0.2.0 or newer") && refused.contains("version 0.1.9") && refused.contains(CMD), "{refused}");
        let unversioned = check_version(None, min, CMD).unwrap();
        assert!(unversioned.contains("doesn't say which") && unversioned.contains(CMD), "{unversioned}");
        assert!(check_version(Some("garbage"), min, CMD).is_some());
    }
}

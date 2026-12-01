//! The MCP server package this IDE serves, and the oldest one it still works with.
//!
//! The package (scripts/pack-mcp.sh) is named after its own content:
//! `/mcp/soropg-mcp-<first 12 hex characters of its sha256>.tgz`. npx keeps the first install it
//! made for a package address and asks the server for that address on every run, so:
//! - the address changes only when the package does, not with every deploy;
//! - any earlier package address (and the plain `/mcp/soropg-mcp.tgz`) keeps answering, with
//!   the current package: a client that already has an older one installed keeps running it,
//!   and a new install gets the current one, so no deploy stops a configured client;
//! - when an older package must not be used any more, `MCP_MIN_VERSION` (for example `0.2.0`)
//!   makes the MCP API refuse packages below it. The package sends its version with every call
//!   (`X-SoroPG-MCP-Version`); the refusal says which command to paste instead.

use std::path::{Path, PathBuf};

use actix_files::NamedFile;
use actix_web::{get, http::StatusCode, web, HttpRequest, HttpResponse};
use once_cell::sync::Lazy;
use regex::Regex;

/// Where the server image puts the package (frontend/mcp, served from the site root).
const PACKAGE_DIR: &str = "./frontend/mcp";

/// The header the package sends its version in.
pub const VERSION_HEADER: &str = "X-SoroPG-MCP-Version";

static PACKAGE_NAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"^soropg-mcp(-[0-9a-f]{12})?\.tgz$").unwrap());

/// The current package's file name, if this server has one: the single content-named file in
/// `dir`, or else a plain `soropg-mcp.tgz` (a local run of scripts/pack-mcp.sh output).
fn find_package(dir: &Path) -> Option<String> {
    let names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| PACKAGE_NAME.is_match(name))
        .collect();
    let hashed: Vec<&String> = names.iter().filter(|name| name.len() > "soropg-mcp.tgz".len()).collect();
    match hashed.as_slice() {
        [one] => Some((*one).clone()),
        [] if names.iter().any(|name| name == "soropg-mcp.tgz") => Some("soropg-mcp.tgz".to_string()),
        _ => None,
    }
}

static CURRENT: Lazy<Option<String>> = Lazy::new(|| find_package(Path::new(PACKAGE_DIR)));

/// The current package's path on this server, for /api/features and the setup command.
pub fn current_path() -> Option<String> {
    CURRENT.as_ref().map(|name| format!("/mcp/{name}"))
}

/// Any package address, current or earlier, answers with the current package.
#[get("/mcp/{name}")]
pub async fn package(req: HttpRequest, name: web::Path<String>) -> actix_web::Result<HttpResponse> {
    let current = match (PACKAGE_NAME.is_match(&name), CURRENT.as_ref()) {
        (true, Some(current)) => current,
        _ => return Ok(HttpResponse::NotFound().finish()),
    };
    let file = NamedFile::open_async(PathBuf::from(PACKAGE_DIR).join(current)).await?;
    Ok(file
        .set_content_type("application/gzip".parse().unwrap())
        .use_last_modified(false)
        .into_response(&req))
}

/// "1.2.3" as numbers; None for anything else.
fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let mut parts = raw.trim().split('.').map(|part| part.parse::<u64>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

static MIN_VERSION: Lazy<Option<(u64, u64, u64)>> = Lazy::new(|| {
    let raw = std::env::var("MCP_MIN_VERSION").ok()?;
    let parsed = parse_version(&raw);
    if parsed.is_none() && !raw.trim().is_empty() {
        tracing::error!("MCP_MIN_VERSION {raw:?} isn't a version like 0.2.0; every MCP package is refused until it is");
        return Some((u64::MAX, 0, 0));
    }
    parsed
});

/// The refusal for a package older than `min`, or None when `sent` is new enough.
fn check_version(sent: Option<&str>, min: Option<(u64, u64, u64)>, command: &str) -> Option<String> {
    let min = min?;
    let sent_version = sent.and_then(parse_version);
    if sent_version.is_some_and(|version| version >= min) {
        return None;
    }
    let have = match sent_version {
        Some((a, b, c)) => format!("version {a}.{b}.{c}"),
        None => "a version that doesn't say which it is".to_string(),
    };
    let needed = if min.0 == u64::MAX { "a newer version".to_string() } else { format!("{}.{}.{} or newer", min.0, min.1, min.2) };
    Some(format!(
        "This IDE needs SoroPG MCP server {needed}, and this is {have}. In your MCP client's config, \
         replace the command with: {command} (also shown under AI > MCP Setup in the IDE), then restart the client."
    ))
}

/// The setup command for this server, for messages: the package address as the client reached us.
fn setup_command(req: &HttpRequest) -> String {
    let info = req.connection_info();
    let path = current_path().unwrap_or_else(|| "/mcp/soropg-mcp.tgz".to_string());
    format!("npx -y --package={}://{}{} soropg-mcp", info.scheme(), info.host(), path)
}

/// For the MCP API routes the package calls: refuse a package older than MCP_MIN_VERSION.
pub fn require_supported_client(req: &HttpRequest) -> Result<(), HttpResponse> {
    let sent = req.headers().get(VERSION_HEADER).and_then(|value| value.to_str().ok());
    match check_version(sent, *MIN_VERSION, &setup_command(req)) {
        None => Ok(()),
        Some(message) => Err(HttpResponse::build(StatusCode::UPGRADE_REQUIRED).json(serde_json::json!({ "error": message }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = "npx -y --package=https://ide.example/mcp/soropg-mcp-0123456789ab.tgz soropg-mcp";

    #[test]
    fn package_names() {
        for ok in ["soropg-mcp.tgz", "soropg-mcp-0123456789ab.tgz"] {
            assert!(PACKAGE_NAME.is_match(ok), "{ok}");
        }
        for bad in ["soropg-mcp-0123456789AB.tgz", "soropg-mcp-0123.tgz", "../soropg-mcp.tgz", "soropg-mcp.tgz.map", "x.tgz"] {
            assert!(!PACKAGE_NAME.is_match(bad), "{bad}");
        }
    }

    #[test]
    fn the_current_package_is_the_content_named_one() {
        let dir = std::env::temp_dir().join(format!("soropg-mcp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(find_package(&dir), None);
        std::fs::write(dir.join("soropg-mcp.tgz"), b"x").unwrap();
        assert_eq!(find_package(&dir).as_deref(), Some("soropg-mcp.tgz"));
        std::fs::write(dir.join("soropg-mcp-0123456789ab.tgz"), b"x").unwrap();
        assert_eq!(find_package(&dir).as_deref(), Some("soropg-mcp-0123456789ab.tgz"));
        std::fs::write(dir.join("soropg-mcp-ba9876543210.tgz"), b"x").unwrap();
        assert_eq!(find_package(&dir), None, "two candidates: none is current");
        std::fs::remove_dir_all(&dir).unwrap();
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

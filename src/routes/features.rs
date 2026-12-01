//! Which optional features this server offers, for the page to show or hide them.
//!
//! - `githubPublish` (`GITHUB_PUBLISH=on`): the "Publish to GitHub" form, where users type a
//!   GitHub token. Off unless switched on.
//! - `mcpPackage`: where this IDE serves its MCP server package. The server image names the
//!   file after the commit it was built from (Dockerfile.server), so every deploy gets a new
//!   address: npx keeps the first install it made for an address, so a new build has to come
//!   from a new one. The AI page builds its setup command from this.

use actix_web::{get, HttpResponse, Responder};
use serde_json::json;

use crate::cache_headers;

fn switched_on(raw: Option<&str>) -> bool {
    matches!(raw.map(|value| value.trim().to_ascii_lowercase()).as_deref(), Some("on" | "true" | "1" | "yes"))
}

/// The MCP package's path for a build version ("" for a local build, which isn't renamed).
pub fn mcp_package_path(version: &str) -> String {
    if version.is_empty() {
        "/mcp/soropg-mcp.tgz".to_string()
    } else {
        format!("/mcp/soropg-mcp-{version}.tgz")
    }
}

#[get("/api/features")]
pub async fn features() -> impl Responder {
    let github_publish = switched_on(std::env::var("GITHUB_PUBLISH").ok().as_deref());
    HttpResponse::Ok().insert_header(("Cache-Control", "no-store")).json(json!({
        "githubPublish": github_publish,
        "mcpPackage": mcp_package_path(cache_headers::running_version()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feature_is_off_unless_switched_on() {
        for on in ["on", "true", "1", "yes", " ON "] {
            assert!(switched_on(Some(on)), "{on:?}");
        }
        for off in [None, Some(""), Some("off"), Some("0"), Some("false"), Some("enabled?")] {
            assert!(!switched_on(off), "{off:?}");
        }
    }

    #[test]
    fn each_build_serves_the_mcp_package_under_its_own_name() {
        assert_eq!(mcp_package_path("1ede9a0b578d"), "/mcp/soropg-mcp-1ede9a0b578d.tgz");
        assert_eq!(mcp_package_path(""), "/mcp/soropg-mcp.tgz");
    }
}

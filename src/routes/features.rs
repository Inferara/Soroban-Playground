//! Which optional features this server offers, for the page to show or hide them.
//!
//! - `githubPublish` (`GITHUB_PUBLISH=on`): the "Publish to GitHub" form, where users type a
//!   GitHub token. Off unless switched on.
//! - `mcpPackage`: the path of the MCP server package this IDE serves (src/mcp_package.rs),
//!   or null if it has none. The AI page builds its setup command from it.

use actix_web::{get, HttpResponse, Responder};
use serde_json::json;

use crate::mcp_package;

fn switched_on(raw: Option<&str>) -> bool {
    matches!(raw.map(|value| value.trim().to_ascii_lowercase()).as_deref(), Some("on" | "true" | "1" | "yes"))
}

#[get("/api/features")]
pub async fn features() -> impl Responder {
    let github_publish = switched_on(std::env::var("GITHUB_PUBLISH").ok().as_deref());
    HttpResponse::Ok().insert_header(("Cache-Control", "no-store")).json(json!({
        "githubPublish": github_publish,
        "mcpPackage": mcp_package::current_path(),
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
}

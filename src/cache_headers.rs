//! `Cache-Control` for what the server sends to browsers.
//!
//! The page and its scripts refer to each other with `?v=<version>`. The server image's build
//! puts the commit it was built from there (Dockerfile.server), so a deploy changes every URL.
//! A file asked for with the running version can then be kept for good, since a new deploy
//! asks for new URLs. The pages themselves (HTML) are checked again on every load
//! (`no-cache`, answered with 304 while unchanged), so they always point at the running
//! version. Everything else the server answers to a GET is `no-cache` too, unless the handler
//! set its own header.

use once_cell::sync::Lazy;

/// Where the server image records the commit it was built from.
const SOURCE_COMMIT_FILE: &str = "/usr/local/share/soropg-source-commit";

/// How much of the commit the asset URLs carry.
const VERSION_LEN: usize = 12;

static RUNNING_VERSION: Lazy<String> = Lazy::new(|| {
    std::fs::read_to_string(SOURCE_COMMIT_FILE)
        .map(|commit| version_from_commit(&commit))
        .unwrap_or_default()
});

/// The version this server was built from ("" for a local build).
pub fn running_version() -> &'static str {
    RUNNING_VERSION.as_str()
}

/// The asset version for a commit: its first characters, or nothing when it isn't a commit
/// (a local build has "unknown" there).
pub fn version_from_commit(commit: &str) -> String {
    let commit = commit.trim();
    if commit.len() >= VERSION_LEN && commit.chars().all(|c| c.is_ascii_hexdigit()) {
        commit[..VERSION_LEN].to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// The `Cache-Control` for a GET of `path` with `query`, given the running asset `version`.
pub fn cache_control(path: &str, query: &str, version: &str) -> &'static str {
    let is_page = path == "/" || path.ends_with('/') || path.ends_with(".html");
    let versioned =
        !version.is_empty() && query.split('&').any(|pair| pair == format!("v={version}"));
    if versioned && !is_page {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

/// The same, with the version this server was built from.
pub fn cache_control_for(path: &str, query: &str) -> &'static str {
    cache_control(path, query, &RUNNING_VERSION)
}

/// Whether a response with this status may carry the long-lived value: a successful answer,
/// or a 304, which refreshes the stored headers of one the browser already has (no-cache
/// there would downgrade a kept asset). Anything else, such as a "not found" for a URL
/// carrying the running version, is never stored for good.
pub fn may_keep(status: actix_web::http::StatusCode) -> bool {
    status.is_success() || status == actix_web::http::StatusCode::NOT_MODIFIED
}

/// What a response actually gets, given `may_keep` for its status.
pub fn for_response(chosen: &'static str, successful: bool) -> &'static str {
    if successful {
        chosen
    } else {
        "no-cache"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "264a19171d50";

    #[test]
    fn pages_are_checked_again_on_every_load() {
        for path in [
            "/",
            "/index.html",
            "/pages/create.html",
            "/docs/",
            "/docs/continue-locally/",
        ] {
            assert_eq!(cache_control(path, "", V), "no-cache", "{path}");
            assert_eq!(
                cache_control(path, &format!("v={V}"), V),
                "no-cache",
                "{path} with a version"
            );
        }
    }

    #[test]
    fn assets_of_the_running_version_are_kept_and_others_are_not() {
        assert_eq!(
            cache_control("/js/main.js", &format!("v={V}"), V),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            cache_control("/style/style.css", &format!("x=1&v={V}"), V),
            "public, max-age=31536000, immutable"
        );
        // An older version, no version, or a server that doesn't know its own: checked again.
        assert_eq!(cache_control("/js/main.js", "v=0.8.2", V), "no-cache");
        assert_eq!(cache_control("/js/main.js", "", V), "no-cache");
        assert_eq!(cache_control("/js/main.js", "v=", ""), "no-cache");
        assert_eq!(
            cache_control("/js/main.js", &format!("v={V}x"), V),
            "no-cache"
        );
    }

    #[test]
    fn the_version_is_the_start_of_the_commit() {
        assert_eq!(
            version_from_commit("264A19171D50750E764D6C0C133BF237E71CD409\n"),
            V
        );
        assert_eq!(version_from_commit("unknown"), "");
        assert_eq!(version_from_commit(""), "");
        assert_eq!(version_from_commit("264a1917"), "", "too short to trust");
    }

    #[test]
    fn only_successful_answers_are_kept() {
        let kept = cache_control("/js/main.js", &format!("v={V}"), V);
        assert_eq!(for_response(kept, true), kept);
        assert_eq!(for_response(kept, false), "no-cache");
        assert_eq!(for_response("no-cache", false), "no-cache");
    }

    #[test]
    fn a_not_modified_answer_keeps_the_long_lived_value() {
        use actix_web::http::StatusCode;
        assert!(may_keep(StatusCode::OK));
        assert!(may_keep(StatusCode::NOT_MODIFIED));
        assert!(!may_keep(StatusCode::NOT_FOUND));
        assert!(!may_keep(StatusCode::INTERNAL_SERVER_ERROR));
    }
}

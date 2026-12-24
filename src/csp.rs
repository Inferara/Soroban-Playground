//! The Content-Security-Policy the server sends.
//!
//! The IDE runs only scripts from its own origin: the third-party libraries are served from
//! /vendor (scripts/vendor-frontend.sh), and there are no inline scripts or event handlers. It
//! connects only to this server, GitHub, the Stellar endpoints in `CONNECT_ORIGINS` and servers
//! on the user's own computer (a local network). `frontend/js/allowed-hosts.js` holds the same
//! list for the page's own checks and messages; a test keeps the two equal. It also reaches the
//! portal's decompiler, and only its path there (`DECOMPILER_API`, frontend/js/decompile.js): the
//! rest of that origin is the portal's own API.
//!
//! Only the Stellar Security Portal may show the IDE in a frame (its Dev Tools page has an IDE
//! tab): `FRAME_ANCESTORS`, for the docs too. frame-ancestors takes no path, so any page on those
//! two origins may frame the IDE, not only Dev Tools. main.rs adds `X-Frame-Options: SAMEORIGIN` for
//! browsers too old for frame-ancestors; a browser that knows frame-ancestors ignores it.
//!
//! The docs (/docs, a Starlight site) get a policy of their own: scripts from this server only
//! too (the docs build moves Starlight's inline scripts into files, see
//! docs/scripts/external-scripts.mjs), WebAssembly for the search index, and no connections
//! outside this server.

/// The origins the IDE may connect to besides itself (connect-src).
pub const CONNECT_ORIGINS: &[&str] = &[
    "https://api.github.com",
    "https://raw.githubusercontent.com",
    "https://gist.githubusercontent.com",
    "https://soroban-testnet.stellar.org",
    "https://rpc-futurenet.stellar.org",
    "https://mainnet.sorobanrpc.com",
    "https://horizon.stellar.org",
    "https://horizon-testnet.stellar.org",
    "https://horizon-futurenet.stellar.org",
    "https://friendbot.stellar.org",
    "https://friendbot-futurenet.stellar.org",
    "https://soroban-rpc.testnet.stellar.gateway.fm",
    "https://soroban-rpc.mainnet.stellar.gateway.fm",
    "https://stellar-soroban-testnet-public.nodies.app",
    "https://stellar-soroban-public.nodies.app",
    "https://stellar.api.onfinality.io",
    "https://rpc.lightsail.network",
    "https://archive-rpc.lightsail.network",
    "https://rpc.ankr.com",
];

/// The Stellar Security Portal's decompiler (its Dev Tools service, soroban-ret). Not a network
/// the IDE may use, so it is kept out of `CONNECT_ORIGINS`. A path, ending in `/`, so the page may
/// reach the decompiler and nothing else on the portal's origin.
pub const DECOMPILER_API: &str = "https://stellarsecurityportal.com/devtools/api/dev-tools/";

/// The pages that may show the IDE in a frame: the portal's own.
pub const FRAME_ANCESTORS: &str = "https://stellarsecurityportal.com https://www.stellarsecurityportal.com";

/// A local network (Settings): a server on the user's own computer.
const LOCAL_ORIGINS: &str =
    "http://localhost:* http://127.0.0.1:* https://localhost:* https://127.0.0.1:*";

/// The wallet kit shows the wallets' icons from there.
const IMAGE_ORIGINS: &str = "https://stellar.creit.tech";

/// The Academy's lesson videos: a plain embedded player, no YouTube script in the page.
const VIDEO_ORIGIN: &str = "https://www.youtube-nocookie.com";

/// The portal's page that counts a visit to the full screen IDE (frontend/js/portal-links.js), in a
/// hidden frame. The analytics script runs there, on another origin, and not in the IDE. The whole
/// address, so no other page of the portal can be framed here.
pub const VIEW_COUNTER: &str = "https://stellarsecurityportal.com/ide-view.html";

/// `portal_page` is the portal's page that says who is signed in there (auth.rs), when signing in
/// from the portal is on: one more address that may be framed here, and no other page of the portal.
fn app_policy(portal_page: Option<&str>) -> String {
    let portal_page = portal_page.map(|page| format!(" {page}")).unwrap_or_default();
    format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob: {IMAGE_ORIGINS}; font-src 'self' data:; worker-src 'self' blob:; \
         connect-src 'self' {} {DECOMPILER_API} {LOCAL_ORIGINS}; frame-src {VIDEO_ORIGIN} {VIEW_COUNTER}{portal_page}; object-src 'none'; \
         base-uri 'self'; form-action 'self'; frame-ancestors {FRAME_ANCESTORS}",
        CONNECT_ORIGINS.join(" ")
    )
}

fn docs_policy() -> String {
    format!(
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
         style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self'; \
         object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors {FRAME_ANCESTORS}"
    )
}

static APP_POLICY: once_cell::sync::Lazy<String> = once_cell::sync::Lazy::new(|| {
    // main.rs doesn't start the server with settings that don't fit, so an error can't get here.
    let page = crate::auth::AuthConfig::from_env().ok().flatten().and_then(|config| config.portal_page());
    app_policy(page.as_deref())
});
static DOCS_POLICY: once_cell::sync::Lazy<String> = once_cell::sync::Lazy::new(docs_policy);

/// The policy for a response to `path`.
pub fn policy_for(path: &str) -> &'static str {
    if path == "/docs" || path.starts_with("/docs/") {
        DOCS_POLICY.as_str()
    } else {
        APP_POLICY.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The origins listed in frontend/js/allowed-hosts.js's ALLOWED_CONNECT_ORIGINS.
    fn page_list() -> Vec<String> {
        let source = include_str!("../frontend/js/allowed-hosts.js");
        let start = source
            .find("const ALLOWED_CONNECT_ORIGINS")
            .expect("the list is there");
        let end = start + source[start..].find("]);").expect("the list ends");
        source[start..end]
            .split('\'')
            .filter(|part| part.starts_with("https://"))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn the_page_asks_the_decompiler_the_policy_allows() {
        let source = include_str!("../frontend/js/decompile.js");
        assert!(
            source.contains(&format!(
                "const DECOMPILER_API = '{}';",
                DECOMPILER_API.trim_end_matches('/')
            )),
            "decompile.js and csp.rs name the same decompiler"
        );
    }

    #[test]
    fn the_page_frames_the_view_counter_the_policy_allows() {
        let source = include_str!("../frontend/js/portal-links.js");
        let (portal, path) = VIEW_COUNTER.split_at("https://stellarsecurityportal.com".len());
        assert!(
            source.contains(&format!("const PORTAL_URL = '{portal}';"))
                && source.contains(&format!("const VIEW_COUNTER_URL = `${{PORTAL_URL}}{path}`;")),
            "portal-links.js and csp.rs name the same page"
        );
    }

    #[test]
    fn only_the_portals_sign_in_page_is_added_and_only_when_it_is_on() {
        let sources = |policy: String| {
            policy.split("; ").find_map(|part| part.strip_prefix("frame-src ")).unwrap().to_string()
        };
        let off = sources(app_policy(None));
        assert_eq!(off, format!("{VIDEO_ORIGIN} {VIEW_COUNTER}"));
        let page = "https://portal.example/ide-signin.html";
        assert_eq!(sources(app_policy(Some(page))), format!("{off} {page}"));
    }

    #[test]
    fn the_page_and_the_policy_allow_the_same_origins() {
        let page = page_list();
        assert!(!page.is_empty());
        assert_eq!(
            page,
            CONNECT_ORIGINS
                .iter()
                .map(|o| o.to_string())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_app_runs_only_its_own_scripts() {
        let policy = policy_for("/");
        assert!(policy.contains("script-src 'self';"), "{policy}");
        assert!(
            !policy.contains("unsafe-inline';")
                || !policy.contains("script-src 'self' 'unsafe-inline'")
        );
        assert!(
            !policy.contains("cdn.jsdelivr") && !policy.contains("cdnjs"),
            "no CDN: {policy}"
        );
        assert!(
            policy.contains("connect-src 'self' https://api.github.com "),
            "{policy}"
        );
        assert!(
            policy.ends_with(
                "frame-ancestors https://stellarsecurityportal.com https://www.stellarsecurityportal.com"
            ),
            "only the portal may frame the IDE: {policy}"
        );
        assert!(
            policy.contains(" https://stellarsecurityportal.com/devtools/api/dev-tools/ http://localhost:* "),
            "the decompiler's path, and only after the networks: {policy}"
        );
        let connect = policy
            .split("; ")
            .find(|directive| directive.starts_with("connect-src "))
            .expect("a connect-src");
        assert!(
            !connect.split(' ').any(|source| source == "https://stellarsecurityportal.com"),
            "not the rest of the portal's origin: {connect}"
        );
        assert!(
            policy.contains(
                "frame-src https://www.youtube-nocookie.com https://stellarsecurityportal.com/ide-view.html;"
            ),
            "only the lesson video player and the view counter may be framed: {policy}"
        );
        assert!(!policy.contains("youtube.com/iframe_api") && !policy.contains("script-src 'self' https"));
        assert_eq!(policy_for("/js/main.js"), policy);
        assert_eq!(
            policy_for("/docsx"),
            policy,
            "only /docs itself gets the docs policy"
        );
    }

    #[test]
    fn the_docs_connect_to_nothing_else() {
        for path in ["/docs", "/docs/", "/docs/continue-locally/"] {
            let policy = policy_for(path);
            assert!(
                policy.contains("script-src 'self' 'wasm-unsafe-eval';"),
                "no inline scripts in the docs either: {path}: {policy}"
            );
            assert!(policy.contains("connect-src 'self';"), "{path}: {policy}");
            assert!(!policy.contains("api.github.com"));
            assert!(
                policy.ends_with("frame-ancestors https://stellarsecurityportal.com https://www.stellarsecurityportal.com"),
                "{path}: {policy}"
            );
        }
    }
}

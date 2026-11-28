//! Optional friendbot proxy for a local Stellar network.
//!
//! The page funds accounts by calling a friendbot directly. This route only exists for setups
//! that want the server to do it, and it calls exactly one friendbot: the one configured in
//! `FRIENDBOT_URL` on the server. When that is not set, the route is off.

use actix_web::{get, http::StatusCode, web, HttpResponse, Responder};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct FriendbotQuery {
    pub addr: String,
}

/// The configured friendbot, if any. Only http(s) URLs are accepted.
fn configured_friendbot_url(raw: Option<&str>) -> Result<Option<reqwest::Url>, String> {
    let Some(raw) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let mut url = reqwest::Url::parse(raw).map_err(|e| format!("Invalid FRIENDBOT_URL: {}", e))?;
    match url.scheme() {
        "http" | "https" => {}
        other => return Err(format!("Unsupported FRIENDBOT_URL scheme: {}", other)),
    }
    if url.path() == "/" {
        url.set_path("/friendbot");
    }
    url.set_query(None);
    Ok(Some(url))
}

/// A Stellar account id: 56 characters, base32, starting with G.
fn is_account_id(addr: &str) -> bool {
    addr.len() == 56
        && addr.starts_with('G')
        && addr.chars().all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c))
}

#[get("/friendbot")]
pub async fn friendbot(query: web::Query<FriendbotQuery>) -> impl Responder {
    let addr = query.addr.trim();
    if !is_account_id(addr) {
        return HttpResponse::BadRequest().body("addr must be a Stellar account id (G...)");
    }

    let configured = std::env::var("FRIENDBOT_URL").ok();
    let mut url = match configured_friendbot_url(configured.as_deref()) {
        Ok(Some(url)) => url,
        Ok(None) => {
            return HttpResponse::NotFound().body("No friendbot is configured on this server")
        }
        Err(error) => {
            tracing::error!(%error, "FRIENDBOT_URL is invalid");
            return HttpResponse::InternalServerError().body("Friendbot is misconfigured");
        }
    };
    url.query_pairs_mut().append_pair("addr", addr);

    let client = reqwest::Client::new();
    let response = match client.get(url).send().await {
        Ok(response) => response,
        Err(_) => {
            return HttpResponse::BadGateway().body("Failed to reach friendbot");
        }
    };

    let status =
        StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let body = response.text().await.unwrap_or_default();

    HttpResponse::build(status)
        .content_type("text/plain; charset=utf-8")
        .body(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_unless_configured() {
        assert_eq!(configured_friendbot_url(None).unwrap(), None);
        assert_eq!(configured_friendbot_url(Some("  ")).unwrap(), None);
    }

    #[test]
    fn uses_the_configured_url_only() {
        let url = configured_friendbot_url(Some("http://friendbot.internal:8000")).unwrap().unwrap();
        assert_eq!(url.as_str(), "http://friendbot.internal:8000/friendbot");
        let url = configured_friendbot_url(Some("https://f.example/fund?x=1")).unwrap().unwrap();
        assert_eq!(url.as_str(), "https://f.example/fund");
        assert!(configured_friendbot_url(Some("file:///etc/passwd")).is_err());
    }

    #[test]
    fn only_account_ids_are_passed_on() {
        assert!(is_account_id("GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2H"));
        assert!(!is_account_id("not-an-account"));
        assert!(!is_account_id("GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2&"));
    }
}

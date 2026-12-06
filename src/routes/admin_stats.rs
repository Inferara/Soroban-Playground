//! The usage page, for admins of the Stellar Security Portal: the counts in stats.rs as a page
//! (`/admin/stats`) and as a spreadsheet (`/admin/stats.csv`). Both need a signed-in portal
//! admin, so without sign-in (`PORTAL_URL` unset) they aren't there. Numbers only, as in
//! stats.rs.

use std::collections::BTreeMap;
use std::fmt::Write;

use actix_web::{get, http::StatusCode, web, HttpRequest, HttpResponse};

use crate::auth::AuthState;
use crate::stats::{self, Counts, Event, Report};

const SIGN_IN: &str = r#"<p>Sign in with <a href="/auth/login?with=google">Google</a> or
<a href="/auth/login?with=discord">Discord</a>, then open this page again.</p>"#;
const NOT_ADMIN: &str = "<p>This page is for admins of the Stellar Security Portal.</p>";

/// The counts, for a signed-in portal admin; anyone else gets the answer to send back.
async fn counts_for_admin(req: &HttpRequest, state: &AuthState) -> Result<Report, HttpResponse> {
    if !state.required() {
        return Err(HttpResponse::NotFound().finish());
    }
    match state.current_user(req).await {
        None => Err(html(StatusCode::UNAUTHORIZED, SIGN_IN)),
        Some(user) if !user.admin => Err(html(StatusCode::FORBIDDEN, NOT_ADMIN)),
        Some(_) => stats::current().ok_or_else(|| HttpResponse::InternalServerError().finish()),
    }
}

#[get("/admin/stats")]
pub async fn page(req: HttpRequest, state: web::Data<AuthState>) -> HttpResponse {
    match counts_for_admin(&req, &state).await {
        Ok(report) => html(StatusCode::OK, &tables(&report)),
        Err(response) => response,
    }
}

#[get("/admin/stats.csv")]
pub async fn csv(req: HttpRequest, state: web::Data<AuthState>) -> HttpResponse {
    match counts_for_admin(&req, &state).await {
        Ok(report) => HttpResponse::Ok()
            .content_type("text/csv; charset=utf-8")
            .insert_header(("Content-Disposition", "attachment; filename=\"ide-usage.csv\""))
            .insert_header(("Cache-Control", "no-store"))
            .body(csv_text(&report)),
        Err(response) => response,
    }
}

fn html(status: StatusCode, content: &str) -> HttpResponse {
    HttpResponse::build(status)
        .content_type("text/html; charset=utf-8")
        .insert_header(("Cache-Control", "no-store"))
        .body(format!(
            r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>IDE usage</title>
<style>
:root {{ color-scheme: light dark; }}
body {{ font: 15px/1.5 system-ui, sans-serif; max-width: 72rem; margin: 2rem auto; padding: 0 1rem; }}
.scroll {{ overflow-x: auto; }}
table {{ border-collapse: collapse; margin: 0.5rem 0 2rem; }}
th, td {{ padding: 0.35rem 0.75rem; text-align: right; border-bottom: 1px solid #8886; white-space: nowrap; }}
th:first-child, td:first-child {{ text-align: left; }}
small {{ opacity: 0.75; }}
</style>
</head>
<body>
<h1>IDE usage</h1>
{content}
</body>
</html>
"#
        ))
}

/// What the page calls each event.
fn label(event: Event) -> &'static str {
    match event {
        Event::Build => "Builds",
        Event::Test => "Tests",
        Event::Scout => "Scout audits",
        Event::Interface => "Contract lookups",
        Event::AiRequest => "AI requests",
        Event::AiCommand => "Run by the AI",
        Event::McpCommand => "Run over MCP",
        Event::SignIn => "Sign-ins",
        #[cfg(test)]
        Event::Probe => "Probes",
    }
}

/// One row of a table: a day or a month.
#[derive(Default)]
struct Row<'a> {
    events: BTreeMap<&'a str, Counts>,
    /// Different signed-in users: on that day, or on the month's busiest day.
    users: u64,
}

/// The counts by the first `length` characters of their date: 10 for days, 7 for months.
fn rows(report: &Report, length: usize) -> BTreeMap<&str, Row<'_>> {
    let mut rows: BTreeMap<&str, Row> = BTreeMap::new();
    for (date, events) in &report.days {
        let row = rows.entry(&date[..length]).or_default();
        for (event, counts) in events {
            let sum = row.events.entry(event).or_default();
            *sum = sum.plus(*counts);
        }
    }
    for (date, users) in &report.signed_in_users {
        let row = rows.entry(&date[..length]).or_default();
        row.users = row.users.max(*users);
    }
    rows
}

fn tables(report: &Report) -> String {
    let mut out = format!(
        r#"<p>Counting since {} (UTC days). <a href="/admin/stats.csv">Download as CSV</a></p>
<p>A cell shows how many there were, and how many of them succeeded. The CSV also says how the
others ended.</p>
"#,
        report.counting_since
    );
    table(&mut out, "By month", "Month", "Users, busiest day", rows(report, 7));
    table(&mut out, "By day", "Day", "Users", rows(report, 10));
    out
}

fn table(out: &mut String, title: &str, first: &str, users: &str, rows: BTreeMap<&str, Row>) {
    let _ = write!(out, "<h2>{title}</h2>\n");
    if rows.is_empty() {
        out.push_str("<p>Nothing yet.</p>\n");
        return;
    }
    let _ = write!(out, r#"<div class="scroll"><table><thead><tr><th scope="col">{first}</th><th scope="col">{users}</th>"#);
    for event in Event::ALL {
        let _ = write!(out, r#"<th scope="col">{}</th>"#, label(*event));
    }
    out.push_str("</tr></thead><tbody>\n");
    for (date, row) in rows.iter().rev() {
        let _ = write!(out, "<tr><td>{date}</td><td>{}</td>", row.users);
        for event in Event::ALL {
            let counts = row.events.get(event.name()).copied().unwrap_or_default();
            match counts.total() {
                0 => out.push_str("<td>0</td>"),
                total => {
                    let _ = write!(out, "<td>{total} <small>({} ok)</small></td>", counts.ok);
                }
            }
        }
        out.push_str("</tr>\n");
    }
    out.push_str("</tbody></table></div>\n");
}

/// A line per day and event, oldest first, and one per day for the signed-in users.
fn csv_text(report: &Report) -> String {
    let mut out = String::from("date,what,total,ok,failed,refused,invalid,abandoned\r\n");
    for (date, row) in rows(report, 10) {
        if row.users > 0 {
            let _ = write!(out, "{date},signed_in_users,{},,,,,\r\n", row.users);
        }
        for event in Event::ALL {
            let Some(c) = row.events.get(event.name()) else { continue };
            let _ = write!(
                out,
                "{date},{},{},{},{},{},{},{}\r\n",
                event.name(),
                c.total(),
                c.ok,
                c.failed,
                c.refused,
                c.invalid,
                c.abandoned
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{signed_in_as, User};
    use actix_web::{cookie::Cookie, test as actix_test, App};

    fn user(admin: bool) -> User {
        User { login_id: 7, name: "Ada Lovelace".into(), admin }
    }

    async fn get(state: AuthState, path: &str, cookie: Option<Cookie<'static>>) -> (u16, String, String) {
        let app = actix_test::init_service(App::new().app_data(web::Data::new(state)).service(page).service(csv)).await;
        let mut request = actix_test::TestRequest::get().uri(path);
        if let Some(cookie) = cookie {
            request = request.cookie(cookie);
        }
        let response = actix_test::call_service(&app, request.to_request()).await;
        let header = |name| response.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let headers = format!("{} {}", header("content-type"), header("cache-control"));
        let status = response.status().as_u16();
        (status, headers, String::from_utf8(actix_test::read_body(response).await.to_vec()).unwrap())
    }

    #[actix_web::test]
    async fn only_a_portal_admin_sees_the_counts() {
        for path in ["/admin/stats", "/admin/stats.csv"] {
            assert_eq!(get(AuthState::new(None), path, None).await.0, 404, "no sign-in, no page: {path}");

            let (state, _) = signed_in_as(user(true));
            let (status, _, body) = get(state, path, None).await;
            assert_eq!(status, 401, "{path}");
            assert!(body.contains("/auth/login?with=google") && !body.contains("<table") && !body.contains("date,what"));

            let (state, _) = signed_in_as(user(true));
            assert_eq!(get(state, path, Some(Cookie::new(crate::auth::SESSION_COOKIE, "made-up"))).await.0, 401);

            let (state, cookie) = signed_in_as(user(false));
            let (status, _, body) = get(state, path, Some(cookie)).await;
            assert_eq!(status, 403, "{path}");
            assert!(body.contains("for admins") && !body.contains("<table") && !body.contains("date,what"));
        }
        let (state, cookie) = signed_in_as(user(true));
        let (status, headers, body) = get(state, "/admin/stats", Some(cookie)).await;
        assert_eq!((status, headers.as_str()), (200, "text/html; charset=utf-8 no-store"));
        assert!(body.contains("Counting since") && !body.contains("Ada"), "{body}");
        let (state, cookie) = signed_in_as(user(true));
        let (status, headers, body) = get(state, "/admin/stats.csv", Some(cookie)).await;
        assert_eq!((status, headers.as_str()), (200, "text/csv; charset=utf-8 no-store"));
        assert!(body.starts_with("date,what,total,ok,"), "{body}");
    }

    fn report() -> Report {
        serde_json::from_str(
            r#"{"counting_since":"2026-11-30T10:00:00Z","totals":{},
                "days":{"2026-11-30":{"build":{"ok":1,"failed":2,"refused":0,"invalid":0,"abandoned":0}},
                        "2026-12-01":{"build":{"ok":3,"failed":0,"refused":0,"invalid":0,"abandoned":1},
                                      "scout":{"ok":0,"failed":0,"refused":5,"invalid":0,"abandoned":0}},
                        "2026-12-02":{"build":{"ok":4,"failed":0,"refused":0,"invalid":0,"abandoned":0}}},
                "signed_in_users":{"2026-12-01":2,"2026-12-02":6,"2026-12-03":1}}"#,
        )
        .unwrap()
    }

    #[test]
    fn the_page_adds_days_up_to_months() {
        let html = tables(&report());
        let (months, days) = html.split_once("By day").unwrap();
        assert!(months.contains("<tr><td>2026-12</td><td>6</td><td>8 <small>(7 ok)</small></td><td>0</td><td>5 <small>(0 ok)</small></td>"), "{months}");
        assert!(months.contains("<tr><td>2026-11</td><td>0</td><td>3 <small>(1 ok)</small></td>"), "{months}");
        assert!(months.find("2026-12</td>") < months.find("2026-11</td>"), "newest first");
        assert!(days.contains("<tr><td>2026-12-01</td><td>2</td><td>4 <small>(3 ok)</small></td>"), "{days}");
        assert!(days.contains("<tr><td>2026-12-03</td><td>1</td><td>0</td>"), "a day with users only: {days}");
        let empty = Report { counting_since: "2026-11-30T10:00:00Z".into(), days: BTreeMap::new(), totals: BTreeMap::new(), signed_in_users: BTreeMap::new() };
        assert!(tables(&empty).contains("Nothing yet."));
    }

    #[test]
    fn the_csv_has_a_line_for_each_day_and_event() {
        assert_eq!(
            csv_text(&report()).replace("\r\n", "\n"),
            "date,what,total,ok,failed,refused,invalid,abandoned\n\
             2026-11-30,build,3,1,2,0,0,0\n\
             2026-12-01,signed_in_users,2,,,,,\n\
             2026-12-01,build,4,3,0,0,0,1\n\
             2026-12-01,scout,5,0,0,5,0,0\n\
             2026-12-02,signed_in_users,6,,,,,\n\
             2026-12-02,build,4,4,0,0,0,0\n\
             2026-12-03,signed_in_users,1,,,,,\n"
        );
    }
}

/*                     /   \
               )      ((   ))     (
(@)           /|\      ))_((     /|\          (@)
|-|          / | \    (/\|/\)   / | \         |-|
| |---------/--|-voV---\>|</--Vov-|--\--------| |
| |              '^'   (o o)  '^'             | |
| |          Soroban Playground v0.8.2        | |
| |___________________________________________| |
|-|   /   /\ /         ( (       \ /\   \     |-|
(@)   | /   V           \ \       V   \ |     (@)
      |/                _) )_          \|
                        '\ /'
                          '
*/
mod ai_limits;
mod cache_headers;
mod auth;
mod client_address;
mod mcp_package;
mod stats;
mod csp;
mod docker;
mod egress_check;
mod egress_proxy;
mod gate;
mod models;
mod queue;
mod routes;
#[cfg(test)]
mod sandbox_tests;

use actix_files::Files;
use actix_web::{
    dev::Service,
    http::{header, Method},
    middleware::Logger,
    web, App, HttpServer,
};
use std::env;

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    dotenvy::dotenv().ok();

    let args: Vec<String> = env::args().collect();
    let mut port = 80;

    // Parse command line arguments for --port
    for i in 1..args.len() {
        if args[i] == "--port" && i + 1 < args.len() {
            match args[i + 1].parse::<u16>() {
                Ok(p) => port = p,
                Err(_) => {
                    eprintln!("Invalid port number: {}", args[i + 1]);
                    std::process::exit(1);
                }
            }
            break;
        }
    }

    println!("Starting server at http://127.0.0.1:{}", port);

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    // The Docker gate: the only process that talks to the Docker daemon (see gate.rs).
    if let Some(i) = args.iter().position(|a| a == "--docker-gate") {
        let socket = args
            .get(i + 1)
            .cloned()
            .unwrap_or_else(|| "/var/run/gate/gate.sock".to_string());
        return gate::run(&socket).await;
    }

    // The egress proxy: how sandbox containers with network reach their hosts (see egress_proxy.rs).
    if let Some(i) = args.iter().position(|a| a == "--egress-proxy") {
        let listen = args
            .get(i + 1)
            .cloned()
            .unwrap_or_else(|| egress_proxy::DEFAULT_LISTEN.to_string());
        return egress_proxy::run(&listen).await;
    }

    // Containers left over from a previous run (crash, restart) would keep using CPU outside
    // the build queue. With a gate, the gate does this.
    if gate::socket_from_env().is_none() {
        docker::remove_leftover_sandboxes().await;
    }

    // The MCP package and MCP_MIN_VERSION must fit together (src/mcp_package.rs), or MCP
    // clients would be refused or sent a package that isn't the built one.
    if let Err(error) = mcp_package::check_startup() {
        eprintln!("Not starting: {error}");
        std::process::exit(1);
    }

    let mcp_state = web::Data::new(routes::mcp::McpState::default());
    // A limit that doesn't parse stops the server, so a typo can't quietly lift it.
    let ai_state = match routes::ai::AiState::from_env() {
        Ok(state) => web::Data::new(state),
        Err(error) => {
            eprintln!("AI assistant limits: {error}");
            std::process::exit(1);
        }
    };

    // Sign-in through the portal (auth.rs): on when PORTAL_URL is set. A setting that doesn't
    // fit stops the server, so it can't come up with sign-in half set up.
    let auth_state = match auth::AuthState::from_env() {
        Ok(state) => web::Data::new(state),
        Err(error) => {
            eprintln!("Sign-in: {error}");
            std::process::exit(1);
        }
    };

    // The usage counts, kept across restarts when STATS_FILE is set (stats.rs).
    let stats_file = stats::StatsFile::from_env().map(std::sync::Arc::new);
    if let Some(file) = stats_file.clone() {
        actix_web::rt::spawn(file.keep_saving());
    }

    let served = HttpServer::new(move || {
        App::new()
            .app_data(mcp_state.clone())
            .app_data(ai_state.clone())
            .app_data(auth_state.clone())
            // The sign-in callback's address carries a one-time code, so it stays out of the log.
            .wrap(Logger::default().exclude("/auth/callback"))
            // Cache-Control for GETs (see cache_headers.rs), unless the handler set its own; the
            // Content-Security-Policy (csp.rs), nosniff and X-Frame-Options on every response.
            .wrap_fn(|req, srv| {
                let cache = matches!(*req.method(), Method::GET | Method::HEAD)
                    .then(|| cache_headers::cache_control_for(req.path(), req.query_string()));
                let policy = csp::policy_for(req.path());
                let response = srv.call(req);
                async move {
                    let mut response = response.await?;
                    let successful = cache_headers::may_keep(response.status());
                    let headers = response.headers_mut();
                    if let Some(value) = cache {
                        let value = cache_headers::for_response(value, successful);
                        if !headers.contains_key(header::CACHE_CONTROL) {
                            headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static(value));
                        }
                    }
                    headers.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(policy));
                    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
                    // For browsers too old for the policy's frame-ancestors (the portal's pages):
                    // they can't show the IDE in another site's frame at all. Others ignore it.
                    headers.insert(header::X_FRAME_OPTIONS, header::HeaderValue::from_static("SAMEORIGIN"));
                    headers.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("strict-origin-when-cross-origin"));
                    Ok(response)
                }
            })
            .service(auth::login)
            .service(auth::callback)
            .service(auth::me)
            .service(auth::logout)
            .service(auth::portal_start)
            .service(auth::portal_finish)
            .service(auth::portal_end)
            .service(routes::compile::compile)
            .service(routes::test::test)
            .service(routes::scout_audit::scout_audit)
            .service(routes::interface::interface)
            .service(routes::friendbot::friendbot)
            .service(routes::mcp::browser_heartbeat)
            .service(routes::mcp::browser_changes)
            .service(routes::mcp::browser_close)
            .service(routes::mcp::list_projects)
            .service(routes::mcp::get_project)
            .service(routes::mcp::list_files)
            .service(routes::mcp::read_file)
            .service(routes::mcp::upsert_file)
            .service(routes::mcp::delete_file)
            .service(routes::mcp::move_file)
            .service(routes::mcp::run_command)
            .service(routes::ai::assistant)
            .service(routes::features::features)
            .service(mcp_package::package)
            .service(stats::stats)
            .service(routes::admin_stats::page)
            .service(routes::admin_stats::csv)
            .service(Files::new("/docs", "./docs/dist").index_file("index.html"))
            .service(Files::new("/", "./frontend").index_file("index.html"))
    })
    .bind(("0.0.0.0", port))?
    .workers(4)
    .run()
    .await;
    if let Some(file) = stats_file {
        file.save();
    }
    served
}

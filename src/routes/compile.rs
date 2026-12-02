use actix_web::{post, web, HttpRequest, Responder};
use base64::Engine;
use bytes::Bytes;
use tracing::info;

use crate::{
    docker::{Job, WASM_BASE64_END, WASM_BASE64_START},
    models::CompileRequest,
    routes::jobs::{project_from_request, signed_in_client, stream_contract_job},
};

#[post("/compile")]
pub async fn compile(
    http: HttpRequest,
    auth: web::Data<crate::auth::AuthState>,
    req: web::Json<CompileRequest>,
) -> impl Responder {
    let client = match signed_in_client(&http, &auth, Job::Build).await {
        Ok(client) => client,
        Err(response) => return response,
    };
    let project = match project_from_request(&req, Job::Build) {
        Ok(project) => project,
        Err(response) => return response,
    };
    let wasm_name = project.wasm_name();

    stream_contract_job(client, Job::Build, project, "Build Errors:", move |tx, result| match result {
        Ok(output) => {
            if let Some(wasm) = output.wasm {
                let encoded = base64::engine::general_purpose::STANDARD.encode(&wasm);
                let _ = tx.send(Bytes::from(format!("\n{WASM_BASE64_START}\n")));
                let _ = tx.send(Bytes::from(encoded));
                let _ = tx.send(Bytes::from(format!("\n{WASM_BASE64_END}\n")));
                info!(contract = %wasm_name, bytes = wasm.len(), "compiled successfully");
            }
        }
        Err(e) => {
            let _ = tx.send(Bytes::from(format!("Build Errors: \n{}\n", e)));
        }
    })
}

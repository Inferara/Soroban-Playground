use actix_web::{post, web, HttpRequest, Responder};
use bytes::Bytes;

use crate::{
    docker::Job,
    models::CompileRequest,
    routes::jobs::{project_from_request, signed_in_client, stream_contract_job},
};

#[post("/scout-audit")]
pub async fn scout_audit(
    http: HttpRequest,
    auth: web::Data<crate::auth::AuthState>,
    req: web::Json<CompileRequest>,
) -> impl Responder {
    let client = match signed_in_client(&http, &auth, Job::Scout).await {
        Ok(client) => client,
        Err(response) => return response,
    };
    let project = match project_from_request(&req, Job::Scout) {
        Ok(project) => project,
        Err(response) => return response,
    };

    stream_contract_job(client, Job::Scout, project, "Scout Audit Errors:", |tx, result| {
        if let Err(e) = result {
            let _ = tx.send(Bytes::from(format!("Scout Audit Errors: \n{}\n", e)));
        }
    })
}

use actix_web::{post, web, HttpRequest, Responder};
use bytes::Bytes;

use crate::{
    docker::Job,
    models::CompileRequest,
    routes::jobs::{client_key, project_from_request, stream_contract_job},
};

#[post("/scout-audit")]
pub async fn scout_audit(http: HttpRequest, req: web::Json<CompileRequest>) -> impl Responder {
    let client = client_key(&http);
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

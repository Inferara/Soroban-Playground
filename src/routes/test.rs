use actix_web::{post, web, HttpRequest, Responder};
use bytes::Bytes;

use crate::{
    docker::Job,
    models::CompileRequest,
    routes::jobs::{client_key, project_from_request, stream_contract_job},
};

#[post("/test")]
pub async fn test(http: HttpRequest, req: web::Json<CompileRequest>) -> impl Responder {
    let client = client_key(&http);
    let project = match project_from_request(&req, Job::Test) {
        Ok(project) => project,
        Err(response) => return response,
    };

    stream_contract_job(client, Job::Test, project, "Test Errors:", |tx, result| {
        if let Err(e) = result {
            let _ = tx.send(Bytes::from(format!("Test Errors: \n{}\n", e)));
        }
    })
}

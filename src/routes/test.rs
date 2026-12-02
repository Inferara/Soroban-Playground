use actix_web::{post, web, HttpRequest, Responder};
use bytes::Bytes;

use crate::{
    docker::Job,
    models::CompileRequest,
    routes::jobs::{project_from_request, signed_in_client, stream_contract_job},
};

#[post("/test")]
pub async fn test(
    http: HttpRequest,
    auth: web::Data<crate::auth::AuthState>,
    req: web::Json<CompileRequest>,
) -> impl Responder {
    let client = match signed_in_client(&http, &auth, Job::Test).await {
        Ok(client) => client,
        Err(response) => return response,
    };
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

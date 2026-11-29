use actix_web::{post, web, HttpRequest, HttpResponse, Responder};
use bytes::Bytes;
use futures_util::StreamExt;
use std::time::Duration;
use tokio::{sync::mpsc, time};
use tokio_stream::wrappers::UnboundedReceiverStream;

use crate::{
    docker::{run_contract_interface, InterfaceNetwork},
    models::InterfaceRequest,
    queue::BUILD_QUEUE,
    routes::jobs::client_key,
};

#[post("/interface")]
pub async fn interface(http: HttpRequest, req: web::Json<InterfaceRequest>) -> impl Responder {
    let client = client_key(&http);
    println!("Requesting contract interface");


    let mut ticket = match BUILD_QUEUE.enqueue(&client) {
        Ok(ticket) => ticket,
        Err(error) => {
            return HttpResponse::TooManyRequests()
                .content_type("text/plain; charset=utf-8")
                .body(error.user_message());
        }
    };

    let (tx, rx) = mpsc::unbounded_channel::<Bytes>();
    let clean_network: String = req.network.chars().filter(|c| c.is_alphanumeric()).collect();
    let clean_contract_id: String = req.contract.chars().filter(|c| c.is_alphanumeric()).collect();
    let Some(network) = InterfaceNetwork::from_name(&clean_network) else {
        return HttpResponse::BadRequest()
            .content_type("text/plain; charset=utf-8")
            .body("Interface Errors: \nUnknown network.\n");
    };
    if clean_contract_id.len() != 56 {
        return HttpResponse::BadRequest()
            .content_type("text/plain; charset=utf-8")
            .body("Interface Errors: \nThat is not a contract id.\n");
    }

    tokio::spawn(async move {
        // The interface text is parsed by the page, so no queue messages go into it. Leaving
        // the page while waiting drops the ticket, which takes the job out of the line.
        let _permit = tokio::select! {
            permit = ticket.turn() => match permit {
                Some(permit) => permit,
                None => return,
            },
            _ = tx.closed() => return,
        };
        let mut heartbeat = time::interval(Duration::from_secs(25));

        let interface_fut = run_contract_interface(network, &clean_contract_id);
        tokio::pin!(interface_fut);

        loop {
            tokio::select! {
                _ = tx.closed() => break,
                _ = heartbeat.tick() => {
                    if tx.send(Bytes::from_static(b" ")).is_err() { break; }
                }
                res = &mut interface_fut => {
                    match res {
                        Ok(stdout) => {
                            let _ = tx.send(Bytes::from(stdout));
                        }
                        Err(e) => {
                            let msg = format!("Interface Errors: \n{}\n", e);
                            let _ = tx.send(Bytes::from(msg));
                        }
                    }
                    break;
                }
            }
        }
    });

    let stream = UnboundedReceiverStream::new(rx).map(Ok::<Bytes, actix_web::Error>);

    HttpResponse::Ok()
        .content_type("text/plain; charset=utf-8")
        .streaming(stream)
}

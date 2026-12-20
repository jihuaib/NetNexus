//! The worker's only management transport. Reserve stdout for the HTTP/2
//! response pipe and use stderr for all diagnostics.
use axum::{body::Body, http::header, routing::get, Router};
use futures_util::stream;
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    service::TowerToHyperService,
};
use netnexus_contracts::process::EVENTS;
use serde_json::{json, Value};
use std::{io, sync::Arc};
use tokio::{
    io as aio,
    sync::broadcast::{self, error::RecvError},
};

const EVENT_PIPE_BYTES: usize = 64 * 1024;

pub async fn serve(router: Router, events: broadcast::Receiver<Value>) {
    let events = Arc::new(events);
    let router = router.route(
        EVENTS,
        get(move || {
            let rx = events.resubscribe();
            async move {
                let stream = stream::unfold(rx, |mut rx| async move {
                    let event = match rx.recv().await {
                        Ok(event) => event,
                        Err(RecvError::Closed) => return None,
                        Err(RecvError::Lagged(_)) => {
                            rx = rx.resubscribe();
                            json!({"type":"resync"})
                        }
                    };
                    let mut line = event.to_string();
                    line.push('\n');
                    Some((Ok::<_, io::Error>(line), rx))
                });
                (
                    [(header::CONTENT_TYPE, "application/x-ndjson")],
                    Body::from_stream(stream),
                )
            }
        }),
    );
    // Observe EOF independently of any long-lived HTTP streams. This also
    // covers SIGKILL, native crashes and the Windows host being terminated.
    let (mut writer, reader) = aio::duplex(EVENT_PIPE_BYTES);
    let mut stdin = aio::stdin();
    let pipe = TokioIo::new(aio::join(reader, aio::stdout()));
    let http = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
        .serve_connection(pipe, TowerToHyperService::new(router));
    tokio::select! {
        _ = aio::copy(&mut stdin,&mut writer) => (),
        _ = http => (),
    }
}

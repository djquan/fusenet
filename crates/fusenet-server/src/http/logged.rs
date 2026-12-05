//! A line in the debug log for every request: who, what, and how it was answered. The line holds
//! the URI as it came, with its query, so the log's redactor is what keeps a key out of it.

use std::net::SocketAddr;
use std::time::Instant;

use axum::body::Body;
use axum::http::{Request, Response};
use hyper::body::Incoming;

use super::accept::Serve;

/// `S`, with each request it answers logged at debug level.
#[derive(Debug, Clone)]
pub struct Logged<S>(pub S);

impl<S: Serve> Serve for Logged<S> {
    async fn serve(&self, peer: SocketAddr, request: Request<Incoming>) -> Response<Body> {
        let (method, uri) = (request.method().clone(), request.uri().to_string());
        let started = Instant::now();
        let response = self.0.serve(peer, request).await;
        tracing::debug!(
            %peer,
            %method,
            %uri,
            status = response.status().as_u16(),
            millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "request"
        );
        response
    }
}

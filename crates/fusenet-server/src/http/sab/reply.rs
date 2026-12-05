//! An answer, as the status, content type, headers and bytes SABnzbd sends, and the one writer
//! of its JSON.

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};
use serde::Serialize;

use super::access::Denial;
use super::error::SabError;

const JSON: &str = "application/json;charset=UTF-8";
const HTML: &str = "text/html;charset=utf-8";

/// What a handler sends for a request to `/api`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SabAnswer {
    status: StatusCode,
    content_type: &'static str,
    body: Vec<u8>,
    no_cache: bool,
}

#[derive(Serialize)]
struct ErrorBody {
    status: bool,
    error: &'static str,
}

impl SabAnswer {
    /// A 200 with `value` as compact JSON. A value that cannot be written is a 500 with an
    /// error body that can: the types of these answers have string keys only, so it is a
    /// guard, not a path.
    pub fn json<T: Serialize>(value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self {
                status: StatusCode::OK,
                content_type: JSON,
                body,
                no_cache: true,
            },
            Err(_) => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                content_type: JSON,
                body: br#"{"status":false,"error":"internal error"}"#.to_vec(),
                no_cache: true,
            },
        }
    }

    /// A 500 for a failure the client cannot act on, such as a store that cannot be read.
    pub fn internal_error() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            content_type: JSON,
            body: br#"{"status":false,"error":"internal error"}"#.to_vec(),
            no_cache: true,
        }
    }

    pub fn error(error: SabError) -> Self {
        Self::json(&ErrorBody {
            status: false,
            error: error.text(),
        })
    }

    pub fn denied(denial: Denial) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            content_type: HTML,
            body: denial.text().as_bytes().to_vec(),
            no_cache: false,
        }
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn content_type(&self) -> &'static str {
        self.content_type
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The response with the headers SABnzbd sends: CORS for any origin, no framing from another
    /// origin, and no caching of data. `Content-Length` is the server's to set.
    pub fn into_response(self) -> Response<Body> {
        let mut response = Response::new(Body::from(self.body));
        *response.status_mut() = self.status;
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(self.content_type),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        headers.insert(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("SameOrigin"),
        );
        if self.no_cache {
            headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        }
        response
    }
}

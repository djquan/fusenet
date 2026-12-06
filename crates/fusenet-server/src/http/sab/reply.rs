//! An answer, as the status, content type, headers and bytes SABnzbd sends, and the one writer
//! of its JSON. An answer is built as JSON, and [`SabAnswer::formatted`] writes it as XML for a
//! request that asked for `output=xml`.

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};
use serde::Serialize;

use super::access::Denial;
use super::error::SabError;
use super::params::{Output, SabParams};
use super::xml;

const JSON: &str = "application/json;charset=UTF-8";
const XML: &str = "text/xml;charset=utf-8";
const HTML: &str = "text/html;charset=utf-8";
const DOWNLOAD: &str = "application/x-download;charset=utf-8";

/// The modes whose `{"status":<bool>}` 4.5.4 writes with `report(keyword="status", ...)`, so that
/// the XML of it is `<status>`. Every other mode that answers it calls `report()`, whose XML is
/// `<result><status>`.
const STATUS_IS_ELEMENT: [&str; 3] = ["change_cat", "change_opts", "change_script"];

/// What a handler sends for a request to `/api`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SabAnswer {
    status: StatusCode,
    content_type: &'static str,
    body: Vec<u8>,
    no_cache: bool,
    /// The file name of an answer that is a download.
    attachment: Option<&'static str>,
}

#[derive(Serialize)]
struct ErrorBody {
    status: bool,
    error: &'static str,
}

#[derive(Serialize)]
struct Valued<'a, T> {
    value: &'a T,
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
                attachment: None,
            },
            Err(_) => Self::internal_error(),
        }
    }

    /// A 500 for a failure the client cannot act on, such as a store that cannot be read.
    pub fn internal_error() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            content_type: JSON,
            body: br#"{"status":false,"error":"internal error"}"#.to_vec(),
            no_cache: true,
            attachment: None,
        }
    }

    /// A 200 that the browser saves under `name`: `showlog` of 4.5.4 answers its text this way, as
    /// `application/x-download` with a `Content-Disposition` that names the file. It is never
    /// JSON, so `output` does not change it, and it is not to be cached.
    pub fn download(name: &'static str, body: Vec<u8>) -> Self {
        Self {
            status: StatusCode::OK,
            content_type: DOWNLOAD,
            body,
            no_cache: true,
            attachment: Some(name),
        }
    }

    pub fn error(error: SabError) -> Self {
        Self::failed(error.text())
    }

    /// `{"status":false,"error":<text>}` for a text of 4.5.4 that is not one of [`SabError`]'s,
    /// such as the ones the notifiers give (`report(error=text)`).
    pub fn failed(text: &'static str) -> Self {
        Self::json(&ErrorBody {
            status: false,
            error: text,
        })
    }

    /// `{"value":<value>}`: what `report(data=value)` writes for a mode whose answer is a value
    /// and not a status.
    pub fn value<T: Serialize>(value: &T) -> Self {
        Self::json(&Valued { value })
    }

    pub fn denied(denial: Denial) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            content_type: HTML,
            body: denial.text().as_bytes().to_vec(),
            no_cache: false,
            attachment: None,
        }
    }

    /// The answer in the output the request asked for: `output=xml` is the XML of the JSON, with the
    /// same status and headers, and any other output is the answer as it is. A refusal is plain
    /// text whatever the output, so it is left alone, and so is an answer that is not JSON.
    pub fn formatted(self, params: &SabParams<'_>) -> Self {
        if params.output() != Output::Xml || self.content_type != JSON {
            return self;
        }
        let status_is_element = STATUS_IS_ELEMENT.contains(&params.mode());
        match xml::from_json(&self.body, status_is_element) {
            Ok(body) => Self {
                content_type: XML,
                body,
                ..self
            },
            Err(_) => Self::internal_error(),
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
        if let Some(name) = self.attachment {
            if let Ok(disposition) =
                HeaderValue::from_str(&format!("attachment;filename=\"{name}\""))
            {
                headers.insert(header::CONTENT_DISPOSITION, disposition);
            }
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        }
        response
    }
}

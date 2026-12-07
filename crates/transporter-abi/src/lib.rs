//! The stable seam between the transporter core and its adapters.
//!
//! This crate deliberately depends only on `std`. HTTP engines, runtimes,
//! CPU pools, caches and log sinks are all hidden behind the small traits
//! defined here so that each implementation can be replaced independently.

#![forbid(unsafe_code)]

use std::fmt;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;

/// Bumped whenever a breaking change is made to the trait or value types.
pub const ABI_VERSION: u32 = 1;

/// A boxed, sendable future used at adapter boundaries.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// HTTP methods supported by transporter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Method {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
    Options,
}

impl Method {
    pub const ALL: [Self; 7] = [
        Self::Get,
        Self::Head,
        Self::Post,
        Self::Put,
        Self::Patch,
        Self::Delete,
        Self::Options,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Options => "OPTIONS",
        }
    }

    /// Parses an HTTP method case-insensitively.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.eq_ignore_ascii_case(b"GET") {
            Some(Self::Get)
        } else if bytes.eq_ignore_ascii_case(b"HEAD") {
            Some(Self::Head)
        } else if bytes.eq_ignore_ascii_case(b"POST") {
            Some(Self::Post)
        } else if bytes.eq_ignore_ascii_case(b"PUT") {
            Some(Self::Put)
        } else if bytes.eq_ignore_ascii_case(b"PATCH") {
            Some(Self::Patch)
        } else if bytes.eq_ignore_ascii_case(b"DELETE") {
            Some(Self::Delete)
        } else if bytes.eq_ignore_ascii_case(b"OPTIONS") {
            Some(Self::Options)
        } else {
            None
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A normalized, buffered request handed from an HTTP adapter to the core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub method: Method,
    /// Percent-decoded, normalized path without the query string.
    pub path: String,
    /// Raw query string without the leading `?`.
    pub query: String,
    /// Header names are lower-cased; duplicates are preserved in order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub peer: Option<SocketAddr>,
    pub trace_id: [u8; 16],
}

impl Request {
    pub fn new(id: u64, method: Method, path: impl Into<String>) -> Self {
        Self {
            id,
            method,
            path: path.into(),
            query: String::new(),
            headers: Vec::new(),
            body: Vec::new(),
            peer: None,
            trace_id: [0; 16],
        }
    }

    /// Returns the first header matching `name`, case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A response produced by the core and written by an HTTP adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn empty(status: u16) -> Self {
        Self::new(status)
    }

    pub fn text(status: u16, body: impl Into<String>) -> Self {
        let mut response = Self::new(status);
        response.body = body.into().into_bytes();
        response.ensure_content_type("text/plain; charset=utf-8");
        response
    }

    pub fn json(status: u16, body: impl Into<Vec<u8>>) -> Self {
        let mut response = Self::new(status);
        response.body = body.into();
        response.ensure_content_type("application/json; charset=utf-8");
        response
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    fn ensure_content_type(&mut self, value: &str) {
        let has_content_type = self
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        if !has_content_type {
            self.headers
                .push(("content-type".to_string(), value.to_string()));
        }
    }
}

impl Default for Response {
    fn default() -> Self {
        Self::new(204)
    }
}

/// Errors an HTTP adapter can report before a request reaches the core.
#[derive(Debug)]
pub enum HttpError {
    Io(io::Error),
    BadRequest(&'static str),
    HeaderTooLarge,
    BodyTooLarge,
    Unsupported(&'static str),
    Timeout,
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "io error: {error}"),
            Self::BadRequest(reason) => write!(f, "bad request: {reason}"),
            Self::HeaderTooLarge => f.write_str("request headers are too large"),
            Self::BodyTooLarge => f.write_str("request body is too large"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
            Self::Timeout => f.write_str("request timed out"),
        }
    }
}

impl std::error::Error for HttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for HttpError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Metadata attached to a request span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanMeta {
    pub trace_id: [u8; 16],
    pub method: Method,
    pub path: String,
    pub started_ms: u64,
}

/// A structured event emitted by the core, free of any logging crate types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    RequestStarted {
        id: u64,
        method: Method,
        path: String,
    },
    RequestFinished {
        id: u64,
        status: u16,
        duration_ms: u64,
    },
    Rejected {
        reason: &'static str,
    },
}

/// Spawns asynchronous work. Adapter: tokio (later: a custom runtime).
pub trait Runtime: Send + Sync + 'static {
    fn spawn(&self, task: BoxFuture<'static, ()>);
    fn spawn_blocking(&self, job: Box<dyn FnOnce() + Send + 'static>);
}

/// Runs CPU-bound work. Adapter: rayon.
pub trait CpuExecutor: Send + Sync + 'static {
    fn submit(&self, job: Box<dyn FnOnce() + Send + 'static>);
}

/// Receives structured events. Adapter: tracing.
pub trait EventSink: Send + Sync + 'static {
    fn event(&self, event: ServerEvent);
}

/// Time source. Implemented for real time and for deterministic tests.
pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
    fn monotonic_ms(&self) -> u64;
}

/// Application handler invoked by an HTTP adapter.
pub trait Handler: Send + Sync + 'static {
    fn handle(&self, request: Request) -> BoxFuture<'static, Response>;
}

/// The HTTP implementation seam. Adapter: hyper (later: a native codec).
pub trait HttpEngine: Send + Sync + 'static {
    type Conn: Send + 'static;

    fn accept<'a>(&'a self) -> BoxFuture<'a, io::Result<Self::Conn>>;
    fn read_request<'a>(
        &'a self,
        conn: &'a mut Self::Conn,
    ) -> BoxFuture<'a, Result<Request, HttpError>>;
    fn write_response<'a>(
        &'a self,
        conn: &'a mut Self::Conn,
        response: Response,
    ) -> BoxFuture<'a, io::Result<()>>;
}

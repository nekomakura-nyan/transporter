//! Core state, routing, and the no-op adapters used to prove the adapter seams.
//!
//! This crate depends only on `transporter-abi`. Tokio, hyper, rayon, moka,
//! flume, tracing and napi are intentionally absent here; they live in
//! separate adapter crates from M2 onward.

#![forbid(unsafe_code)]

pub mod router;

pub use router::{MatchResult, RouteError, RouteMatch, Router};
pub use transporter_abi as abi;

use std::io;
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use abi::{
    BoxFuture, Clock, CpuExecutor, EventSink, HttpEngine, HttpError, Request, Response, Runtime,
    ServerEvent,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const ABI_VERSION: u32 = abi::ABI_VERSION;

/// Human-readable core banner used by the N-API smoke test.
pub fn describe() -> String {
    format!("transporter-core {VERSION} (abi {ABI_VERSION})")
}

/// A runtime that accepts and drops tasks. Useful for wiring and tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullRuntime;

impl Runtime for NullRuntime {
    fn spawn(&self, task: BoxFuture<'static, ()>) {
        drop(task);
    }

    fn spawn_blocking(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        drop(job);
    }
}

/// Runs CPU work on the calling thread. Selected only when no pool is needed.
#[derive(Clone, Copy, Debug, Default)]
pub struct InlineCpuExecutor;

impl CpuExecutor for InlineCpuExecutor {
    fn submit(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        job();
    }
}

/// Discards every structured event.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullEventSink;

impl EventSink for NullEventSink {
    fn event(&self, _event: ServerEvent) {}
}

/// Wall-clock and monotonic time backed by `std`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

static MONOTONIC_START: OnceLock<Instant> = OnceLock::new();

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    fn monotonic_ms(&self) -> u64 {
        MONOTONIC_START
            .get_or_init(Instant::now)
            .elapsed()
            .as_millis() as u64
    }
}

/// Placeholder connection for [`NullHttpEngine`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NullConn;

/// An HTTP engine that reports itself as unavailable.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullHttpEngine;

impl HttpEngine for NullHttpEngine {
    type Conn = NullConn;

    fn accept<'a>(&'a self) -> BoxFuture<'a, io::Result<Self::Conn>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no HTTP engine configured",
            ))
        })
    }

    fn read_request<'a>(
        &'a self,
        _conn: &'a mut Self::Conn,
    ) -> BoxFuture<'a, Result<Request, HttpError>> {
        Box::pin(async { Err(HttpError::Unsupported("no HTTP engine configured")) })
    }

    fn write_response<'a>(
        &'a self,
        _conn: &'a mut Self::Conn,
        _response: Response,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no HTTP engine configured",
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::{HttpError, Method};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn methods_parse_case_insensitively() {
        assert_eq!(Method::from_bytes(b"get"), Some(Method::Get));
        assert_eq!(Method::from_bytes(b"PaTcH"), Some(Method::Patch));
        assert_eq!(Method::from_bytes(b"TRACE"), None);
        assert_eq!(Method::Get.as_str(), "GET");
    }

    #[test]
    fn text_response_sets_content_type_once() {
        let response = Response::text(200, "hello");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello");
        assert_eq!(
            response
                .headers
                .iter()
                .filter(|(name, _)| name == "content-type")
                .count(),
            1
        );
    }

    #[test]
    fn null_runtime_accepts_tasks() {
        let runtime = NullRuntime;
        runtime.spawn(Box::pin(async {}));
        runtime.spawn_blocking(Box::new(|| {}));
    }

    #[test]
    fn inline_executor_runs_jobs() {
        let counter = Arc::new(AtomicUsize::new(0));
        let job_counter = Arc::clone(&counter);
        InlineCpuExecutor.submit(Box::new(move || {
            job_counter.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn clock_is_non_decreasing() {
        let clock = SystemClock;
        let first = clock.monotonic_ms();
        let second = clock.monotonic_ms();
        assert!(second >= first);
        assert!(clock.now_ms() > 0);
    }

    #[test]
    fn null_engine_reports_unsupported() {
        let engine = NullHttpEngine;
        let mut conn = NullConn;
        let error = block_on(engine.read_request(&mut conn)).unwrap_err();
        assert!(matches!(error, HttpError::Unsupported(_)));
    }

    /// `NullHttpEngine` resolves immediately, so a no-op waker is enough.
    fn block_on<T>(future: BoxFuture<'_, T>) -> T {
        use std::task::{Context, Poll, Waker};

        let waker = Waker::noop();
        let mut context = Context::from_waker(waker);
        let mut future = future;
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(value) => return value,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }
}

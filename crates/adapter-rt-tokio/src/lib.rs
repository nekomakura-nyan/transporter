//! Tokio implementation of the `transporter-abi::Runtime` seam.

#![forbid(unsafe_code)]

use std::future::Future;
use std::io;

use tokio::runtime::{Builder, Handle, Runtime as TokioRuntimeInner};
use transporter_abi::{BoxFuture, Runtime};

/// Owns a multi-threaded Tokio runtime and exposes its handle.
pub struct TokioRuntime {
    _runtime: TokioRuntimeInner,
    handle: Handle,
}

impl TokioRuntime {
    pub fn new() -> io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .enable_all()
            .thread_name("transporter-tokio")
            .build()?;
        let handle = runtime.handle().clone();
        Ok(Self {
            _runtime: runtime,
            handle,
        })
    }

    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    pub fn block_on<F, R>(&self, future: F) -> R
    where
        F: Future<Output = R>,
    {
        self.handle.block_on(future)
    }
}

impl Runtime for TokioRuntime {
    fn spawn(&self, task: BoxFuture<'static, ()>) {
        self.handle.spawn(task);
    }

    fn spawn_blocking(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        self.handle.spawn_blocking(job);
    }
}

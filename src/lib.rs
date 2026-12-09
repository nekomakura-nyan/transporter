//! N-API bindings for `web-transporter`.

#![deny(clippy::all)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::thread;

use adapter_http_hyper::HyperServer;
use adapter_rt_tokio::TokioRuntime;
use flume::bounded;
use napi::bindgen_prelude::{Buffer, Env, Function, FunctionRef};
use napi::threadsafe_function::ThreadsafeFunction;
use napi::threadsafe_function::ThreadsafeFunctionCallMode;
use napi::{Error, Result};
use napi_derive::napi;
use transporter_abi::{Handler, Method, Request as AbiRequest, Response as AbiResponse};
use transporter_core::describe as core_describe;
use transporter_core::router::{MatchResult, Router};

// --------------------------------------------------------------------------- //
// Free functions
// --------------------------------------------------------------------------- //

#[napi]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[napi(js_name = "abiVersion")]
pub fn abi_version() -> u32 {
    transporter_core::ABI_VERSION
}

#[napi]
pub fn describe() -> String {
    core_describe()
}

#[napi(js_name = "nativeTarget")]
pub fn native_target() -> String {
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

#[napi]
pub fn hello(name: Option<String>) -> String {
    match name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => format!("Hello, {name}!"),
        _ => "Hello, world!".to_string(),
    }
}

// --------------------------------------------------------------------------- //
// Native router
// --------------------------------------------------------------------------- //

#[derive(Clone)]
#[napi]
pub struct NativeRouter {
    inner: Arc<Mutex<Router>>,
}

#[napi]
impl NativeRouter {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Router::new())),
        }
    }

    #[napi]
    pub fn is_empty(&self) -> bool {
        self.inner.lock().unwrap().is_empty()
    }

    #[napi]
    pub fn add(&self, method: String, pattern: String, handler_id: u32) -> u32 {
        let method = Method::from_bytes(method.as_bytes()).unwrap_or(Method::Get);
        self.inner
            .lock()
            .unwrap()
            .add(method, &pattern, handler_id)
            .unwrap_or(0)
    }

    #[napi]
    pub fn len(&self) -> u32 {
        self.inner.lock().unwrap().len() as u32
    }
}

type StartupResult = std::result::Result<(), String>;

impl Default for NativeRouter {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
#[napi(object)]
pub struct ServerOptions {
    pub port: Option<u16>,
    pub host: Option<String>,
    pub max_body_bytes: Option<u32>,
    pub handler_timeout_ms: Option<u32>,
    pub max_in_flight: Option<u32>,
}

#[derive(Clone, serde::Serialize)]
#[napi(object)]
pub struct JsHeader {
    pub name: String,
    pub value: String,
}

#[napi(object)]
pub struct DispatchArg {
    pub request_id: i64,
    pub handler_id: u32,
    pub method: String,
    pub path: String,
    pub params: HashMap<String, String>,
    pub query: String,
    pub headers: Vec<JsHeader>,
    pub body: Buffer,
    pub trace_id: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DispatchPayload {
    request_id: i64,
    handler_id: u32,
    method: String,
    path: String,
    params: HashMap<String, String>,
    query: String,
    headers: Vec<JsHeader>,
    body: Vec<u8>,
    trace_id: String,
}
#[derive(Clone)]
struct ResponseSpec {
    status: u16,
    headers: Vec<JsHeader>,
    body: Vec<u8>,
}

#[derive(Clone)]
struct ServerInner {
    options: ServerOptions,
    router: Arc<Mutex<Router>>,
    pending: Arc<Mutex<HashMap<i64, flume::Sender<ResponseSpec>>>>,
    dispatch: Arc<ThreadsafeFunction<String, ()>>,
    #[allow(dead_code)]
    dispatch_ref: Arc<Mutex<Option<FunctionRef<String, ()>>>>,
    shutdown_tx: Arc<Mutex<Option<flume::Sender<()>>>>,
    startup_tx: Arc<Mutex<Option<flume::Sender<StartupResult>>>>,
    startup_rx: Arc<Mutex<Option<flume::Receiver<StartupResult>>>>,
    thread: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    bound_port: Arc<std::sync::atomic::AtomicU16>,
}

#[derive(Clone)]
#[napi]
pub struct NativeServer {
    inner: Arc<ServerInner>,
}

#[derive(Clone)]
struct JsHandler {
    server: Arc<ServerInner>,
}

impl Handler for JsHandler {
    fn handle(&self, request: AbiRequest) -> transporter_abi::BoxFuture<'static, AbiResponse> {
        let server = self.server.clone();
        Box::pin(async move {
            let method = request.method;
            let path = request.path.clone();
            let matched = server.router.lock().unwrap().match_request(method, &path);

            match matched {
                MatchResult::Found(route) => {
                    let params = route.params.into_iter().collect::<HashMap<_, _>>();
                    let arg = DispatchArg {
                        request_id: request.id as i64,
                        handler_id: route.handler_id,
                        method: method.to_string(),
                        path: request.path.clone(),
                        params,
                        query: request.query.clone(),
                        headers: request
                            .headers
                            .into_iter()
                            .map(|(name, value)| JsHeader { name, value })
                            .collect(),
                        body: Buffer::from(request.body),
                        trace_id: hex_trace_id(request.trace_id),
                    };

                    let payload = DispatchPayload {
                        request_id: arg.request_id,
                        handler_id: arg.handler_id,
                        method: arg.method.clone(),
                        path: arg.path.clone(),
                        params: arg.params.clone(),
                        query: arg.query.clone(),
                        headers: arg.headers.clone(),
                        body: arg.body.as_ref().to_vec(),
                        trace_id: arg.trace_id.clone(),
                    };
                    let payload =
                        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());

                    let (tx, rx) = bounded(1);
                    server.pending.lock().unwrap().insert(request.id as i64, tx);

                    let timeout_ms =
                        server.options.handler_timeout_ms.unwrap_or(60_000).max(1) as u64;
                    let pending_for_timeout = server.pending.clone();
                    let request_id_for_timeout = request.id as i64;
                    thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(timeout_ms));
                        if let Some(sender) = pending_for_timeout
                            .lock()
                            .unwrap()
                            .remove(&request_id_for_timeout)
                        {
                            let _ = sender.send(ResponseSpec {
                                status: 504,
                                headers: Vec::new(),
                                body: b"handler timed out".to_vec(),
                            });
                        }
                    });

                    if server
                        .dispatch
                        .call(Ok(payload), ThreadsafeFunctionCallMode::NonBlocking)
                        != napi::Status::Ok
                    {
                        server.pending.lock().unwrap().remove(&(request.id as i64));
                        return AbiResponse::text(500, "dispatch failed");
                    }

                    match rx.recv_async().await {
                        Ok(spec) => AbiResponse {
                            status: spec.status,
                            headers: spec
                                .headers
                                .into_iter()
                                .map(|header| (header.name, header.value))
                                .collect(),
                            body: spec.body,
                        },
                        Err(_) => {
                            server.pending.lock().unwrap().remove(&(request.id as i64));
                            AbiResponse::text(500, "response channel closed")
                        }
                    }
                }
                MatchResult::MethodNotAllowed { allow } => {
                    let allow = allow
                        .into_iter()
                        .map(|method| method.to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    AbiResponse::text(405, "Method Not Allowed").with_header("allow", allow)
                }
                MatchResult::NotFound => AbiResponse::text(404, "Not Found"),
                MatchResult::BadPath(reason) => AbiResponse::text(400, reason.to_string()),
            }
        })
    }
}

fn hex_trace_id(trace_id: [u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(32);
    for byte in trace_id {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

#[napi]
impl NativeServer {
    #[napi(constructor)]
    pub fn new(
        env: Env,
        options: ServerOptions,
        router: &NativeRouter,
        dispatch: Function<String, ()>,
    ) -> Result<Self> {
        let func_ref = dispatch.create_ref()?;
        let borrowed = func_ref.borrow_back(&env)?;
        let mut tsfn = borrowed
            .build_threadsafe_function::<String>()
            .callee_handled::<true>()
            .build_callback(|ctx| Ok(ctx.value))?;
        #[allow(deprecated)]
        tsfn.unref(&env)?;
        let tsfn = Arc::new(tsfn);

        let (shutdown_tx, _shutdown_rx) = bounded(1);
        let (startup_tx, startup_rx) = bounded(1);
        let inner = Arc::new(ServerInner {
            options,
            router: router.inner.clone(),
            pending: Arc::new(Mutex::new(std::collections::HashMap::new())),
            dispatch: tsfn,
            dispatch_ref: Arc::new(Mutex::new(Some(func_ref))),
            shutdown_tx: Arc::new(Mutex::new(Some(shutdown_tx))),
            startup_tx: Arc::new(Mutex::new(Some(startup_tx))),
            startup_rx: Arc::new(Mutex::new(Some(startup_rx))),
            thread: Arc::new(Mutex::new(None)),
            bound_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
        });

        Ok(Self { inner })
    }

    #[napi]
    pub async fn listen(&self) -> Result<()> {
        let inner = self.inner.clone();
        let handle = thread::spawn(move || {
            let _ = inner.run();
        });
        *self.inner.thread.lock().unwrap() = Some(handle);

        let rx = self
            .inner
            .startup_rx
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| Error::from_reason("server already started"))?;
        let recv_result = rx.recv_async().await;
        let startup = match recv_result {
            Ok(value) => value,
            Err(_) => return Err(napi::Error::from_reason("server thread exited")),
        };
        match startup {
            Ok(()) => Ok(()),
            Err(message) => Err(napi::Error::from_reason(message)),
        }
    }

    #[napi]
    pub async fn close(&self) -> Result<()> {
        let inner = self.inner.clone();
        let (tx, rx) = bounded(1);

        thread::spawn(move || {
            if let Some(sender) = inner.shutdown_tx.lock().unwrap().take() {
                let _ = sender.send(());
            }
            if let Some(handle) = inner.thread.lock().unwrap().take() {
                let _ = handle.join();
            }
            let _ = tx.send(());
        });

        rx.recv_async()
            .await
            .map_err(|_| Error::from_reason("close thread exited"))?;
        Ok(())
    }

    #[napi(getter)]
    pub fn port(&self) -> u16 {
        self.inner
            .bound_port
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    #[napi]
    pub fn respond(&self, request_id: i64, status: u16, headers: Vec<JsHeader>, body: Buffer) {
        if let Some(sender) = self.inner.pending.lock().unwrap().remove(&request_id) {
            let _ = sender.send(ResponseSpec {
                status,
                headers,
                body: body.to_vec(),
            });
        }
    }
}

impl ServerInner {
    fn run(&self) -> std::io::Result<()> {
        let (shutdown_tx, shutdown_rx) = bounded::<()>(1);
        *self.shutdown_tx.lock().unwrap() = Some(shutdown_tx);

        let runtime = match TokioRuntime::new() {
            Ok(runtime) => runtime,
            Err(error) => {
                if let Some(tx) = self.startup_tx.lock().unwrap().take() {
                    let _ = tx.send(Err(error.to_string()));
                }
                return Err(error);
            }
        };

        let host = self
            .options
            .host
            .clone()
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let port = self.options.port.unwrap_or(4040);
        let addr: SocketAddr = format!("{host}:{port}").parse().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid host or port")
        })?;

        let handler = JsHandler {
            server: Arc::new(self.clone()),
        };
        let server = match runtime.block_on(HyperServer::bind(addr, handler)) {
            Ok(server) => server,
            Err(error) => {
                if let Some(tx) = self.startup_tx.lock().unwrap().take() {
                    let _ = tx.send(Err(error.to_string()));
                }
                return Err(error);
            }
        };
        self.bound_port.store(
            server.local_addr()?.port(),
            std::sync::atomic::Ordering::Relaxed,
        );

        if let Some(tx) = self.startup_tx.lock().unwrap().take() {
            let _ = tx.send(Ok(()));
        }

        runtime.block_on(server.serve_until_shutdown(async move {
            let _ = shutdown_rx.recv_async().await;
        }))
    }
}

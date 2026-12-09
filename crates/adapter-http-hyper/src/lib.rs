#![forbid(unsafe_code)]

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderName, HeaderValue, StatusCode};
use http_body_util::BodyExt;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response as HyperResponse};
use hyper_util::rt::TokioIo;
use hyper_util::server::conn::auto;
use tokio::net::TcpListener;
use transporter_abi::{Handler, Method, Request as AbiRequest, Response as AbiResponse};

pub struct HyperServer<H> {
    handler: Arc<H>,
    listener: TcpListener,
}

impl<H> HyperServer<H>
where
    H: Handler + Clone + Send + Sync + 'static,
{
    pub async fn bind(addr: SocketAddr, handler: H) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        Ok(Self {
            handler: Arc::new(handler),
            listener,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub async fn serve_until_shutdown<F>(self, shutdown: F) -> io::Result<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let local = self.listener.local_addr()?;
        println!("transporter: listening on http://{local}");

        let listener = self.listener;
        let handler = self.handler;
        let mut shutdown = Box::pin(shutdown);
        loop {
            tokio::select! {
                biased;
                _ = &mut shutdown => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, peer)) => {
                            let io = TokioIo::new(stream);
                            let handler = handler.clone();
                            tokio::spawn(async move {
                                let service = service_fn(move |req: Request<Incoming>| {
                                    let handler = handler.clone();
                                    async move { handle_request(handler, req, peer).await }
                                });
                                if let Err(error) = auto::Builder::new(tokio::runtime::Handle::current())
                                    .serve_connection(io, service)
                                    .await
                                {
                                    eprintln!("transporter: connection error: {error}");
                                }
                            });
                        }
                        Err(error) => eprintln!("transporter: accept error: {error}"),
                    }
                }
            }
        }

        Ok(())
    }
}

static REQUEST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

async fn handle_request<H>(
    handler: Arc<H>,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Result<HyperResponse<Full<Bytes>>, hyper::Error>
where
    H: Handler + Send + Sync + 'static,
{
    let id = REQUEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let abi_request = match convert_request(id, request, peer).await {
        Ok(request) => request,
        Err(message) => return Ok(error_response(400, message)),
    };

    let abi_response = handler.handle(abi_request).await;
    Ok(convert_response(abi_response))
}

async fn convert_request(
    id: u64,
    request: Request<Incoming>,
    peer: SocketAddr,
) -> Result<AbiRequest, String> {
    let method = Method::from_bytes(request.method().as_str().as_bytes()).unwrap_or(Method::Get);
    let uri = request.uri();
    let path = uri.path().to_string();
    let query = uri.query().unwrap_or("").to_string();

    let headers = request
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_ascii_lowercase(),
                value.to_str().unwrap_or("").to_string(),
            )
        })
        .collect();

    let body = request
        .into_body()
        .collect()
        .await
        .map_err(|error| error.to_string())?
        .to_bytes();

    if body.len() > 1_048_576 {
        return Err("request body too large".to_string());
    }

    let mut request = AbiRequest::new(id, method, path);
    request.query = query;
    request.headers = headers;
    request.body = body.to_vec();
    request.peer = Some(peer);
    Ok(request)
}

fn convert_response(response: AbiResponse) -> HyperResponse<Full<Bytes>> {
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut builder = HyperResponse::builder().status(status);
    for (name, value) in response.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_lowercase(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            builder = builder.header(name, value);
        }
    }

    builder
        .body(Full::new(Bytes::from(response.body)))
        .unwrap_or_else(|_| {
            HyperResponse::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .body(Full::new(Bytes::from_static(b"invalid response")))
                .expect("fallback response is valid")
        })
}

fn error_response(status: u16, message: String) -> HyperResponse<Full<Bytes>> {
    convert_response(AbiResponse::text(status, message))
}

use std::io;

use adapter_http_hyper::HyperServer;
use adapter_rt_tokio::TokioRuntime;
use tokio::signal;
use transporter_abi::{BoxFuture, Handler, Request, Response};

#[derive(Clone)]
struct HelloHandler;

impl Handler for HelloHandler {
    fn handle(&self, _request: Request) -> BoxFuture<'static, Response> {
        Box::pin(async { Response::text(200, "Hello, world!\n") })
    }
}

fn main() -> io::Result<()> {
    let runtime = TokioRuntime::new()?;
    let addr = "0.0.0.0:4040".parse().expect("valid socket address");
    let server = runtime.block_on(HyperServer::bind(addr, HelloHandler))?;
    println!("transporter-server listening on http://0.0.0.0:4040");
    runtime.block_on(server.serve_until_shutdown(async {
        let _ = signal::ctrl_c().await;
    }))
}

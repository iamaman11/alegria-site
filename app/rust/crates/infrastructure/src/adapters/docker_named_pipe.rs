use std::{error::Error, io};

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{header, Request};
use hyper_util::rt::TokioIo;
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::time::{sleep, Duration};

const PIPE: &str = r"\\.\pipe\dockerDesktopLinuxEngine";
const MAX_REPLY_BYTES: usize = 1024 * 1024;

pub enum Method {
    Get,
    Post,
    Delete,
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub enum TransportError {
    Pipe(io::Error),
    Http(Option<i32>),
    ResponseTooLarge,
}

struct Connection(tokio::task::JoinHandle<Result<(), hyper::Error>>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn request(
    method: Method,
    path: &str,
    body: Vec<u8>,
) -> Result<Response, TransportError> {
    let pipe = loop {
        match ClientOptions::new().open(PIPE) {
            Ok(pipe) => break pipe,
            Err(error) if error.raw_os_error() == Some(231) => {
                // ERROR_PIPE_BUSY; the caller's deadline bounds this wait.
                sleep(Duration::from_millis(25)).await;
            }
            Err(error) => return Err(TransportError::Pipe(error)),
        }
    };
    let (mut sender, connection) = http1::handshake(TokioIo::new(pipe))
        .await
        .map_err(http_error)?;
    let _connection = Connection(tokio::spawn(connection));
    let method = match method {
        Method::Get => hyper::Method::GET,
        Method::Post => hyper::Method::POST,
        Method::Delete => hyper::Method::DELETE,
    };
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "docker")
        .header(header::CONNECTION, "close");
    if !body.is_empty() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    let request = request
        .body(Full::new(Bytes::from(body)))
        .map_err(|_| TransportError::Http(None))?;
    let response = sender.send_request(request).await.map_err(http_error)?;
    let status = response.status().as_u16();
    let mut buffer = Vec::new();
    let mut body = response.into_body();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(http_error)?;
        if let Some(chunk) = frame.data_ref() {
            if buffer.len() + chunk.len() > MAX_REPLY_BYTES {
                return Err(TransportError::ResponseTooLarge);
            }
            buffer.extend_from_slice(chunk);
        }
    }
    Ok(Response {
        status,
        body: buffer,
    })
}

fn http_error(error: hyper::Error) -> TransportError {
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(error) = cause.downcast_ref::<io::Error>() {
            return TransportError::Http(error.raw_os_error());
        }
        source = cause.source();
    }
    TransportError::Http(None)
}

//! The client side of the socket.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use etymon_transport::frame;
use etymon_transport::{Request, Response};

use crate::Error;

/// Sends one request and reads one response.
pub fn call(socket: &Path, request: &Request) -> Result<Response, Error> {
    send(socket, request)
}

/// Pings a daemon, giving up after `timeout`.
///
/// A health check may not hang on a socket left behind by a stopped process, so
/// the timeout belongs here rather than in every caller.
pub fn ping(socket: &Path, timeout: Duration) -> Result<Response, Error> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let payload = Request::Ping.encode()?;
    frame::write_frame(&mut stream, &payload)?;

    let mut reader = BufReader::new(stream);
    let bytes = frame::read_frame_limit(&mut reader, frame::limit_from_env()?)?;
    Ok(Response::decode(&bytes)?)
}

/// Sends one request wrapped in a short-lived bearer token.
pub fn call_authenticated(
    socket: &Path,
    token: &str,
    request: &Request,
) -> Result<Response, Error> {
    send(
        socket,
        &Request::Authenticated {
            token: token.to_string(),
            request: Box::new(request.clone()),
        },
    )
}

fn send(socket: &Path, request: &Request) -> Result<Response, Error> {
    let mut stream = UnixStream::connect(socket)?;
    let payload = request.encode()?;
    frame::write_frame(&mut stream, &payload)?;

    let mut reader = BufReader::new(stream);
    let bytes = frame::read_frame_limit(&mut reader, frame::limit_from_env()?)?;
    Ok(Response::decode(&bytes)?)
}

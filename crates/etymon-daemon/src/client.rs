//! The client side of the socket.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::Path;

use etymon_transport::frame;
use etymon_transport::{Request, Response};

use crate::Error;

/// Sends one request and reads one response.
pub fn call(socket: &Path, request: &Request) -> Result<Response, Error> {
    send(socket, request)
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

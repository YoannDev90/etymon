//! The client side of the socket.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::Path;

use etymon_transport::frame;
use etymon_transport::{Request, Response};

use crate::Error;

/// Sends one request and reads one response.
pub fn call(socket: &Path, request: &Request) -> Result<Response, Error> {
    let mut stream = UnixStream::connect(socket)?;
    let payload = request.encode()?;
    frame::write_frame(&mut stream, &payload)?;

    let mut reader = BufReader::new(stream);
    let bytes = frame::read_frame(&mut reader)?;
    Ok(Response::decode(&bytes)?)
}

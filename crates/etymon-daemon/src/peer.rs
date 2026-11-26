//! Unix peer credentials.

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

/// Returns the uid the kernel recorded for the process at the other end.
#[cfg(target_os = "linux")]
pub(crate) fn uid(stream: &UnixStream) -> io::Result<u32> {
    // SAFETY: `getsockopt` writes a `ucred` into the provided buffer and updates
    // the length. The buffer is a valid `MaybeUninit<ucred>` for the duration of
    // the call and the file descriptor is owned by `stream`.
    #[allow(unsafe_code)]
    unsafe {
        let mut credentials = MaybeUninit::<libc::ucred>::zeroed();
        let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let result = libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            credentials.as_mut_ptr().cast(),
            &mut length,
        );
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        if length as usize != std::mem::size_of::<libc::ucred>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "peer credentials have an unexpected size",
            ));
        }
        Ok(credentials.assume_init().uid)
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn uid(_stream: &UnixStream) -> io::Result<u32> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "peer credentials are not available on this platform",
    ))
}

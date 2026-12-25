//! TRUEOS Blueprints use structured native status codes rather than POSIX errno.

use crate::Errno;

pub const STRERROR_NAME: &str = "trueos-status";

pub fn errno() -> Errno {
    Errno(0)
}

pub fn set_errno(_: Errno) {}

pub fn with_description<F, T>(err: Errno, callback: F) -> T
where
    F: FnOnce(Result<&str, Errno>) -> T,
{
    if err.0 == 0 {
        callback(Ok("operation successful"))
    } else {
        callback(Err(err))
    }
}

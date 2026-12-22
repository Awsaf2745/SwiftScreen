//! What both halves need to talk to C.
use std::ffi::{c_char, CStr};

#[repr(C)]
pub struct Opaque {
    _private: [u8; 0],
}

/// Calls something that returns NULL when it fails and writes down why.
pub fn with_error<T>(f: impl FnOnce(*mut c_char, usize) -> *mut T) -> Result<*mut T, String> {
    let mut e = [0u8; 256];
    let p = f(e.as_mut_ptr() as _, e.len());
    if p.is_null() {
        return Err(CStr::from_bytes_until_nul(&e).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    }
    Ok(p)
}

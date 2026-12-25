use std::borrow::Cow;
use std::ffi::CStr;
use std::os::raw::c_char;

use crate::errors::{Error, Result};

macro_rules! rime_api_call {
    ($api:expr, $f:ident $(, $arg:expr)* $(,)?) => {
        $api.$f.expect(concat!("validated librime API: ", stringify!($f)))($($arg),*)
    };
}

pub(crate) use rime_api_call;

// librime uses filesystem::path::string() here. Preserve Unix path bytes
// exactly. Elsewhere, never construct a file name with replacement characters.
pub(crate) fn native_path(path: &CStr, operation: &'static str) -> Result<std::path::PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let _ = operation;
        Ok(std::ffi::OsStr::from_bytes(path.to_bytes()).into())
    }
    #[cfg(not(unix))]
    {
        path.to_str()
            .map(std::path::PathBuf::from)
            .map_err(|source| Error::InvalidNativePath { operation, source })
    }
}

// librime's strncpy-style getters report presence even when the terminator
// didn't fit. Decode only after a complete read so a split UTF-8 sequence
// at the buffer boundary never looks like invalid input.
pub(crate) fn read_native_string(
    mut read: impl FnMut(&mut [u8]) -> Result<bool>,
    too_long: Error,
    invalid_utf8: impl FnOnce(std::string::FromUtf8Error) -> Error,
) -> Result<Option<String>> {
    const MAX_SIZE: usize = 16 * 1024 * 1024;
    let mut buffer = vec![0; 256];
    loop {
        if !read(&mut buffer)? {
            return Ok(None);
        }
        if let Some(end) = buffer.iter().position(|&byte| byte == 0) {
            buffer.truncate(end);
            return String::from_utf8(buffer).map(Some).map_err(invalid_utf8);
        }
        if buffer.len() == MAX_SIZE {
            return Err(too_long);
        }
        buffer.resize((buffer.len() * 2).min(MAX_SIZE), 0);
    }
}

// SAFETY: ptr must be null or point to a NUL-terminated string readable and
// immutable for the borrow of owner.
pub(crate) unsafe fn native_cstr(_owner: &impl Sized, ptr: *const c_char) -> Option<&CStr> {
    if ptr.is_null() {
        None
    } else {
        // SAFETY: the caller guarantees a readable terminated string for the
        // owner's borrow, and the null case was handled above.
        Some(unsafe { CStr::from_ptr(ptr) })
    }
}

// SAFETY: same requirements as native_cstr.
pub(crate) unsafe fn native_text(owner: &impl Sized, ptr: *const c_char) -> Option<Cow<'_, str>> {
    // SAFETY: this helper requires exactly the same contract as native_cstr.
    unsafe { native_cstr(owner, ptr) }.map(CStr::to_string_lossy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_paths_never_substitute_replacement_characters() {
        let path = native_path(c"bad\xff", "test");
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert_eq!(path.unwrap().as_os_str().as_bytes(), b"bad\xff");
        }
        #[cfg(not(unix))]
        assert!(matches!(
            path,
            Err(Error::InvalidNativePath {
                operation: "test",
                ..
            })
        ));
    }

    #[test]
    fn unterminated_native_string_stops_at_the_read_limit() {
        let result = read_native_string(
            |buffer| {
                buffer.fill(b'a');
                Ok(true)
            },
            Error::SchemaIdTooLong,
            |error| Error::InvalidSchemaId(error.utf8_error()),
        );
        assert!(matches!(result, Err(Error::SchemaIdTooLong)));
    }

    #[test]
    fn native_text_handles_null_and_invalid_utf8() {
        let text = c"invalid: \xff";
        // SAFETY: the C string outlives the result, and null is explicitly permitted.
        let (decoded, absent) = unsafe {
            (
                native_text(&text, text.as_ptr()),
                native_text(&text, std::ptr::null()),
            )
        };
        assert_eq!(decoded.unwrap(), "invalid: \u{fffd}");
        assert!(absent.is_none());
    }
}

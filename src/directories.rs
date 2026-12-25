use std::ffi::{CStr, c_char};
use std::path::PathBuf;

use librime_sys::RimeApi;

use crate::errors::{Error, Result};

/// Owned data paths reported by the active librime configuration. The paths
/// may be relative and the directories need not exist. Unix paths preserve
/// native bytes. On Windows use a UTF-8 process code page for non-ASCII
/// paths. The SDK converts paths to narrow strings before returning them,
/// so a legacy code page can fail inside native code or return ambiguous
/// bytes. Rust rejects invalid UTF-8 on Windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataDirectories {
    /// Shared source files.
    pub shared: PathBuf,
    /// User-specific files.
    pub user: PathBuf,
    /// Prebuilt shared resources.
    pub prebuilt: PathBuf,
    /// Output of local deployment.
    pub staging: PathBuf,
}

impl DataDirectories {
    pub(crate) fn read(api: &RimeApi) -> Result<Self> {
        Ok(Self {
            shared: directory(api.get_shared_data_dir_s, "get_shared_data_dir_s")?,
            user: directory(api.get_user_data_dir_s, "get_user_data_dir_s")?,
            prebuilt: directory(api.get_prebuilt_data_dir_s, "get_prebuilt_data_dir_s")?,
            staging: directory(api.get_staging_dir_s, "get_staging_dir_s")?,
        })
    }
}

pub(crate) fn directory(
    getter: Option<unsafe extern "C" fn(*mut c_char, usize)>,
    name: &'static str,
) -> Result<PathBuf> {
    let get = getter.ok_or(Error::MissingApi(name))?;
    read_directory(get, Error::InvalidDirectory(name), |path| {
        crate::ffi::native_path(path, name)
    })
}

pub(crate) fn read_directory(
    get: unsafe extern "C" fn(*mut c_char, usize),
    invalid: Error,
    decode: impl FnOnce(&CStr) -> Result<PathBuf>,
) -> Result<PathBuf> {
    // The native getters use strncpy and return no length. Retry until the
    // terminator fits, bounded at 128 KiB including the terminator.
    for size in [1024, 4096, 16_384, 131_072] {
        let mut buf = vec![0; size];
        // SAFETY: internal callers pass a checked directory getter from a
        // live runtime. The buffer is writable for the supplied byte count.
        unsafe { get(buf.as_mut_ptr().cast(), buf.len()) };
        if let Ok(path) = CStr::from_bytes_until_nul(&buf) {
            if path.is_empty() {
                break;
            }
            return decode(path);
        }
    }
    Err(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn long_path(out: *mut c_char, size: usize) {
        // SAFETY: the test reader provides size writable bytes. The buffer
        // starts zeroed so a terminator fits only after the first retry.
        unsafe { out.write_bytes(b'x', size.min(1024)) };
    }

    unsafe extern "C" fn truncated(out: *mut c_char, size: usize) {
        // SAFETY: the test reader supplies exactly this many writable bytes.
        unsafe { out.write_bytes(b'x', size) };
    }

    unsafe extern "C" fn empty(_: *mut c_char, _: usize) {}

    #[test]
    fn reads_only_complete_nonempty_directories() {
        assert_eq!(
            directory(Some(long_path), "test").unwrap(),
            PathBuf::from("x".repeat(1024))
        );
        assert!(matches!(
            directory(Some(empty), "test"),
            Err(Error::InvalidDirectory("test"))
        ));
        assert!(matches!(
            directory(Some(truncated), "test"),
            Err(Error::InvalidDirectory("test"))
        ));
        assert!(matches!(
            directory(None, "test"),
            Err(Error::MissingApi("test"))
        ));
    }
}

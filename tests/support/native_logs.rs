use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Write;
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard};

use librime_sys::{RimeLogLevel, RimeLogLevel_RIME_LOG_FATAL, RimeSetLogHandler};

const MAX_RECORDS: usize = 256;
static CAPTURE: Mutex<()> = Mutex::new(());
static RECORDS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

pub(crate) struct NativeLogCapture {
    _capture: MutexGuard<'static, ()>,
}

impl NativeLogCapture {
    pub(crate) fn start() -> Self {
        let capture = CAPTURE.lock().unwrap_or_else(|error| error.into_inner());
        RECORDS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        // SAFETY: the callback uses only static state and does not use user_data.
        // Test binaries do not install any other native log handlers.
        unsafe { RimeSetLogHandler(Some(collect_record), null_mut()) };
        Self { _capture: capture }
    }
}

impl Drop for NativeLogCapture {
    fn drop(&mut self) {
        // SAFETY: this guard is the sole owner of the test log handler. The
        // engine is dropped first by the test; the callback uses static state.
        unsafe { RimeSetLogHandler(None, null_mut()) };
        let records =
            std::mem::take(&mut *RECORDS.lock().unwrap_or_else(|error| error.into_inner()));
        if !records.is_empty() {
            // Print from the Rust test thread so libtest can capture the batch.
            eprintln!("librime native logs (last {MAX_RECORDS} records):");
            for record in records {
                eprintln!("{record}");
            }
        }
    }
}

extern "C" fn collect_record(
    _user_data: *mut c_void,
    level: RimeLogLevel,
    file: *const c_char,
    line: c_int,
    message: *const c_char,
) {
    if file.is_null() || message.is_null() {
        return;
    }
    // SAFETY: the native log callback supplies NUL-terminated buffers that
    // remain readable for this invocation. We store only an owned copy.
    let (file, message) = unsafe { (CStr::from_ptr(file), CStr::from_ptr(message)) };
    let record = format!(
        "[{level}] {}:{line}: {}",
        file.to_string_lossy(),
        message.to_string_lossy()
    );
    if level == RimeLogLevel_RIME_LOG_FATAL {
        // librime aborts after a fatal record, so Drop would not run.
        let _ = writeln!(std::io::stderr().lock(), "{record}");
        return;
    }
    let mut records = RECORDS.lock().unwrap_or_else(|error| error.into_inner());
    if records.len() == MAX_RECORDS {
        records.pop_front();
    }
    records.push_back(record);
}

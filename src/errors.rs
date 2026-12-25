use std::ffi;
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("a Rime engine is already running")]
    EngineAlreadyRunning,
    #[error("the Rime runtime is not running")]
    EngineNotRunning,
    #[error("cannot deploy a configuration while Rime sessions are active")]
    ActiveSessions,
    #[error("the native librime API table is null or too small for this binding")]
    IncompatibleApi,
    #[error("the native librime API is missing the `{0}` function")]
    MissingApi(&'static str),
    #[error("unknown Rime module: {0}")]
    UnknownModule(String),
    #[error(
        "Rime sessions and schema lists require the core module. Include \"default\", \"core\", or \"deployer\" in Traits::set_modules"
    )]
    MissingCoreModule,
    #[error("the native librime levers API is unavailable or lacks the requested operation")]
    IncompatibleLeversApi,
    #[error(
        "listing Rime user dictionaries requires the dict module; include \"default\", \"dict\", or \"deployer\" in Traits::set_modules"
    )]
    MissingDictionaryModule,
    #[error("librime returned a user dictionary name that is not valid UTF-8: {0}")]
    InvalidUserDictionaryName(#[source] std::str::Utf8Error),
    #[error("invalid Rime user dictionary name: {0:?}")]
    InvalidUserDictionaryId(String),
    #[error(
        "Rime installation information is unavailable. Run update_installation or deploy_workspace successfully before using the installation's sync directory"
    )]
    InstallationNotLoaded,
    #[error("failed to back up Rime user dictionary {0:?}")]
    UserDictionaryBackupFailed(String),
    #[error("a Rime user dictionary file path must be non-empty UTF-8: {0:?}")]
    InvalidUserDictionaryPath(PathBuf),
    #[error("failed to restore Rime user dictionary snapshot {0:?}")]
    UserDictionaryRestoreFailed(PathBuf),
    #[error("failed to export Rime user dictionary {name:?} to {path:?}")]
    UserDictionaryExportFailed { name: String, path: PathBuf },
    #[error("failed to import {path:?} into Rime user dictionary {name:?}")]
    UserDictionaryImportFailed { name: String, path: PathBuf },
    #[error("librime did not return a usable user sync directory")]
    InvalidUserSyncDirectory,
    #[error("the Rime user sync directory is not valid UTF-8: {0}")]
    InvalidUserSyncDirectoryUtf8(#[source] std::str::Utf8Error),
    #[error("the Rime installation ID is not valid UTF-8: {0}")]
    InvalidUserId(#[source] std::str::Utf8Error),
    #[error("librime {0} returned an empty directory or exceeded the 128 KiB read limit")]
    InvalidDirectory(&'static str),
    #[error("librime {operation} returned a path that is not valid UTF-8: {source}")]
    InvalidNativePath {
        operation: &'static str,
        #[source]
        source: std::str::Utf8Error,
    },
    #[error("librime could not {0}")]
    SettingsOperation(&'static str),
    #[error("invalid Rime scheme selection: {0}")]
    InvalidSchemaSelection(String),
    #[error("librime returned invalid UTF-8 in settings: {0}")]
    InvalidSettingsUtf8(#[source] std::str::Utf8Error),
    #[error("native text output buffer must not be empty")]
    EmptyNativeBuffer,
    #[error("librime returned invalid UTF-8 in a configuration: {0}")]
    InvalidConfigUtf8(#[source] std::str::Utf8Error),
    #[error("librime returned a configuration entry without a path")]
    InvalidConfigEntryPath,
    #[error(
        "a Rime user configuration ID must be a nonempty file stem without directory components"
    )]
    InvalidUserConfigId,
    #[error("librime returned an invalid UTF-8 session property: {0}")]
    InvalidPropertyUtf8(#[source] std::string::FromUtf8Error),
    #[error("Rime session property exceeds the 16 MiB read limit")]
    PropertyTooLong,
    #[error("failed to process a Rime key event")]
    ProcessKey,
    #[error("failed to close the Rime session")]
    CloseSession,
    #[error("the Rime session does not exist")]
    SessionNotExists,
    #[error("failed to simulate the Rime key sequence")]
    SimulateKeySequence,
    #[error("failed to create a Rime session")]
    CreateSession,
    #[error("failed to read the Rime session status")]
    GetStatus,
    #[error("failed to read the raw Rime input")]
    GetInput,
    #[error("failed to replace the raw Rime input")]
    SetInput,
    #[error("the raw Rime input is not valid UTF-8: {0}")]
    InvalidInputUtf8(#[source] std::str::Utf8Error),
    #[error("byte offset {offset} is not a UTF-8 boundary in the {len}-byte raw input")]
    InvalidCaretOffset { offset: usize, len: usize },
    #[error("candidate range with start {start} and limit {limit} exceeds the native index range")]
    InvalidCandidateRange { start: usize, limit: usize },
    #[error("librime returned a candidate without text")]
    MissingCandidateText,
    #[error("text passed to librime contains a NUL byte: {0}")]
    CStringNul(#[from] ffi::NulError),
    #[error("failed to start Rime maintenance")]
    StartMaintenance,
    #[error("failed to select the Rime schema")]
    SelectSchema,
    #[error("failed to read the current Rime schema ID")]
    GetCurrentSchema,
    #[error("the current Rime schema ID and terminator exceed the 16 MiB read limit")]
    SchemaIdTooLong,
    #[error("librime returned an invalid schema list")]
    InvalidSchemaList,
    #[error("librime returned a schema ID that is not valid UTF-8: {0}")]
    InvalidSchemaId(#[source] std::str::Utf8Error),
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caret_error_reports_offsets() {
        let error = Error::InvalidCaretOffset { offset: 2, len: 4 };
        assert_eq!(
            error.to_string(),
            "byte offset 2 is not a UTF-8 boundary in the 4-byte raw input"
        );
    }

    #[test]
    fn nul_error_keeps_its_source() {
        let source = ffi::CString::new(vec![b'a', 0, b'b']).unwrap_err();
        let error = Error::from(source);
        assert!(error.to_string().contains("contains a NUL byte"));
        let source = std::error::Error::source(&error)
            .and_then(|error| error.downcast_ref::<ffi::NulError>())
            .unwrap();
        assert_eq!(source.nul_position(), 1);
    }
}

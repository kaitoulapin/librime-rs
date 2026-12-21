use std::ffi;
use std::fmt::{Display, Formatter};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    EngineAlreadyRunning,
    IncompatibleApi,
    MissingApi(&'static str),
    UnknownModule(String),
    ProcessKey,
    CloseSession,
    SessionNotExists,
    SimulateKeySequence,
    CreateSession,
    GetStatus,
    GetInput,
    SetInput,
    InvalidInputUtf8(#[source] std::str::Utf8Error),
    InvalidCaretOffset { offset: usize, len: usize },
    CStringNul(#[from] ffi::NulError),
    StartMaintenance,
    SelectSchema,
    InvalidSchemaList,
    InvalidSchemaId(#[source] std::str::Utf8Error),
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(format!("{:?}", self).as_str())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

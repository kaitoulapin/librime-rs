//! Safe Rust wrappers for librime's engine, sessions, and input method data.

mod candidates;
mod engine;
pub mod errors;
mod ffi;
mod notification;
mod session;
mod snapshot;

pub use candidates::OwnedCandidate;
pub use engine::{Engine, Schema, Traits};
pub use notification::{DeployResult, Notification, Notifications};
pub use session::{InputState, KeyEvent, KeyStatus, PageDirection, Session};
pub use snapshot::{Candidate, Commit, Composition, Context, Menu, Status};

#[cfg(test)]
#[path = "../tests/support/native_logs.rs"]
mod native_test_logs;

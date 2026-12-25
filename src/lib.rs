//! Safe Rust wrappers for librime's engine, sessions, and input method data.
//!
//! Create one [`Engine`] per process. Its sessions and native snapshots cannot
//! outlive it; they release their handles when dropped. Do not use the raw
//! sys bindings to initialize or finalize librime alongside this engine.
//!
//! # Read the current candidate page
//!
//! This example assumes the supplied data already contains a deployed
//! `luna_pinyin` schema. For a demo that also deploys the supplied schemas,
//! see the repository's command-line example.
//!
//! ```no_run
//! use rime_api::{Engine, Traits};
//!
//! # fn main() -> rime_api::errors::Result<()> {
//! let mut traits = Traits::new();
//! traits.set_shared_data_dir("rime-data")?;
//! traits.set_user_data_dir("rime-user")?;
//! let engine = Engine::new(traits)?;
//! let session = engine.create_session()?;
//! session.select_schema("luna_pinyin")?;
//! session.simulate_key_sequence("ni")?;
//!
//! if let Some(context) = session.context() {
//!     for candidate in context.menu().candidates {
//!         println!("{}", candidate.text);
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Use [`Context::menu`] for the displayed page. [`Session::candidates`] reads
//! an owned range by full-list index, for example when prefetching more rows.
//! [`Session::input_state`] returns the raw input and its byte caret, not the
//! rendered preedit from [`Context::composition`].
//!
//! The optional `serde` feature enables serialization of value types; it does
//! not change engine behavior or provide deserialization of live sessions.
//!

mod candidates;
mod config;
mod deployer;
mod directories;
mod engine;
pub mod errors;
mod ffi;
mod levers;
mod notification;
mod runtime;
mod session;
mod settings;
mod snapshot;

pub use candidates::OwnedCandidate;
pub use config::{Config, ConfigEntry};
pub use deployer::Deployer;
pub use directories::DataDirectories;
pub use engine::{Engine, EngineRuntime, MaintenanceOutcome, Schema, Traits};
pub use notification::{
    DeployResult, DetailedNotification, DetailedNotifications, Notification, Notifications,
};
pub use runtime::RuntimeRef;
pub use session::{InputState, KeyEvent, KeyStatus, PageDirection, Session, SessionId};
pub use settings::{SchemaDetails, SchemaSelection, SchemaSource, SwitcherDetails, UserSettings};
pub use snapshot::{
    Candidate, CandidateView, Commit, Composition, CompositionView, Context, Menu, MenuInfo,
    SnapshotText, Status,
};

#[cfg(test)]
#[path = "../tests/support/native_logs.rs"]
mod native_test_logs;

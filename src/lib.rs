//! Safe Rust wrappers for librime's engine, sessions, and input method data.
//!
//! Create one [`Engine`] per process. Its sessions and native snapshots cannot
//! outlive it; they release their handles when dropped. Do not use the raw
//! sys bindings to initialize or finalize librime alongside this engine.
//!
//! # Default SDK and upstream compatibility
//!
//! Native SDK provisioning is handled by `librime-sys-xbuild`, which defaults
//! to the [maintainer's librime fork](https://github.com/kaitoulapin/librime).
//! The fork includes patches not submitted to upstream, so engine behavior may
//! differ from official librime. This crate prioritizes the fork's requirements;
//! upstream compatibility is not a primary goal or a guarantee.
//!
//! To use an official upstream shared SDK, unset `LIBRIME_SYS_SOURCE_REF` and
//! `LIBRIME_VERSION`, set `LIBRIME_SYS_LINK=shared`, and point
//! `LIBRIME_SYS_SDK_DIR` to its installation prefix before running Cargo.
//! No direct sys crate dependency is needed. The SDK must provide the API and
//! ABI that this crate requires. See the
//! [SDK selection guide](https://github.com/rime-rs/librime-sys#use-an-official-upstream-sdk)
//! for details and alternatives.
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

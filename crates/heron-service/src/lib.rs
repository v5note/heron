//! Use cases.
//!
//! The service layer owns ordering and side effects; the crates below it stay pure. Every
//! mutating use case follows the same shape:
//!
//! 1. compute a plan (never touching the disk);
//! 2. let the caller confirm it (`dry_run` in the CLI, a preview dialog in the GUI);
//! 3. execute, recording an `event` with undo steps so a crash or a change of mind is recoverable.
//!
//! Implementation doc §7.4.

pub mod adopt;
pub mod ai;
pub mod backups;
pub mod clients;
pub mod context;
pub mod detect;
pub mod detected_ops;
pub mod diff;
pub mod doctor;
pub mod favorites;
pub mod install;
pub mod lockfile;
pub mod markets;
pub mod net;
pub mod npx_lock;
pub mod project;
pub mod projects;
pub mod remove;
pub mod scan;
pub mod star;
pub mod upgrade;
pub mod verify;

pub use context::Ctx;
pub use heron_core::{HeronError, Msg, Result};

//! Lenslet: a local AWS account in a window. It embeds AWS Emulator, serves
//! it on one local endpoint, runs your commands in a terminal pointed at it,
//! and shows every call, what exists, and the IAM permissions used.

pub mod account;
pub mod copy_as;
pub mod delivery;
pub mod diagnosis;
pub mod empty;
pub mod emulator;
pub mod engine;
pub mod executions;
pub mod failures;
pub mod fixes;
pub mod functions;
pub mod gaps;
pub mod inspect;
pub mod left;
pub mod mcp;
pub mod observe;
pub mod outside;
pub mod printed;
pub mod project;
pub mod quiet;
pub mod refused;
pub mod replay;
pub mod resource_id;
pub mod resources;
pub mod rounds;
pub mod server;
pub mod session;
pub mod shell;
pub mod suite;
mod ui;
pub mod waiting;
pub mod windows;

pub use ui::App;

use nsh_core::prelude::*;

#[native_module("lenslet/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

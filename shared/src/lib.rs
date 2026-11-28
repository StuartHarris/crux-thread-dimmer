//! The Crux core of the dimmer.
//!
//! The core builds without std when you turn off the `std` feature.
//!
//! - [`app`] has the events, the model, the view model and the effects.
//! - [`capabilities`] has the custom capabilities: the operations that only
//!   this app uses.
//! - [`features`] has the behaviour, one module for each feature.
//!
//! The core does no I/O. A shell reads the inputs of the dimmer, sends them to
//! the core as events, and performs the effects that the core returns.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod app;
pub mod capabilities;
pub mod features;

pub use app::*;
pub use capabilities::switch::{Switch, SwitchEmit, SwitchEvent};
pub use crux_core::Core;

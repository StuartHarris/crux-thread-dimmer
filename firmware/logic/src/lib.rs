//! The parts of the firmware shell that do not touch the hardware. This crate
//! has no hardware dependency, so its tests run on the host with `cargo test`.
//!
//! - [`quadrature`] decodes the wheel.
//! - [`shell`] owns the Crux core, keeps its timers, and turns its effects
//!   into jobs for the Matter stack.

#![no_std]

extern crate alloc;

pub mod quadrature;
pub mod shell;

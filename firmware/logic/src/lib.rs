//! Input logic of the dimmer. This crate has no hardware dependency, so its
//! tests run on the host with `cargo test`.

#![no_std]

pub mod button;
pub mod quadrature;

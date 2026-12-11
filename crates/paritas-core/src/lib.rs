//! Core logic for the Paritas parity array.
//!
//! This crate holds the parts of the array engine that do no I/O: parity
//! maths, the on-disk format, and the state machines for member operations.
//! Keeping them free of I/O lets them be tested exhaustively without disks.
//!
//! See `docs/design/parity-array.md` and the ADRs in `docs/adr/`.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

pub mod coefficients;
pub mod engine;
pub mod format;
pub mod gf;
pub mod matrix;
pub mod parity;
pub mod recovery;
pub mod region;

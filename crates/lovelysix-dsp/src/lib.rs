//! LovelySix synthesis engine.
//!
//! The crate has no dependencies and knows nothing about hosts or user interfaces. Construct a
//! [`SynthLayer`], feed it [`LayerParams`] and notes, and call `process`. After construction nothing
//! in here allocates, locks or performs I/O.

// Index loops over fixed-size lanes are deliberate: they are what the compiler vectorises.
#![allow(clippy::needless_range_loop)]
#![forbid(unsafe_code)]

pub mod alloc;
pub mod blep;
pub mod env;
pub mod fft;
pub mod filter;
pub mod fx;
pub mod layer;
pub mod lfo;
pub mod math;
pub mod matrix;
pub mod osc;
pub mod oversample;
pub mod params;
pub mod seq;
pub mod voice;
pub mod wavetable;

/// Longest run of host-rate samples rendered in one go.
pub const BLOCK: usize = 32;

pub use alloc::NoteId;
pub use layer::SynthLayer;
pub use oversample::Oversampling;
pub use params::LayerParams;
pub use seq::{Pattern, Transport};

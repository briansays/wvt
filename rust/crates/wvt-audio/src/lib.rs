//! The audio of a channel, the Rust port of `src/audio`: streaming demodulation, the
//! sound card, playback of files and live streams, and the export to WAV.
pub mod demod;
pub mod engine;
pub mod export;
pub mod filter;
pub mod output;
pub mod ring;

/// The audio samples in a second.
pub const RATE: u32 = 48000;

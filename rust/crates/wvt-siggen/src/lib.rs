//! The signal generator, the Rust port of `src/siggen`: CW, pulsed, played-back and
//! chained waveforms, generated as a phase-continuous stream of complex float samples
//! (full scale = 1.0), with their preview and the output to a file. (The transmitter
//! comes with the radios.)
pub mod bus;
pub mod chain;
pub mod describe;
pub mod file_job;
pub mod generator;
pub mod params;
pub mod playback;
pub mod preview;
pub mod tx_limits;

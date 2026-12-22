//! The sound card, through cpal: CoreAudio on macOS, WASAPI on Windows, ALSA (and
//! through it PipeWire or PulseAudio) on Linux.
//!
//! The device keeps its own sample rate: to ask for another one changes it for every
//! program on macOS. The callback resamples when it is not that of the audio.
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use crate::filter::Resampler;
use crate::ring::AudioRing;
use crate::RATE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub name: String,
    pub is_default: bool,
}

/// What other threads set and read while the callback runs.
pub struct Controls {
    /// The bits of the linear volume.
    volume: AtomicU32,
    mute: AtomicBool,
    paused: AtomicBool,
    draining: AtomicBool,
    priming: AtomicBool,
    prime: AtomicUsize,
    underruns: AtomicI64,
    /// The bits of the largest output.
    peak: AtomicU32,
    error: Mutex<String>,
}
impl Default for Controls {
    fn default() -> Self {
        Controls {
            volume: AtomicU32::new(1f32.to_bits()),
            mute: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            priming: AtomicBool::new(true),
            prime: AtomicUsize::new(0),
            underruns: AtomicI64::new(0),
            peak: AtomicU32::new(0),
            error: Mutex::default(),
        }
    }
}
impl Controls {
    /// For a new session; the volume stays.
    pub fn restart(&self, prime: usize) {
        self.prime.store(prime, Relaxed);
        self.priming.store(true, Relaxed);
        self.draining.store(false, Relaxed);
        self.paused.store(false, Relaxed);
        self.underruns.store(0, Relaxed);
        self.peak.store(0, Relaxed);
        self.lock_error().clear();
    }
    pub fn set_volume(&self, linear: f32, mute: bool) {
        self.volume.store(linear.to_bits(), Relaxed);
        self.mute.store(mute, Relaxed);
    }
    /// Silence, and the ring waits.
    pub fn set_paused(&self, on: bool) {
        self.paused.store(on, Relaxed);
    }
    /// Silence until the ring is as full as at the start, so that the sound does not
    /// stutter while it fills (after a seek).
    pub fn reprime(&self) {
        self.priming.store(true, Relaxed);
    }
    /// At the end of a file the ring runs empty, and that is no underrun.
    pub fn set_draining(&self, on: bool) {
        self.draining.store(on, Relaxed);
    }
    pub fn underruns(&self) -> i64 {
        self.underruns.load(Relaxed)
    }
    /// The largest output since the last call.
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Relaxed))
    }
    /// Why the device stopped, or "".
    pub fn error(&self) -> String {
        self.lock_error().clone()
    }
    fn lock_error(&self) -> std::sync::MutexGuard<'_, String> {
        self.error.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The work of the callback, without a device.
pub struct Player {
    ring: Arc<AudioRing>,
    controls: Arc<Controls>,
    /// Follows the volume, so that it does not click.
    gain: f32,
    /// To the rate of the device, with the samples that wait for the next call.
    resampler: Option<Resampler>,
    input: Vec<f32>,
    ready: Vec<f32>,
}
impl Player {
    pub fn new(ring: Arc<AudioRing>, controls: Arc<Controls>, device_rate: u32) -> Player {
        // So much that the callback needs no new memory: a period of up to a second.
        let room = 2 * device_rate.max(RATE) as usize;
        let resampler = (device_rate != RATE).then(|| {
            let ratio = f64::from(device_rate) / f64::from(RATE);
            let mut r = Resampler::new(ratio, 0.45 * ratio.min(1.0));
            r.reserve(room);
            r
        });
        Player { ring, controls, gain: 0.0, resampler, input: vec![0.0; room], ready: Vec::with_capacity(room) }
    }

    /// Fills `ready` with up to `frames` samples of the ring.
    fn take(&mut self, frames: usize) {
        let want = match &self.resampler {
            Some(r) if self.ready.len() < frames => r.input_for(frames - self.ready.len()),
            Some(_) => 0,
            None => frames,
        };
        let want = want.min(self.input.len());
        let n = self.ring.pop(&mut self.input[..want]);
        match &mut self.resampler {
            Some(r) => r.process(&self.input[..n], &mut self.ready),
            None => self.ready.extend_from_slice(&self.input[..n]),
        }
    }

    /// The next output, the same in every channel.
    pub fn fill<T: Copy>(&mut self, out: &mut [T], channels: usize, convert: impl Fn(f32) -> T) {
        let frames = out.len() / channels.max(1);
        let c = self.controls.clone();
        let mut n = 0;
        if !c.paused.load(Relaxed) {
            if c.priming.load(Relaxed) && self.ring.fill() >= c.prime.load(Relaxed).max(1) {
                c.priming.store(false, Relaxed);
            }
            if !c.priming.load(Relaxed) {
                self.take(frames);
                n = self.ready.len().min(frames);
                if n < frames && !c.draining.load(Relaxed) {
                    c.underruns.fetch_add(1, Relaxed);
                    c.priming.store(true, Relaxed);
                }
            }
        }
        let target = if c.mute.load(Relaxed) { 0.0 } else { f32::from_bits(c.volume.load(Relaxed)) };
        let step = (target - self.gain) / frames.max(1) as f32;
        let mut peak = 0f32;
        for (i, frame) in out.chunks_mut(channels.max(1)).enumerate() {
            let x = if i < n { self.ready[i] } else { 0.0 };
            let v = (x * (self.gain + step * i as f32)).clamp(-1.0, 1.0);
            peak = peak.max(v.abs());
            frame.fill(convert(v));
        }
        self.ready.drain(..n);
        self.gain = target;
        // The bits of positive floats have the order of their values.
        c.peak.fetch_max(peak.to_bits(), Relaxed);
    }
}

pub use device::{devices, AudioOut};

#[cfg(feature = "output")]
mod device {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{Device, ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
    use wvt_common::log_debug;

    pub const BUILT: bool = true;

    fn name(d: &Device) -> String {
        d.description().map(|d| d.name().to_string()).unwrap_or_default()
    }

    /// The devices that can play.
    pub fn devices() -> Result<Vec<AudioDevice>, String> {
        let host = cpal::default_host();
        let default = host.default_output_device().and_then(|d| d.id().ok());
        let list = host.output_devices().map_err(|e| format!("cannot list audio devices ({e})"))?;
        Ok(list
            .map(|d| AudioDevice { name: name(&d), is_default: default.is_some() && d.id().ok() == default })
            .collect())
    }

    /// A device that plays a ring, until it is dropped.
    pub struct AudioOut {
        stream: Stream,
        name: String,
        rate: u32,
    }
    impl AudioOut {
        /// `device`: its name, or "" for that of the system.
        pub fn open(device: &str, ring: Arc<AudioRing>, controls: Arc<Controls>) -> Result<AudioOut, String> {
            let host = cpal::default_host();
            let d = if device.is_empty() {
                host.default_output_device().ok_or("no audio device")?
            } else {
                let mut all = host.output_devices().map_err(|e| format!("cannot list audio devices ({e})"))?;
                all.find(|d| name(d) == device).ok_or_else(|| format!("audio device '{device}' not found"))?
            };
            let cannot = |what: &str, e: cpal::Error| format!("cannot {what} audio device ({e})");
            let config = d.default_output_config().map_err(|e| cannot("open", e))?;
            let rate = config.sample_rate();
            let player = Player::new(ring, controls.clone(), rate);
            let stream = match config.sample_format() {
                SampleFormat::F32 => build::<f32>(&d, config.into(), player, controls),
                SampleFormat::I16 => build::<i16>(&d, config.into(), player, controls),
                SampleFormat::I32 => build::<i32>(&d, config.into(), player, controls),
                SampleFormat::U8 => build::<u8>(&d, config.into(), player, controls),
                f => return Err(format!("cannot open audio device (its sample format is {f})")),
            };
            let stream = stream.map_err(|e| cannot("open", e))?;
            stream.play().map_err(|e| cannot("start", e))?;
            Ok(AudioOut { stream, name: name(&d), rate })
        }
        pub fn name(&self) -> &str {
            &self.name
        }
        /// The buffer of the device (s).
        pub fn latency(&self) -> f64 {
            self.stream.buffer_size().map_or(0.0, |n| f64::from(n) / f64::from(self.rate))
        }
    }

    fn build<T: SizedSample + FromSample<f32>>(
        d: &Device,
        config: StreamConfig,
        mut player: Player,
        controls: Arc<Controls>,
    ) -> Result<Stream, cpal::Error> {
        let channels = usize::from(config.channels);
        let failed = move |e: cpal::Error| {
            log_debug!("audio", "device: {e}");
            if matches!(e.kind(), ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated) {
                *controls.lock_error() = format!("the audio device stopped ({e})");
            }
        };
        d.build_output_stream(
            config,
            move |out: &mut [T], _: &_| player.fill(out, channels, T::from_sample_),
            failed,
            None,
        )
    }
}

#[cfg(not(feature = "output"))]
mod device {
    use super::*;
    pub const BUILT: bool = false;
    const NONE: &str = "built without audio output";
    pub fn devices() -> Result<Vec<AudioDevice>, String> {
        Err(NONE.into())
    }
    pub struct AudioOut(std::convert::Infallible);
    impl AudioOut {
        pub fn open(_: &str, _: Arc<AudioRing>, _: Arc<Controls>) -> Result<AudioOut, String> {
            Err(NONE.into())
        }
        pub fn name(&self) -> &str {
            match self.0 {}
        }
        pub fn latency(&self) -> f64 {
            match self.0 {}
        }
    }
}
/// Whether this build can play.
pub const BUILT: bool = device::BUILT;

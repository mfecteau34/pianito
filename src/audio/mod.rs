//! Audio capture, pitch detection, and reference tone generation.

pub mod capture;
pub mod level;
pub mod pitch;
pub mod reference;
pub mod smoothing;
pub mod spectrum;
pub mod steady;
pub mod traits;
pub mod verify;
pub mod watchdog;
pub mod worker;

pub use capture::{AudioOutput, CaptureError, MicCapture, MicReader, Recorder};
pub use level::LevelMeter;
pub use pitch::{DetectError, PitchDetector, PitchResult};
pub use reference::ReferenceTone;
pub use smoothing::MedianFilter;
pub use spectrum::{BandPeak, Partial, PartialAnalyzer};
pub use steady::SteadyReading;
pub use traits::{AudioSink, AudioSource, TestAudioSink, TestAudioSource, WavAudioSource};
pub use watchdog::{has_signal, SilenceWatchdog};
pub use worker::{PitchUpdate, PitchWorker};

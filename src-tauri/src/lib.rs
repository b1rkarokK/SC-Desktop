//! Independently testable Wave components. The desktop bridge lives in the binary.
pub mod error;
pub mod wave_core;
pub use wave_core as wave_ai;
pub mod clap_audio;
pub mod wave_cache;
pub mod wave_download;

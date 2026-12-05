//! Independently testable Wave components. The desktop bridge lives in the binary.
pub mod error;
pub mod wave_core;
pub use wave_core as wave_ai;
pub mod clap_audio;
pub mod wave_cache;
pub mod wave_download;
pub mod playback_session;
pub mod tls_fragment;
pub mod wave_preferences;
pub mod output_limiter;
pub mod loudness;
pub mod volume;
#[cfg(test)]
#[path="config.rs"]
pub mod config;
#[cfg(test)]
#[path="player/eq.rs"]
mod eq;
#[cfg(test)]
#[path="player/decode.rs"]
mod decode;
#[cfg(test)]
#[path="player/fx.rs"]
mod fx;
#[cfg(test)]
#[path="player/audio.rs"]
mod audio;
#[cfg(test)]
pub mod viz;

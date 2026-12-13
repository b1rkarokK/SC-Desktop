//! Native playback on a dedicated thread (rodio + symphonia).
//!
//! CPU budget:
//! * Playing: the thread wakes at 4 Hz only to publish position / detect end.
//! * Paused or stopped: blocks on the channel (0 wakeups). After 30 s idle the
//!   output device is closed too — an open WASAPI/CoreAudio stream keeps the
//!   mixer callback running even when silent. Resume transparently reopens it
//!   and seeks back to the saved position.
//! * Crossfade: for the few seconds two tracks overlap, 20 Hz volume steps.

use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use rodio::{OutputStream, OutputStreamHandle, Sink};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::{
    eq::{EqShared, Equalizer},
    fx::{Effects, FxShared},
};
use crate::error::{AppError, AppResult};

const POLL_PLAYING: Duration = Duration::from_millis(60);
const POLL_FADING: Duration = Duration::from_millis(50);
const RELEASE_DEVICE_AFTER: Duration = Duration::from_secs(30);
/// ticks are 250 ms apart → device check every 2 s while playing
const DEVICE_CHECK_TICKS: u32 = 8;
/// How long the list of output devices is trusted while the system's default device stays the same.
const DEVICES_RELIST: Duration = Duration::from_secs(300);

/// The longest a preview plays.
const PREVIEW_MAX: Duration = Duration::from_secs(25);

pub enum AudioCmd {
    /// `gain`: loudness normalization of this track; `fade`: crossfade from
    /// the playing track over that long
    /// `start_ms` / `end_ms`: where the sound really starts and ends (silence around it is skipped)
    Load {
        data: Arc<Vec<u8>>,
        generation: u64,
        gain: f32,
        duration_ms: u64,
        fade: Option<Duration>,
        start_ms: u64,
        end_ms: Option<u64>,
    },
    /// crossfade length (0 = off): `NearEnd` is reported that long before the end
    Crossfade(Duration),
    Replay {
        generation: u64,
    },
    Play,
    Pause,
    Stop,
    Seek(Duration),
    Volume(f32),
    Analysis {generation:u64,gain:f32,end_ms:Option<u64>},
    /// the next `Load` starts paused at 0:00 (a room holds the track until everybody is ready)
    Hold(bool),
    /// 1 ± a little faster / slower than the effects' speed, to bring a room back together
    Trim(f32),
    /// play to this output device (None: the system's default, followed as it changes)
    Device(Option<String>),
    /// a short listen to another track over the playing one (which goes quiet meanwhile), from `at`
    Preview {
        data: Arc<Vec<u8>>,
        at: Duration,
    },
    PreviewStop,
}

#[derive(Debug)]
pub enum AudioEvent {
    Ended {
        generation: u64,
    },
    /// the crossfade into the next track should start now
    NearEnd {
        generation: u64,
    },
    /// sound actually started (widget engine: after buffering / DRM licence)
    Started {
        generation: u64,
    },
    Error {
        generation: u64,
        message: String,
    },
    /// the output stream was (re)opened on this device
    Device {
        name: String,
    },
}

pub struct AudioHandle {
    tx: mpsc::Sender<AudioCmd>,
    position_ms: Arc<AtomicU64>,
    events: UnboundedSender<AudioEvent>,
}

impl AudioHandle {
    pub fn send(&self, cmd: AudioCmd) {
        if self.tx.send(cmd).is_err() {
            tracing::error!("audio thread is gone");
        }
    }

    pub fn position_ms(&self) -> u64 {
        self.position_ms.load(Ordering::Relaxed)
    }

    /// The event channel, shared with the widget engine.
    pub fn events(&self) -> UnboundedSender<AudioEvent> {
        self.events.clone()
    }
}

/// Spawns the audio thread; fails if no output device can be opened at all.
pub fn spawn(eq: Arc<EqShared>, fx: Arc<FxShared>) -> AppResult<(AudioHandle, UnboundedReceiver<AudioEvent>)> {
    let (tx, rx) = mpsc::channel();
    let (ev_tx, ev_rx) = unbounded_channel();
    let (init_tx, init_rx) = mpsc::channel::<Result<(), String>>();
    let position_ms = Arc::new(AtomicU64::new(0));
    let pos = position_ms.clone();
    let events = ev_tx.clone();

    thread::Builder::new().name("audio".into()).spawn(move || {
        let mut engine = Engine::new(ev_tx, pos, eq, fx);
        match engine.output() {
            Ok(_) => {
                let _ = init_tx.send(Ok(()));
            }
            Err(e) => {
                let _ = init_tx.send(Err(e));
                return;
            }
        }
        engine.run(rx);
    })?;

    match init_rx.recv() {
        Ok(Ok(())) => Ok((AudioHandle { tx, position_ms, events }, ev_rx)),
        Ok(Err(e)) => Err(AppError::Audio(format!("нет устройства вывода: {e}"))),
        Err(_) => Err(AppError::Audio("audio thread exited during init".into())),
    }
}

/// `Cursor` over shared bytes so Repeat-One / device reopen never re-download.
#[derive(Clone)]
struct SharedBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

struct Engine {
    stream: Option<(OutputStream, OutputStreamHandle)>,
    master: Option<Arc<rodio::dynamic_mixer::DynamicMixerController<f32>>>,
    sink: Option<Sink>,
    current: Option<Arc<Vec<u8>>>,
    generation: u64,
    volume: f32,
    /// Position to resume from after the device was released while paused.
    suspended_at: Option<Duration>,
    events: UnboundedSender<AudioEvent>,
    position_ms: Arc<AtomicU64>,
    eq: Arc<EqShared>,
    fx: Arc<FxShared>,
    /// name of the device the open stream plays to
    device: Option<String>,
    /// the device the user picked; if it is not there (unplugged) the system's default plays
    preferred: Option<String>,
    /// the names of the output devices, with when they were listed and which one was the default then: listing them
    /// every couple of seconds makes the Windows audio service (audiodg) grow by megabytes a minute
    names: std::sync::Mutex<Option<(Instant, Vec<String>, Option<String>)>>,
    ticks: u32,
    /// Per-track gain; a fading-out sink keeps its own instance.
    live_gain: Arc<std::sync::atomic::AtomicU32>,
    /// the next Load starts paused (a room)
    hold: bool,
    /// What the sink counts is output time (a sped-up track plays through in less of it). The track's own time,
    /// which lyrics, the progress bar and the room follow, is that plus this: (speed - 1) x every stretch of
    /// output time played since the last seek or start.
    extra_ms: f64,
    /// the sink's reading at the last tick; None right after a (re)start or a seek
    last_out: Option<Duration>,
    /// speed trim of a room, 1.0 = none
    trim: f32,
    duration_ms: u64,
    /// the track's sound ends here (a long silence after it is not played)
    end_ms: Option<u64>,
    crossfade: Duration,
    near_end_sent: bool,
    /// the previous track fading out under the new one
    fading_out: Option<Sink>,
    /// a crossfade in progress: (started, length)
    fade: Option<(Instant, Duration)>,
    /// a preview over the playing track, and its fade: (started, rising)
    preview: Option<Sink>,
    preview_fade: Option<(Instant, bool)>,
    /// when the preview began: it never plays longer than PREVIEW_MAX (a missed key release must not leave two songs sounding)
    preview_since: Option<Instant>,
}

impl Engine {
    fn new(events: UnboundedSender<AudioEvent>, position_ms: Arc<AtomicU64>, eq: Arc<EqShared>, fx: Arc<FxShared>) -> Self {
        Self {
            eq,
            fx,
            live_gain: Arc::new(std::sync::atomic::AtomicU32::new(1.0f32.to_bits())),
            hold: false,
            trim: 1.0,
            duration_ms: 0,
            end_ms: None,
            crossfade: Duration::ZERO,
            near_end_sent: false,
            fading_out: None,
            fade: None,
            preview: None,
            preview_fade: None,
            preview_since: None,
            device: None,
            preferred: None,
            names: std::sync::Mutex::new(None),
            ticks: 0,
            stream: None,
            master: None,
            sink: None,
            current: None,
            generation: 0,
            volume: 0.8,
            suspended_at: None,
            events,
            position_ms,
            extra_ms: 0.0,
            last_out: None,
        }
    }

    fn run(&mut self, rx: mpsc::Receiver<AudioCmd>) {
        loop {
            let playing = self.sink.as_ref().is_some_and(|s| !s.is_paused() && !s.empty());
            let timeout = if self.fade.is_some() || self.preview.is_some() {
                Some(POLL_FADING)
            } else if playing {
                Some(POLL_PLAYING)
            } else if self.stream.is_some() {
                Some(RELEASE_DEVICE_AFTER)
            } else {
                None
            };

            let cmd = match timeout {
                Some(t) => match rx.recv_timeout(t) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => {
                        if !playing && self.preview.is_none() {
                            self.release_device();
                        }
                        None
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => break,
                },
            };

            if let Some(cmd) = cmd {
                self.apply(cmd);
            }
            self.tick();
        }
        tracing::info!("audio thread finished");
    }

    fn apply(&mut self, cmd: AudioCmd) {
        match cmd {
            AudioCmd::Load {
                data,
                generation,
                gain,
                duration_ms,
                fade,
                start_ms,
                end_ms,
            } => {
                self.kill_preview();
                self.generation = generation;
                self.current = Some(data);
                self.live_gain=Arc::new(std::sync::atomic::AtomicU32::new(gain.to_bits()));
                self.duration_ms = duration_ms;
                self.end_ms = end_ms;
                self.near_end_sent = false;
                self.suspended_at = None;
                self.position_ms.store(0, Ordering::Relaxed);
                // crossfade: the playing sink stays and fades out under the new one
                match self.sink.take() {
                    Some(old) if fade.is_some() && !old.is_paused() && !old.empty() => {
                        if let Some(prev) = self.fading_out.replace(old) {
                            prev.stop();
                        }
                    }
                    Some(old) => old.stop(),
                    None => {}
                }
                let held = std::mem::take(&mut self.hold);
                self.start((start_ms > 0).then(|| Duration::from_millis(start_ms)), held);
                match fade {
                    Some(len) if self.fading_out.is_some() && self.sink.is_some() => {
                        self.fade = Some((Instant::now(), len));
                        self.apply_volume();
                    }
                    _ => self.end_fade(),
                }
            }
            AudioCmd::Crossfade(len) => self.crossfade = len,
            AudioCmd::Hold(on) => self.hold = on,
            AudioCmd::Trim(f) => self.trim = f.clamp(0.9, 1.1),
            AudioCmd::Device(name) => {
                self.preferred = name;
                *self.names.lock().unwrap_or_else(|e| e.into_inner()) = None;
                // playing: move to the new device at the same place
                if self.stream.is_some() && self.target_device() != self.device {
                    let (pos, paused) = self
                        .sink
                        .as_ref()
                        .map_or((None, false), |s| (Some(self.with_extra(s.get_pos())), s.is_paused()));
                    self.stream = None;
                    if self.sink.is_some() {
                        self.start(pos, paused);
                    }
                }
            }
            AudioCmd::Replay { generation } => {
                if generation == self.generation {
                    self.position_ms.store(0, Ordering::Relaxed);
                    self.start(None, false);
                }
            }
            AudioCmd::Play => {
                // device changed while paused: reopen on the new one at the same spot
                let paused_at = self.sink.as_ref().map(|s| self.with_extra(s.get_pos()));
                match (paused_at, self.suspended_at) {
                    (Some(at), _) if self.device_changed() => self.start(Some(at), false),
                    (Some(_), _) => {
                        if let Some(s) = &self.sink {
                            s.play();
                        }
                    }
                    (None, Some(at)) => self.start(Some(at), false),
                    (None, None) => {}
                }
            }
            AudioCmd::Pause => {
                self.end_fade();
                if let Some(s) = &self.sink {
                    s.pause();
                }
            }
            AudioCmd::Analysis{generation,gain,end_ms}=>{
                if generation==self.generation&&gain.is_finite()&&gain>0.0{
                    self.live_gain.store(gain.to_bits(),Ordering::Relaxed);self.end_ms=end_ms;
                }
            }
            AudioCmd::Stop => {
                self.kill_preview();
                self.end_fade();
                if let Some(s) = self.sink.take() {
                    s.stop();
                }
                self.current = None;
                self.suspended_at = None;
                self.position_ms.store(0, Ordering::Relaxed);
            }
            AudioCmd::Seek(to) => {
                if let Some(s) = &self.sink {
                    match s.try_seek(to) {
                        Ok(()) => {
                            self.extra_ms = 0.0;
                            self.last_out = None;
                            self.position_ms.store(to.as_millis() as u64, Ordering::Relaxed);
                        }
                        Err(e) => tracing::warn!(error = %e, "seek failed"),
                    }
                } else if self.suspended_at.is_some() {
                    self.suspended_at = Some(to);
                    self.position_ms.store(to.as_millis() as u64, Ordering::Relaxed);
                }
            }
            AudioCmd::Preview { data, at } => {
                if let Some(old) = self.preview.take() {
                    old.stop();
                }
                let handle = match self.output() {
                    Ok(h) => h,
                    Err(e) => return tracing::warn!(error = %e, "preview: no device"),
                };
                let Ok(src) = super::decode::open(data) else { return };
                let sink = mixed_sink(&handle);
                sink.set_volume(0.0);
                sink.append(src);
                let _ = sink.try_seek(at);
                self.preview = Some(sink);
                self.preview_since = Some(Instant::now());
                self.preview_fade = Some((Instant::now(), true));
            }
            AudioCmd::PreviewStop => {
                if self.preview.is_some() {
                    self.preview_fade = Some((Instant::now(), false));
                }
            }
            AudioCmd::Volume(v) => {
                self.volume = v.clamp(0.0, 1.0);
                self.apply_volume();
            }
        }
    }

    /// Base volume, or the two crossfade curves (equal power: no dip in the middle).
    fn apply_volume(&mut self) {
        let base = perceptual(self.volume);
        let Some((started, len)) = self.fade else {
            if let Some(s) = &self.sink {
                s.set_volume(base);
            }
            return;
        };
        let t = (started.elapsed().as_secs_f32() / len.as_secs_f32().max(0.01)).min(1.0);
        let half_pi = std::f32::consts::FRAC_PI_2;
        if let Some(s) = &self.sink {
            s.set_volume(base * (t * half_pi).sin());
        }
        if let Some(s) = &self.fading_out {
            s.set_volume(base * (t * half_pi).cos());
        }
        if t >= 1.0 {
            self.end_fade();
        }
    }

    fn end_fade(&mut self) {
        if let Some(old) = self.fading_out.take() {
            old.stop();
        }
        if self.fade.take().is_some() {
            if let Some(s) = &self.sink {
                s.set_volume(perceptual(self.volume));
            }
        }
    }

    /// The sink's reading turned into the track's own time.
    fn with_extra(&self, out: Duration) -> Duration {
        Duration::from_millis((out.as_millis() as f64 + self.extra_ms).max(0.0) as u64)
    }

    /// Adds what the speed made of the output time played since the last tick.
    fn track_progress(&mut self) {
        let Some((out, speed)) = self.sink.as_ref().map(|s| (s.get_pos(), s.speed())) else {
            return;
        };
        if let Some(last) = self.last_out {
            // a reading that went back or jumped is a seek or a restart: nothing to add
            if out >= last && out - last < Duration::from_millis(1500) {
                self.extra_ms += (f64::from(speed) - 1.0) * (out - last).as_millis() as f64;
            }
        }
        self.last_out = Some(out);
    }

    /// No preview at all (a new track starts, playback stops): the playing track is back at its own volume.
    fn kill_preview(&mut self) {
        self.preview_fade = None;
        self.preview_since = None;
        if let Some(p) = self.preview.take() {
            p.stop();
            self.apply_volume();
        }
    }

    /// The preview rises (or falls) over 0.4 s while the playing track goes down to a fifth (or back).
    fn preview_tick(&mut self) {
        // held for too long, or ended by itself: let go (the key release may have been missed)
        if self.preview.is_some() && self.preview_fade.is_none() {
            let over = self.preview_since.is_some_and(|t| t.elapsed() > PREVIEW_MAX);
            if over || self.preview.as_ref().is_some_and(|p| p.empty()) {
                self.preview_fade = Some((Instant::now(), false));
            }
        }
        let Some((started, rising)) = self.preview_fade else { return };
        let t = (started.elapsed().as_secs_f32() / 0.4).min(1.0);
        let k = if rising { t } else { 1.0 - t };
        let base = perceptual(self.volume);
        if let Some(p) = &self.preview {
            p.set_volume(base * k);
        }
        if let Some(s) = &self.sink {
            s.set_volume(base * (1.0 - 0.8 * k));
        }
        if t >= 1.0 {
            self.preview_fade = None;
            if !rising {
                self.preview_since = None;
                if let Some(p) = self.preview.take() {
                    p.stop();
                }
            }
        }
    }

    fn tick(&mut self) {
        if self.fade.is_some() {
            self.apply_volume();
        } else if let Some(stray) = self.fading_out.take() {
            // a sink that should have faded out and is still there: it would play over the current track
            tracing::warn!("a leftover sink stopped");
            stray.stop();
        }
        self.preview_tick();
        self.track_progress();
        let Some(sink) = &self.sink else { return };
        let pos = self.with_extra(sink.get_pos());
        self.position_ms.store(pos.as_millis() as u64, Ordering::Relaxed);
        // the sound is over and only silence is left: the track ends here
        let silent_end = self.end_ms.is_some_and(|end| pos.as_millis() as u64 >= end);
        if sink.empty() || silent_end {
            if let Some(s) = self.sink.take() {
                s.stop();
            }
            let _ = self.events.send(AudioEvent::Ended { generation: self.generation });
            return;
        }
        // slowed / sped up changed in the effects
        let speed = self.fx.speed() * self.trim;
        if (sink.speed() - speed).abs() > 0.001 {
            sink.set_speed(speed);
        }
        // the crossfade into the next track: that long before the end (in real time)
        let end = self.end_ms.map_or(self.duration_ms, |e| e.min(self.duration_ms.max(e)));
        if !self.near_end_sent && !self.crossfade.is_zero() && end > 0 && !sink.is_paused() {
            let left_ms = end.saturating_sub(pos.as_millis() as u64) as f32 / speed.max(0.1);
            if left_ms <= self.crossfade.as_millis() as f32 && pos.as_millis() as u64 > 5_000 {
                self.near_end_sent = true;
                let _ = self.events.send(AudioEvent::NearEnd { generation: self.generation });
            }
        }
        let Some(sink) = &self.sink else { return };
        // while playing, look for a new default output device every ~2 s
        // (headphones unplugged, switched to a wireless dongle, …)
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks % DEVICE_CHECK_TICKS == 0 && !sink.is_paused() && self.device_changed() {
            tracing::info!(from = ?self.device, to = ?default_device_name(), "output device changed, switching");
            self.stream = None;
            self.start(Some(pos), false);
        }
    }

    /// The device that should play now: the picked one if it is there, else the system's default.
    fn target_device(&self) -> Option<String> {
        match &self.preferred {
            Some(want) if self.device_listed(want) => Some(want.clone()),
            _ => default_device_name(),
        }
    }

    /// Whether the picked device is there. The list is read again only when the system's default device changed,
    /// or after a while (a wireless device that was switched off), not at every look.
    fn device_listed(&self, want: &str) -> bool {
        let default = default_device_name();
        let mut cache = self.names.lock().unwrap_or_else(|e| e.into_inner());
        match cache.as_ref() {
            Some((at, names, was)) if *was == default && at.elapsed() < DEVICES_RELIST => names.iter().any(|n| n == want),
            _ => {
                let names = output_device_names();
                let found = names.iter().any(|n| n == want);
                *cache = Some((Instant::now(), names, default));
                found
            }
        }
    }

    fn device_changed(&self) -> bool {
        self.stream.is_some() && self.target_device() != self.device
    }

    fn output(&mut self) -> Result<Arc<rodio::dynamic_mixer::DynamicMixerController<f32>>, String> {
        if self.device_changed() {
            self.sink = None;
            self.stream = None;
        }
        if self.stream.is_none() {
            *self.names.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let target = self.target_device();
            let (pair, opened) = match open_named(target.as_deref(), self.preferred.is_some()) {
                Some(Ok(p)) => (p, target),
                // the picked device refused: the default one
                _ => (OutputStream::try_default().map_err(|e| e.to_string())?, default_device_name()),
            };
            self.device = opened;
            tracing::debug!(device = ?self.device, "audio device opened");
            if let Some(name) = self.device.clone() {
                let _ = self.events.send(AudioEvent::Device { name });
            }
            let (channels, rate) = output_format(self.device.as_deref());
            let (master, mixed) = rodio::dynamic_mixer::mixer::<f32>(channels, rate);
            // Keep the master alive while the device is open, including pauses.
            master.add(rodio::source::Zero::<f32>::new(channels, rate));
            pair.1.play_raw(crate::output_limiter::OutputLimiter::new(mixed)).map_err(|e| e.to_string())?;
            self.master = Some(master);
            self.stream = Some(pair);
        }
        Ok(self.master.as_ref().expect("master just set").clone())
    }

    fn start(&mut self, resume_at: Option<Duration>, paused: bool) {
        self.sink = None;
        self.extra_ms = 0.0;
        self.last_out = None;
        let Some(data) = self.current.clone() else { return };
        let handle = match self.output() {
            Ok(h) => h,
            Err(e) => return self.fail(format!("устройство вывода: {e}")),
        };
        let decoder = match super::decode::open(data) {
            Ok(d) => d,
            Err(e) => return self.fail(format!("не удалось декодировать: {e}")),
        };
        let sink = mixed_sink(&handle);
        sink.set_volume(perceptual(self.volume));
        sink.set_speed(self.fx.speed() * self.trim);
        let eq = Equalizer::new(decoder, self.eq.clone());
        sink.append(Effects::new_live(eq, self.fx.clone(), self.live_gain.clone()));
        if let Some(at) = resume_at {
            if let Err(e) = sink.try_seek(at) {
                tracing::warn!(error = %e, "resume seek failed");
            }
        }
        if paused {
            sink.pause();
        }
        self.sink = Some(sink);
        self.suspended_at = None;
    }

    /// Close the device when idle. A paused track is remembered and resumed later.
    fn release_device(&mut self) {
        if let Some(s) = &self.sink {
            if !s.is_paused() {
                return;
            }
            self.suspended_at = Some(self.with_extra(s.get_pos()));
        }
        self.sink = None;
        self.master = None;
        if self.stream.take().is_some() {
            tracing::debug!("audio device released (idle)");
        }
    }

    fn fail(&mut self, message: String) {
        tracing::error!(%message, "playback error");
        let _ = self.events.send(AudioEvent::Error {
            generation: self.generation,
            message,
        });
    }
}

fn mixed_sink(master: &Arc<rodio::dynamic_mixer::DynamicMixerController<f32>>) -> Sink {
    let (sink, source) = Sink::new_idle();
    master.add(source);
    sink
}

fn output_format(name: Option<&str>) -> (u16, u32) {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let host = rodio::cpal::default_host();
    let device = name
        .and_then(|name| host.output_devices().ok()?.find(|d| d.name().is_ok_and(|n| n == name)))
        .or_else(|| host.default_output_device());
    device
        .and_then(|d| d.default_output_config().ok())
        .map(|c| (c.channels().max(1), c.sample_rate().0.max(1)))
        .unwrap_or((2, 48_000))
}

/// Names of every output device the system has.
pub fn output_device_names() -> Vec<String> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let Ok(devices) = rodio::cpal::default_host().output_devices() else {
        return Vec::new();
    };
    let mut names: Vec<String> = devices.filter_map(|d| d.name().ok()).collect();
    names.sort();
    names.dedup();
    names
}

pub fn system_device_name() -> Option<String> {
    default_device_name()
}

/// Open the output stream on the device of this name (only when one was picked).
fn open_named(name: Option<&str>, picked: bool) -> Option<Result<(OutputStream, OutputStreamHandle), String>> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let name = name.filter(|_| picked)?;
    let device = rodio::cpal::default_host().output_devices().ok()?.find(|d| d.name().is_ok_and(|n| n == name))?;
    Some(OutputStream::try_from_device(&device).map_err(|e| e.to_string()))
}

fn default_device_name() -> Option<String> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    rodio::cpal::default_host().default_output_device()?.name().ok()
}

/// Slider position maps directly to amplitude, consistently with the widget.
fn perceptual(v: f32) -> f32 {
    crate::volume::gain(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "opens the real output device at zero volume"]
    async fn muted_master_plays_seeks_pauses_and_resumes() {
        let samples: Vec<u8> = (0..96_000)
            .flat_map(|i| ((i as f32 * std::f32::consts::TAU / 48.0).sin() * 0.2).to_le_bytes())
            .collect();
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&3u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&192_000u32.to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&32u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        wav.extend_from_slice(&samples);
        let (handle, mut events) = spawn(EqShared::new(crate::config::EqConfig::default()), FxShared::new(0.0, 1.0, false)).unwrap();
        handle.send(AudioCmd::Volume(0.0));
        handle.send(AudioCmd::Load {
            data: Arc::new(wav),
            generation: 1,
            gain: 1.0,
            duration_ms: 2000,
            fade: None,
            start_ms: 0,
            end_ms: None,
        });
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(handle.position_ms() > 50, "master mixer did not consume the track");
        handle.send(AudioCmd::Seek(Duration::from_millis(700)));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(handle.position_ms() >= 700);
        handle.send(AudioCmd::Pause);
        tokio::time::sleep(Duration::from_millis(150)).await;
        let paused = handle.position_ms();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(handle.position_ms().abs_diff(paused) < 100);
        handle.send(AudioCmd::Play);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(handle.position_ms() > paused);
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, AudioEvent::Error { .. }), "{event:?}");
        }
        handle.send(AudioCmd::Stop);
    }
}

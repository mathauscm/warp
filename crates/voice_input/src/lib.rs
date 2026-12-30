mod audio;

use std::fmt;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use audio::{ChunkBuffer, LevelMeter};
use base64::Engine;
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig};
use futures::channel::oneshot;
use parking_lot::Mutex;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use thiserror::Error;
use warp_errors::report_error;
use warpui_core::r#async::SpawnedFutureHandle;
use warpui_core::event::KeyState;
use warpui_core::platform::MicrophoneAccessState;
use warpui_core::{Entity, ModelContext, SingletonEntity};

/// Mono samples per resampler pass, independent of the device's callback size.
const CHUNK_SIZE: usize = 1024;
const SINC_LEN: usize = 256;
// Voice input is typically sampled at 16000Hz (and required by Wispr)
const TARGET_SAMPLE_RATE: u32 = 16_000;
const STREAM_TIMEOUT: Duration = Duration::from_secs(60 * 6);

/// Surface-independent voice-input lifecycle state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VoiceInputLifecycleState {
    #[default]
    Idle,
    Listening,
    Transcribing,
}

/// Lifecycle shared by voice-input surfaces.
///
/// Surfaces retain ownership of presentation, telemetry, async handles, and
/// transcription destinations. This type centralizes valid state transitions;
/// surfaces abort their owned handles before cancelling or replacing a session.
#[derive(Debug, Clone, Copy, Default)]
pub struct VoiceInputLifecycle {
    state: VoiceInputLifecycleState,
}

impl VoiceInputLifecycle {
    pub fn state(&self) -> VoiceInputLifecycleState {
        self.state
    }

    pub fn is_active(&self) -> bool {
        self.state != VoiceInputLifecycleState::Idle
    }

    /// Starts listening when idle.
    pub fn start(&mut self) -> bool {
        if self.is_active() {
            return false;
        }
        self.state = VoiceInputLifecycleState::Listening;
        true
    }

    /// Advances listening to transcription.
    pub fn begin_transcribing(&mut self) -> bool {
        if self.state != VoiceInputLifecycleState::Listening {
            return false;
        }
        self.state = VoiceInputLifecycleState::Transcribing;
        true
    }

    /// Completes the active transcription.
    pub fn complete(&mut self) -> bool {
        if self.state != VoiceInputLifecycleState::Transcribing {
            return false;
        }
        self.state = VoiceInputLifecycleState::Idle;
        true
    }

    /// Fails the active session.
    pub fn fail(&mut self) -> bool {
        if !self.is_active() {
            return false;
        }
        self.state = VoiceInputLifecycleState::Idle;
        true
    }

    /// Cancels the current session.
    pub fn cancel(&mut self) -> bool {
        if !self.is_active() {
            return false;
        }
        self.state = VoiceInputLifecycleState::Idle;
        true
    }
}

pub struct VoiceInput {
    state: VoiceInputState,
    pub should_suppress_new_feature_popup: bool,
    voice_session_start: Option<instant::Instant>,
    wav_conversion_handle: Option<SpawnedFutureHandle>,
    /// The input device to record from, by name; `None` follows the system default.
    preferred_input_device: Option<String>,
}

#[derive(Default)]
pub enum VoiceInputState {
    #[default]
    Idle,

    Listening {
        stream: cpal::Stream,
        enabled_from: VoiceInputToggledFrom,
        recording: Arc<Recording>,
        /// Channel to send the result when recording stops.
        result_tx: Option<oneshot::Sender<VoiceSessionResult>>,
    },

    Transcribing,
}

#[derive(Debug, Clone)]
pub enum VoiceInputToggledFrom {
    Button,
    Key { state: KeyState },
}

/// Result of a voice recording session.
#[derive(Debug)]
pub enum VoiceSessionResult {
    /// Recording completed successfully with audio data.
    Audio {
        wav_base64: String,
        session_duration_ms: u64,
    },
    /// Recording was aborted without producing audio.
    Aborted { session_duration_ms: Option<u64> },
}

/// Represents an active voice recording session.
///
/// The caller owns this session and can await the result directly.
/// Dropping the session will prevent the caller from receiving the result,
/// but does not itself stop or abort the underlying recording.
pub struct VoiceSession {
    result_rx: oneshot::Receiver<VoiceSessionResult>,
}

impl VoiceSession {
    /// Awaits the result of the voice recording session.
    ///
    /// Returns `VoiceSessionResult::Audio` if recording completed successfully,
    /// or `VoiceSessionResult::Aborted` if the recording was cancelled.
    pub async fn await_result(self) -> VoiceSessionResult {
        match self.result_rx.await {
            Ok(result) => result,
            // Channel closed without sending - treat as aborted
            Err(_) => VoiceSessionResult::Aborted {
                session_duration_ms: None,
            },
        }
    }
}

/// Error returned when starting voice input fails.
#[derive(Debug, Error)]
pub enum StartListeningError {
    /// Voice input is already running.
    #[error("Voice input is already running")]
    AlreadyRunning,
    /// Microphone access was denied or restricted.
    #[error("Microphone access denied")]
    AccessDenied,
    /// Other error (e.g., no input device, failed to create stream). An unusable input device
    /// is an [`InputDeviceError`].
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// The audio input device could not be found or recorded from.
#[derive(Debug)]
pub struct InputDeviceError {
    /// The device's name; `None` when no input device was found.
    pub device: Option<String>,
    pub reason: String,
}

// The device name is left out: it often carries the owner's name, and this error may be reported.
impl fmt::Display for InputDeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.device {
            Some(_) => write!(
                f,
                "Could not record from the audio input device: {}",
                self.reason
            ),
            None => write!(f, "No audio input device found: {}", self.reason),
        }
    }
}

impl std::error::Error for InputDeviceError {}

impl From<InputDeviceError> for StartListeningError {
    fn from(error: InputDeviceError) -> Self {
        StartListeningError::Other(anyhow::Error::new(error))
    }
}

/// Names of the audio input devices currently available.
pub fn input_device_names() -> Vec<String> {
    let host = cpal::default_host();
    let devices = match host.input_devices() {
        Ok(devices) => devices,
        Err(e) => {
            log::warn!("Failed to list audio input devices: {e}");
            return Vec::new();
        }
    };
    let mut names: Vec<String> = Vec::new();
    for name in devices.filter_map(|device| device_name(&device)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn device_name(device: &cpal::Device) -> Option<String> {
    device
        .description()
        .ok()
        .map(|description| description.name().to_owned())
}

/// The preferred input device when it is connected, else the system default at this moment.
fn select_input_device(
    preferred: Option<&str>,
) -> Result<(cpal::Device, String), InputDeviceError> {
    let host = cpal::default_host();
    if let Some(preferred) = preferred {
        let found = host.input_devices().ok().and_then(|mut devices| {
            devices.find(|device| device_name(device).as_deref() == Some(preferred))
        });
        if let Some(device) = found {
            return Ok((device, preferred.to_owned()));
        }
        log::warn!("Audio input \"{preferred}\" is not connected; using the system default input");
    }
    let device = host
        .default_input_device()
        .ok_or_else(|| InputDeviceError {
            device: None,
            reason: "the system has no default input device".to_owned(),
        })?;
    let name = device_name(&device).unwrap_or_else(|| "?".to_owned());
    Ok((device, name))
}

/// The device's own input format, else the best one it lists.
fn input_config(device: &cpal::Device) -> Result<SupportedStreamConfig, anyhow::Error> {
    let default_error = match device.default_input_config() {
        Ok(config) => return Ok(config),
        Err(e) => e,
    };
    log::warn!("No default input format ({default_error}); picking one of the supported formats");
    device
        .supported_input_configs()
        .context("Failed to list the supported input formats")?
        .max_by_key(|range| {
            let is_float = matches!(range.sample_format(), SampleFormat::F32);
            (is_float, range.max_sample_rate() >= TARGET_SAMPLE_RATE)
        })
        .map(|range| {
            let rate = 48_000.clamp(range.min_sample_rate(), range.max_sample_rate());
            range.with_sample_rate(rate)
        })
        .ok_or_else(|| anyhow::Error::new(default_error).context("No supported input format"))
}

/// Opens an input stream in the device's sample format, sending each callback's samples as mono
/// `f32`.
fn build_input_stream(
    device: &cpal::Device,
    config: &SupportedStreamConfig,
    frames: async_channel::Sender<Vec<f32>>,
) -> Result<cpal::Stream, cpal::Error> {
    // Callback sizes vary by device and backend; `ChunkBuffer` evens them out, so the backend's
    // default size is fine and avoids sizes Bluetooth devices reject.
    let stream_config = StreamConfig {
        buffer_size: cpal::BufferSize::Default,
        ..config.config()
    };
    match config.sample_format() {
        SampleFormat::I16 => build_typed_input_stream::<i16>(device, stream_config, frames),
        SampleFormat::U16 => build_typed_input_stream::<u16>(device, stream_config, frames),
        SampleFormat::I32 => build_typed_input_stream::<i32>(device, stream_config, frames),
        SampleFormat::F64 => build_typed_input_stream::<f64>(device, stream_config, frames),
        // Other formats are rare, and backends such as CoreAudio convert to `f32` themselves.
        _ => build_typed_input_stream::<f32>(device, stream_config, frames),
    }
}

fn build_typed_input_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    frames: async_channel::Sender<Vec<f32>>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    // Some audio backends (notably ALSA on Linux) fire this error callback
    // repeatedly in a tight loop when the input device wedges - e.g.
    // `alsa::poll()` returning POLLERR after a device disconnect. Logging at
    // error level on every invocation floods Sentry with millions of
    // identical events, so only report the first error per session at error
    // level and downgrade the rest to debug.
    let mut has_logged_stream_error = false;
    device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let samples: Vec<f32> = data
                .iter()
                .map(|&sample| f32::from_sample_(sample))
                .collect();
            let _ = frames.try_send(audio::downmix(&samples, channels));
        },
        move |err| {
            if has_logged_stream_error {
                log::debug!("Error in voice input stream (suppressed repeat): {err}");
            } else {
                has_logged_stream_error = true;
                report_error!(anyhow::Error::new(err).context("Error in voice input stream"));
            }
        },
        Some(STREAM_TIMEOUT),
    )
}

/// The audio of a session: mono samples waiting for the resampler, and the 16 kHz result.
pub struct Recording {
    pending: Mutex<ChunkBuffer>,
    meter: Mutex<LevelMeter>,
    resampling: Mutex<Resampling>,
}

struct Resampling {
    resampler: SincFixedIn<f32>,
    /// Output rate over input rate.
    ratio: f64,
    output: Vec<f32>,
}

impl Recording {
    fn new(input_sample_rate: u32) -> Result<Self, anyhow::Error> {
        let ratio = TARGET_SAMPLE_RATE as f64 / input_sample_rate as f64;
        let resampler = SincFixedIn::new(
            ratio,
            2.0,
            SincInterpolationParameters {
                sinc_len: SINC_LEN,
                f_cutoff: 0.95,
                interpolation: SincInterpolationType::Linear,
                oversampling_factor: 128,
                window: WindowFunction::BlackmanHarris2,
            },
            CHUNK_SIZE,
            1,
        )
        .map_err(|e| anyhow::anyhow!("Resampler construction failed: {e}"))?;
        Ok(Self {
            pending: Mutex::new(ChunkBuffer::new(CHUNK_SIZE)),
            meter: Mutex::new(LevelMeter::new(input_sample_rate)),
            resampling: Mutex::new(Resampling {
                resampler,
                ratio,
                output: Vec::new(),
            }),
        })
    }

    /// Queues mono samples, in the order the device delivered them.
    fn push(&self, samples: &[f32]) {
        self.meter.lock().push(samples);
        self.pending.lock().push(samples);
    }

    /// Resamples every full chunk queued so far. Holding the resampler for the whole drain keeps
    /// chunks in order whichever task runs first.
    fn resample_ready(&self) -> Result<(), anyhow::Error> {
        let mut resampling = self.resampling.lock();
        loop {
            let chunk = self.pending.lock().next_chunk();
            let Some(chunk) = chunk else {
                return Ok(());
            };
            resampling.process(&chunk, None)?;
        }
    }

    /// Resamples what is left and hands over the 16 kHz audio.
    fn finish(&self) -> Result<Vec<f32>, anyhow::Error> {
        self.resample_ready()?;
        let mut resampling = self.resampling.lock();
        let remainder = self.pending.lock().take_remainder();
        if let Some((chunk, real)) = remainder {
            resampling.process(&chunk, Some(real))?;
        }
        Ok(std::mem::take(&mut resampling.output))
    }
}

impl Resampling {
    /// `real` is how many samples of a zero-padded last chunk are audio.
    fn process(&mut self, chunk: &[f32], real: Option<usize>) -> Result<(), anyhow::Error> {
        let resampled = self.resampler.process(&[chunk], None)?;
        let Some(resampled) = resampled.into_iter().next() else {
            return Ok(());
        };
        let keep = real.map_or(resampled.len(), |real| {
            audio::resampled_len(real, self.ratio).min(resampled.len())
        });
        self.output.extend_from_slice(&resampled[..keep]);
        Ok(())
    }
}

impl VoiceInput {
    pub fn new(_ctx: &mut ModelContext<Self>) -> Self {
        Self {
            state: VoiceInputState::Idle,
            should_suppress_new_feature_popup: false,
            voice_session_start: None,
            wav_conversion_handle: None,
            preferred_input_device: None,
        }
    }

    pub fn is_listening(&self) -> bool {
        matches!(self.state, VoiceInputState::Listening { .. })
    }

    pub fn is_transcribing(&self) -> bool {
        matches!(self.state, VoiceInputState::Transcribing)
    }

    /// Returns true if voice is currently recording or transcribing.
    pub fn is_active(&self) -> bool {
        self.is_listening() || self.is_transcribing()
    }

    pub fn state(&self) -> &VoiceInputState {
        &self.state
    }

    /// Sets the input device later sessions record from, by name; `None` (or a device that is
    /// not connected) follows the system default.
    pub fn set_preferred_input_device(&mut self, device: Option<String>) {
        self.preferred_input_device = device;
    }

    /// Starts listening for voice input and returns a session that will receive the result.
    ///
    /// The returned `VoiceSession` can be awaited to receive the audio data when recording
    /// stops. Dropping the session will abort the recording.
    pub fn start_listening(
        &mut self,
        ctx: &mut ModelContext<Self>,
        source: VoiceInputToggledFrom,
    ) -> Result<VoiceSession, StartListeningError> {
        if self.is_active() {
            log::debug!("Already listening, not starting again");
            return Err(StartListeningError::AlreadyRunning);
        }

        log::debug!("Enabling voice input");
        let (device, device_name) = select_input_device(self.preferred_input_device.as_deref())?;
        let device_error = |reason: String| InputDeviceError {
            device: Some(device_name.clone()),
            reason,
        };

        let config = input_config(&device).map_err(|e| {
            log::warn!("Audio input \"{device_name}\" has no usable format: {e:#}");
            device_error(format!("{e:#}"))
        })?;

        // Kind of annoying that we need to check this here, but cpal will actually still create an audio
        // stream of empty frames even if the user denies access on MacOS.
        if matches!(
            ctx.microphone_access_state(),
            MicrophoneAccessState::Denied | MicrophoneAccessState::Restricted
        ) {
            return Err(StartListeningError::AccessDenied);
        }

        log::info!(
            "Voice input recording from \"{device_name}\": {} Hz, {} channel(s), {:?}",
            config.sample_rate(),
            config.channels(),
            config.sample_format()
        );
        let recording = Arc::new(Recording::new(config.sample_rate())?);

        let (audio_frame_tx, audio_frame_rx) = async_channel::unbounded();
        let stream = build_input_stream(&device, &config, audio_frame_tx).map_err(|e| {
            log::warn!("Failed to open audio input \"{device_name}\": {e}");
            device_error(e.to_string())
        })?;
        cpal::traits::StreamTrait::play(&stream).map_err(|e| {
            log::warn!("Failed to start audio input \"{device_name}\": {e}");
            device_error(e.to_string())
        })?;
        let _ = ctx.spawn_stream_local(audio_frame_rx, Self::on_audio_frame, |_, _| {
            log::debug!("Stream done");
        });

        // Track voice session start time
        self.voice_session_start = Some(instant::Instant::now());

        // Create channel for returning result to caller
        let (result_tx, result_rx) = oneshot::channel();

        self.state = VoiceInputState::Listening {
            recording,
            enabled_from: source,
            result_tx: Some(result_tx),
            // We need to keep the stream around to keep the audio flowing.
            stream,
        };

        Ok(VoiceSession { result_rx })
    }

    pub fn start_time(&self) -> Option<instant::Instant> {
        self.voice_session_start
    }

    /// How loud the latest audio of the session being recorded was, from 0 (silence) to 1, up to
    /// `count` moments in order.
    pub fn latest_levels(&self, count: usize) -> Vec<f32> {
        match &self.state {
            VoiceInputState::Listening { recording, .. } => recording.meter.lock().latest(count),
            VoiceInputState::Idle | VoiceInputState::Transcribing => Vec::new(),
        }
    }

    pub fn set_transcribing_active(&mut self, active: bool) {
        if active {
            self.state = VoiceInputState::Transcribing;
        } else {
            if let Some(handle) = self.wav_conversion_handle.take() {
                handle.abort();
            }
            self.state = VoiceInputState::Idle;
        }
    }

    /// Stops listening and triggers WAV conversion. The result will be sent through
    /// the VoiceSession returned from start_listening.
    pub fn stop_listening(&mut self, ctx: &mut ModelContext<Self>) -> Result<(), anyhow::Error> {
        if let VoiceInputState::Listening {
            stream,
            recording,
            result_tx,
            ..
        } = &mut self.state
        {
            cpal::traits::StreamTrait::pause(stream)?;

            // Calculate session duration before conversion
            let session_duration_ms = self
                .voice_session_start
                .take()
                .map(|start| start.elapsed().as_millis() as u64)
                .unwrap_or(0);

            log::debug!("Disabling voice input and converting to WAV");

            // Take the result_tx out to use in the spawn closure
            let result_tx = result_tx.take();

            // Spawn WAV conversion and send result through channel
            self.wav_conversion_handle = Some(ctx.spawn(
                Self::convert_to_wav(recording.clone()),
                move |me, wav_result, _ctx| {
                    me.wav_conversion_handle = None;
                    if let Some(tx) = result_tx {
                        let result = match wav_result {
                            Ok(wav_base64) => VoiceSessionResult::Audio {
                                wav_base64,
                                session_duration_ms,
                            },
                            Err(e) => {
                                report_error!(e.context("Failed to convert to WAV"));
                                VoiceSessionResult::Aborted {
                                    session_duration_ms: Some(session_duration_ms),
                                }
                            }
                        };
                        let _ = tx.send(result);
                    }
                    // Move to Idle after sending result
                    me.state = VoiceInputState::Idle;
                },
            ));

            // Move to Transcribing state while conversion is happening
            self.state = VoiceInputState::Transcribing;
        } else {
            log::debug!("Not currently listening for voice input");
        }
        Ok(())
    }

    /// Stops listening without forwarding audio for processing.
    /// The VoiceSession will receive VoiceSessionResult::Aborted.
    pub fn abort_listening(&mut self) {
        log::debug!("Aborting voice input");

        // Calculate session duration before aborting
        let session_duration_ms = self
            .voice_session_start
            .take()
            .map(|start| start.elapsed().as_millis() as u64);

        // Take ownership and send abort result through channel
        let old_state = std::mem::take(&mut self.state);
        if let VoiceInputState::Listening {
            result_tx: Some(tx),
            ..
        } = old_state
        {
            let _ = tx.send(VoiceSessionResult::Aborted {
                session_duration_ms,
            });
        }

        // Reset to Idle state
        self.state = VoiceInputState::Idle;
    }

    // Queues a single audio frame and resamples the full chunks on a background thread.
    fn on_audio_frame(&mut self, samples: Vec<f32>, ctx: &mut ModelContext<Self>) {
        let VoiceInputState::Listening { recording, .. } = &self.state else {
            return;
        };
        recording.push(&samples);
        let recording = recording.clone();
        ctx.spawn(
            async move {
                if let Err(e) = recording.resample_ready() {
                    report_error!(e.context("Failed to resample audio frame"));
                }
            },
            |_, _, _| {},
        );
    }

    // Converts the resampled audio to a WAV file and returns the base64 encoded WAV data.
    // Should be called on a background thread.
    async fn convert_to_wav(recording: Arc<Recording>) -> Result<String, anyhow::Error> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: TARGET_SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };

        let resampled = recording.finish()?;
        let mut wav_cursor = Cursor::new(Vec::with_capacity(resampled.len() * 2));
        let mut wav_writer = hound::WavWriter::new(&mut wav_cursor, spec)?;

        for sample in resampled {
            let amplitude = sample.to_sample::<i16>();
            wav_writer.write_sample(amplitude)?;
        }

        wav_writer.finalize()?;

        let wav_bytes = wav_cursor.into_inner();
        let wav_base64 = base64::engine::general_purpose::STANDARD.encode(wav_bytes);
        Ok(wav_base64)
    }
}

impl Entity for VoiceInput {
    type Event = ();
}

impl SingletonEntity for VoiceInput {}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

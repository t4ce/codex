//! The native media worker owns Opus and WebRTC and uses TRUEOS audio devices.

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context;
use anyhow::Result;
use anyhow::anyhow;
use anyhow::ensure;
use rtc::rtp::packet::Packet;
use rtc::shared::marshal::Unmarshal;
use tokio::sync::Mutex;
use tokio::sync::MutexGuard;

use crate::AudioControls;
use crate::AudioDeviceSelection;
use crate::AudioState;
use crate::SessionDescription;
use crate::audio_track::EncodedAudio;
use crate::transport::AnswerOutcome;
use crate::transport::Transport;

const ADDRESS: &[u8] = b"vFile:codex-input/voice-audio/address";
const MIC_OPEN: &[u8] = b"vFile:codex-input/voice-audio/open";
const MIC_READ: &[u8] = b"vFile:codex-input/voice-audio/read";
const MIC_CLOSE: &[u8] = b"vFile:codex-input/voice-audio/close";
const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const FRAME_SAMPLES: usize = 960;
const FRAME_BYTES: usize = FRAME_SAMPLES * CHANNELS * size_of::<i16>();
const OPUS_MAX_FRAME_SAMPLES: usize = 5_760;
const PLAYOUT_IDLE: Duration = Duration::from_millis(300);
const MAX_PLAYOUT_BYTES: usize = SAMPLE_RATE as usize * CHANNELS * size_of::<i16>() * 100;
const MAX_PACKETS_PER_POLL: usize = 8;
const MAX_PLAYBACK_APPEND_BYTES: usize = 64 * 1024;
const PLAYBACK_BUSY: i64 = -16;
pub const AUDIO_PERIOD: Duration = Duration::from_millis(20);

// Keep a retiring mic request ahead of the next session's open on the same VM.
static MICROPHONE: Mutex<()> = Mutex::const_new(());

#[derive(Default)]
pub struct NativeVoice {
    transport: Option<Transport>,
    audio: Option<Audio>,
}

impl NativeVoice {
    pub async fn start_transport(&mut self) -> Result<SessionDescription> {
        let address: [u8; 4] = vfile(ADDRESS)
            .await?
            .try_into()
            .map_err(|_| anyhow!("TRUEOS voice requires an active IPv4 interface"))?;
        let address = Ipv4Addr::from(address);
        ensure!(
            !address.is_unspecified() && !address.is_loopback(),
            "TRUEOS voice requires a routed IPv4 interface"
        );
        self.transport = Some(
            Transport::new_native(address)
                .await
                .map_err(anyhow::Error::msg)?,
        );
        let sdp = self
            .transport
            .as_ref()
            .context("TRUEOS voice transport unavailable")?
            .offer()
            .await
            .map_err(anyhow::Error::msg)?;
        sdp.try_into().map_err(anyhow::Error::msg)
    }

    /// Return `false` when negotiation timed out.
    pub async fn apply_answer(&mut self, answer: SessionDescription) -> Result<bool> {
        let transport = self
            .transport
            .as_ref()
            .context("missing TRUEOS voice peer")?;
        let outcome = transport
            .apply_answer(answer.into_sdp())
            .await
            .map_err(anyhow::Error::msg)?;
        Ok(matches!(outcome, AnswerOutcome::Ready))
    }

    pub async fn open_devices(&mut self, _: AudioDeviceSelection) -> Result<()> {
        // Opening capture waits until the first ordered unmuted control state.
        self.audio = Some(Audio::new(MICROPHONE.lock().await)?);
        Ok(())
    }

    pub async fn set_audio_controls(&mut self, controls: AudioControls) -> Result<()> {
        let audio = self
            .audio
            .as_mut()
            .context("TRUEOS voice devices unavailable")?;
        let transport = self
            .transport
            .as_mut()
            .context("missing TRUEOS voice peer")?;
        transport
            .incoming
            .set_suppressed(controls.speaker_suppressed)
            .map_err(anyhow::Error::msg)?;
        audio.speaker_suppressed = controls.speaker_suppressed;
        if controls.speaker_suppressed {
            audio.playback = None;
            audio.last_sequence = None;
            audio.decoder.reset_state()?;
        }
        let microphone_enabled = !controls.microphone_muted;
        if audio.capture.enabled != microphone_enabled {
            audio.encoder.reset_state()?;
            audio.capture.set_enabled(microphone_enabled).await?;
        }
        Ok(())
    }

    pub async fn service_audio(&mut self) -> Result<AudioState> {
        let Some(audio) = self.audio.as_mut() else {
            return Ok(AudioState::default());
        };
        let transport = self
            .transport
            .as_mut()
            .context("missing TRUEOS voice peer")?;
        ensure!(*transport.ready.borrow(), "TRUEOS voice peer disconnected");
        let mut state = AudioState::default();
        for _ in 0..MAX_PACKETS_PER_POLL {
            let Some(received) = transport.incoming.take().map_err(anyhow::Error::msg)? else {
                break;
            };
            let packet = Packet::unmarshal(&mut received.as_ref())?;
            state.speaker_peak = state.speaker_peak.max(audio.play(packet)?);
        }
        audio.finish_idle_playback();
        let now = Instant::now();
        if let Some(frame) = audio.capture.frame().await? {
            state.microphone_peak = peak(&frame);
            let size = audio.encoder.encode(&frame, &mut audio.encoded)?;
            transport
                .audio
                .send(EncodedAudio {
                    data: audio.encoded[..size].to_vec(),
                    at: now,
                })
                .await
                .map_err(anyhow::Error::msg)?;
        } else {
            transport
                .audio
                .send_muted_silence(now)
                .await
                .map_err(anyhow::Error::msg)?;
        }
        Ok(state)
    }

    pub fn play_cue(&mut self, pcm: &[u8]) {
        if let Some(audio) = self.audio.as_mut() {
            audio.play_cue(pcm);
        }
    }

    pub async fn close(mut self, end_cue: Option<&[u8]>) -> Result<()> {
        let capture_result = match self.audio.take() {
            Some(mut audio) => {
                if let Some(pcm) = end_cue {
                    audio.play_cue(pcm);
                    if let Some(playback) = audio.playback.take() {
                        playback.finish();
                    }
                }
                drop(audio.playback.take());
                audio.capture.set_enabled(false).await
            }
            None => Ok(()),
        };
        let transport_result = match self.transport.take() {
            Some(mut transport) => transport.close().await.map_err(anyhow::Error::msg),
            None => Ok(()),
        };
        capture_result.and(transport_result)
    }
}

impl Drop for NativeVoice {
    fn drop(&mut self) {
        self.audio.take();
        if let Some(mut transport) = self.transport.take() {
            tokio::spawn(async move {
                let _ = transport.close().await;
            });
        }
    }
}

struct Audio {
    capture: Capture,
    playback: Option<Playback>,
    speaker_suppressed: bool,
    last_sequence: Option<u16>,
    encoder: opus::Encoder,
    decoder: opus::Decoder,
    encoded: [u8; 1_275],
    decoded: Vec<i16>,
    playback_bytes: Vec<u8>,
}

impl Audio {
    fn new(gate: MutexGuard<'static, ()>) -> Result<Self> {
        Ok(Self {
            capture: Capture {
                gate: Some(gate),
                enabled: false,
                pending: VecDeque::with_capacity(FRAME_SAMPLES * 2),
            },
            playback: None,
            speaker_suppressed: false,
            last_sequence: None,
            encoder: opus::Encoder::new(
                SAMPLE_RATE,
                opus::Channels::Mono,
                opus::Application::Voip,
            )?,
            decoder: opus::Decoder::new(SAMPLE_RATE, opus::Channels::Stereo)?,
            encoded: [0; 1_275],
            decoded: vec![0; OPUS_MAX_FRAME_SAMPLES * CHANNELS],
            playback_bytes: Vec::with_capacity(
                OPUS_MAX_FRAME_SAMPLES * CHANNELS * size_of::<i16>(),
            ),
        })
    }

    fn play_cue(&mut self, pcm: &[u8]) {
        if self.speaker_suppressed {
            return;
        }
        if let Err(error) = self.append_cue(pcm) {
            self.playback = None;
            trueos::logl::log_record(
                trueos::logl::level::WARN,
                "callex",
                format_args!("voice cue playback: {error}"),
            );
        }
    }

    fn append_cue(&mut self, pcm: &[u8]) -> Result<()> {
        if self.playback.is_none() {
            self.playback = Playback::open()?;
        }
        let Some(playback) = self.playback.as_mut() else {
            return Ok(());
        };
        // The stream ABI accepts heap-backed PCM. Reuse the decode output
        // buffer and append cues on the same FIFO as remote audio.
        for chunk in pcm.chunks(MAX_PLAYBACK_APPEND_BYTES) {
            self.playback_bytes.clear();
            self.playback_bytes.extend_from_slice(chunk);
            playback.append(
                &self.playback_bytes,
                chunk.len() / (CHANNELS * size_of::<i16>()),
            )?;
        }
        Ok(())
    }

    fn play(&mut self, packet: Packet) -> Result<u16> {
        if packet.payload.is_empty() {
            return Ok(0);
        }
        let sequence = packet.header.sequence_number;
        if self
            .last_sequence
            .is_some_and(|last| sequence.wrapping_sub(last) as i16 <= 0)
        {
            return Ok(0);
        }
        self.last_sequence = Some(sequence);
        let frames = self
            .decoder
            .decode(&packet.payload, &mut self.decoded, false)?;
        let samples = &self.decoded[..frames * CHANNELS];
        self.playback_bytes.clear();
        self.playback_bytes
            .extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        if self
            .playback
            .as_ref()
            .is_some_and(|current| current.bytes + self.playback_bytes.len() > MAX_PLAYOUT_BYTES)
        {
            self.playback = None;
        }
        if self.playback.is_none() {
            self.playback = Playback::open()?;
        }
        let Some(playback) = self.playback.as_mut() else {
            return Ok(0);
        };
        playback.append(&self.playback_bytes, frames)?;
        Ok(peak(samples))
    }

    fn finish_idle_playback(&mut self) {
        if let Some(playback) = self
            .playback
            .take_if(|current| Instant::now() >= current.finish_at)
        {
            playback.finish();
        }
    }
}

struct Capture {
    gate: Option<MutexGuard<'static, ()>>,
    enabled: bool,
    pending: VecDeque<i16>,
}

impl Capture {
    async fn set_enabled(&mut self, enabled: bool) -> Result<()> {
        if enabled != self.enabled {
            self.pending.clear();
            if enabled {
                // Arm cleanup before requesting a resource that can outlive cancellation.
                self.enabled = true;
                vfile(MIC_OPEN).await?;
            } else {
                vfile(MIC_CLOSE).await?;
                self.enabled = false;
            }
        }
        Ok(())
    }

    async fn frame(&mut self) -> Result<Option<[i16; FRAME_SAMPLES]>> {
        if !self.enabled {
            return Ok(None);
        }
        let bytes = vfile(MIC_READ).await?;
        ensure!(
            bytes.len() <= FRAME_BYTES && bytes.len().is_multiple_of(CHANNELS * size_of::<i16>()),
            "invalid TRUEOS microphone frame"
        );
        self.pending.extend(bytes.chunks_exact(4).map(|pair| {
            let left = i32::from(i16::from_le_bytes([pair[0], pair[1]]));
            let right = i32::from(i16::from_le_bytes([pair[2], pair[3]]));
            ((left + right) / 2) as i16
        }));
        if self.pending.len() < FRAME_SAMPLES {
            return Ok(None);
        }
        let mut frame = [0; FRAME_SAMPLES];
        for (sample, pending) in frame.iter_mut().zip(self.pending.drain(..FRAME_SAMPLES)) {
            *sample = pending;
        }
        Ok(Some(frame))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if self.enabled {
            let gate = self.gate.take();
            tokio::spawn(async move {
                let _ = vfile(MIC_CLOSE).await;
                drop(gate);
            });
        }
    }
}

struct Playback {
    stream: Option<u64>,
    bytes: usize,
    buffered_until: Instant,
    finish_at: Instant,
}

impl Playback {
    fn open() -> Result<Option<Self>> {
        // Use the standard Jack and HTTP routing shared with PTTS.
        let stream = audio_stream(0, 0, &[])?;
        // A shared producer slot can be occupied by another audio source.
        if stream == PLAYBACK_BUSY {
            return Ok(None);
        }
        ensure!(stream > 0, "TRUEOS voice playback returned no stream");
        let now = Instant::now();
        Ok(Some(Self {
            stream: Some(stream as u64),
            bytes: 0,
            buffered_until: now,
            finish_at: now,
        }))
    }

    fn append(&mut self, pcm: &[u8], frames: usize) -> Result<()> {
        let stream = self.stream.context("TRUEOS playback stream unavailable")?;
        audio_stream(1, stream, pcm)?;
        let duration = Duration::from_secs_f64(frames as f64 / f64::from(SAMPLE_RATE));
        self.buffered_until = self.buffered_until.max(Instant::now()) + duration;
        self.finish_at = self.buffered_until + PLAYOUT_IDLE;
        self.bytes += pcm.len();
        Ok(())
    }

    fn finish(mut self) {
        if let Some(stream) = self.stream.take()
            && audio_stream(2, stream, &[]).is_err()
        {
            let _ = audio_stream(3, stream, &[]);
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        if let Some(stream) = self.stream {
            let _ = audio_stream(3, stream, &[]);
        }
    }
}

async fn vfile(path: &[u8]) -> Result<Vec<u8>> {
    trueos::async_fs::read_file(path)
        .await
        .map_err(|status| anyhow!("TRUEOS voice I/O failed ({status})"))
}

fn audio_stream(action: u32, stream: u64, pcm: &[u8]) -> Result<i64> {
    unsafe extern "C" {
        fn trueos_cabi_http_audio_stream_v1(
            action: u32,
            stream: u64,
            pcm_ptr: *const u8,
            pcm_len: usize,
        ) -> i64;
    }
    // The syscall copies the bounded PCM synchronously and never retains the guest pointer.
    let result =
        unsafe { trueos_cabi_http_audio_stream_v1(action, stream, pcm.as_ptr(), pcm.len()) };
    ensure!(
        result >= 0 || (action == 0 && result == PLAYBACK_BUSY),
        "TRUEOS voice playback failed ({result})"
    );
    Ok(result)
}

fn peak(samples: &[i16]) -> u16 {
    samples
        .iter()
        .map(|sample| sample.unsigned_abs())
        .max()
        .unwrap_or(0)
}

#[cfg(all(feature = "native-media", target_os = "trueos"))]
#[path = "../../voice-host/src/audio_track.rs"]
mod audio_track;
#[cfg(feature = "callex-protocol")]
pub mod callex_protocol;
#[cfg(feature = "voice")]
mod client;
#[cfg(feature = "voice")]
mod helper_exit;
#[cfg(all(feature = "native-media", target_os = "trueos"))]
#[path = "../../voice-host/src/incoming.rs"]
mod incoming;
#[cfg(all(feature = "voice", any(target_os = "linux", test)))]
mod linux_alsa;
#[cfg(feature = "voice")]
mod message_reader;
#[cfg(all(feature = "native-media", target_os = "trueos"))]
pub mod native;
mod protocol;
#[cfg(feature = "voice")]
mod session;
#[cfg(all(feature = "native-media", target_os = "trueos"))]
#[path = "../../voice-host/src/transport.rs"]
mod transport;
#[cfg(all(feature = "native-media", target_os = "trueos"))]
#[path = "../../voice-host/src/transport_runtime.rs"]
mod transport_runtime;
mod voice_call;
#[cfg(not(feature = "voice"))]
mod voice_disabled;

#[cfg(feature = "voice")]
pub use client::ConnectionError;
#[cfg(feature = "voice")]
pub use client::VoiceHost;
#[cfg(feature = "voice")]
pub use helper_exit::HelperExitStage;
pub use protocol::AudioControls;
pub use protocol::AudioDevice;
pub use protocol::AudioDeviceKind;
pub use protocol::AudioDeviceSelection;
pub use protocol::AudioState;
pub use protocol::MAX_FRAME_BYTES;
pub use protocol::Message;
pub use protocol::RUNTIME_ENVIRONMENT;
pub use protocol::SessionDescription;
pub use protocol::decode_frame;
pub use protocol::encode_frame;
pub use protocol::read_message;
#[cfg(feature = "voice")]
pub use session::RealtimeWebrtcSession;
#[cfg(feature = "voice")]
pub use session::RealtimeWebrtcSessionHandle;
#[cfg(feature = "voice")]
pub use session::StartedRealtimeWebrtcSession;
pub use voice_call::VoiceCall;
pub use voice_call::open_voice_lock;
#[cfg(not(feature = "voice"))]
pub use voice_disabled::ConnectionError;
#[cfg(not(feature = "voice"))]
pub use voice_disabled::RealtimeWebrtcSession;
#[cfg(not(feature = "voice"))]
pub use voice_disabled::RealtimeWebrtcSessionHandle;
#[cfg(not(feature = "voice"))]
pub use voice_disabled::StartedRealtimeWebrtcSession;
#[cfg(not(feature = "voice"))]
pub use voice_disabled::VoiceHost;

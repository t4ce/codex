//! Codex controls an independent Callex Blueprint over a kernel-authorized socket.

use std::future::Future;
use std::io;
use std::time::Duration;

use anyhow::Result;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::sleep;
use tokio::time::timeout;
use trueos::vshell::LaunchDestination;
use trueos::vshell::launch_with_destination;

use crate::AudioControls;
use crate::AudioDeviceSelection;
use crate::AudioState;
use crate::ConnectionError;
use crate::Message;
use crate::SessionDescription;
use crate::callex_protocol::ADDRESS;
use crate::callex_protocol::VERSION;
use crate::callex_protocol::read_message;
use crate::callex_protocol::write_message;

const STARTUP: Duration = Duration::from_secs(/*secs*/ 30);
const CONNECT_ATTEMPT: Duration = Duration::from_millis(/*millis*/ 500);
const CONNECT_RETRY: Duration = Duration::from_millis(/*millis*/ 250);
const COMMAND: Duration = Duration::from_secs(/*secs*/ 5);
const TRANSPORT: Duration = Duration::from_secs(/*secs*/ 20);
const METER: Duration = Duration::from_secs(/*secs*/ 1);
static STARTUP_GATE: Mutex<()> = Mutex::const_new(());

/// One ordered request owns the socket at a time. Cancellation drops it,
/// including when a partial frame is in flight.
pub(super) struct CallexClient {
    stream: TcpStream,
}

impl CallexClient {
    pub(super) async fn connect() -> Result<Self> {
        let stream = timeout(STARTUP, async {
            let _gate = STARTUP_GATE.lock().await;
            let mut install_queued = false;
            let mut launch_queued = false;
            loop {
                if let Ok(Ok(stream)) = timeout(CONNECT_ATTEMPT, TcpStream::connect(ADDRESS)).await
                {
                    return Ok(stream);
                }
                if !launch_queued {
                    match launch_with_destination("callex", "", LaunchDestination::Headless) {
                        Ok(()) => launch_queued = true,
                        // Apps imports the worker into AppDB. Keep checking for it
                        // so subsequent calls can use the installed archive too.
                        Err(-2) if !install_queued => {
                            match launch_with_destination(
                                "apps",
                                "install callex\n",
                                LaunchDestination::Headless,
                            ) {
                                Ok(()) => install_queued = true,
                                Err(-16) => {}
                                Err(status) => {
                                    return Err(io::Error::other(format!(
                                        "Callex installation request failed ({status})"
                                    )));
                                }
                            }
                        }
                        Err(-2) => {}
                        // The kernel did not enqueue a request when its launch pool was full.
                        Err(-16) => {}
                        Err(status) => {
                            return Err(io::Error::other(format!(
                                "Callex Blueprint launch failed ({status})"
                            )));
                        }
                    }
                }
                sleep(CONNECT_RETRY).await;
            }
        })
        .await??;

        // A connected peer that fails the protocol must not trigger another launch.
        let mut client = Self { stream };
        client
            .exchange(
                Message::Hello {
                    protocol: VERSION,
                    build_commit: String::new(),
                },
                Message::Ready {},
            )
            .await?;
        Ok(client)
    }

    pub(super) async fn start_transport(mut self) -> Result<(Self, SessionDescription)> {
        let Message::Offer { sdp } = self.request(Message::StartTransport {}, TRANSPORT).await?
        else {
            return Err(unexpected_reply());
        };
        Ok((self, sdp))
    }

    pub(super) async fn apply_answer(mut self, sdp: SessionDescription) -> Result<Self> {
        match self
            .request(Message::ApplyAnswer { sdp }, TRANSPORT)
            .await?
        {
            Message::TransportReady {} => Ok(self),
            Message::TransportTimedOut {} => {
                // Retry only once Callex has closed this session's control socket.
                if timeout(COMMAND, read_message(&mut self.stream))
                    .await??
                    .is_some()
                {
                    return Err(unexpected_reply());
                }
                Err(ConnectionError::NegotiationTimedOut.into())
            }
            _ => Err(unexpected_reply()),
        }
    }

    pub(super) async fn open_devices(mut self, selection: AudioDeviceSelection) -> Result<Self> {
        self.exchange(
            Message::OpenDevices { selection },
            Message::DevicesOpened {},
        )
        .await?;
        Ok(self)
    }

    pub(super) fn begin_audio_controls(
        &mut self,
        controls: AudioControls,
    ) -> Result<impl Future<Output = Result<()>> + '_> {
        Ok(self.set_audio_controls(controls))
    }

    pub(super) async fn set_audio_controls(&mut self, controls: AudioControls) -> Result<()> {
        self.exchange(
            Message::SetAudioControls { controls },
            Message::AudioControlsApplied {},
        )
        .await
    }

    pub(super) async fn inspect_audio(&mut self) -> Result<AudioState> {
        let Message::AudioState { state } = self.request(Message::InspectAudio {}, METER).await?
        else {
            return Err(unexpected_reply());
        };
        Ok(state)
    }

    pub(super) async fn close(mut self) -> Result<()> {
        self.exchange(Message::Close {}, Message::Closed {}).await
    }

    async fn exchange(&mut self, request: Message, expected: Message) -> Result<()> {
        if self.request(request, COMMAND).await? != expected {
            return Err(unexpected_reply());
        }
        Ok(())
    }

    async fn request(&mut self, request: Message, deadline: Duration) -> Result<Message> {
        timeout(deadline, async {
            write_message(&mut self.stream, &request).await?;
            read_message(&mut self.stream).await?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "Callex control socket closed")
            })
        })
        .await?
        .map_err(Into::into)
    }
}

fn unexpected_reply() -> anyhow::Error {
    io::Error::new(io::ErrorKind::InvalidData, "unexpected Callex response").into()
}

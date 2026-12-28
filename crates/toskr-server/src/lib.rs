//! Ratatoskr's server: live wave sync over WebSocket.
//!
//! A client connects to `/ws`, signs in, opens wavelets and submits changes.
//! The server applies each change to the wavelet, appends it to the wavelet's
//! change log and passes it on to everyone else who has the wavelet open. The
//! wire format is described in [`protocol`].
//!
//! All state lives in the [`Hub`], a single thread that owns the store. The
//! connection tasks here only translate between the socket and the hub.

mod hub;
pub mod protocol;

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::get;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use toskr_store::Store;

pub use crate::hub::Hub;
use crate::hub::{ConnId, Refusal, Updates, WaveletName};
use crate::protocol::{ClientMessage, ErrorCode, Frame, FrameKind, ServerMessage, to_hex};

/// Serves `store` to clients connecting to `listener` until the task is
/// dropped or the listener fails.
pub async fn serve(listener: TcpListener, store: Store) -> std::io::Result<()> {
    axum::serve(listener, router(Hub::start(store)?)).await
}

/// The server's routes, bound to a hub.
pub fn router(hub: Hub) -> Router {
    Router::new().route("/ws", get(upgrade)).with_state(hub)
}

async fn upgrade(upgrade: WebSocketUpgrade, State(hub): State<Hub>) -> Response {
    upgrade.on_upgrade(move |socket| connection(socket, hub))
}

/// One client connection, from upgrade to close.
async fn connection(mut socket: WebSocket, hub: Hub) {
    let mut session = Session {
        conn: hub.new_connection(),
        hub,
        user: None,
    };
    let (updates, mut outgoing) = mpsc::unbounded_channel::<Arc<Frame>>();

    'connection: loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else { break };
                let replies = match message {
                    Message::Text(text) => session.control(text.as_str(), &updates).await,
                    Message::Binary(bytes) => vec![session.frame(&bytes).await],
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                };
                // Replies go out before any update that arrives meanwhile, so
                // a snapshot always reaches the client ahead of the updates
                // that follow it.
                for reply in replies {
                    if socket.send(reply).await.is_err() {
                        break 'connection;
                    }
                }
            }
            Some(frame) = outgoing.recv() => {
                if let Some(bytes) = frame.encode()
                    && socket.send(Message::Binary(bytes.into())).await.is_err()
                {
                    break;
                }
            }
        }
    }
    session.hub.close(session.conn);
}

/// What the server knows about one connection.
struct Session {
    hub: Hub,
    conn: ConnId,
    /// The signed-in address, once `authenticate` has succeeded.
    user: Option<String>,
}

impl Session {
    /// Handles a JSON control message and returns what to send back.
    async fn control(&mut self, text: &str, updates: &Updates) -> Vec<Message> {
        let Ok(message) = serde_json::from_str::<ClientMessage>(text) else {
            return vec![refuse(
                ErrorCode::BadRequest,
                "the message is not a known request",
            )];
        };
        match message {
            ClientMessage::Authenticate { address, password } => {
                match self.hub.authenticate(address, password).await {
                    Some(address) => {
                        self.user = Some(address.clone());
                        vec![control(&ServerMessage::Authenticated { address })]
                    }
                    None => {
                        self.user = None;
                        vec![refuse(
                            ErrorCode::BadCredentials,
                            "the address or password is wrong",
                        )]
                    }
                }
            }
            ClientMessage::Open { wave, wavelet } => {
                let Some(user) = self.user.clone() else {
                    return vec![unauthenticated()];
                };
                let name = WaveletName {
                    wave: wave.clone(),
                    wavelet: wavelet.clone(),
                };
                let opened = self.hub.open(self.conn, user, name, updates.clone()).await;
                let opened = match opened {
                    Ok(opened) => opened,
                    Err(refusal) => return vec![refused(refusal)],
                };
                let snapshot = Frame {
                    kind: FrameKind::Snapshot,
                    wave: wave.clone(),
                    wavelet: wavelet.clone(),
                    payload: opened.snapshot,
                };
                let Some(bytes) = snapshot.encode() else {
                    return vec![refuse(ErrorCode::BadRequest, "an id is too long")];
                };
                vec![
                    control(&ServerMessage::Opened {
                        wave,
                        wavelet,
                        seq: opened.seq,
                        writer: opened.writer.to_string(),
                        writers: opened
                            .authors
                            .into_iter()
                            .map(|(writer, address)| (writer.to_string(), address))
                            .collect(),
                    }),
                    Message::Binary(bytes.into()),
                ]
            }
        }
    }

    /// Handles a binary frame, which from a client can only be an update.
    async fn frame(&self, bytes: &[u8]) -> Message {
        let Some(user) = self.user.clone() else {
            return unauthenticated();
        };
        let Some(frame) = Frame::decode(bytes).filter(|frame| frame.kind == FrameKind::Update)
        else {
            return refuse(ErrorCode::BadRequest, "the frame is not an update");
        };
        let name = WaveletName {
            wave: frame.wave,
            wavelet: frame.wavelet,
        };
        let submitted = self
            .hub
            .submit(self.conn, user, name.clone(), frame.payload)
            .await;
        match submitted {
            Ok(seq) => control(&ServerMessage::Submitted {
                wave: name.wave,
                wavelet: name.wavelet,
                seq,
            }),
            Err(Refusal::Missing(have)) => control(&ServerMessage::MissingDependencies {
                wave: name.wave,
                wavelet: name.wavelet,
                have: to_hex(&have),
            }),
            Err(refusal) => refused(refusal),
        }
    }
}

fn control(message: &ServerMessage) -> Message {
    // These messages hold only strings and numbers, so this cannot fail; an
    // empty object keeps the connection alive if it ever did.
    let text = serde_json::to_string(message).unwrap_or_else(|_| "{}".to_owned());
    Message::Text(text.into())
}

fn refuse(code: ErrorCode, message: &str) -> Message {
    control(&ServerMessage::Error {
        code,
        message: message.to_owned(),
    })
}

fn unauthenticated() -> Message {
    refuse(ErrorCode::Unauthenticated, "sign in first")
}

fn refused(refusal: Refusal) -> Message {
    match refusal {
        Refusal::Forbidden => refuse(
            ErrorCode::Forbidden,
            "there is no such wavelet, or you may not do this with it",
        ),
        // Only a submitted update can be missing dependencies, and that case
        // is answered where the wave is known. Anywhere else it is a refusal.
        Refusal::Rejected | Refusal::Missing(_) => {
            refuse(ErrorCode::Rejected, "the update was not accepted")
        }
        Refusal::UnownedWriter => refuse(
            ErrorCode::UnownedWriter,
            "the update holds changes under a writer id that was not issued to you",
        ),
        // Details of a server failure stay on the server, in its log.
        Refusal::Internal(reason) => {
            eprintln!("toskr-server: internal error: {reason}");
            refuse(ErrorCode::Internal, "the server could not do this")
        }
    }
}

#[cfg(test)]
mod tests;

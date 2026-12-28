//! What travels over the WebSocket.
//!
//! Control messages are JSON text frames. Document data travels in binary
//! frames, because updates and snapshots are opaque bytes produced by the
//! document engine:
//!
//! ```text
//! byte 0        kind: 1 = snapshot, 2 = update
//! 2 bytes       length of the wave id in bytes, big-endian
//! then          the wave id, UTF-8
//! 2 bytes       length of the wavelet id in bytes, big-endian
//! then          the wavelet id, UTF-8
//! then          the payload
//! ```
//!
//! A wave is a container of wavelets, and it is a wavelet that is opened,
//! changed and subscribed to: `conv+root` is a wave's main conversation, and
//! `user+<address>` is one participant's own data, which only they can open.
//!
//! A session runs: `authenticate`, then `open` for each wavelet of interest.
//! The server answers `open` with `opened` followed by a snapshot frame, and
//! from then on sends an update frame whenever another participant changes
//! that wavelet. A client submits its own changes as update frames and gets
//! `submitted` back for each.
//!
//! `opened` carries a writer id, issued to this participant for this wavelet
//! and this connection. The client must make its changes to the wavelet's
//! document under that id. An update bringing changes made under any id the
//! participant was not issued is refused with `unowned-writer`. A blip's
//! author is whoever was issued the writer id it was created under, so
//! nothing a client writes into a document can name someone else as author.
//!
//! An update that builds on changes the server does not have is refused with
//! `missing-dependencies`, which carries the server's version of the wave.
//! The client answers with one update holding everything since that version.
//! The server keeps nothing from the refused update.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A control message from a client.
// No `Debug`: it would put passwords in logs.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ClientMessage {
    /// Sign in. Must come before anything else.
    Authenticate { address: String, password: String },
    /// Ask for a wavelet's current state and its later updates. Without
    /// `wavelet`, the wave's main conversation is meant.
    Open {
        wave: String,
        #[serde(default = "root_wavelet")]
        wavelet: String,
    },
}

/// A control message from the server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ServerMessage {
    /// The connection is signed in as `address`.
    Authenticated { address: String },
    /// The wavelet is open. Its snapshot frame follows; `seq` is the position
    /// in the wavelet's change log that the snapshot stands at.
    ///
    /// `writer` is the writer id issued to this connection for the wavelet,
    /// in decimal. It is a string because it can be larger than a JSON
    /// reader's exact integers. `writers` maps each writer id that has
    /// changed the document so far to the address it was issued to.
    Opened {
        wave: String,
        wavelet: String,
        seq: u64,
        writer: String,
        writers: BTreeMap<String, String>,
    },
    /// An update frame was applied. `seq` is its position in the change log,
    /// or absent if the update held nothing the server did not already have.
    Submitted {
        wave: String,
        wavelet: String,
        seq: Option<u64>,
    },
    /// An update frame was refused because it builds on changes the server
    /// does not have, and nothing from it was kept. `have` is the server's
    /// version of the wave in hexadecimal (see [`to_hex`]); the client should
    /// send one update holding everything since that version.
    MissingDependencies {
        wave: String,
        wavelet: String,
        have: String,
    },
    /// The last request was refused.
    Error { code: ErrorCode, message: String },
}

fn root_wavelet() -> String {
    toskr_store::ROOT_WAVELET.to_owned()
}

/// Bytes as lower-case hexadecimal, for carrying a version in JSON.
pub fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The bytes that [`to_hex`] encoded, or `None` if `hex` is not valid.
pub fn from_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.is_ascii() || !hex.len().is_multiple_of(2) {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).ok())
        .collect()
}

/// Why a request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    /// The connection has not signed in.
    Unauthenticated,
    /// The address or password is wrong.
    BadCredentials,
    /// The wave does not exist, or the user may not do this with it. The two
    /// are not told apart, so that a wave's existence is not revealed.
    Forbidden,
    /// The message could not be understood.
    BadRequest,
    /// The update is not one the document engine accepts.
    Rejected,
    /// The update holds changes made under a writer id that was not issued
    /// to the sender.
    UnownedWriter,
    /// The server failed.
    Internal,
}

/// What a binary frame carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// A whole document, for a replica to start from.
    Snapshot,
    /// Changes to a document.
    Update,
}

/// A binary frame: document data for one wavelet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub wave: String,
    pub wavelet: String,
    pub payload: Vec<u8>,
}

impl Frame {
    /// The frame as bytes for the wire. Returns `None` if an id is too long
    /// for its two-byte length.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut bytes =
            Vec::with_capacity(5 + self.wave.len() + self.wavelet.len() + self.payload.len());
        bytes.push(match self.kind {
            FrameKind::Snapshot => 1,
            FrameKind::Update => 2,
        });
        for id in [&self.wave, &self.wavelet] {
            let length = u16::try_from(id.len()).ok()?;
            bytes.extend_from_slice(&length.to_be_bytes());
            bytes.extend_from_slice(id.as_bytes());
        }
        bytes.extend_from_slice(&self.payload);
        Some(bytes)
    }

    /// Reads a frame from the wire. Returns `None` if it is malformed.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&kind, rest) = bytes.split_first()?;
        let kind = match kind {
            1 => FrameKind::Snapshot,
            2 => FrameKind::Update,
            _ => return None,
        };
        let (wave, rest) = take_id(rest)?;
        let (wavelet, payload) = take_id(rest)?;
        Some(Self {
            kind,
            wave,
            wavelet,
            payload: payload.to_vec(),
        })
    }
}

/// Reads a length-prefixed id from the front of `bytes`.
fn take_id(bytes: &[u8]) -> Option<(String, &[u8])> {
    let (length, rest) = bytes.split_first_chunk::<2>()?;
    let length = usize::from(u16::from_be_bytes(*length));
    if rest.len() < length {
        return None;
    }
    let (id, rest) = rest.split_at(length);
    Some((std::str::from_utf8(id).ok()?.to_owned(), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        for (kind, wave, wavelet, payload) in [
            (
                FrameKind::Snapshot,
                "example.org/w+1",
                "conv+root",
                b"abc".as_slice(),
            ),
            (FrameKind::Update, "", "", b"".as_slice()),
            (
                FrameKind::Update,
                "wåve",
                "user+ada@example.org",
                &[0, 255, 2],
            ),
        ] {
            let frame = Frame {
                kind,
                wave: wave.to_owned(),
                wavelet: wavelet.to_owned(),
                payload: payload.to_vec(),
            };
            assert_eq!(Frame::decode(&frame.encode().unwrap()), Some(frame));
        }
    }

    #[test]
    fn malformed_frames_are_refused() {
        assert_eq!(Frame::decode(b""), None);
        assert_eq!(Frame::decode(&[9, 0, 0]), None);
        assert_eq!(Frame::decode(&[1, 0]), None);
        assert_eq!(Frame::decode(&[1, 0, 5, b'w']), None);
        assert_eq!(Frame::decode(&[1, 0, 1, 0xff, 0, 0]), None);
        // A wave id with no wavelet id after it.
        assert_eq!(Frame::decode(&[1, 0, 1, b'w']), None);
        assert_eq!(Frame::decode(&[1, 0, 1, b'w', 0, 3, b'c']), None);
        for (wave, wavelet) in [(70_000, 1), (1, 70_000)] {
            let long = Frame {
                kind: FrameKind::Update,
                wave: "w".repeat(wave),
                wavelet: "c".repeat(wavelet),
                payload: Vec::new(),
            };
            assert_eq!(long.encode(), None);
        }
    }

    #[test]
    fn hex_round_trips_and_refuses_rubbish() {
        assert_eq!(to_hex(&[0, 1, 0xab, 0xff]), "0001abff");
        assert_eq!(from_hex("0001abff"), Some(vec![0, 1, 0xab, 0xff]));
        assert_eq!(from_hex(""), Some(Vec::new()));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex("é0"), None);
    }

    #[test]
    fn control_messages_use_kebab_case_tags() {
        // Without a wavelet, a wave's main conversation is meant.
        let open: ClientMessage = serde_json::from_str(r#"{"type":"open","wave":"w+1"}"#).unwrap();
        assert!(
            open == ClientMessage::Open {
                wave: "w+1".into(),
                wavelet: "conv+root".into()
            }
        );
        let own: ClientMessage =
            serde_json::from_str(r#"{"type":"open","wave":"w+1","wavelet":"user+a@b.example"}"#)
                .unwrap();
        assert!(
            own == ClientMessage::Open {
                wave: "w+1".into(),
                wavelet: "user+a@b.example".into()
            }
        );
        let error = ServerMessage::Error {
            code: ErrorCode::BadCredentials,
            message: "no".into(),
        };
        assert_eq!(
            serde_json::to_string(&error).unwrap(),
            r#"{"type":"error","code":"bad-credentials","message":"no"}"#
        );
    }
}

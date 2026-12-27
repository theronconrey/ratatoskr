//! What travels over the WebSocket.
//!
//! Control messages are JSON text frames. Document data travels in binary
//! frames, because updates and snapshots are opaque bytes produced by the
//! document engine:
//!
//! ```text
//! byte 0        kind: 1 = snapshot, 2 = update
//! bytes 1..3    length of the wave id in bytes, big-endian
//! then          the wave id, UTF-8
//! then          the payload
//! ```
//!
//! A session runs: `authenticate`, then `open` for each wave of interest. The
//! server answers `open` with `opened` followed by a snapshot frame, and from
//! then on sends an update frame whenever another participant changes that
//! wave. A client submits its own changes as update frames and gets
//! `submitted` back for each.
//!
//! An update that builds on changes the server does not have is refused with
//! `missing-dependencies`, which carries the server's version of the wave.
//! The client answers with one update holding everything since that version.
//! The server keeps nothing from the refused update.

use serde::{Deserialize, Serialize};

/// A control message from a client.
// No `Debug`: it would put passwords in logs.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ClientMessage {
    /// Sign in. Must come before anything else.
    Authenticate { address: String, password: String },
    /// Ask for a wave's current state and its later updates.
    Open { wave: String },
}

/// A control message from the server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ServerMessage {
    /// The connection is signed in as `address`.
    Authenticated { address: String },
    /// The wave is open. Its snapshot frame follows; `seq` is the position in
    /// the wave's change log that the snapshot stands at.
    Opened { wave: String, seq: u64 },
    /// An update frame was applied. `seq` is its position in the change log,
    /// or absent if the update held nothing the server did not already have.
    Submitted { wave: String, seq: Option<u64> },
    /// An update frame was refused because it builds on changes the server
    /// does not have, and nothing from it was kept. `have` is the server's
    /// version of the wave in hexadecimal (see [`to_hex`]); the client should
    /// send one update holding everything since that version.
    MissingDependencies { wave: String, have: String },
    /// The last request was refused.
    Error { code: ErrorCode, message: String },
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

/// A binary frame: document data for one wave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub wave: String,
    pub payload: Vec<u8>,
}

impl Frame {
    /// The frame as bytes for the wire. Returns `None` if the wave id is too
    /// long for its two-byte length.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let id = self.wave.as_bytes();
        let length = u16::try_from(id.len()).ok()?;
        let mut bytes = Vec::with_capacity(3 + id.len() + self.payload.len());
        bytes.push(match self.kind {
            FrameKind::Snapshot => 1,
            FrameKind::Update => 2,
        });
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(id);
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
        let (length, rest) = rest.split_first_chunk::<2>()?;
        let length = usize::from(u16::from_be_bytes(*length));
        if rest.len() < length {
            return None;
        }
        let (id, payload) = rest.split_at(length);
        Some(Self {
            kind,
            wave: std::str::from_utf8(id).ok()?.to_owned(),
            payload: payload.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        for (kind, wave, payload) in [
            (FrameKind::Snapshot, "w+1", b"abc".as_slice()),
            (FrameKind::Update, "", b"".as_slice()),
            (FrameKind::Update, "wåve", &[0, 255, 2]),
        ] {
            let frame = Frame {
                kind,
                wave: wave.to_owned(),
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
        assert_eq!(Frame::decode(&[1, 0, 1, 0xff]), None);
        let long = Frame {
            kind: FrameKind::Update,
            wave: "w".repeat(70_000),
            payload: Vec::new(),
        };
        assert_eq!(long.encode(), None);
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
        let open: ClientMessage = serde_json::from_str(r#"{"type":"open","wave":"w+1"}"#).unwrap();
        assert!(open == ClientMessage::Open { wave: "w+1".into() });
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

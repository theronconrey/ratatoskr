//! What travels over the WebSocket. This is protocol version 1.
//!
//! # Messages
//!
//! Control messages are JSON text messages. Document data travels in binary
//! frames, because updates and snapshots are opaque bytes produced by the
//! document engine.
//!
//! Every request carries an `id` the client chooses, a whole number from 1
//! to 4294967295. The reply to a request, or the error that refuses it,
//! carries the same id, so a client may send requests without waiting and
//! still tell the answers apart. What the server sends unasked carries id 0.
//! An error that refuses a request about a wavelet names the wave and the
//! wavelet.
//!
//! # A session
//!
//! 1. `hello`, with the protocol version the client speaks. The server
//!    answers `welcome`. Anything else first, or a version the server does
//!    not speak, is refused and the connection is closed. The refusal of a
//!    version lists the versions the server does speak.
//! 2. `authenticate`.
//! 3. `open` for each wavelet of interest. The server answers `opened`,
//!    followed by one frame under the same id that brings the client level
//!    with the server, and from then on sends an update frame whenever
//!    another participant changes that wavelet.
//! 4. The client submits its own changes as update frames and gets
//!    `submitted` back for each.
//!
//! A wave is a container of wavelets, and it is a wavelet that is opened,
//! changed and subscribed to: `conv+root` is a wave's main conversation, and
//! `user+<address>` is one participant's own data, which only they can open.
//!
//! # Catching up
//!
//! A client that already holds a copy of a wavelet's document sends the
//! document's version with `open`. The server then sends only the changes
//! that copy lacks, as an update frame, or no frame at all if it lacks
//! nothing. Without a version the server sends a snapshot frame. `opened`
//! says which, in `catch_up`.
//!
//! # Positions
//!
//! `opened` and `submitted` report the server's position in the wavelet's
//! change log and the hash of the log entry there. An update frame the
//! server passes on carries the position and hash of its entry. The position
//! with its hash is the coordinate for a point in the wavelet's history:
//! the hash covers everything logged up to it. A document version is used
//! only for catching up.
//!
//! # Writers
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
//!
//! # Access
//!
//! Only a participant of a wavelet can open it. To anyone else it is
//! refused with `forbidden`, as a wavelet that does not exist is. A
//! participant has a role: `full`, or `read-only`, which lets them open the
//! wavelet and be sent its changes and nothing more. A change from a
//! read-only participant is refused with `read-only` and not kept.
//!
//! A participant with full access changes who takes part with
//! `add-participant`, `remove-participant` and `set-role`, each answered
//! with `participants`. Each change is an entry in the wavelet's change
//! log. A removed participant loses access at once: their connections stop
//! being sent the wavelet's changes, and anything they send for it is
//! refused with `forbidden`. A change of role counts from the next thing
//! the participant sends. The server asks its store on every change, so a
//! removal made by other means counts as well.
//!
//! # Read state
//!
//! What a participant has read is theirs alone. It is kept in their own
//! wavelet of the wave, `user+<address>`, which they open and change like
//! any other and nobody else can open. The server reads it to answer
//! `unread`: the number of blips in the wave that someone else has changed
//! since the participant's read position for the blip, or for its whole
//! conversation, whichever is later.
//!
//! # History
//!
//! A wavelet's change log is its history, and a participant can read the
//! wavelet as it stood at any position of it. `history` is answered with
//! the log's entries after a position, oldest first: for each, its
//! position and hash, what it did, who did it and when. At most
//! [`MAX_HISTORY_ENTRIES`] come in one answer; the answer also says where
//! the log ends, so a client asks again from the last entry it was given
//! until it has reached the end. Asked from the end or beyond it, the
//! answer has no entries.
//!
//! `history-at` asks for the wavelet at one position, from 0, before
//! anything happened, to the log's last, which is the wavelet as it is
//! now. The answer is `history-at`, with who took part at that position,
//! followed by one snapshot frame under the same id holding the document as
//! it stood there. A request may give the hash it expects at the position;
//! if the log holds another, or has no such position, the request is
//! refused with `no-such-position`.
//!
//! A participant's own wavelet is made the first time they open it. Until
//! then its history is empty: `history` answers no entries and position 0,
//! and `history-at` serves position 0 only.
//!
//! History is read-only, and reading it changes nothing and subscribes to
//! nothing. Whoever may open a wavelet now may read all of its history,
//! including what happened before they were added, as in Wave; nobody else
//! may read any of it, and someone who has been removed may not read what
//! they once could.
//!
//! # Frames
//!
//! ```text
//! 1 byte        kind: 1 = snapshot, 2 = update, 3 = presence
//! 4 bytes       request id, big-endian; 0 when nobody asked
//! 2 bytes       length of the wave id in bytes, big-endian
//! then          the wave id, UTF-8
//! 2 bytes       length of the wavelet id in bytes, big-endian
//! then          the wavelet id, UTF-8
//! 2 bytes       length of the kind's own header in bytes, big-endian
//! then          the kind's own header
//! then          the payload
//! ```
//!
//! Every frame has this shape whatever its kind, so that a frame of a kind
//! the reader does not know can be read and skipped. A client skips such a
//! frame. The server refuses one with `unsupported` and carries on.
//!
//! The kind's own header is empty in frames from a client. In an update
//! frame from the server it is the log position as 8 bytes, big-endian,
//! and then the 32 bytes of the hash there. In a snapshot frame from the
//! server it is the same, for the position the snapshot stands at, which
//! for the frame that follows `history-at` is the position asked for.
//!
//! # Presence
//!
//! A client says where its user is in a wavelet it has open, for author
//! indicators, with a presence frame. The payload is the client's own and
//! at most [`MAX_PRESENCE_BYTES`] long; the web client sends JSON naming
//! the blip and a position in its text. The server keeps nothing. It
//! passes the frame on to the others who have the wavelet open, with a
//! header it writes itself: the sender's connection number in decimal, a
//! line feed, and the address the sender is signed in as. A presence with
//! an empty payload means the connection is no longer there; the server
//! sends one when a connection closes. A presence frame gets no answer
//! unless it is refused.
//!
//! # The wave list
//!
//! `waves` is answered with the waves the participant takes part in, each
//! with its title and its count of unread blips. `create-wave` makes a new
//! wave. The client then opens a wave's wavelets as above.
//!
//! # Search
//!
//! `search` is answered with `search-results`: the waves the participant
//! takes part in whose title, or one message of a conversation they take
//! part in, holds every word of the query, the best match first. Case and
//! accents do not matter, and the last word may be the start of a longer
//! one, so a client can ask again at each keystroke. The answer repeats the
//! query, so that a client can tell an answer to something it has since
//! typed past. A query with no letters or digits in it, or one longer than
//! 200 bytes, finds nothing.
//!
//! Search reads an index beside the store that is built from the store and
//! can be deleted. Who may see a hit is asked of the store when the search
//! runs, not of the index, so someone removed from a conversation stops
//! finding it at once.
//!
//! # Contacts
//!
//! Each account keeps a list of contacts: addresses, each with a name that
//! may be empty. `contacts` is answered with the list. `add-contact` adds
//! an address, or gives one already there a new name, and
//! `remove-contact` takes one away; both are answered with the list as it
//! then stands. The list is its owner's alone. A contact need not have an
//! account on this server. A list holds at most 2000; one more is refused
//! with `limit-reached`.
//!
//! # Closing
//!
//! A wavelet stays open on a connection until the connection ends or the
//! client sends `close` for it, which is answered with `closed`. After
//! that its changes are not sent, apart from any already on their way,
//! which may arrive after `closed`; an update for it is refused as for any
//! wavelet that is not open, and the others who have it open are told the
//! connection has gone from it, by a presence with nothing in it. Closing
//! a wavelet that is not open is answered the same way and does nothing.
//! A client closes a wave's wavelets when its user leaves the wave, so
//! that the server knows they no longer have it in front of them.
//!
//! # Notifications
//!
//! An account can be told by email about changes to its waves: `never`,
//! `immediately`, `hourly` or `daily`. `notifications` is answered with
//! the mode in force, the address the mail goes to if one has been set,
//! and whether this server sends mail at all. `set-notifications` chooses
//! a mode and is answered the same way.
//!
//! The address is not the account's, which is a name on this server and
//! not a mailbox, and it cannot be set over this protocol: whoever runs
//! the server sets it, so that a signed-in account cannot have the server
//! send mail to an address of its choosing. Until it is set, or on a
//! server that does not send mail, a mode can be chosen and nothing is
//! sent.
//!
//! Nobody is mailed about a wave while they have one of its conversations
//! open on any connection, and opening one counts as having been back to
//! the wave, after which they are told of its next news.
//!
//! # Limits
//!
//! A message from a client longer than [`MAX_MESSAGE_BYTES`] is refused
//! with `too-large`. One more than twice that long closes the connection.
//!
//! A request made too often is refused with `rate-limited` and not carried
//! out. The connection stays as it was, and the message says how long until
//! the same request would be taken. Two things are limited: failed
//! `authenticate`s, for an account and from an address, after which even the
//! right password is refused for a time; and, once signed in, every control
//! message other than `authenticate` and `close`, on a connection and over
//! all of an account's connections. A refused `authenticate`, like a failed
//! one, leaves the connection signed out. Any `authenticate` on a connection
//! that is signed in closes every wavelet the connection has open, whoever
//! it then signs in as: what was open was open to the account before. Whoever runs the server sets how
//! many, here and below.
//!
//! Updates are limited too, on a connection and over all of an account's,
//! but are not refused. One that comes too soon is taken when its time
//! comes, and until then nothing more is read from the connection, which
//! goes on being sent others' changes. A client that waits for `submitted`
//! before it sends what has changed since then sends fewer and larger
//! updates, and loses nothing. A long update counts as several, one for
//! every 4096 bytes. Presence is counted with the updates, and one that
//! comes too soon is dropped without an answer: the next says where the
//! user is by then.
//!
//! A connection over the number one address may have is refused with HTTP
//! status 429 in place of the upgrade. One that is not signed in is closed
//! after a time, counted from when it was made or was last signed in. The
//! server sends a WebSocket ping now and then, and closes a connection that
//! has sent nothing, a pong included, by the time of the next, or that does
//! not take what it is sent.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The protocol version described here, and the only one spoken.
pub const PROTOCOL_VERSION: u32 = 1;

/// The longest message the server accepts from a client, in bytes.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// The longest payload of a presence frame, in bytes.
pub const MAX_PRESENCE_BYTES: usize = 4096;

/// A control message from a client.
// No `Debug`: it would put passwords in logs.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ClientMessage {
    /// Opens the session. Must come before anything else.
    Hello { id: u32, version: u32 },
    /// Sign in. Must come before opening anything.
    Authenticate {
        id: u32,
        address: String,
        password: String,
    },
    /// Ask for a wavelet's current state and its later updates. Without
    /// `wavelet`, the wave's main conversation is meant. `version` is the
    /// version of the copy the client already holds, in hexadecimal.
    Open {
        id: u32,
        wave: String,
        #[serde(default = "root_wavelet")]
        wavelet: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// Ask which blips of a wave are unread for the signed-in participant.
    Unread { id: u32, wave: String },
    /// Ask for the waves the signed-in participant takes part in.
    Waves { id: u32 },
    /// Create a wave with the signed-in participant as its first
    /// participant.
    CreateWave { id: u32, title: String },
    /// Add a participant to a wavelet. Without `role`, with full access.
    /// Someone who is already a participant keeps the role they have.
    AddParticipant {
        id: u32,
        wave: String,
        #[serde(default = "root_wavelet")]
        wavelet: String,
        address: String,
        #[serde(default)]
        role: RoleName,
    },
    /// Remove a participant from a wavelet.
    RemoveParticipant {
        id: u32,
        wave: String,
        #[serde(default = "root_wavelet")]
        wavelet: String,
        address: String,
    },
    /// Set what a participant may do in a wavelet.
    SetRole {
        id: u32,
        wave: String,
        #[serde(default = "root_wavelet")]
        wavelet: String,
        address: String,
        role: RoleName,
    },
    /// Ask for the entries of a wavelet's history after position `after`,
    /// or from its start.
    History {
        id: u32,
        wave: String,
        #[serde(default = "root_wavelet")]
        wavelet: String,
        #[serde(default)]
        after: u64,
    },
    /// Ask for the waves in which `query` is found.
    Search { id: u32, query: String },
    /// Ask for the signed-in account's contacts.
    Contacts { id: u32 },
    /// Add a contact, or give one already there this name.
    AddContact {
        id: u32,
        address: String,
        #[serde(default)]
        name: String,
    },
    /// Remove a contact.
    RemoveContact { id: u32, address: String },
    /// Stop having a wavelet open: no more of its changes are sent, and
    /// the account no longer counts as having it open on this connection.
    Close {
        id: u32,
        wave: String,
        #[serde(default = "root_wavelet")]
        wavelet: String,
    },
    /// Ask how the signed-in account is told about changes by email.
    Notifications { id: u32 },
    /// Choose when to be told: `never`, `immediately`, `hourly` or
    /// `daily`.
    SetNotifications { id: u32, mode: String },
    /// Ask for a wavelet as it stood at position `seq` of its history. With
    /// `hash`, in hexadecimal, only if the log's entry there has that hash.
    HistoryAt {
        id: u32,
        wave: String,
        #[serde(default = "root_wavelet")]
        wavelet: String,
        seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
    },
}

/// A wave found by `search`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SearchResult {
    pub wave: String,
    /// The wave's title as it is now.
    pub title: String,
    /// The conversation and the blip whose text matched. Both are absent
    /// when it was the title that matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wavelet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blip: Option<String>,
    /// The matching text with a little of what is around it, in pieces.
    pub snippet: Vec<SnippetPiece>,
}

/// A piece of a search result's text.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SnippetPiece {
    pub text: String,
    /// Whether this piece is one of the words searched for.
    pub hit: bool,
}

/// One of an account's contacts.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ContactEntry {
    pub address: String,
    pub name: String,
}

/// The most entries one `history` answer carries.
pub const MAX_HISTORY_ENTRIES: usize = 500;

/// One entry of a wavelet's history.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct HistoryItem {
    /// The position in the wavelet's change log, from 1.
    pub seq: u64,
    /// The hash of the log's entry there, in hexadecimal.
    pub hash: String,
    /// What the entry did: `update` for a change to the document,
    /// `add-participant`, `remove-participant` or `set-role`. A client
    /// treats a name it does not know as a change it cannot describe.
    pub event: String,
    /// Who did it, if the log says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// When the server logged it, in seconds since 1970.
    pub at: i64,
    /// The participant added, removed or given a role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The role given, for `set-role`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<RoleName>,
}

/// What a participant may do in a wavelet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoleName {
    /// Read the wavelet, change it, and change who takes part.
    #[default]
    Full,
    /// Read the wavelet only.
    ReadOnly,
}

/// A wave as the wave list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct WaveEntry {
    pub wave: String,
    pub title: String,
    /// When the wave last changed, in seconds since 1970.
    pub updated_at: i64,
    /// How many of its blips are unread for the participant asking.
    pub unread: u64,
}

/// A participant of a wavelet and what they may do.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Participant {
    pub address: String,
    pub role: RoleName,
}

/// How the frame that follows `opened` brings the client level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CatchUp {
    /// A snapshot frame follows: the whole document.
    Snapshot,
    /// An update frame follows: the changes the client's copy lacks.
    Update,
    /// No frame follows: the client's copy lacks nothing.
    None,
}

/// A control message from the server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ServerMessage {
    /// The session is open and will speak `version`.
    Welcome { id: u32, version: u32 },
    /// The connection is signed in as `address`, whose display name is
    /// `name`.
    Authenticated {
        id: u32,
        address: String,
        name: String,
    },
    /// The wavelet is open. `seq` is the position in the wavelet's change
    /// log that the server's copy stands at and `hash` the hash of the log
    /// entry there, in hexadecimal. `catch_up` says what frame follows.
    ///
    /// `writer` is the writer id issued to this connection for the wavelet,
    /// in decimal. It is a string because it can be larger than a JSON
    /// reader's exact integers. `writers` maps each writer id that has
    /// changed the document so far to the address it was issued to.
    ///
    /// `role` is what this participant may do in the wavelet, and
    /// `participants` is everyone who takes part in it, in the order they
    /// were added.
    Opened {
        id: u32,
        wave: String,
        wavelet: String,
        role: RoleName,
        participants: Vec<Participant>,
        seq: u64,
        hash: String,
        catch_up: CatchUp,
        writer: String,
        writers: BTreeMap<String, String>,
    },
    /// An update frame was accepted. If `logged`, `seq` and `hash` are the
    /// position and hash of its entry in the change log. If not, the update
    /// held nothing the server did not already have, nothing was logged, and
    /// they are where the log stands.
    Submitted {
        id: u32,
        wave: String,
        wavelet: String,
        logged: bool,
        seq: u64,
        hash: String,
    },
    /// An update frame was refused because it builds on changes the server
    /// does not have, and nothing from it was kept. `have` is the server's
    /// version of the wave in hexadecimal (see [`to_hex`]); the client should
    /// send one update holding everything since that version.
    MissingDependencies {
        id: u32,
        wave: String,
        wavelet: String,
        have: String,
    },
    /// The blips of the wave that are unread for the signed-in participant:
    /// how many, and which, by the id of the conversation they are in, over
    /// the conversations the participant takes part in.
    Unread {
        id: u32,
        wave: String,
        count: u64,
        blips: BTreeMap<String, Vec<String>>,
    },
    /// The waves the signed-in participant takes part in, the most recently
    /// changed first.
    Waves { id: u32, waves: Vec<WaveEntry> },
    /// The wave that `create-wave` made. Its main conversation is
    /// `conv+root`, with the creator as its only participant so far.
    WaveCreated { id: u32, wave: WaveEntry },
    /// The answer to `add-participant`, `remove-participant` and
    /// `set-role`: the wavelet's participants as they now stand, in the
    /// order they were added, and the log position and hash after the
    /// change. A request that changed nothing gets the same answer.
    Participants {
        id: u32,
        wave: String,
        wavelet: String,
        seq: u64,
        hash: String,
        participants: Vec<Participant>,
    },
    /// Entries of the wavelet's history, oldest first, starting after the
    /// position asked for. `seq` and `hash` are where the log ends: if the
    /// last entry given is before that, there are more to ask for.
    History {
        id: u32,
        wave: String,
        wavelet: String,
        seq: u64,
        hash: String,
        entries: Vec<HistoryItem>,
    },
    /// The wavelet as it stood at position `seq`, whose hash is `hash`. A
    /// snapshot frame under the same id follows with the document.
    /// `participants` is who took part at that position, and `writers`
    /// maps each writer id that had changed the document by then to the
    /// address it was issued to.
    HistoryAt {
        id: u32,
        wave: String,
        wavelet: String,
        seq: u64,
        hash: String,
        participants: Vec<Participant>,
        writers: BTreeMap<String, String>,
    },
    /// The waves found for `query`, the best match first.
    SearchResults {
        id: u32,
        query: String,
        hits: Vec<SearchResult>,
    },
    /// The signed-in account's contacts, in order of name.
    Contacts {
        id: u32,
        contacts: Vec<ContactEntry>,
    },
    /// The wavelet is no longer open on this connection, whether or not it
    /// was.
    Closed {
        id: u32,
        wave: String,
        wavelet: String,
    },
    /// How the signed-in account is told about changes by email: the mode,
    /// the address the mail goes to if whoever runs the server has set
    /// one, and whether this server sends mail.
    Notifications {
        id: u32,
        mode: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        email: Option<String>,
        sending: bool,
    },
    /// The request with this id was refused. `wave` and `wavelet` are given
    /// when the request was about a wavelet. `supported` lists the protocol
    /// versions the server speaks, when the refusal is about the version.
    Error {
        id: u32,
        code: ErrorCode,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wave: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wavelet: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        supported: Option<Vec<u32>>,
    },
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
    /// The session has not been opened with `hello`.
    HelloRequired,
    /// The server does not speak the protocol version asked for.
    UnsupportedVersion,
    /// The connection has not signed in.
    Unauthenticated,
    /// The address or password is wrong.
    BadCredentials,
    /// The wave does not exist, or the user may not do this with it. The two
    /// are not told apart, so that a wave's existence is not revealed.
    Forbidden,
    /// The message could not be understood.
    BadRequest,
    /// The frame is of a kind the server does not take.
    Unsupported,
    /// The message is longer than the server accepts.
    TooLarge,
    /// The update is not one the document engine accepts.
    Rejected,
    /// The participant may read the wavelet but not change it or who takes
    /// part in it.
    ReadOnly,
    /// The update holds changes made under a writer id that was not issued
    /// to the sender.
    UnownedWriter,
    /// The wavelet's history has no such position, or the entry there
    /// does not have the hash the request gave.
    NoSuchPosition,
    /// Something the account keeps a limited number of is full.
    LimitReached,
    /// This was asked too often. It was not carried out, and may be asked
    /// again after the time the message gives.
    RateLimited,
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
    /// Where a participant is in a wavelet right now. Passed on and not
    /// kept.
    Presence,
    /// A kind this version does not know, with its number.
    Unknown(u8),
}

impl FrameKind {
    fn number(self) -> u8 {
        match self {
            Self::Snapshot => 1,
            Self::Update => 2,
            Self::Presence => 3,
            Self::Unknown(number) => number,
        }
    }

    pub(crate) fn from_number(number: u8) -> Self {
        match number {
            1 => Self::Snapshot,
            2 => Self::Update,
            3 => Self::Presence,
            other => Self::Unknown(other),
        }
    }
}

/// A position in a wavelet's change log and the hash of the entry there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub seq: u64,
    pub hash: [u8; 32],
}

/// A binary frame: document data for one wavelet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    /// The id of the request this frame makes or answers, or 0.
    pub id: u32,
    pub wave: String,
    pub wavelet: String,
    /// The kind's own header.
    pub header: Vec<u8>,
    pub payload: Vec<u8>,
}

impl Frame {
    /// The frame as bytes for the wire. Returns `None` if an id or the
    /// kind's header is too long for its two-byte length.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut bytes = Vec::with_capacity(
            11 + self.wave.len() + self.wavelet.len() + self.header.len() + self.payload.len(),
        );
        bytes.push(self.kind.number());
        bytes.extend_from_slice(&self.id.to_be_bytes());
        for part in [self.wave.as_bytes(), self.wavelet.as_bytes(), &self.header] {
            let length = u16::try_from(part.len()).ok()?;
            bytes.extend_from_slice(&length.to_be_bytes());
            bytes.extend_from_slice(part);
        }
        bytes.extend_from_slice(&self.payload);
        Some(bytes)
    }

    /// Reads a frame from the wire, of any kind. Returns `None` if it is
    /// malformed.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&kind, rest) = bytes.split_first()?;
        let (id, rest) = rest.split_first_chunk::<4>()?;
        let (wave, rest) = take_part(rest)?;
        let (wavelet, rest) = take_part(rest)?;
        let (header, payload) = take_part(rest)?;
        Some(Self {
            kind: FrameKind::from_number(kind),
            id: u32::from_be_bytes(*id),
            wave: std::str::from_utf8(wave).ok()?.to_owned(),
            wavelet: std::str::from_utf8(wavelet).ok()?.to_owned(),
            header: header.to_vec(),
            payload: payload.to_vec(),
        })
    }

    /// The log position in the header of a snapshot or update frame from
    /// the server, if it has one.
    pub fn position(&self) -> Option<Position> {
        let (seq, hash) = self.header.split_first_chunk::<8>()?;
        Some(Position {
            seq: u64::from_be_bytes(*seq),
            hash: <[u8; 32]>::try_from(hash).ok()?,
        })
    }

    /// The header that carries a log position.
    pub fn position_header(position: Position) -> Vec<u8> {
        let mut header = Vec::with_capacity(40);
        header.extend_from_slice(&position.seq.to_be_bytes());
        header.extend_from_slice(&position.hash);
        header
    }
}

/// Reads a length-prefixed part from the front of `bytes`.
fn take_part(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, rest) = bytes.split_first_chunk::<2>()?;
    let length = usize::from(u16::from_be_bytes(*length));
    if rest.len() < length {
        return None;
    }
    Some(rest.split_at(length))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(kind: FrameKind, wave: &str, wavelet: &str, payload: &[u8]) -> Frame {
        Frame {
            kind,
            id: 7,
            wave: wave.to_owned(),
            wavelet: wavelet.to_owned(),
            header: Vec::new(),
            payload: payload.to_vec(),
        }
    }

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
            (FrameKind::Unknown(200), "w", "conv+root", b"later"),
        ] {
            let mut frame = frame(kind, wave, wavelet, payload);
            assert_eq!(Frame::decode(&frame.encode().unwrap()), Some(frame.clone()));
            assert_eq!(frame.position(), None);
            let position = Position {
                seq: 0x0102_0304_0506_0708,
                hash: [9; 32],
            };
            frame.header = Frame::position_header(position);
            frame.id = u32::MAX;
            let decoded = Frame::decode(&frame.encode().unwrap()).unwrap();
            assert_eq!(decoded, frame);
            assert_eq!(decoded.position(), Some(position));
        }
    }

    #[test]
    fn frame_layout_is_as_documented() {
        let mut frame = frame(FrameKind::Update, "w", "cv", b"pay");
        frame.id = 0x0a0b_0c0d;
        frame.header = vec![0xee];
        assert_eq!(
            frame.encode().unwrap(),
            [
                2, 0x0a, 0x0b, 0x0c, 0x0d, 0, 1, b'w', 0, 2, b'c', b'v', 0, 1, 0xee, b'p', b'a',
                b'y'
            ]
        );
    }

    #[test]
    fn malformed_frames_are_refused() {
        assert_eq!(Frame::decode(b""), None);
        // No request id.
        assert_eq!(Frame::decode(&[1, 0, 0]), None);
        // A wave id shorter than its length says, and one that is not text.
        assert_eq!(Frame::decode(&[1, 0, 0, 0, 1, 0, 5, b'w']), None);
        assert_eq!(
            Frame::decode(&[1, 0, 0, 0, 1, 0, 1, 0xff, 0, 0, 0, 0]),
            None
        );
        // A wave id with no wavelet id after it, and no header after that.
        assert_eq!(Frame::decode(&[1, 0, 0, 0, 1, 0, 1, b'w']), None);
        assert_eq!(
            Frame::decode(&[1, 0, 0, 0, 1, 0, 1, b'w', 0, 1, b'c']),
            None
        );
        assert_eq!(
            Frame::decode(&[1, 0, 0, 0, 1, 0, 1, b'w', 0, 1, b'c', 0, 2, 0]),
            None
        );
        for (wave, wavelet, header) in [(70_000, 1, 0), (1, 70_000, 0), (1, 1, 70_000)] {
            let long = Frame {
                kind: FrameKind::Update,
                id: 1,
                wave: "w".repeat(wave),
                wavelet: "c".repeat(wavelet),
                header: vec![0; header],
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
        let open: ClientMessage =
            serde_json::from_str(r#"{"type":"open","id":3,"wave":"w+1"}"#).unwrap();
        assert!(
            open == ClientMessage::Open {
                id: 3,
                wave: "w+1".into(),
                wavelet: "conv+root".into(),
                version: None,
            }
        );
        let own: ClientMessage = serde_json::from_str(
            r#"{"type":"open","id":4,"wave":"w+1","wavelet":"user+a@b.example","version":"00ff"}"#,
        )
        .unwrap();
        assert!(
            own == ClientMessage::Open {
                id: 4,
                wave: "w+1".into(),
                wavelet: "user+a@b.example".into(),
                version: Some("00ff".into()),
            }
        );
        let error = ServerMessage::Error {
            id: 9,
            code: ErrorCode::BadCredentials,
            message: "no".into(),
            wave: None,
            wavelet: None,
            supported: None,
        };
        assert_eq!(
            serde_json::to_string(&error).unwrap(),
            r#"{"type":"error","id":9,"code":"bad-credentials","message":"no"}"#
        );
        let refused = ServerMessage::Error {
            id: 1,
            code: ErrorCode::UnsupportedVersion,
            message: "no".into(),
            wave: None,
            wavelet: None,
            supported: Some(vec![1]),
        };
        assert_eq!(
            serde_json::to_string(&refused).unwrap(),
            r#"{"type":"error","id":1,"code":"unsupported-version","message":"no","supported":[1]}"#
        );
        assert_eq!(serde_json::to_string(&CatchUp::None).unwrap(), r#""none""#);
    }
}

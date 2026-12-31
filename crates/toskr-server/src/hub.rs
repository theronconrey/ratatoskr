//! The hub: one thread that owns the store and every open wavelet.
//!
//! This is Hula's store agent, in process. Connections never touch the store
//! or a document themselves. They send the hub a command and wait for the
//! answer, so every change to a wavelet happens in one place, in one order,
//! and opening a wavelet and subscribing to its updates is a single step with
//! nothing able to slip in between.
//!
//! Access is decided wavelet by wavelet. A conversation wavelet can be opened
//! by its participants. A participant's own wavelet, `user+<address>`, can be
//! opened only by that participant, and only if they take part in the wave.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};
use toskr_mail::{MailConfig, Outcome, Timing};
use toskr_store::{
    CONVERSATION_PREFIX, NotificationSetting, NotifyMode, PasswordCheck, QueuedMail,
};
use toskr_store::{
    Contact, Head, MAX_SEARCH_HITS, Role, SearchHit, Store, StoreError, USER_DATA_PREFIX, WaveMeta,
};
use toskr_wave::{HistoryEntry, Wave, WaveError, Wavelet};

use crate::limits::{Guard, Limits};
use crate::protocol::{Frame, FrameKind, Position};

/// Identifies one connection for as long as it lasts.
pub(crate) type ConnId = u64;

/// Where a connection receives the update frames of the wavelets it has open.
pub(crate) type Updates = UnboundedSender<Arc<Frame>>;

/// Why the hub refused a request.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// The wavelet does not exist, or the user may not do this with it.
    Forbidden,
    /// The update is not one the document engine accepts.
    Rejected,
    /// The version sent with `open` is not a document version.
    BadVersion,
    /// The address given is not an address.
    BadAddress,
    /// The title given for a wave is empty or too long.
    BadTitle,
    /// The participant may read the wavelet but not change it.
    ReadOnly,
    /// The update holds changes under a writer id that is not the sender's.
    UnownedWriter,
    /// The update builds on changes the wavelet does not have. Carries the
    /// wavelet's version, so the client can send everything since then.
    Missing(Vec<u8>),
    /// The wavelet's history has no such position.
    NoSuchPosition,
    BadName,
    LimitReached,
    /// The store or the hub failed.
    Internal(String),
}

impl From<WaveError> for Refusal {
    fn from(err: WaveError) -> Self {
        match err {
            WaveError::NotParticipant(_) => Self::Forbidden,
            WaveError::ReadOnly(_) => Self::ReadOnly,
            WaveError::Store(StoreError::InvalidAddress(_)) => Self::BadAddress,
            WaveError::Document(_) | WaveError::Forged(_) => Self::Rejected,
            WaveError::UnownedWriter { .. } => Self::UnownedWriter,
            WaveError::MissingDependencies { have } => Self::Missing(have),
            WaveError::NoSuchPosition { .. } => Self::NoSuchPosition,
            WaveError::Store(StoreError::InvalidContactName(_)) => Self::BadName,
            WaveError::Store(StoreError::ContactAddressTooLong(_)) => Self::BadAddress,
            WaveError::Store(StoreError::TooManyContacts(_)) => Self::LimitReached,
            other => Self::Internal(other.to_string()),
        }
    }
}

/// Names one wavelet: the wave it belongs to and its id within that wave.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WaveletName {
    pub wave: String,
    pub wavelet: String,
}

/// A wavelet's state when it was opened: where its log stands, what brings
/// the client level with it, the writer id issued to the connection, and
/// who owns each writer id that has changed the document.
pub(crate) struct Opened {
    /// What the participant may do in the wavelet.
    pub role: Role,
    /// Who takes part in the wavelet, and what each may do.
    pub participants: Vec<(String, Role)>,
    pub head: Head,
    pub catch_up: CaughtUp,
    pub writer: u64,
    pub authors: Vec<(u64, String)>,
}

/// What brings a client that opens a wavelet level with the server.
pub(crate) enum CaughtUp {
    /// The whole document, for a client that holds nothing.
    Snapshot(Vec<u8>),
    /// The changes the client's copy lacks.
    Update(Vec<u8>),
    /// The client's copy lacks nothing.
    Nothing,
}

/// The ids of a wave's unread blips, by the id of the conversation they are
/// in.
pub(crate) type UnreadBlips = Vec<(String, Vec<String>)>;

/// A wave as the wave list shows it to one participant.
pub(crate) struct WaveSummary {
    pub id: String,
    pub title: String,
    pub updated_at: i64,
    /// How many of its blips are unread for the participant.
    pub unread: u64,
}

/// A change to who takes part in a wavelet.
pub(crate) enum MembershipChange {
    Add { address: String, role: Role },
    Remove { address: String },
    SetRole { address: String, role: Role },
}

/// A wavelet's participants after a change, and where its log stands.
pub(crate) struct Members {
    pub head: Head,
    pub participants: Vec<(String, Role)>,
}

/// What the hub needs to make notification mail: how to write and sign
/// it, and the delays of the rules for when.
#[derive(Debug)]
pub struct MailAgent {
    pub config: MailConfig,
    pub timing: Timing,
}

/// A change to an account's contacts.
pub(crate) enum ContactChange {
    Add { address: String, name: String },
    Remove { address: String },
}

/// Entries of a wavelet's history and where its log ends.
pub(crate) struct History {
    pub head: Head,
    pub entries: Vec<HistoryEntry>,
}

/// A wavelet as it stood at one position of its history.
pub(crate) struct Past {
    pub head: Head,
    pub snapshot: Vec<u8>,
    pub participants: Vec<(String, Role)>,
    pub authors: Vec<(u64, String)>,
}

/// The result of an accepted update: whether it was logged, and the log
/// position it was logged at, or where the log stands if it was not.
pub(crate) struct Submitted {
    pub logged: bool,
    pub head: Head,
}

impl Command {
    /// Whose request it is, if it is one whose cost grows with what is in a
    /// wave. (The wave list bounds its own: see [`waves`].)
    fn asked_by(&self) -> Option<&str> {
        match self {
            Self::Open { address, .. }
            | Self::Unread { address, .. }
            | Self::History { address, .. }
            | Self::HistoryAt { address, .. }
            | Self::Search { address, .. } => Some(address),
            _ => None,
        }
    }
}

/// Ends the process if the hub's thread stops on a fault. Without the hub
/// nothing can be served, and a process that stays up answering every
/// request with a refusal looks healthy to whatever would restart it.
struct EndWithHub;

impl Drop for EndWithHub {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("toskr-server: the hub stopped on a fault; ending, to be started again");
            // Tests run many servers in one process and look at what the
            // others then do.
            if !cfg!(test) {
                std::process::exit(70);
            }
        }
    }
}

/// What came of an attempt to sign in.
pub(crate) enum SignIn {
    /// Signed in, to the account with this address as stored and this
    /// display name.
    Done { address: String, name: String },
    /// The address or password is wrong.
    Wrong,
    /// Too many attempts have failed. The password was not checked. Another
    /// attempt is allowed after this long.
    Limited(Duration),
    /// The server could not look the account up. Nothing is known about the
    /// password. The reason is for the server's log.
    Unavailable(Refusal),
}

/// What signing in to an account needs from the store.
struct Credentials {
    check: PasswordCheck,
    address: String,
    name: String,
}

enum Command {
    /// Do nothing after this: whatever was asked before it has been done.
    Stop,
    Credentials {
        address: String,
        reply: oneshot::Sender<Result<Option<Credentials>, Refusal>>,
    },
    Open {
        conn: ConnId,
        address: String,
        name: WaveletName,
        version: Option<Vec<u8>>,
        updates: Updates,
        reply: oneshot::Sender<Result<Opened, Refusal>>,
    },
    Submit {
        conn: ConnId,
        address: String,
        name: WaveletName,
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<Submitted, Refusal>>,
    },
    Unread {
        address: String,
        wave: String,
        reply: oneshot::Sender<Result<UnreadBlips, Refusal>>,
    },
    Waves {
        address: String,
        reply: oneshot::Sender<Result<Vec<WaveSummary>, Refusal>>,
    },
    CreateWave {
        address: String,
        title: String,
        reply: oneshot::Sender<Result<WaveSummary, Refusal>>,
    },
    Presence {
        conn: ConnId,
        name: WaveletName,
        payload: Vec<u8>,
        reply: oneshot::Sender<Result<(), Refusal>>,
    },
    Membership {
        address: String,
        name: WaveletName,
        change: MembershipChange,
        reply: oneshot::Sender<Result<Members, Refusal>>,
    },
    History {
        address: String,
        name: WaveletName,
        after: u64,
        limit: usize,
        reply: oneshot::Sender<Result<History, Refusal>>,
    },
    HistoryAt {
        address: String,
        name: WaveletName,
        seq: u64,
        hash: Option<Vec<u8>>,
        reply: oneshot::Sender<Result<Past, Refusal>>,
    },
    Search {
        address: String,
        query: String,
        reply: oneshot::Sender<Result<Vec<SearchHit>, Refusal>>,
    },
    Notify {
        now: i64,
        reply: oneshot::Sender<Result<usize, String>>,
    },
    DueMail {
        now: i64,
        limit: usize,
        reply: oneshot::Sender<Vec<QueuedMail>>,
    },
    MailOutcome {
        mail: QueuedMail,
        outcome: Outcome,
        now: i64,
    },
    Notifications {
        address: String,
        set: Option<NotifyMode>,
        now: i64,
        reply: oneshot::Sender<Result<(NotificationSetting, bool), Refusal>>,
    },
    Contacts {
        address: String,
        change: Option<ContactChange>,
        reply: oneshot::Sender<Result<Vec<Contact>, Refusal>>,
    },
    Close {
        conn: ConnId,
        /// The one wavelet to close, or every wavelet the connection has
        /// open.
        only: Option<WaveletName>,
    },
}

/// A handle to the hub. Cheap to clone; the hub stops when the last handle
/// is dropped.
#[derive(Clone)]
pub struct Hub {
    commands: Sender<Command>,
    next_conn: Arc<AtomicU64>,
    pub(crate) guard: Arc<Guard>,
    /// Turns true when the server is to stop. Whatever has to finish first
    /// holds a receiver of it until it has.
    pub(crate) stopping: Arc<watch::Sender<bool>>,
    /// Closed when the hub's thread has ended and the store is closed.
    ended: watch::Receiver<()>,
}

impl Hub {
    /// Starts the hub on its own thread, with `store` as the one store it
    /// serves. It makes no notification mail.
    pub fn start(store: Store, limits: &Limits) -> std::io::Result<Self> {
        Self::start_with(store, None, limits)
    }

    /// Starts the hub, which with `mail` also makes notification mail when
    /// asked to: see [`Hub::notify`].
    pub fn start_with(
        store: Store,
        mail: Option<MailAgent>,
        limits: &Limits,
    ) -> std::io::Result<Self> {
        Self::start_guarded(store, mail, Guard::new(limits))
    }

    pub(crate) fn start_guarded(
        store: Store,
        mail: Option<MailAgent>,
        guard: Guard,
    ) -> std::io::Result<Self> {
        let guard = Arc::new(guard);
        let spending = Arc::clone(&guard);
        let (commands, inbox) = channel();
        let (running, ended) = watch::channel(());
        thread::Builder::new()
            .name("toskr-hub".to_owned())
            .spawn(move || {
                // Let go of last, after the store.
                let _running = running;
                let _end = EndWithHub;
                run(&store, &inbox, mail.as_ref(), &spending);
                drop(store);
            })?;
        Ok(Self {
            commands,
            next_conn: Arc::new(AtomicU64::new(1)),
            guard,
            stopping: Arc::new(watch::Sender::new(false)),
            ended,
        })
    }

    /// Whether the hub's thread has ended and the store is closed.
    #[cfg(test)]
    pub(crate) fn has_ended(&self) -> bool {
        self.ended.has_changed().is_err()
    }

    /// Stops the hub once it has done everything already asked of it, and
    /// waits until the store is closed.
    pub(crate) async fn stop(&self) {
        self.send(Command::Stop);
        // Nothing is ever sent: this waits for the thread to end.
        while self.ended.clone().changed().await.is_ok() {}
    }

    pub(crate) fn new_connection(&self) -> ConnId {
        self.next_conn.fetch_add(1, Ordering::Relaxed)
    }

    /// Checks a password given on a connection from `from`, unless too many
    /// attempts have failed. The hub only looks the account up: the check
    /// itself is slow, and is done on a thread of its own so that the waves
    /// do not wait for it.
    pub(crate) async fn authenticate(
        &self,
        from: IpAddr,
        address: String,
        password: String,
    ) -> SignIn {
        if let Some(wait) = self.guard.no_attempt(from, &address) {
            return SignIn::Limited(wait);
        }
        // Counted only when its turn comes, so that many people signing in
        // at once are not taken for as many failures.
        let _turn = self.guard.turn().await;
        let attempt = match self.guard.attempt(from, &address) {
            Ok(attempt) => attempt,
            Err(wait) => return SignIn::Limited(wait),
        };
        let (reply, answer) = oneshot::channel();
        self.send(Command::Credentials { address, reply });
        let account = match answer.await {
            Ok(Ok(Some(account))) => account,
            Ok(Ok(None)) => return SignIn::Wrong,
            // The store could not be read, or the hub has stopped. That is
            // not a wrong password, and does not count as one.
            failed => {
                self.guard.not_made(&attempt);
                return SignIn::Unavailable(match failed {
                    Ok(Err(refusal)) => refusal,
                    _ => stopped(),
                });
            }
        };
        let Credentials {
            check,
            address,
            name,
        } = account;
        let checker = Arc::clone(&self.guard.checker);
        let checked = tokio::task::spawn_blocking(move || checker(&check, &password)).await;
        if !checked.unwrap_or(false) {
            return SignIn::Wrong;
        }
        self.guard.succeeded(&attempt);
        SignIn::Done { address, name }
    }

    /// Opens a wavelet for a connection and subscribes it to later updates.
    pub(crate) async fn open(
        &self,
        conn: ConnId,
        address: String,
        name: WaveletName,
        version: Option<Vec<u8>>,
        updates: Updates,
    ) -> Result<Opened, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Open {
            conn,
            address,
            name,
            version,
            updates,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Applies a connection's update to a wavelet it has open and passes it
    /// on to the wavelet's other subscribers.
    pub(crate) async fn submit(
        &self,
        conn: ConnId,
        address: String,
        name: WaveletName,
        bytes: Vec<u8>,
    ) -> Result<Submitted, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Submit {
            conn,
            address,
            name,
            bytes,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// The waves `address` takes part in, most recently changed first.
    pub(crate) async fn waves(&self, address: String) -> Result<Vec<WaveSummary>, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Waves { address, reply });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Creates a wave with `address` as its first participant.
    pub(crate) async fn create_wave(
        &self,
        address: String,
        title: String,
    ) -> Result<WaveSummary, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::CreateWave {
            address,
            title,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Passes a connection's presence in a wavelet on to the others who
    /// have it open. Nothing is kept.
    pub(crate) async fn presence(
        &self,
        conn: ConnId,
        name: WaveletName,
        payload: Vec<u8>,
    ) -> Result<(), Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Presence {
            conn,
            name,
            payload,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// The blips of a wave that are unread for `address`, by conversation.
    pub(crate) async fn unread(
        &self,
        address: String,
        wave: String,
    ) -> Result<UnreadBlips, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Unread {
            address,
            wave,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Changes who takes part in a wavelet, on behalf of `address`.
    pub(crate) async fn membership(
        &self,
        address: String,
        name: WaveletName,
        change: MembershipChange,
    ) -> Result<Members, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Membership {
            address,
            name,
            change,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Up to `limit` entries of a wavelet's history after position
    /// `after`, for `address`.
    pub(crate) async fn history(
        &self,
        address: String,
        name: WaveletName,
        after: u64,
        limit: usize,
    ) -> Result<History, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::History {
            address,
            name,
            after,
            limit,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// A wavelet as it stood at position `seq` of its history, for
    /// `address`. With `hash`, only if the log's entry there has it.
    pub(crate) async fn history_at(
        &self,
        address: String,
        name: WaveletName,
        seq: u64,
        hash: Option<Vec<u8>>,
    ) -> Result<Past, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::HistoryAt {
            address,
            name,
            seq,
            hash,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Makes the notification mail that is due at `now` and puts it in the
    /// queue. Returns how many were made: none on a hub that makes no
    /// mail.
    pub async fn notify(&self, now: i64) -> Result<usize, String> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Notify { now, reply });
        answer
            .await
            .unwrap_or_else(|_| Err("the hub stopped".to_owned()))
    }

    /// Up to `limit` queued messages that are due to be sent at `now`, less
    /// what is over a recipient's daily limit, which is given up.
    pub async fn due_mail(&self, now: i64, limit: usize) -> Vec<QueuedMail> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::DueMail { now, limit, reply });
        answer.await.unwrap_or_default()
    }

    /// Records what became of an attempt to send a queued message.
    pub fn mail_outcome(&self, mail: QueuedMail, outcome: Outcome, now: i64) {
        self.send(Command::MailOutcome { mail, outcome, now });
    }

    /// How `address` is told about changes by email, after choosing the
    /// mode `set` if one is given, and whether this hub makes mail.
    pub(crate) async fn notifications(
        &self,
        address: String,
        set: Option<NotifyMode>,
        now: i64,
    ) -> Result<(NotificationSetting, bool), Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Notifications {
            address,
            set,
            now,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// The waves `address` may read in which `query` is found.
    pub(crate) async fn search(
        &self,
        address: String,
        query: String,
    ) -> Result<Vec<SearchHit>, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Search {
            address,
            query,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// The contacts of `address`, after making `change` to them if one is
    /// given.
    pub(crate) async fn contacts(
        &self,
        address: String,
        change: Option<ContactChange>,
    ) -> Result<Vec<Contact>, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Contacts {
            address,
            change,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Ends a connection's subscriptions.
    pub(crate) fn close(&self, conn: ConnId) {
        self.send(Command::Close { conn, only: None });
    }

    /// Ends a connection's subscription to one wavelet. It is no longer
    /// sent the wavelet's changes, and no longer counts as having it open.
    pub(crate) fn close_wavelet(&self, conn: ConnId, name: WaveletName) {
        self.send(Command::Close {
            conn,
            only: Some(name),
        });
    }

    fn send(&self, command: Command) {
        // If the hub has stopped, the reply channel is dropped with the
        // command and the caller sees that as a refusal.
        let _ = self.commands.send(command);
    }
}

fn stopped() -> Refusal {
    Refusal::Internal("the hub has stopped".to_owned())
}

fn internal<E: std::fmt::Display>(err: E) -> Refusal {
    Refusal::Internal(err.to_string())
}

/// A wavelet held open because at least one connection is subscribed to it.
struct OpenWavelet<'s> {
    wavelet: Wavelet<'s>,
    subscribers: Vec<Subscriber>,
}

/// A connection that has a wavelet open.
struct Subscriber {
    conn: ConnId,
    /// The participant the connection is signed in as.
    address: String,
    updates: Updates,
    /// The writer id issued to the connection for this wavelet.
    writer: u64,
}

type OpenWavelets<'s> = HashMap<WaveletName, OpenWavelet<'s>>;

fn run(store: &Store, inbox: &Receiver<Command>, mail: Option<&MailAgent>, guard: &Guard) {
    // The search index holds nothing the store does not. Whatever it lacks,
    // because its file was deleted or a change was never indexed, is put
    // back before anything is served.
    match toskr_wave::catch_up_search_index(store) {
        Ok(0) => {}
        Ok(indexed) => eprintln!("toskr-server: indexed {indexed} conversations for search"),
        Err(err) => {
            eprintln!("toskr-server: the search index could not be brought up to date: {err}")
        }
    }
    let mut open_wavelets: OpenWavelets<'_> = HashMap::new();
    let mut counts = UnreadCounts::default();
    while let Ok(command) = inbox.recv() {
        let asked_by = command.asked_by().map(str::to_owned);
        let began = Instant::now();
        match command {
            Command::Stop => break,
            Command::Credentials { address, reply } => {
                let _ = reply.send(credentials(store, &address));
            }
            Command::Open {
                conn,
                address,
                name,
                version,
                updates,
                reply,
            } => {
                let conversation = name
                    .wavelet
                    .starts_with(CONVERSATION_PREFIX)
                    .then(|| name.wave.clone());
                let opened = open(
                    store,
                    &mut open_wavelets,
                    conn,
                    &address,
                    name,
                    version.as_deref(),
                    updates,
                );
                // Having a conversation of a wave open is having been back
                // to it: whatever mail they had about it, the next news is
                // theirs to hear. The record is the mail agent's alone, so
                // failing to make it does not fail the opening.
                if let (Ok(_), Some(wave)) = (&opened, conversation) {
                    let _ = store.visited(&address, &wave);
                }
                let _ = reply.send(opened);
            }
            Command::Submit {
                conn,
                address,
                name,
                bytes,
                reply,
            } => {
                let _ = reply.send(submit(
                    store,
                    &mut open_wavelets,
                    conn,
                    &address,
                    &name,
                    &bytes,
                ));
            }
            Command::Unread {
                address,
                wave,
                reply,
            } => {
                let _ = reply.send(unread(store, &address, &wave));
            }
            Command::Membership {
                address,
                name,
                change,
                reply,
            } => {
                let _ = reply.send(membership(
                    store,
                    &mut open_wavelets,
                    &address,
                    &name,
                    change,
                ));
            }
            Command::Waves { address, reply } => {
                let _ = reply.send(waves(store, &mut counts, &address, Instant::now()));
            }
            Command::CreateWave {
                address,
                title,
                reply,
            } => {
                // For the test of what happens when this thread stops.
                #[cfg(test)]
                assert!(
                    title != crate::tests::FAULT_TITLE,
                    "a fault a test asked for"
                );
                let _ = reply.send(create_wave(store, &address, &title));
            }
            Command::Presence {
                conn,
                name,
                payload,
                reply,
            } => {
                let _ = reply.send(presence(store, &mut open_wavelets, conn, &name, payload));
            }
            Command::History {
                address,
                name,
                after,
                limit,
                reply,
            } => {
                let _ = reply.send(history(store, &address, &name, after, limit));
            }
            Command::HistoryAt {
                address,
                name,
                seq,
                hash,
                reply,
            } => {
                let _ = reply.send(history_at(store, &address, &name, seq, hash.as_deref()));
            }
            Command::Search {
                address,
                query,
                reply,
            } => {
                let _ = reply.send(
                    store
                        .search(&address, &query, MAX_SEARCH_HITS)
                        .map_err(|err| Refusal::from(WaveError::from(err))),
                );
            }
            Command::Notify { now, reply } => {
                let made = match mail {
                    None => Ok(0),
                    Some(agent) => {
                        // A participant has a wave open while a connection
                        // signed in as them is subscribed to one of its
                        // conversations.
                        let is_open = |address: &str, wave: &str| {
                            open_wavelets.iter().any(|(name, open)| {
                                name.wave == wave
                                    && name.wavelet.starts_with(CONVERSATION_PREFIX)
                                    && open
                                        .subscribers
                                        .iter()
                                        .any(|subscriber| subscriber.address == address)
                            })
                        };
                        toskr_mail::notify(store, &agent.config, now, &agent.timing, &is_open)
                            .map_err(|err| err.to_string())
                    }
                };
                let _ = reply.send(made);
            }
            Command::DueMail { now, limit, reply } => {
                let per_day = mail
                    .map_or_else(Timing::default, |agent| agent.timing)
                    .per_day;
                let due = toskr_mail::mail_to_send(store, now, limit, per_day);
                let due = due.unwrap_or_else(|err| {
                    eprintln!("toskr-server: the mail queue could not be read: {err}");
                    Vec::new()
                });
                let _ = reply.send(due);
            }
            Command::MailOutcome { mail, outcome, now } => {
                if let Err(err) = toskr_mail::record_outcome(store, &mail, &outcome, now) {
                    eprintln!("toskr-server: an attempt to send mail could not be recorded: {err}");
                }
            }
            Command::Notifications {
                address,
                set,
                now,
                reply,
            } => {
                let answer = || -> Result<(NotificationSetting, bool), StoreError> {
                    if let Some(mode) = set {
                        store.set_notification_mode(&address, mode, now)?;
                    }
                    Ok((store.notification_setting(&address)?, mail.is_some()))
                };
                let _ = reply.send(answer().map_err(|err| Refusal::from(WaveError::from(err))));
            }
            Command::Contacts {
                address,
                change,
                reply,
            } => {
                let _ = reply.send(contacts(store, &address, change));
            }
            Command::Close { conn, only } => {
                open_wavelets.retain(|name, open| {
                    if only.as_ref().is_some_and(|only| only != name) {
                        return true;
                    }
                    let had = open.subscribers.len();
                    let address = open
                        .subscribers
                        .iter()
                        .find(|subscriber| subscriber.conn == conn)
                        .map(|subscriber| subscriber.address.clone());
                    open.subscribers
                        .retain(|subscriber| subscriber.conn != conn);
                    // The others are told the connection is no longer
                    // there, by a presence with nothing in it.
                    if let Some(address) = address.filter(|_| open.subscribers.len() < had) {
                        let gone = presence_frame(name, conn, &address, Vec::new());
                        open.subscribers.retain(|subscriber| {
                            subscriber.updates.send(Arc::clone(&gone)).is_ok()
                        });
                    }
                    !open.subscribers.is_empty()
                });
            }
        }
        if let Some(account) = asked_by {
            guard.spent(&account, began.elapsed());
        }
    }
}

/// What signing in to the account at `address` needs, if there is one.
/// Refused only if the store could not be read.
fn credentials(store: &Store, address: &str) -> Result<Option<Credentials>, Refusal> {
    // What cannot be an address is no account's.
    let found = |err: StoreError| match err {
        StoreError::InvalidAddress(_) => Ok(None),
        err => Err(internal(err)),
    };
    let check = match store.password_check(address) {
        Ok(Some(check)) => check,
        Ok(None) => return Ok(None),
        Err(err) => return found(err),
    };
    Ok(store
        .account(address)
        .map_err(internal)?
        .map(|account| Credentials {
            check,
            address: account.address,
            name: account.display_name,
        }))
}

/// Counts a participant's unread blips in a wave, from the store: the
/// conversations' logs and the participant's own read positions. A wave
/// that does not exist and one the participant is not in are refused alike.
fn unread(store: &Store, address: &str, wave: &str) -> Result<UnreadBlips, Refusal> {
    if !store.takes_part(wave, address).map_err(internal)? {
        return Err(Refusal::Forbidden);
    }
    Ok(Wave::open(store, wave)?
        .unread(address)?
        .into_iter()
        .map(|(wavelet, blips)| (wavelet, blips.iter().map(ToString::to_string).collect()))
        .collect())
}

/// The waves a participant takes part in, each with its unread count.
///
/// Counting takes the longest, and the waves are whatever anybody has added
/// the participant to. So a count is kept for as long as its wave does not
/// change, and only so much time goes into counting again: a wave that is
/// not reached is listed with the count it had, or none, and has its turn at
/// a later listing. The most recently changed come first.
fn waves(
    store: &Store,
    counts: &mut UnreadCounts,
    address: &str,
    now: Instant,
) -> Result<Vec<WaveSummary>, Refusal> {
    let listed = store.waves_of(address).map_err(internal)?;
    let counted = counts.of(address, now);
    let mut before = std::mem::take(&mut counted.waves);
    listed
        .into_iter()
        .map(|wave| {
            let position = store.wave_position(&wave.id).map_err(internal)?;
            let known = before.remove(&wave.id);
            if let Some((at, unread)) = known
                && (at == position || counted.time.is_zero())
            {
                counted.waves.insert(wave.id.clone(), (at, unread));
                return Ok(summary(wave, unread));
            }
            if counted.time.is_zero() {
                return Ok(summary(wave, 0));
            }
            let began = Instant::now();
            let read = Wave::open(store, &wave.id).and_then(|open| open.unread_count(address));
            counted.time = counted.time.saturating_sub(began.elapsed());
            let unread = match read {
                Ok(unread) => {
                    counted.waves.insert(wave.id.clone(), (position, unread));
                    unread
                }
                // A wave that cannot be read is still listed, so that one
                // of them does not take the whole list away; it counts
                // nothing unread, and the fault is in the server's log.
                Err(err) => {
                    eprintln!("toskr-server: wave {} could not be read: {err}", wave.id);
                    0
                }
            };
            Ok(summary(wave, unread))
        })
        .collect()
}

fn summary(wave: WaveMeta, unread: u64) -> WaveSummary {
    WaveSummary {
        unread,
        id: wave.id,
        title: wave.title,
        updated_at: wave.updated_at,
    }
}

/// The unread counts last worked out for the wave lists.
#[derive(Default)]
struct UnreadCounts {
    accounts: HashMap<String, AccountCounts>,
}

struct AccountCounts {
    /// Wave id to the wave's position when it was counted, and the count.
    waves: HashMap<String, (u64, u64)>,
    /// The time that may still go into counting for this account.
    time: Duration,
    at: Instant,
}

/// The most time that goes into one account's counts at once, and what part
/// of the time after that.
const COUNTING_TIME: Duration = Duration::from_secs(1);
const COUNTING_SHARE: u32 = 10;

impl UnreadCounts {
    /// An account's counts, with the time that has come free since.
    fn of(&mut self, address: &str, now: Instant) -> &mut AccountCounts {
        let counts = self
            .accounts
            .entry(address.to_owned())
            .or_insert_with(|| AccountCounts {
                waves: HashMap::new(),
                time: COUNTING_TIME,
                at: now,
            });
        let free = now.saturating_duration_since(counts.at) / COUNTING_SHARE;
        counts.time = (counts.time + free).min(COUNTING_TIME);
        counts.at = now;
        counts
    }
}

/// The longest title a wave can be given, in bytes.
const MAX_TITLE_BYTES: usize = 200;

fn create_wave(store: &Store, address: &str, title: &str) -> Result<WaveSummary, Refusal> {
    let title = title.trim();
    if title.is_empty() || title.len() > MAX_TITLE_BYTES {
        return Err(Refusal::BadTitle);
    }
    let wave = Wave::create(store, title, address)?;
    let meta = store
        .wave(wave.id())
        .map_err(internal)?
        .ok_or_else(|| internal("the wave just created is not there"))?;
    Ok(WaveSummary {
        id: meta.id,
        title: meta.title,
        updated_at: meta.updated_at,
        unread: 0,
    })
}

/// A presence frame as the server passes it on: the header names the
/// connection and the participant it is signed in as, which the server
/// knows and the sender cannot choose.
fn presence_frame(name: &WaveletName, conn: ConnId, address: &str, payload: Vec<u8>) -> Arc<Frame> {
    Arc::new(Frame {
        kind: FrameKind::Presence,
        id: 0,
        wave: name.wave.clone(),
        wavelet: name.wavelet.clone(),
        header: format!("{conn}\n{address}").into_bytes(),
        payload,
    })
}

/// Passes a connection's presence on to the others with the wavelet open.
fn presence(
    store: &Store,
    open_wavelets: &mut OpenWavelets<'_>,
    conn: ConnId,
    name: &WaveletName,
    payload: Vec<u8>,
) -> Result<(), Refusal> {
    let open = open_wavelets.get_mut(name).ok_or(Refusal::Forbidden)?;
    prune(store, name, open)?;
    let address = open
        .subscribers
        .iter()
        .find(|subscriber| subscriber.conn == conn)
        .map(|subscriber| subscriber.address.clone())
        .ok_or(Refusal::Forbidden)?;
    let frame = presence_frame(name, conn, &address, payload);
    open.subscribers.retain(|subscriber| {
        subscriber.conn == conn || subscriber.updates.send(Arc::clone(&frame)).is_ok()
    });
    Ok(())
}

/// Drops the subscribers of an open wavelet who may no longer read it:
/// those who have been removed from it, or, for a participant's own
/// wavelet, who no longer take part in the wave. The store is asked, so a
/// removal counts however it was made.
///
/// If the store cannot say, nobody is dropped and this fails, and the
/// caller must then send them nothing. They are asked about again before
/// anything is sent, so nobody shut out meanwhile is sent a wave's changes,
/// and nobody who was not loses a wave they had open to a passing fault.
fn prune(store: &Store, name: &WaveletName, open: &mut OpenWavelet<'_>) -> Result<(), Refusal> {
    let mut shut_out = Vec::new();
    for subscriber in &open.subscribers {
        if !may_open(store, &subscriber.address, name)? {
            shut_out.push(subscriber.conn);
        }
    }
    open.subscribers
        .retain(|subscriber| !shut_out.contains(&subscriber.conn));
    Ok(())
}

/// Changes who takes part in a conversation, and drops at once the
/// subscriptions of anyone the change shuts out.
fn membership<'s>(
    store: &'s Store,
    open_wavelets: &mut OpenWavelets<'s>,
    address: &str,
    name: &WaveletName,
    change: MembershipChange,
) -> Result<Members, Refusal> {
    // A participant's own wavelet has one participant, for good. Anything
    // else the caller cannot open is refused without saying whether it
    // exists.
    if name.wavelet.starts_with(USER_DATA_PREFIX) || !may_open(store, address, name)? {
        return Err(Refusal::Forbidden);
    }
    // Through the open wavelet if there is one, so that it stays level
    // with its log.
    let mut unopened;
    let wavelet = match open_wavelets.get_mut(name) {
        Some(open) => &mut open.wavelet,
        None => {
            unopened = Wavelet::open(store, &name.wave, &name.wavelet)?;
            &mut unopened
        }
    };
    match change {
        MembershipChange::Add {
            address: added,
            role,
        } => {
            // Someone already there keeps the role they have. Added and
            // given the role in one step, so that nothing going wrong in
            // between leaves a reader able to write.
            wavelet.add_participant_as(address, &added, role)?;
        }
        MembershipChange::Remove { address: removed } => {
            wavelet.remove_participant(address, &removed)?;
        }
        MembershipChange::SetRole {
            address: changed,
            role,
        } => {
            wavelet.set_role(address, &changed, role)?;
        }
    }
    let members = Members {
        head: wavelet.head()?,
        participants: wavelet.roles()?,
    };
    // Someone removed from this conversation may also have stopped taking
    // part in the wave, which closes their own wavelet to them.
    for (open_name, open) in open_wavelets.iter_mut() {
        if open_name.wave == name.wave
            && (open_name == name || open_name.wavelet.starts_with(USER_DATA_PREFIX))
        {
            // The change is made. Should this fail, whoever it shut out is
            // dropped before anything more is sent.
            if let Err(Refusal::Internal(err)) = prune(store, open_name, open) {
                eprintln!("toskr-server: could not see who may still read a wave: {err}");
            }
        }
    }
    open_wavelets.retain(|_, open| !open.subscribers.is_empty());
    Ok(members)
}

/// Whether `address`, a signed-in account's address as stored, may open the
/// wavelet. A wave or wavelet that does not exist is simply not allowed, so
/// the answer does not reveal what exists.
fn may_open(store: &Store, address: &str, name: &WaveletName) -> Result<bool, Refusal> {
    if let Some(owner) = name.wavelet.strip_prefix(USER_DATA_PREFIX) {
        // A participant's own wavelet: theirs alone, and only while they
        // take part in the wave.
        return Ok(owner == address && store.takes_part(&name.wave, address).map_err(internal)?);
    }
    store
        .is_participant(&name.wave, &name.wavelet, address)
        .map_err(internal)
}

/// An account's contacts, after a change to them if one is asked for. The
/// account is the one the connection signed in as: there is no way to name
/// another's.
fn contacts(
    store: &Store,
    address: &str,
    change: Option<ContactChange>,
) -> Result<Vec<Contact>, Refusal> {
    let changed = match change {
        None => Ok(false),
        Some(ContactChange::Add {
            address: contact,
            name,
        }) => store.add_contact(address, &contact, &name),
        Some(ContactChange::Remove { address: contact }) => store.remove_contact(address, &contact),
    };
    changed.map_err(|err| Refusal::from(WaveError::from(err)))?;
    store
        .contacts(address)
        .map_err(|err| Refusal::from(WaveError::from(err)))
}

/// Whether the wavelet has been made. A participant's own wavelet is made
/// the first time they open it, so until then it has no history.
fn exists(store: &Store, name: &WaveletName) -> Result<bool, Refusal> {
    Ok(store
        .wavelets(&name.wave)
        .map_err(internal)?
        .contains(&name.wavelet))
}

/// Entries of a wavelet's history, for someone who may open it now. The
/// rule is the one for opening, asked of the store each time, so a removed
/// participant is refused what they could read before, and a wavelet that
/// does not exist is refused like one that is someone else's.
fn history(
    store: &Store,
    address: &str,
    name: &WaveletName,
    after: u64,
    limit: usize,
) -> Result<History, Refusal> {
    if !may_open(store, address, name)? {
        return Err(Refusal::Forbidden);
    }
    if !exists(store, name)? {
        return Ok(History {
            head: Head {
                seq: 0,
                hash: toskr_store::chain_start(&name.wave, &name.wavelet),
            },
            entries: Vec::new(),
        });
    }
    Ok(History {
        head: store.head(&name.wave, &name.wavelet).map_err(internal)?,
        entries: Wavelet::history(store, &name.wave, &name.wavelet, after, limit)?,
    })
}

/// A wavelet as it stood at one position, for someone who may open it now.
/// It is read from the log into a document of its own: the open wavelet
/// that subscribers share is not touched.
fn history_at(
    store: &Store,
    address: &str,
    name: &WaveletName,
    seq: u64,
    hash: Option<&[u8]>,
) -> Result<Past, Refusal> {
    if !may_open(store, address, name)? {
        return Err(Refusal::Forbidden);
    }
    if !exists(store, name)? {
        let start = toskr_store::chain_start(&name.wave, &name.wavelet);
        if seq != 0 || hash.is_some_and(|hash| hash != start) {
            return Err(Refusal::NoSuchPosition);
        }
        return Ok(Past {
            head: Head {
                seq: 0,
                hash: start,
            },
            snapshot: toskr_wave::Document::new().export_snapshot()?,
            participants: Vec::new(),
            authors: Vec::new(),
        });
    }
    let past = Wavelet::at(store, &name.wave, &name.wavelet, seq)?;
    if hash.is_some_and(|hash| hash != past.head().hash) {
        return Err(Refusal::NoSuchPosition);
    }
    Ok(Past {
        head: past.head(),
        snapshot: past.export_snapshot()?,
        participants: past.roles().to_vec(),
        authors: past.authors()?,
    })
}

fn open<'s>(
    store: &'s Store,
    open_wavelets: &mut OpenWavelets<'s>,
    conn: ConnId,
    address: &str,
    name: WaveletName,
    version: Option<&[u8]>,
    updates: Updates,
) -> Result<Opened, Refusal> {
    if !may_open(store, address, &name)? {
        return Err(Refusal::Forbidden);
    }
    if !open_wavelets.contains_key(&name) {
        let wavelet = if name.wavelet.starts_with(USER_DATA_PREFIX) {
            // Made on first use.
            Wave::open(store, &name.wave)?.user_data(address)?
        } else {
            Wavelet::open(store, &name.wave, &name.wavelet)?
        };
        open_wavelets.insert(
            name.clone(),
            OpenWavelet {
                wavelet,
                subscribers: Vec::new(),
            },
        );
    }
    let open = open_wavelets.get_mut(&name).ok_or_else(stopped)?;
    // One writer id per wavelet and connection: opening again keeps it.
    let held = open
        .subscribers
        .iter()
        .find(|subscriber| subscriber.conn == conn)
        .map(|subscriber| subscriber.writer);
    let issued = match held {
        Some(writer) => Ok(writer),
        None => open.wavelet.issue_writer(address).map_err(Refusal::from),
    };
    let opened = issued.and_then(|writer| -> Result<Opened, Refusal> {
        // Level with the log before saying where it stands.
        open.wavelet.refresh()?;
        let catch_up = match version {
            None => CaughtUp::Snapshot(open.wavelet.export_snapshot()?),
            Some(version) => match open.wavelet.catch_up(version) {
                Ok(Some(update)) => CaughtUp::Update(update),
                Ok(None) => CaughtUp::Nothing,
                Err(WaveError::Document(_)) => return Err(Refusal::BadVersion),
                Err(other) => return Err(other.into()),
            },
        };
        Ok(Opened {
            // A participant's own wavelet is theirs to change.
            role: open.wavelet.role(address)?.unwrap_or(Role::ReadOnly),
            participants: open.wavelet.roles()?,
            head: open.wavelet.head()?,
            catch_up,
            writer,
            authors: open.wavelet.authors()?,
        })
    });
    let opened = match opened {
        Ok(opened) => opened,
        Err(err) => {
            // Do not keep a wavelet open that nobody is subscribed to.
            if open.subscribers.is_empty() {
                open_wavelets.remove(&name);
            }
            return Err(err);
        }
    };
    open.subscribers
        .retain(|subscriber| subscriber.conn != conn);
    open.subscribers.push(Subscriber {
        conn,
        address: address.to_owned(),
        updates,
        writer: opened.writer,
    });
    Ok(opened)
}

fn submit(
    store: &Store,
    open_wavelets: &mut OpenWavelets<'_>,
    conn: ConnId,
    address: &str,
    name: &WaveletName,
    bytes: &[u8],
) -> Result<Submitted, Refusal> {
    // A connection may only write to a wavelet it has opened, which is also
    // what makes sure it was allowed to.
    // Whoever has been shut out since they opened the wavelet is dropped
    // before anything is accepted from them or passed on to them.
    if let Some(open) = open_wavelets.get_mut(name) {
        prune(store, name, open)?;
    }
    let open = open_wavelets
        .get_mut(name)
        .filter(|open| {
            open.subscribers
                .iter()
                .any(|subscriber| subscriber.conn == conn)
        })
        .ok_or(Refusal::Forbidden)?;
    let applied = open.wavelet.apply_update(address, bytes)?;
    let head = open.wavelet.head()?;
    let Some((seq, applied)) = applied else {
        return Ok(Submitted {
            logged: false,
            head,
        });
    };
    if head.seq != seq {
        // Only this thread writes to an open wavelet's log.
        return Err(Refusal::Internal(format!(
            "the log of {} {} moved from {seq} to {} under the hub",
            name.wave, name.wavelet, head.seq
        )));
    }
    // Others are told the position and hash of the entry they are sent.
    let frame = Arc::new(Frame {
        kind: FrameKind::Update,
        id: 0,
        wave: name.wave.clone(),
        wavelet: name.wavelet.clone(),
        header: Frame::position_header(Position {
            seq: head.seq,
            hash: head.hash,
        }),
        payload: applied,
    });
    // Everyone else with the wavelet open gets the change. A subscriber whose
    // connection has gone is dropped here.
    open.subscribers.retain(|subscriber| {
        subscriber.conn == conn || subscriber.updates.send(Arc::clone(&frame)).is_ok()
    });
    Ok(Submitted { logged: true, head })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADA: &str = "ada@example.org";
    const BOB: &str = "bob@example.org";

    fn unread(listed: &[WaveSummary], title: &str) -> u64 {
        listed
            .iter()
            .find(|wave| wave.title == title)
            .unwrap()
            .unread
    }

    #[test]
    fn counting_unread_messages_takes_a_bounded_part_of_the_time() {
        let store = Store::open_in_memory("example.org").unwrap();
        for (address, name) in [(ADA, "Ada"), (BOB, "Bob")] {
            store
                .create_account(address, name, "correct horse")
                .unwrap();
        }
        let made: Vec<Wave<'_>> = ["One", "Two"]
            .map(|title| {
                let wave = Wave::create(&store, title, ADA).unwrap();
                let mut root = wave.root().unwrap();
                root.add_participant(ADA, BOB).unwrap();
                root.add_blip(ADA, "News").unwrap();
                wave
            })
            .into_iter()
            .collect();
        let start = Instant::now();
        let mut counts = UnreadCounts::default();
        let mut list = |after: Duration, spend: bool| {
            if spend {
                counts.of(BOB, start + after).time = Duration::ZERO;
            }
            waves(&store, &mut counts, BOB, start + after).unwrap()
        };
        // With no time to count in, the waves are listed all the same.
        let listed = list(Duration::ZERO, true);
        assert_eq!((unread(&listed, "One"), unread(&listed, "Two")), (0, 0));
        // Time comes free as it passes, and then they are counted.
        let listed = list(Duration::from_secs(60), false);
        assert_eq!((unread(&listed, "One"), unread(&listed, "Two")), (1, 1));
        // A wave that has changed keeps its count until there is time.
        made[0].root().unwrap().add_blip(ADA, "More").unwrap();
        let listed = list(Duration::from_secs(60), true);
        assert_eq!((unread(&listed, "One"), unread(&listed, "Two")), (1, 1));
        let listed = list(Duration::from_secs(120), false);
        assert_eq!((unread(&listed, "One"), unread(&listed, "Two")), (2, 1));
        // Reading is a change too, and one that has not changed costs
        // nothing to list: its count is there with no time left.
        made[0].mark_read(BOB).unwrap();
        let listed = list(Duration::from_secs(180), false);
        assert_eq!((unread(&listed, "One"), unread(&listed, "Two")), (0, 1));
        let listed = list(Duration::from_secs(180), true);
        assert_eq!((unread(&listed, "One"), unread(&listed, "Two")), (0, 1));
    }
}

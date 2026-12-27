//! The hub: one thread that owns the store and every open wave.
//!
//! This is Hula's store agent, in process. Connections never touch the store
//! or a document themselves. They send the hub a command and wait for the
//! answer, so every change to a wave happens in one place, in one order, and
//! opening a wave and subscribing to its updates is a single step with
//! nothing able to slip in between.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use toskr_store::{ROOT_WAVELET, Store};
use toskr_wave::{Wave, WaveError};

use crate::protocol::{Frame, FrameKind};

/// Identifies one connection for as long as it lasts.
pub(crate) type ConnId = u64;

/// Where a connection receives the update frames of the waves it has open.
pub(crate) type Updates = UnboundedSender<Arc<Frame>>;

/// Why the hub refused a request.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// The wave does not exist, or the user may not do this with it.
    Forbidden,
    /// The update is not one the document engine accepts.
    Rejected,
    /// The update builds on changes the wave does not have. Carries the
    /// wave's version, so the client can send everything since then.
    Missing(Vec<u8>),
    /// The store or the hub failed.
    Internal(String),
}

impl From<WaveError> for Refusal {
    fn from(err: WaveError) -> Self {
        match err {
            WaveError::NotParticipant(_) => Self::Forbidden,
            WaveError::Document(_) => Self::Rejected,
            WaveError::MissingDependencies { have } => Self::Missing(have),
            other => Self::Internal(other.to_string()),
        }
    }
}

/// A wave's state when it was opened: its log position and a snapshot.
pub(crate) struct Opened {
    pub seq: u64,
    pub snapshot: Vec<u8>,
}

enum Command {
    Authenticate {
        address: String,
        password: String,
        reply: oneshot::Sender<Option<String>>,
    },
    Open {
        conn: ConnId,
        address: String,
        wave: String,
        updates: Updates,
        reply: oneshot::Sender<Result<Opened, Refusal>>,
    },
    Submit {
        conn: ConnId,
        address: String,
        wave: String,
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<Option<u64>, Refusal>>,
    },
    Close {
        conn: ConnId,
    },
}

/// A handle to the hub. Cheap to clone; the hub stops when the last handle
/// is dropped.
#[derive(Clone)]
pub struct Hub {
    commands: Sender<Command>,
    next_conn: Arc<AtomicU64>,
}

impl Hub {
    /// Starts the hub on its own thread, with `store` as the one store it
    /// serves.
    pub fn start(store: Store) -> std::io::Result<Self> {
        let (commands, inbox) = channel();
        thread::Builder::new()
            .name("toskr-hub".to_owned())
            .spawn(move || run(&store, &inbox))?;
        Ok(Self {
            commands,
            next_conn: Arc::new(AtomicU64::new(1)),
        })
    }

    pub(crate) fn new_connection(&self) -> ConnId {
        self.next_conn.fetch_add(1, Ordering::Relaxed)
    }

    /// Checks a password. Returns the account's address as stored, or `None`
    /// if the address or password is wrong.
    pub(crate) async fn authenticate(&self, address: String, password: String) -> Option<String> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Authenticate {
            address,
            password,
            reply,
        });
        answer.await.ok().flatten()
    }

    /// Opens a wave for a connection and subscribes it to later updates.
    pub(crate) async fn open(
        &self,
        conn: ConnId,
        address: String,
        wave: String,
        updates: Updates,
    ) -> Result<Opened, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Open {
            conn,
            address,
            wave,
            updates,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Applies a connection's update to a wave it has open and passes it on
    /// to the wave's other subscribers.
    pub(crate) async fn submit(
        &self,
        conn: ConnId,
        address: String,
        wave: String,
        bytes: Vec<u8>,
    ) -> Result<Option<u64>, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Submit {
            conn,
            address,
            wave,
            bytes,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Ends a connection's subscriptions.
    pub(crate) fn close(&self, conn: ConnId) {
        self.send(Command::Close { conn });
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

/// A wave held open because at least one connection is subscribed to it.
struct OpenWave<'s> {
    wave: Wave<'s>,
    subscribers: Vec<(ConnId, Updates)>,
}

fn run(store: &Store, inbox: &Receiver<Command>) {
    let mut waves: HashMap<String, OpenWave<'_>> = HashMap::new();
    while let Ok(command) = inbox.recv() {
        match command {
            Command::Authenticate {
                address,
                password,
                reply,
            } => {
                let _ = reply.send(authenticate(store, &address, &password));
            }
            Command::Open {
                conn,
                address,
                wave,
                updates,
                reply,
            } => {
                let _ = reply.send(open(store, &mut waves, conn, &address, &wave, updates));
            }
            Command::Submit {
                conn,
                address,
                wave,
                bytes,
                reply,
            } => {
                let _ = reply.send(submit(&mut waves, conn, &address, &wave, &bytes));
            }
            Command::Close { conn } => {
                waves.retain(|_, open| {
                    open.subscribers.retain(|(id, _)| *id != conn);
                    !open.subscribers.is_empty()
                });
            }
        }
    }
}

fn authenticate(store: &Store, address: &str, password: &str) -> Option<String> {
    if !store.verify_password(address, password).unwrap_or(false) {
        return None;
    }
    store
        .account(address)
        .ok()
        .flatten()
        .map(|account| account.address)
}

fn open<'s>(
    store: &'s Store,
    waves: &mut HashMap<String, OpenWave<'s>>,
    conn: ConnId,
    address: &str,
    id: &str,
    updates: Updates,
) -> Result<Opened, Refusal> {
    // An unknown wave has no participants, so it is refused the same way as
    // one the user is not part of.
    let allowed = store
        .is_participant(id, ROOT_WAVELET, address)
        .map_err(|err| Refusal::Internal(err.to_string()))?;
    if !allowed {
        return Err(Refusal::Forbidden);
    }
    if !waves.contains_key(id) {
        let wave = Wave::open(store, id)?;
        waves.insert(
            id.to_owned(),
            OpenWave {
                wave,
                subscribers: Vec::new(),
            },
        );
    }
    let open = waves.get_mut(id).ok_or_else(stopped)?;
    let opened = Opened {
        seq: open.wave.seq(),
        snapshot: open.wave.export_snapshot()?,
    };
    open.subscribers.retain(|(other, _)| *other != conn);
    open.subscribers.push((conn, updates));
    Ok(opened)
}

fn submit(
    waves: &mut HashMap<String, OpenWave<'_>>,
    conn: ConnId,
    address: &str,
    id: &str,
    bytes: &[u8],
) -> Result<Option<u64>, Refusal> {
    // A connection may only write to a wave it has opened, which is also
    // what makes sure it was allowed to.
    let open = waves
        .get_mut(id)
        .filter(|open| open.subscribers.iter().any(|(other, _)| *other == conn))
        .ok_or(Refusal::Forbidden)?;
    let Some((seq, applied)) = open.wave.apply_update(address, bytes)? else {
        return Ok(None);
    };
    let frame = Arc::new(Frame {
        kind: FrameKind::Update,
        wave: id.to_owned(),
        payload: applied,
    });
    // Everyone else with the wave open gets the change. A subscriber whose
    // connection has gone is dropped here.
    open.subscribers
        .retain(|(other, updates)| *other == conn || updates.send(Arc::clone(&frame)).is_ok());
    Ok(Some(seq))
}

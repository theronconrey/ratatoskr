//! Ratatoskr's server: live wave sync over WebSocket.
//!
//! A client connects to `/ws`, says hello, signs in, opens wavelets and
//! submits changes. The server applies each change to the wavelet, appends
//! it to the wavelet's change log and passes it on to everyone else who has
//! the wavelet open. The wire format is described in [`protocol`].
//!
//! All state lives in the [`Hub`], a single thread that owns the store. The
//! connection tasks here only translate between the socket and the hub, and
//! hold each client to the [`Limits`].

mod hub;
mod limits;
pub mod protocol;
pub mod web;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use toskr_mail::{MailConfig, Timing, Transport};
use toskr_store::{Head, NotifyMode, Role, Store};
use toskr_wave::HistoryEvent;

use crate::hub::{
    CaughtUp, ConnId, ContactChange, MembershipChange, Refusal, SignIn, Updates, WaveletName,
};
pub use crate::hub::{Hub, MailAgent};
pub use crate::limits::{ACCOUNT_SHARE, Limits, UPDATE_UNIT};
use crate::limits::{Guard, Place, Used};
use crate::protocol::{
    CatchUp, ClientMessage, ContactEntry, ErrorCode, Frame, FrameKind, HistoryItem,
    MAX_HISTORY_ENTRIES, MAX_MESSAGE_BYTES, MAX_PRESENCE_BYTES, PROTOCOL_VERSION, Participant,
    Position, RoleName, SearchResult, ServerMessage, SnippetPiece, WaveEntry, from_hex, to_hex,
};

/// Serves `store` to clients connecting to `listener` until the task is
/// dropped or the listener fails. No notification mail is sent.
///
/// When `stop` resolves the server stops in order: it takes no more
/// connections, lets each one finish the request it is on, finishes
/// everything already asked of the store, and closes the store. What a
/// client had not yet been answered for it sends again when it reconnects.
pub async fn serve(
    listener: TcpListener,
    store: Store,
    limits: &Limits,
    stop: impl Future<Output = ()>,
) -> std::io::Result<()> {
    serve_hub(listener, Hub::start(store, limits)?, stop).await
}

/// How long connections, and a mail on its way, may take to finish once the
/// server is stopping. Whatever manages the server allows it only so long
/// in all: Podman kills it after ten seconds.
const STOP_TIME: Duration = Duration::from_secs(5);

async fn serve_hub(
    listener: TcpListener,
    hub: Hub,
    stop: impl Future<Output = ()>,
) -> std::io::Result<()> {
    let service = router(hub.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let mut told = hub.stopping.subscribe();
    let serving = axum::serve(listener, service)
        .with_graceful_shutdown(async move {
            asked(&mut told).await;
        })
        .into_future();
    tokio::pin!(serving);
    let served = tokio::select! {
        served = &mut serving => served,
        () = stop => {
            hub.stopping.send_replace(true);
            // First the connections and the mail agent, so that nobody is
            // refused what the store could still have taken.
            let _ = tokio::time::timeout(STOP_TIME, async {
                let _ = serving.await;
                hub.stopping.closed().await;
            })
            .await;
            Ok(())
        }
    };
    hub.stop().await;
    served
}

/// Resolves once the server is stopping.
async fn asked(stopping: &mut watch::Receiver<bool>) {
    let _ = stopping.wait_for(|stopping| *stopping).await;
}

/// How a server sends notification mail.
pub struct MailSetup<T> {
    /// How the mail is written and signed.
    pub config: MailConfig,
    /// The delays of the rules for when someone is told.
    pub timing: Timing,
    /// Where queued mail is handed over.
    pub transport: T,
    /// How often to look for mail to make and mail to send.
    pub every: Duration,
}

/// The most queued messages handed over in one round.
const MAIL_ROUND: usize = 20;

/// Serves `store` as [`serve`] does and also sends notification mail: at
/// each round it makes the mail that is due, and hands the queue's due
/// messages to the transport, recording what becomes of each.
pub async fn serve_with_mail<T>(
    listener: TcpListener,
    store: Store,
    mail: MailSetup<T>,
    limits: &Limits,
    stop: impl Future<Output = ()>,
) -> std::io::Result<()>
where
    T: Transport + Send + Sync + 'static,
{
    let hub = Hub::start_with(
        store,
        Some(MailAgent {
            config: mail.config,
            timing: mail.timing,
        }),
        limits,
    )?;
    let agent = tokio::spawn(mail_rounds(hub.clone(), mail.transport, mail.every));
    let served = serve_hub(listener, hub, stop).await;
    agent.abort();
    served
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// The mail agent's loop. The hub decides and records, on the thread that
/// owns the store; the sending, which waits on the network, happens here.
async fn mail_rounds<T: Transport>(hub: Hub, transport: T, every: Duration) {
    let mut stopping = hub.stopping.subscribe();
    let mut rounds = tokio::time::interval(every);
    rounds.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = asked(&mut stopping) => return,
            _ = rounds.tick() => {}
        }
        if let Err(err) = hub.notify(unix_now()).await {
            eprintln!("toskr-server: notification mail could not be made: {err}");
        }
        for mail in hub.due_mail(unix_now(), MAIL_ROUND).await {
            // One being handed over is finished and recorded, so that it is
            // not sent again; the rest keep until the server is back.
            if *stopping.borrow() {
                return;
            }
            let outcome = transport.send(&mail).await;
            if let Err(err) = &outcome {
                eprintln!(
                    "toskr-server: mail {} was not sent ({}): {err}",
                    mail.id,
                    if err.permanent {
                        "given up"
                    } else {
                        "will be tried again"
                    }
                );
            }
            hub.mail_outcome(mail, outcome, unix_now());
        }
    }
}

/// The server's routes, bound to a hub. They are to be served with each
/// connection's address, by `into_make_service_with_connect_info`.
pub fn router(hub: Hub) -> Router {
    Router::new()
        .route("/ws", get(upgrade))
        .with_state(hub)
        .merge(web::routes())
}

async fn upgrade(
    upgrade: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    State(hub): State<Hub>,
) -> Response {
    let from = hub.guard.address(peer, &headers);
    let Some(place) = hub.guard.connect(from) else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "too many connections from this address",
        )
            .into_response();
    };
    // A message up to twice the limit is read so that it can be refused
    // with an answer. A longer one is not read at all: the connection is
    // closed.
    upgrade
        .max_message_size(2 * MAX_MESSAGE_BYTES)
        .max_frame_size(2 * MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| connection(socket, hub, place))
}

/// What to send back for a message, and whether to close the connection
/// after sending it.
struct Answer {
    replies: Vec<Message>,
    close: bool,
}

impl Answer {
    fn one(reply: Message) -> Self {
        Self {
            replies: vec![reply],
            close: false,
        }
    }

    fn last(reply: Message) -> Self {
        Self {
            replies: vec![reply],
            close: true,
        }
    }
}

/// How often a connection is asked whether it is still there. One that has
/// said nothing since it was last asked is closed: a machine that went away
/// without a word would otherwise count as connected for good.
const PING_EVERY: Duration = Duration::from_secs(45);

/// How long one message may take to send. A client that takes nothing has
/// what is meant for it kept in memory meanwhile.
const SEND_TIME: Duration = Duration::from_secs(120);

/// One client connection, from upgrade to close. It has its `place` for as
/// long as it lasts.
async fn connection(mut socket: WebSocket, hub: Hub, place: Place) {
    let guard = Arc::clone(&hub.guard);
    let now = || (guard.clock)();
    let mut session = Session {
        conn: hub.new_connection(),
        from: place.from(),
        requests: guard.new_connection(),
        updates: guard.new_connection(),
        hub,
        greeted: false,
        user: None,
    };
    let (updates, mut outgoing) = mpsc::unbounded_channel::<Arc<Frame>>();
    // When the connection is closed if it is not signed in.
    let mut sign_in_by = now() + guard.sign_in_time;
    // An update that came too soon, and when to take it. While there is one
    // nothing is read, so what the client sends meanwhile stays with the
    // network, which holds only so much, and then with the client.
    let mut held: Option<(Message, Instant)> = None;
    let mut stopping = session.hub.stopping.subscribe();
    let mut ping_at = now() + PING_EVERY;
    let mut pinged = false;

    'connection: loop {
        let signed_in = session.user.is_some();
        let take_at = held.as_ref().map_or(ping_at, |(_, at)| *at);
        let message = tokio::select! {
            // What was read has been answered by now.
            () = asked(&mut stopping) => break,
            incoming = socket.recv(), if held.is_none() => {
                let Some(Ok(message)) = incoming else { break };
                pinged = false;
                if let Message::Binary(bytes) = &message {
                    let at = session.take_at(bytes);
                    if at > now() {
                        held = Some((message, at));
                        continue;
                    }
                }
                message
            }
            () = guard.until(take_at), if held.is_some() => {
                let Some((message, _)) = held.take() else { continue };
                // It could not be heard from while it was held up.
                pinged = false;
                message
            }
            Some(frame) = outgoing.recv() => {
                if let Some(bytes) = frame.encode()
                    && !send(&mut socket, Message::Binary(bytes.into()), &guard, None).await
                {
                    break;
                }
                continue;
            }
            () = guard.until(sign_in_by), if !signed_in => break,
            () = guard.until(ping_at) => {
                if pinged && held.is_none() {
                    break;
                }
                pinged = true;
                ping_at = now() + PING_EVERY;
                if !send(&mut socket, Message::Ping(Vec::new().into()), &guard, None).await {
                    break;
                }
                continue;
            }
        };
        let answer = match message {
            Message::Text(text) => session.text(text.as_str(), &updates).await,
            Message::Binary(bytes) => session.binary(&bytes).await,
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => continue,
        };
        if signed_in && session.user.is_none() {
            sign_in_by = now() + guard.sign_in_time;
        }
        // One that is not signed in is not waited for beyond its time.
        let by = session.user.is_none().then_some(sign_in_by);
        // Replies go out before any update that arrives meanwhile, so
        // what brings a client level always reaches it ahead of the
        // updates that follow.
        for reply in answer.replies {
            if !send(&mut socket, reply, &guard, by).await {
                break 'connection;
            }
        }
        if answer.close {
            break;
        }
    }
    session.hub.close(session.conn);
}

/// Sends a message. Returns false if the connection has gone, or if it does
/// not take the message by the moment given or in [`SEND_TIME`].
async fn send(
    socket: &mut WebSocket,
    message: Message,
    guard: &Guard,
    by: Option<Instant>,
) -> bool {
    let by = by.unwrap_or_else(|| (guard.clock)() + SEND_TIME);
    tokio::select! {
        biased;
        sent = socket.send(message) => sent.is_ok(),
        () = guard.until(by) => false,
    }
}

/// What the server knows about one connection.
struct Session {
    hub: Hub,
    conn: ConnId,
    /// The address failed sign-ins on the connection are counted under.
    from: IpAddr,
    /// What the connection has used of the requests it may make.
    requests: Used,
    /// What it has used of the updates and presences it may send.
    updates: Used,
    /// Whether the client has said hello with a version the server speaks.
    greeted: bool,
    /// The signed-in address, once `authenticate` has succeeded.
    user: Option<String>,
}

/// The request an error answers: its id and the wave and wavelet it was
/// about.
#[derive(Clone, Copy, Default)]
struct About<'a> {
    id: u32,
    wave: Option<&'a str>,
    wavelet: Option<&'a str>,
}

impl<'a> About<'a> {
    fn request(id: u32) -> Self {
        Self {
            id,
            wave: None,
            wavelet: None,
        }
    }

    fn wave(id: u32, wave: &'a str) -> Self {
        Self {
            id,
            wave: Some(wave),
            wavelet: None,
        }
    }

    fn wavelet(id: u32, wave: &'a str, wavelet: &'a str) -> Self {
        Self {
            id,
            wave: Some(wave),
            wavelet: Some(wavelet),
        }
    }

    /// The request a message makes, if it is one that counts against the
    /// limit on requests. Signing in has limits of its own, and leaving a
    /// wavelet is always allowed: it makes less work, not more.
    fn counted(message: &'a ClientMessage) -> Option<Self> {
        match message {
            ClientMessage::Hello { .. }
            | ClientMessage::Authenticate { .. }
            | ClientMessage::Close { .. } => None,
            ClientMessage::Open {
                id, wave, wavelet, ..
            }
            | ClientMessage::History {
                id, wave, wavelet, ..
            }
            | ClientMessage::HistoryAt {
                id, wave, wavelet, ..
            }
            | ClientMessage::AddParticipant {
                id, wave, wavelet, ..
            }
            | ClientMessage::RemoveParticipant {
                id, wave, wavelet, ..
            }
            | ClientMessage::SetRole {
                id, wave, wavelet, ..
            } => Some(Self::wavelet(*id, wave, wavelet)),
            ClientMessage::Unread { id, wave } => Some(Self::wave(*id, wave)),
            ClientMessage::Waves { id }
            | ClientMessage::CreateWave { id, .. }
            | ClientMessage::Notifications { id }
            | ClientMessage::SetNotifications { id, .. }
            | ClientMessage::Search { id, .. }
            | ClientMessage::Contacts { id }
            | ClientMessage::AddContact { id, .. }
            | ClientMessage::RemoveContact { id, .. } => Some(Self::request(*id)),
        }
    }

    /// Refuses for having asked too often.
    fn limited(self, what: &str, wait: Duration) -> Message {
        let seconds = wait.as_secs_f64().ceil();
        self.refuse(
            ErrorCode::RateLimited,
            &format!("too many {what}: try again in {seconds} s"),
        )
    }

    fn refuse(self, code: ErrorCode, message: &str) -> Message {
        control(&ServerMessage::Error {
            id: self.id,
            code,
            message: message.to_owned(),
            wave: self.wave.map(str::to_owned),
            wavelet: self.wavelet.map(str::to_owned),
            supported: None,
        })
    }

    fn refused(self, refusal: Refusal) -> Message {
        match refusal {
            Refusal::Forbidden => self.refuse(
                ErrorCode::Forbidden,
                "there is no such wavelet, or you may not do this with it",
            ),
            // Only a submitted update can be missing dependencies, and that
            // case is answered where it arises. Anywhere else it is a
            // refusal.
            Refusal::Rejected | Refusal::Missing(_) => {
                self.refuse(ErrorCode::Rejected, "the update was not accepted")
            }
            Refusal::BadVersion => self.refuse(
                ErrorCode::BadRequest,
                "the version is not a document version",
            ),
            Refusal::BadAddress => self.refuse(ErrorCode::BadRequest, "that is not an address"),
            Refusal::BadTitle => self.refuse(
                ErrorCode::BadRequest,
                "a wave needs a title of at most 200 bytes",
            ),
            Refusal::ReadOnly => self.refuse(
                ErrorCode::ReadOnly,
                "you may read this wavelet but not change it",
            ),
            Refusal::NoSuchPosition => self.refuse(
                ErrorCode::NoSuchPosition,
                "this wavelet's history has no such position",
            ),
            Refusal::BadName => self.refuse(
                ErrorCode::BadRequest,
                "a contact's name is at most 120 bytes, on one line",
            ),
            Refusal::LimitReached => self.refuse(
                ErrorCode::LimitReached,
                "that list is full: remove something from it first",
            ),
            Refusal::UnownedWriter => self.refuse(
                ErrorCode::UnownedWriter,
                "the update holds changes under a writer id that was not issued to you",
            ),
            // Details of a server failure stay on the server, in its log.
            Refusal::Internal(reason) => {
                eprintln!("toskr-server: internal error: {reason}");
                self.refuse(ErrorCode::Internal, "the server could not do this")
            }
        }
    }
}

const TOO_LARGE: &str = "the message is longer than the server accepts";
const HELLO_FIRST: &str = "say hello first";

impl Session {
    /// Handles a JSON control message.
    async fn text(&mut self, text: &str, updates: &Updates) -> Answer {
        if text.len() > MAX_MESSAGE_BYTES {
            // Too long to be worth reading for its id.
            return Answer::one(About::request(0).refuse(ErrorCode::TooLarge, TOO_LARGE));
        }
        let Ok(message) = serde_json::from_str::<ClientMessage>(text) else {
            // Echo the id if the message has one, even though the rest of
            // it could not be understood.
            let about = About::request(salvage_id(text));
            if !self.greeted {
                return Answer::last(about.refuse(ErrorCode::HelloRequired, HELLO_FIRST));
            }
            return Answer::one(
                about.refuse(ErrorCode::BadRequest, "the message is not a known request"),
            );
        };
        if self.greeted
            && let Some(user) = &self.user
            && let Some(about) = About::counted(&message)
            && let Err(wait) = self.hub.guard.request(&mut self.requests, user)
        {
            return Answer::one(about.limited("requests", wait));
        }
        match message {
            ClientMessage::Hello { id, version } => {
                if version != PROTOCOL_VERSION {
                    self.greeted = false;
                    return Answer::last(control(&ServerMessage::Error {
                        id,
                        code: ErrorCode::UnsupportedVersion,
                        message: format!("the server does not speak protocol version {version}"),
                        wave: None,
                        wavelet: None,
                        supported: Some(vec![PROTOCOL_VERSION]),
                    }));
                }
                self.greeted = true;
                Answer::one(control(&ServerMessage::Welcome {
                    id,
                    version: PROTOCOL_VERSION,
                }))
            }
            ClientMessage::Authenticate { id, .. }
            | ClientMessage::Open { id, .. }
            | ClientMessage::Unread { id, .. }
            | ClientMessage::Waves { id }
            | ClientMessage::CreateWave { id, .. }
            | ClientMessage::AddParticipant { id, .. }
            | ClientMessage::RemoveParticipant { id, .. }
            | ClientMessage::SetRole { id, .. }
            | ClientMessage::History { id, .. }
            | ClientMessage::HistoryAt { id, .. }
            | ClientMessage::Close { id, .. }
            | ClientMessage::Notifications { id }
            | ClientMessage::SetNotifications { id, .. }
            | ClientMessage::Search { id, .. }
            | ClientMessage::Contacts { id }
            | ClientMessage::AddContact { id, .. }
            | ClientMessage::RemoveContact { id, .. }
                if !self.greeted =>
            {
                Answer::last(About::request(id).refuse(ErrorCode::HelloRequired, HELLO_FIRST))
            }
            ClientMessage::Authenticate {
                id,
                address,
                password,
            } => {
                // Whatever the connection had open, it had as whoever it
                // was signed in as. It is not kept for someone else, nor
                // for nobody.
                if self.user.take().is_some() {
                    self.hub.close(self.conn);
                }
                self.authenticate(id, address, password).await
            }
            ClientMessage::Open {
                id,
                wave,
                wavelet,
                version,
            } => Answer {
                replies: self.open(id, wave, wavelet, version, updates).await,
                close: false,
            },
            ClientMessage::AddParticipant {
                id,
                wave,
                wavelet,
                address,
                role,
            } => {
                let change = MembershipChange::Add {
                    address,
                    role: role.into(),
                };
                Answer::one(self.membership(id, wave, wavelet, change).await)
            }
            ClientMessage::RemoveParticipant {
                id,
                wave,
                wavelet,
                address,
            } => {
                let change = MembershipChange::Remove { address };
                Answer::one(self.membership(id, wave, wavelet, change).await)
            }
            ClientMessage::SetRole {
                id,
                wave,
                wavelet,
                address,
                role,
            } => {
                let change = MembershipChange::SetRole {
                    address,
                    role: role.into(),
                };
                Answer::one(self.membership(id, wave, wavelet, change).await)
            }
            ClientMessage::History {
                id,
                wave,
                wavelet,
                after,
            } => Answer::one(self.history(id, wave, wavelet, after).await),
            ClientMessage::HistoryAt {
                id,
                wave,
                wavelet,
                seq,
                hash,
            } => Answer {
                replies: self.history_at(id, wave, wavelet, seq, hash).await,
                close: false,
            },
            ClientMessage::Search { id, query } => {
                let about = About::request(id);
                let Some(user) = self.user.clone() else {
                    return Answer::one(about.refuse(ErrorCode::Unauthenticated, "sign in first"));
                };
                Answer::one(match self.hub.search(user, query.clone()).await {
                    Ok(hits) => control(&ServerMessage::SearchResults {
                        id,
                        query,
                        hits: hits
                            .into_iter()
                            .map(|hit| {
                                let (wavelet, blip) = hit.place.unzip();
                                SearchResult {
                                    wave: hit.wave,
                                    title: hit.title,
                                    wavelet,
                                    blip,
                                    snippet: hit
                                        .snippet
                                        .into_iter()
                                        .map(|(text, hit)| SnippetPiece { text, hit })
                                        .collect(),
                                }
                            })
                            .collect(),
                    }),
                    Err(refusal) => about.refused(refusal),
                })
            }
            ClientMessage::Close { id, wave, wavelet } => {
                let about = About::wavelet(id, &wave, &wavelet);
                if self.user.is_none() {
                    return Answer::one(about.refuse(ErrorCode::Unauthenticated, "sign in first"));
                }
                self.hub.close_wavelet(
                    self.conn,
                    WaveletName {
                        wave: wave.clone(),
                        wavelet: wavelet.clone(),
                    },
                );
                Answer::one(control(&ServerMessage::Closed { id, wave, wavelet }))
            }
            ClientMessage::Notifications { id } => Answer::one(self.notifications(id, None).await),
            ClientMessage::SetNotifications { id, mode } => {
                Answer::one(match NotifyMode::from_name(&mode) {
                    Some(mode) => self.notifications(id, Some(mode)).await,
                    None => About::request(id).refuse(
                        ErrorCode::BadRequest,
                        "the mode is never, immediately, hourly or daily",
                    ),
                })
            }
            ClientMessage::Contacts { id } => Answer::one(self.contacts(id, None).await),
            ClientMessage::AddContact { id, address, name } => Answer::one(
                self.contacts(id, Some(ContactChange::Add { address, name }))
                    .await,
            ),
            ClientMessage::RemoveContact { id, address } => Answer::one(
                self.contacts(id, Some(ContactChange::Remove { address }))
                    .await,
            ),
            ClientMessage::Unread { id, wave } => {
                let about = About::wave(id, &wave);
                let Some(user) = self.user.clone() else {
                    return Answer::one(about.refuse(ErrorCode::Unauthenticated, "sign in first"));
                };
                Answer::one(match self.hub.unread(user, wave.clone()).await {
                    Ok(unread) => control(&ServerMessage::Unread {
                        id,
                        wave,
                        count: unread.iter().map(|(_, blips)| blips.len() as u64).sum(),
                        blips: unread.into_iter().collect(),
                    }),
                    Err(refusal) => about.refused(refusal),
                })
            }
            ClientMessage::Waves { id } => {
                let about = About::request(id);
                let Some(user) = self.user.clone() else {
                    return Answer::one(about.refuse(ErrorCode::Unauthenticated, "sign in first"));
                };
                Answer::one(match self.hub.waves(user).await {
                    Ok(waves) => control(&ServerMessage::Waves {
                        id,
                        waves: waves.into_iter().map(wave_entry).collect(),
                    }),
                    Err(refusal) => about.refused(refusal),
                })
            }
            ClientMessage::CreateWave { id, title } => {
                let about = About::request(id);
                let Some(user) = self.user.clone() else {
                    return Answer::one(about.refuse(ErrorCode::Unauthenticated, "sign in first"));
                };
                Answer::one(match self.hub.create_wave(user, title).await {
                    Ok(wave) => control(&ServerMessage::WaveCreated {
                        id,
                        wave: wave_entry(wave),
                    }),
                    Err(refusal) => about.refused(refusal),
                })
            }
        }
    }

    async fn membership(
        &self,
        id: u32,
        wave: String,
        wavelet: String,
        change: MembershipChange,
    ) -> Message {
        let about = About::wavelet(id, &wave, &wavelet);
        let Some(user) = self.user.clone() else {
            return about.refuse(ErrorCode::Unauthenticated, "sign in first");
        };
        let name = WaveletName {
            wave: wave.clone(),
            wavelet: wavelet.clone(),
        };
        match self.hub.membership(user, name, change).await {
            Ok(members) => control(&ServerMessage::Participants {
                id,
                wave,
                wavelet,
                seq: members.head.seq,
                hash: to_hex(&members.head.hash),
                participants: members
                    .participants
                    .into_iter()
                    .map(|(address, role)| Participant {
                        address,
                        role: role.into(),
                    })
                    .collect(),
            }),
            Err(refusal) => about.refused(refusal),
        }
    }

    async fn open(
        &self,
        id: u32,
        wave: String,
        wavelet: String,
        version: Option<String>,
        updates: &Updates,
    ) -> Vec<Message> {
        let about = About::wavelet(id, &wave, &wavelet);
        let Some(user) = self.user.clone() else {
            return vec![about.refuse(ErrorCode::Unauthenticated, "sign in first")];
        };
        let version = match version.as_deref().map(from_hex) {
            None => None,
            Some(Some(version)) => Some(version),
            Some(None) => {
                return vec![about.refuse(ErrorCode::BadRequest, "the version is not hexadecimal")];
            }
        };
        let name = WaveletName {
            wave: wave.clone(),
            wavelet: wavelet.clone(),
        };
        let opened = self
            .hub
            .open(self.conn, user, name, version, updates.clone())
            .await;
        let opened = match opened {
            Ok(opened) => opened,
            Err(refusal) => return vec![about.refused(refusal)],
        };
        let (catch_up, frame) = match opened.catch_up {
            CaughtUp::Snapshot(bytes) => (CatchUp::Snapshot, Some((FrameKind::Snapshot, bytes))),
            CaughtUp::Update(bytes) => (CatchUp::Update, Some((FrameKind::Update, bytes))),
            CaughtUp::Nothing => (CatchUp::None, None),
        };
        let frame = match frame {
            None => None,
            Some((kind, payload)) => {
                let frame = Frame {
                    kind,
                    id,
                    wave: wave.clone(),
                    wavelet: wavelet.clone(),
                    header: Frame::position_header(position(opened.head)),
                    payload,
                };
                match frame.encode() {
                    Some(bytes) => Some(Message::Binary(bytes.into())),
                    None => return vec![about.refuse(ErrorCode::BadRequest, "an id is too long")],
                }
            }
        };
        let mut replies = vec![control(&ServerMessage::Opened {
            id,
            wave,
            wavelet,
            role: opened.role.into(),
            participants: opened
                .participants
                .into_iter()
                .map(|(address, role)| Participant {
                    address,
                    role: role.into(),
                })
                .collect(),
            seq: opened.head.seq,
            hash: to_hex(&opened.head.hash),
            catch_up,
            writer: opened.writer.to_string(),
            writers: opened
                .authors
                .into_iter()
                .map(|(writer, address)| (writer.to_string(), address))
                .collect(),
        })];
        replies.extend(frame);
        replies
    }

    /// Answers with how the signed-in account is told about changes by
    /// email, after choosing a mode if one is given.
    async fn notifications(&self, id: u32, set: Option<NotifyMode>) -> Message {
        let about = About::request(id);
        let Some(user) = self.user.clone() else {
            return about.refuse(ErrorCode::Unauthenticated, "sign in first");
        };
        match self.hub.notifications(user, set, unix_now()).await {
            Ok((setting, sending)) => control(&ServerMessage::Notifications {
                id,
                mode: setting.mode.name().to_owned(),
                email: setting.email,
                sending,
            }),
            Err(refusal) => about.refused(refusal),
        }
    }

    /// Answers with the signed-in account's contacts, after a change to
    /// them if one is asked for.
    async fn contacts(&self, id: u32, change: Option<ContactChange>) -> Message {
        let about = About::request(id);
        let Some(user) = self.user.clone() else {
            return about.refuse(ErrorCode::Unauthenticated, "sign in first");
        };
        match self.hub.contacts(user, change).await {
            Ok(contacts) => control(&ServerMessage::Contacts {
                id,
                contacts: contacts
                    .into_iter()
                    .map(|contact| ContactEntry {
                        address: contact.address,
                        name: contact.name,
                    })
                    .collect(),
            }),
            Err(refusal) => about.refused(refusal),
        }
    }

    async fn history(&self, id: u32, wave: String, wavelet: String, after: u64) -> Message {
        let about = About::wavelet(id, &wave, &wavelet);
        let Some(user) = self.user.clone() else {
            return about.refuse(ErrorCode::Unauthenticated, "sign in first");
        };
        let name = WaveletName {
            wave: wave.clone(),
            wavelet: wavelet.clone(),
        };
        let history = match self
            .hub
            .history(user, name, after, MAX_HISTORY_ENTRIES)
            .await
        {
            Ok(history) => history,
            Err(refusal) => return about.refused(refusal),
        };
        let entries = history
            .entries
            .into_iter()
            .map(|entry| {
                let (event, address, role) = match entry.event {
                    HistoryEvent::Update => ("update".to_owned(), None, None),
                    HistoryEvent::Added(address) => {
                        ("add-participant".to_owned(), Some(address), None)
                    }
                    HistoryEvent::Removed(address) => {
                        ("remove-participant".to_owned(), Some(address), None)
                    }
                    HistoryEvent::RoleSet(address, role) => {
                        ("set-role".to_owned(), Some(address), Some(role.into()))
                    }
                    HistoryEvent::Other(kind) => (kind, None, None),
                };
                HistoryItem {
                    seq: entry.seq,
                    hash: to_hex(&entry.hash),
                    event,
                    author: entry.author,
                    at: entry.recorded_at,
                    address,
                    role,
                }
            })
            .collect();
        control(&ServerMessage::History {
            id,
            wave,
            wavelet,
            seq: history.head.seq,
            hash: to_hex(&history.head.hash),
            entries,
        })
    }

    async fn history_at(
        &self,
        id: u32,
        wave: String,
        wavelet: String,
        seq: u64,
        hash: Option<String>,
    ) -> Vec<Message> {
        let about = About::wavelet(id, &wave, &wavelet);
        let Some(user) = self.user.clone() else {
            return vec![about.refuse(ErrorCode::Unauthenticated, "sign in first")];
        };
        let hash = match hash.as_deref().map(from_hex) {
            None => None,
            Some(Some(hash)) => Some(hash),
            Some(None) => {
                return vec![about.refuse(ErrorCode::BadRequest, "the hash is not hexadecimal")];
            }
        };
        let name = WaveletName {
            wave: wave.clone(),
            wavelet: wavelet.clone(),
        };
        let past = match self.hub.history_at(user, name, seq, hash).await {
            Ok(past) => past,
            Err(refusal) => return vec![about.refused(refusal)],
        };
        let frame = Frame {
            kind: FrameKind::Snapshot,
            id,
            wave: wave.clone(),
            wavelet: wavelet.clone(),
            header: Frame::position_header(position(past.head)),
            payload: past.snapshot,
        };
        let Some(frame) = frame.encode() else {
            return vec![about.refuse(ErrorCode::BadRequest, "an id is too long")];
        };
        vec![
            control(&ServerMessage::HistoryAt {
                id,
                wave,
                wavelet,
                seq: past.head.seq,
                hash: to_hex(&past.head.hash),
                participants: past
                    .participants
                    .into_iter()
                    .map(|(address, role)| Participant {
                        address,
                        role: role.into(),
                    })
                    .collect(),
                writers: past
                    .authors
                    .into_iter()
                    .map(|(writer, address)| (writer.to_string(), address))
                    .collect(),
            }),
            Message::Binary(frame.into()),
        ]
    }

    async fn authenticate(&mut self, id: u32, address: String, password: String) -> Answer {
        match self.hub.authenticate(self.from, address, password).await {
            SignIn::Done { address, name } => {
                self.user = Some(address.clone());
                Answer::one(control(&ServerMessage::Authenticated { id, address, name }))
            }
            SignIn::Wrong => Answer::one(About::request(id).refuse(
                ErrorCode::BadCredentials,
                "the address or password is wrong",
            )),
            SignIn::Limited(wait) => {
                Answer::one(About::request(id).limited("sign-in attempts", wait))
            }
            // Said in the log too, like any other failure of the server.
            SignIn::Unavailable(refusal) => Answer::one(About::request(id).refused(refusal)),
        }
    }

    /// Counts a frame if it is an update this server would take, and says
    /// when to take it. Anything else can be taken at once.
    fn take_at(&mut self, bytes: &[u8]) -> Instant {
        let guard = &self.hub.guard;
        match (&self.user, bytes.first()) {
            (Some(user), Some(kind))
                if FrameKind::from_number(*kind) == FrameKind::Update
                    && bytes.len() <= MAX_MESSAGE_BYTES =>
            {
                guard.update(&mut self.updates, user, bytes.len())
            }
            _ => (guard.clock)(),
        }
    }

    /// Handles a binary frame, which from a client can only be an update or
    /// a presence.
    async fn binary(&mut self, bytes: &[u8]) -> Answer {
        let Some(frame) = Frame::decode(bytes) else {
            let about = About::request(0);
            if !self.greeted {
                return Answer::last(about.refuse(ErrorCode::HelloRequired, HELLO_FIRST));
            }
            return Answer::one(about.refuse(ErrorCode::BadRequest, "the frame is malformed"));
        };
        let about = About::wavelet(frame.id, &frame.wave, &frame.wavelet);
        if !self.greeted {
            return Answer::last(about.refuse(ErrorCode::HelloRequired, HELLO_FIRST));
        }
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Answer::one(about.refuse(ErrorCode::TooLarge, TOO_LARGE));
        }
        let Some(user) = self.user.clone() else {
            return Answer::one(about.refuse(ErrorCode::Unauthenticated, "sign in first"));
        };
        if frame.kind == FrameKind::Presence {
            if frame.payload.len() > MAX_PRESENCE_BYTES {
                return Answer::one(about.refuse(ErrorCode::TooLarge, "the presence is too long"));
            }
            // One too many is dropped: where someone is now is soon out of
            // date, and what they say next takes its place.
            if !self.hub.guard.presence(&mut self.updates, &user) {
                return Answer {
                    replies: Vec::new(),
                    close: false,
                };
            }
            let name = WaveletName {
                wave: frame.wave.clone(),
                wavelet: frame.wavelet.clone(),
            };
            // Presence is passed on without an answer; only a refusal is
            // sent back.
            return match self.hub.presence(self.conn, name, frame.payload).await {
                Ok(()) => Answer {
                    replies: Vec::new(),
                    close: false,
                },
                Err(refusal) => Answer::one(about.refused(refusal)),
            };
        }
        if frame.kind != FrameKind::Update {
            // A kind this server does not take, perhaps from a later
            // version of the protocol. It is passed over and the connection
            // carries on.
            return Answer::one(about.refuse(
                ErrorCode::Unsupported,
                "the server does not take frames of this kind",
            ));
        }
        let name = WaveletName {
            wave: frame.wave.clone(),
            wavelet: frame.wavelet.clone(),
        };
        let submitted = self.hub.submit(self.conn, user, name, frame.payload).await;
        Answer::one(match submitted {
            Ok(submitted) => control(&ServerMessage::Submitted {
                id: frame.id,
                wave: frame.wave,
                wavelet: frame.wavelet,
                logged: submitted.logged,
                seq: submitted.head.seq,
                hash: to_hex(&submitted.head.hash),
            }),
            Err(Refusal::Missing(have)) => control(&ServerMessage::MissingDependencies {
                id: frame.id,
                wave: frame.wave,
                wavelet: frame.wavelet,
                have: to_hex(&have),
            }),
            Err(refusal) => about.refused(refusal),
        })
    }
}

impl From<RoleName> for Role {
    fn from(role: RoleName) -> Self {
        match role {
            RoleName::Full => Self::Full,
            RoleName::ReadOnly => Self::ReadOnly,
        }
    }
}

impl From<Role> for RoleName {
    fn from(role: Role) -> Self {
        match role {
            Role::Full => Self::Full,
            Role::ReadOnly => Self::ReadOnly,
        }
    }
}

fn wave_entry(wave: hub::WaveSummary) -> WaveEntry {
    WaveEntry {
        wave: wave.id,
        title: wave.title,
        updated_at: wave.updated_at,
        unread: wave.unread,
    }
}

fn position(head: Head) -> Position {
    Position {
        seq: head.seq,
        hash: head.hash,
    }
}

/// The `id` of a message that could not be read as a request, if it is JSON
/// with a usable one, or 0.
fn salvage_id(text: &str) -> u32 {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| value.get("id")?.as_u64())
        .and_then(|id| u32::try_from(id).ok())
        .unwrap_or(0)
}

fn control(message: &ServerMessage) -> Message {
    // These messages hold only strings and numbers, so this cannot fail; an
    // empty object keeps the connection alive if it ever did.
    let text = serde_json::to_string(message).unwrap_or_else(|_| "{}".to_owned());
    Message::Text(text.into())
}

#[cfg(test)]
mod tests;

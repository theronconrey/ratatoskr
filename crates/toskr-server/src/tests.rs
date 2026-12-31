//! End-to-end tests: a real server on a local port, real WebSocket clients,
//! and each client holding its own replica of the wave's document.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use toskr_store::{QueuedMail, ROOT_WAVELET, Store};
use toskr_wave::{BlipId, Document, Wave, Wavelet};

use crate::hub::Hub;
use crate::limits::{ACCOUNT_SHARE, Guard, Limits};
use crate::protocol::{
    CatchUp, ClientMessage, ContactEntry, ErrorCode, Frame, FrameKind, HistoryItem,
    MAX_HISTORY_ENTRIES, MAX_MESSAGE_BYTES, PROTOCOL_VERSION, Participant, RoleName, SearchResult,
    ServerMessage, from_hex, to_hex,
};

const ADA: &str = "ada@example.org";
const BOB: &str = "bob@example.org";

// Log positions in these tests: the main conversation starts with the
// adding of Ada and of Bob and the first blip, positions 1 to 3. A further
// conversation and a participant's own wavelet start with one addition.
const EVE: &str = "eve@example.org";
/// Creating a wave with this title makes the hub's thread stop on a fault,
/// in tests only.
pub(crate) const FAULT_TITLE: &str = "\u{1}stop the hub";
const PASSWORD: &str = "correct horse";
const DOMAIN: &str = "example.org";
const PATIENCE: Duration = Duration::from_secs(20);

/// A running server over a store file that is removed afterwards.
struct TestServer {
    address: SocketAddr,
    path: PathBuf,
    /// The id of the wave the tests work in.
    wave: String,
    /// The blip the wave's main conversation starts with, holding "Plan".
    blip: BlipId,
    /// A second conversation in the wave that only Ada takes part in.
    private: String,
    /// The mail a server started with [`TestServer::start_with_mail`] has
    /// handed over.
    mail: Arc<Mutex<Vec<QueuedMail>>>,
    task: tokio::task::JoinHandle<()>,
    /// Asks the server to stop.
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

/// A transport that keeps the mail it is given.
struct Kept(Arc<Mutex<Vec<QueuedMail>>>);

impl toskr_mail::Transport for Kept {
    async fn send(&self, mail: &QueuedMail) -> Result<(), toskr_mail::SendError> {
        self.0.lock().unwrap().push(mail.clone());
        Ok(())
    }
}

impl TestServer {
    /// Ada, Bob and Eve have accounts. Ada and Bob are participants of one
    /// wave holding one blip.
    async fn start() -> Self {
        Self::start_inner(false, Guard::new(&Limits::default())).await
    }

    /// A server that keeps to these limits by a clock that stands still
    /// until the test moves it on. It takes this machine for its reverse
    /// proxy, so that a client can say which address it is from.
    async fn start_limited(limits: Limits) -> (Self, TestClock) {
        let (guard, clock) = Self::limited(limits);
        (Self::start_inner(false, guard).await, clock)
    }

    /// The guard of such a server, and its clock.
    fn limited(limits: Limits) -> (Guard, TestClock) {
        let clock = TestClock::default();
        let mut guard = Guard::new(&Limits {
            trusted_proxy: Some([127, 0, 0, 1].into()),
            ..limits
        });
        // Requests are counted here, not how long this machine takes.
        guard.request_time = Duration::from_secs(3600);
        let (start, moved) = (Instant::now(), Arc::clone(&clock.0));
        guard.clock = Box::new(move || start + *moved.lock().unwrap());
        (guard, clock)
    }

    /// A server that also sends notification mail, with no waiting for a
    /// wave to go quiet and a round every few hundredths of a second, so
    /// that a test can see what is and is not sent.
    async fn start_with_mail() -> Self {
        Self::start_inner(true, Guard::new(&Limits::default())).await
    }

    async fn start_inner(with_mail: bool, guard: Guard) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "toskr-server-test-{}-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        let store = Store::open(&path, DOMAIN).unwrap();
        for (address, name) in [(ADA, "Ada"), (BOB, "Bob"), (EVE, "Eve")] {
            store.create_account(address, name, PASSWORD).unwrap();
        }
        let (wave, blip, private) = {
            let wave = Wave::create(&store, "Trip plan", ADA).unwrap();
            let mut root = wave.root().unwrap();
            root.add_participant(ADA, BOB).unwrap();
            let blip = root.add_blip(ADA, "Plan").unwrap();
            let mut private = wave.new_conversation(ADA).unwrap();
            private.add_blip(ADA, "A surprise for Bob").unwrap();
            (wave.id().to_owned(), blip, private.id().to_owned())
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mail = Arc::new(Mutex::new(Vec::new()));
        let kept = Kept(Arc::clone(&mail));
        let (stop_it, asked) = tokio::sync::oneshot::channel::<()>();
        let stop = async move {
            // A test that lets go of the sender has not asked.
            if asked.await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let task = tokio::spawn(async move {
            if with_mail {
                let setup = crate::MailSetup {
                    config: toskr_mail::MailConfig {
                        from: "notifications@example.org".to_owned(),
                        from_name: "Ratatoskr".to_owned(),
                        key: toskr_mail::DkimKey::from_pem(
                            include_str!("../../toskr-mail/tests/fixtures/test-only-dkim-key.pem"),
                            DOMAIN,
                            "toskr",
                        )
                        .unwrap(),
                        public_url: Some("https://waves.example.org".to_owned()),
                    },
                    timing: toskr_mail::Timing {
                        settle: 0,
                        max_wait: 0,
                        ..toskr_mail::Timing::default()
                    },
                    transport: kept,
                    every: Duration::from_millis(40),
                };
                crate::serve_with_mail(listener, store, setup, &Limits::default(), stop)
                    .await
                    .unwrap();
            } else {
                let hub = Hub::start_guarded(store, None, guard).unwrap();
                crate::serve_hub(listener, hub, stop).await.unwrap();
            }
        });
        Self {
            address,
            path,
            wave,
            blip,
            private,
            mail,
            task,
            stop: Some(stop_it),
        }
    }

    /// The mail handed over so far, as (recipient, message text).
    fn mail_sent(&self) -> Vec<(String, String)> {
        self.mail
            .lock()
            .unwrap()
            .iter()
            .map(|mail| {
                (
                    mail.recipient.clone(),
                    String::from_utf8_lossy(&mail.message).into_owned(),
                )
            })
            .collect()
    }

    /// Waits until `count` mails have been handed over, and fails if that
    /// takes too long.
    async fn mail_count(&self, count: usize) -> Vec<(String, String)> {
        for _ in 0..200 {
            let sent = self.mail_sent();
            if sent.len() >= count {
                assert_eq!(sent.len(), count, "more mail than expected: {sent:?}");
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("expected {count} mails, have {:?}", self.mail_sent());
    }

    /// Waits several of the agent's rounds and asserts that no mail beyond
    /// `count` was handed over meanwhile.
    async fn no_more_mail_than(&self, count: usize) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let sent = self.mail_sent();
        assert_eq!(sent.len(), count, "{sent:?}");
    }

    /// A second connection to the server's store file.
    fn store(&self) -> Store {
        Store::open(&self.path, DOMAIN).unwrap()
    }

    /// Asserts that a fresh replay of the wave's change log, read through a
    /// second connection to the same store file, equals `document`.
    fn assert_log_matches(&self, document: &Document) {
        let store = self.store();
        let replayed = Wavelet::replay(&store, &self.wave, ROOT_WAVELET).unwrap();
        assert_eq!(replayed.content(), document.content());
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(Store::search_index_path(&self.path));
    }
}

/// How far a limited server's clock has been moved on.
#[derive(Default)]
struct TestClock(Arc<Mutex<Duration>>);

impl TestClock {
    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

/// What a client can receive.
#[derive(Debug)]
enum Incoming {
    Control(ServerMessage),
    Frame(Frame),
}

struct Client {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    /// The id the last request was sent under.
    last_id: u32,
    /// Whether presence frames are handed to the test. They are passed
    /// over otherwise, since any connection closing sends one.
    keep_presence: bool,
}

impl Client {
    /// Connects without saying hello.
    async fn connect_raw(server: &TestServer) -> Self {
        Self::connect_raw_from(server, None).await
    }

    /// Connects as a reverse proxy would on behalf of a client at `from`.
    async fn connect_raw_from(server: &TestServer, from: Option<&str>) -> Self {
        match Self::try_connect(server, from).await {
            Ok(client) => client,
            Err(status) => panic!("the connection was refused with {status}"),
        }
    }

    /// Connects, or says which HTTP status that was refused with.
    async fn try_connect(server: &TestServer, from: Option<&str>) -> Result<Self, u16> {
        let mut request = format!("ws://{}/ws", server.address)
            .into_client_request()
            .unwrap();
        if let Some(from) = from {
            request
                .headers_mut()
                .insert("x-forwarded-for", from.parse().unwrap());
        }
        let socket = match connect_async(request).await {
            Ok((socket, _)) => socket,
            Err(tokio_tungstenite::tungstenite::Error::Http(refusal)) => {
                return Err(refusal.status().as_u16());
            }
            Err(other) => panic!("could not connect: {other}"),
        };
        Ok(Self {
            socket,
            last_id: 0,
            keep_presence: false,
        })
    }

    /// Connects and says hello.
    async fn connect(server: &TestServer) -> Self {
        Self::connect_raw(server).await.greeted().await
    }

    /// Says hello.
    async fn greeted(mut self) -> Self {
        let client = &mut self;
        let id = client.next_id();
        client
            .send(&ClientMessage::Hello {
                id,
                version: PROTOCOL_VERSION,
            })
            .await;
        assert_eq!(
            client.next_control().await,
            ServerMessage::Welcome {
                id,
                version: PROTOCOL_VERSION
            }
        );
        self
    }

    async fn signed_in(server: &TestServer, address: &str) -> Self {
        let mut client = Self::connect(server).await;
        let answer = client.authenticate(address, PASSWORD).await;
        assert!(
            matches!(
                &answer,
                ServerMessage::Authenticated { id, address: signed_in, .. }
                    if *id == client.last_id && signed_in == address
            ),
            "{answer:?}"
        );
        client
    }

    /// A fresh request id.
    fn next_id(&mut self) -> u32 {
        self.last_id += 1;
        self.last_id
    }

    async fn send(&mut self, message: &ClientMessage) {
        let text = serde_json::to_string(message).unwrap();
        self.socket.send(WsMessage::text(text)).await.unwrap();
    }

    /// Sends an update for the wave's main conversation.
    async fn send_update(&mut self, wave: &str, payload: Vec<u8>) {
        self.send_update_to(wave, ROOT_WAVELET, payload).await;
    }

    async fn send_update_to(&mut self, wave: &str, wavelet: &str, payload: Vec<u8>) {
        let frame = Frame {
            kind: FrameKind::Update,
            id: self.next_id(),
            wave: wave.to_owned(),
            wavelet: wavelet.to_owned(),
            header: Vec::new(),
            payload,
        };
        self.send_frame(&frame).await;
    }

    async fn send_frame(&mut self, frame: &Frame) {
        let bytes = frame.encode().unwrap();
        self.socket.send(WsMessage::binary(bytes)).await.unwrap();
    }

    /// Asks how many blips of a wave are unread for this client's user.
    async fn request_unread(&mut self, wave: &str) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::Unread {
            id,
            wave: wave.to_owned(),
        })
        .await;
        self.next_answer().await
    }

    /// The next control message, passing over updates from others that
    /// arrive first: they are not the answer to anything.
    async fn next_answer(&mut self) -> ServerMessage {
        loop {
            match self.next().await {
                Incoming::Control(message) => return message,
                Incoming::Frame(frame) if frame.id == 0 => {}
                Incoming::Frame(frame) => panic!("expected an answer, got {frame:?}"),
            }
        }
    }

    /// The ids of the blips of a wave's main conversation that are unread
    /// for this client's user.
    async fn unread_blips(&mut self, wave: &str) -> Vec<String> {
        match self.request_unread(wave).await {
            ServerMessage::Unread { mut blips, .. } => {
                blips.remove(ROOT_WAVELET).unwrap_or_default()
            }
            other => panic!("expected the unread blips, got {other:?}"),
        }
    }

    /// The wave list for this client's user, as titles and unread counts.
    async fn waves(&mut self) -> Vec<(String, u64)> {
        let id = self.next_id();
        self.send(&ClientMessage::Waves { id }).await;
        match self.next_answer().await {
            ServerMessage::Waves {
                id: answered,
                waves,
            } if answered == id => waves
                .into_iter()
                .map(|wave| (wave.title, wave.unread))
                .collect(),
            other => panic!("expected the wave list, got {other:?}"),
        }
    }

    /// Asks to add a participant to the wave's main conversation.
    async fn add_participant(
        &mut self,
        wave: &str,
        address: &str,
        role: RoleName,
    ) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::AddParticipant {
            id,
            wave: wave.to_owned(),
            wavelet: ROOT_WAVELET.to_owned(),
            address: address.to_owned(),
            role,
        })
        .await;
        self.next_answer().await
    }

    /// Asks to remove a participant from the wave's main conversation.
    async fn remove_participant(&mut self, wave: &str, address: &str) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::RemoveParticipant {
            id,
            wave: wave.to_owned(),
            wavelet: ROOT_WAVELET.to_owned(),
            address: address.to_owned(),
        })
        .await;
        self.next_answer().await
    }

    /// Asks to set a participant's role in the wave's main conversation.
    async fn set_role(&mut self, wave: &str, address: &str, role: RoleName) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::SetRole {
            id,
            wave: wave.to_owned(),
            wavelet: ROOT_WAVELET.to_owned(),
            address: address.to_owned(),
            role,
        })
        .await;
        self.next_answer().await
    }

    /// Asks for the waves a query is found in.
    async fn request_search(&mut self, query: &str) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::Search {
            id,
            query: query.to_owned(),
        })
        .await;
        self.next_answer().await
    }

    /// Asks to stop having a wave's root conversation open.
    async fn request_close(&mut self, wave: &str) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::Close {
            id,
            wave: wave.to_owned(),
            wavelet: "conv+root".to_owned(),
        })
        .await;
        self.next_answer().await
    }

    /// What a search finds, which must be answered.
    async fn search(&mut self, query: &str) -> Vec<SearchResult> {
        match self.request_search(query).await {
            ServerMessage::SearchResults {
                id,
                query: said,
                hits,
            } if id == self.last_id && said == query => hits,
            other => panic!("expected search results, got {other:?}"),
        }
    }

    /// The ids of the waves a search finds.
    async fn finds(&mut self, query: &str) -> Vec<String> {
        self.search(query)
            .await
            .into_iter()
            .map(|hit| hit.wave)
            .collect()
    }

    /// Sends a request about contacts and returns the list it is answered
    /// with, as (address, name).
    async fn contacts_after(
        &mut self,
        request: impl FnOnce(u32) -> ClientMessage,
    ) -> Result<Vec<(String, String)>, Box<ServerMessage>> {
        let id = self.next_id();
        self.send(&request(id)).await;
        match self.next_answer().await {
            ServerMessage::Contacts { id: said, contacts } if said == id => Ok(contacts
                .into_iter()
                .map(|ContactEntry { address, name }| (address, name))
                .collect()),
            other => Err(Box::new(other)),
        }
    }

    async fn contacts(&mut self) -> Vec<(String, String)> {
        self.contacts_after(|id| ClientMessage::Contacts { id })
            .await
            .unwrap()
    }

    async fn add_contact(
        &mut self,
        address: &str,
        name: &str,
    ) -> Result<Vec<(String, String)>, Box<ServerMessage>> {
        let (address, name) = (address.to_owned(), name.to_owned());
        self.contacts_after(|id| ClientMessage::AddContact { id, address, name })
            .await
    }

    async fn remove_contact(
        &mut self,
        address: &str,
    ) -> Result<Vec<(String, String)>, Box<ServerMessage>> {
        let address = address.to_owned();
        self.contacts_after(|id| ClientMessage::RemoveContact { id, address })
            .await
    }

    /// Asks for a wavelet's history after a position.
    async fn request_history(&mut self, wave: &str, wavelet: &str, after: u64) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::History {
            id,
            wave: wave.to_owned(),
            wavelet: wavelet.to_owned(),
            after,
        })
        .await;
        self.next_answer().await
    }

    /// A wavelet's history after a position, which must be served.
    async fn history(&mut self, wave: &str, wavelet: &str, after: u64) -> (u64, Vec<HistoryItem>) {
        match self.request_history(wave, wavelet, after).await {
            ServerMessage::History {
                id,
                wave: w,
                wavelet: l,
                seq,
                entries,
                ..
            } if id == self.last_id && w == wave && l == wavelet => (seq, entries),
            other => panic!("expected history, got {other:?}"),
        }
    }

    /// Asks for a wavelet at a position of its history. Served, the answer
    /// comes with the frame that follows it; refused, with nothing.
    async fn request_history_at(
        &mut self,
        wave: &str,
        wavelet: &str,
        seq: u64,
        hash: Option<String>,
    ) -> (ServerMessage, Option<Frame>) {
        let id = self.next_id();
        self.send(&ClientMessage::HistoryAt {
            id,
            wave: wave.to_owned(),
            wavelet: wavelet.to_owned(),
            seq,
            hash,
        })
        .await;
        let answer = self.next_answer().await;
        if !matches!(answer, ServerMessage::HistoryAt { .. }) {
            return (answer, None);
        }
        let frame = loop {
            match self.next().await {
                Incoming::Frame(frame) if frame.id == 0 => {}
                Incoming::Frame(frame) => break frame,
                other => panic!("expected the frame for history-at, got {other:?}"),
            }
        };
        (answer, Some(frame))
    }

    /// A wavelet at a position of its history, which must be served: who
    /// took part there, the position and hash the answer and its frame
    /// both give, and the document.
    async fn history_at(&mut self, wave: &str, wavelet: &str, seq: u64) -> Past {
        let (answer, frame) = self.request_history_at(wave, wavelet, seq, None).await;
        let frame = frame.unwrap_or_else(|| panic!("expected history-at, got {answer:?}"));
        match answer {
            ServerMessage::HistoryAt {
                id,
                wave: w,
                wavelet: l,
                seq: at,
                hash,
                participants,
                writers,
            } if id == self.last_id && w == wave && l == wavelet => {
                assert_eq!(at, seq);
                assert_eq!(frame.kind, FrameKind::Snapshot);
                assert_eq!((frame.id, &frame.wave, &frame.wavelet), (id, &w, &l));
                let position = frame.position().unwrap();
                assert_eq!((position.seq, to_hex(&position.hash)), (seq, hash.clone()));
                let mut document = Document::from_snapshot(&frame.payload).unwrap();
                for (writer, address) in &writers {
                    document.learn_writer(writer.parse().unwrap(), address);
                }
                Past {
                    hash,
                    participants: participants
                        .into_iter()
                        .map(|participant| (participant.address, participant.role))
                        .collect(),
                    document,
                }
            }
            other => panic!("expected history-at, got {other:?}"),
        }
    }

    /// The number of unread blips the server reports for a wave.
    async fn unread(&mut self, wave: &str) -> u64 {
        match self.request_unread(wave).await {
            ServerMessage::Unread {
                id,
                wave: w,
                count,
                blips,
            } if id == self.last_id && w == wave => {
                // The count is the number of blips listed.
                assert_eq!(
                    count,
                    blips.values().map(|ids| ids.len() as u64).sum::<u64>()
                );
                count
            }
            other => panic!("expected an unread count, got {other:?}"),
        }
    }

    /// Waits until something from the server has reached this machine, and
    /// leaves it there: a ping stays unanswered.
    async fn arrives(&mut self) {
        let MaybeTlsStream::Plain(stream) = self.socket.get_mut() else {
            panic!("the tests use no TLS");
        };
        let waited = tokio::time::timeout(PATIENCE, stream.peek(&mut [0])).await;
        waited.expect("nothing arrived").unwrap();
    }

    /// Waits for the server to ask whether the client is still there. The
    /// next thing the client does sends the answer.
    async fn expect_ping(&mut self) {
        let next = tokio::time::timeout(PATIENCE, self.socket.next()).await;
        assert!(
            matches!(next, Ok(Some(Ok(WsMessage::Ping(_))))),
            "expected a ping, got {next:?}"
        );
    }

    /// Waits for the server to close the connection.
    async fn expect_closed(&mut self) {
        loop {
            let next = tokio::time::timeout(PATIENCE, self.socket.next())
                .await
                .expect("the server kept the connection open");
            match next {
                None | Some(Err(_) | Ok(WsMessage::Close(_))) => return,
                Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => {}
                Some(Ok(other)) => panic!("expected the connection to close, got {other:?}"),
            }
        }
    }

    async fn next(&mut self) -> Incoming {
        loop {
            let message = tokio::time::timeout(PATIENCE, self.socket.next())
                .await
                .expect("the server sent nothing in time")
                .expect("the server closed the connection")
                .unwrap();
            match message {
                WsMessage::Text(text) => {
                    return Incoming::Control(serde_json::from_str(text.as_str()).unwrap());
                }
                WsMessage::Binary(bytes) => {
                    let frame = Frame::decode(&bytes).unwrap();
                    if frame.kind != FrameKind::Presence || self.keep_presence {
                        return Incoming::Frame(frame);
                    }
                }
                _ => {}
            }
        }
    }

    async fn next_control(&mut self) -> ServerMessage {
        match self.next().await {
            Incoming::Control(message) => message,
            Incoming::Frame(frame) => panic!("expected a control message, got {frame:?}"),
        }
    }

    async fn authenticate(&mut self, address: &str, password: &str) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::Authenticate {
            id,
            address: address.to_owned(),
            password: password.to_owned(),
        })
        .await;
        self.next_control().await
    }

    /// Asks to open the wave's main conversation.
    async fn request_open(&mut self, wave: &str) -> ServerMessage {
        self.request_open_wavelet(wave, ROOT_WAVELET).await
    }

    async fn request_open_wavelet(&mut self, wave: &str, wavelet: &str) -> ServerMessage {
        self.request_open_from(wave, wavelet, None).await
    }

    /// Asks to open a wavelet, saying what version the client holds.
    async fn request_open_from(
        &mut self,
        wave: &str,
        wavelet: &str,
        version: Option<&[u8]>,
    ) -> ServerMessage {
        let id = self.next_id();
        self.send(&ClientMessage::Open {
            id,
            wave: wave.to_owned(),
            wavelet: wavelet.to_owned(),
            version: version.map(to_hex),
        })
        .await;
        self.next_control().await
    }

    /// Opens the wave's main conversation and returns a replica built from
    /// its snapshot.
    async fn open(&mut self, wave: &str) -> Document {
        self.open_wavelet(wave, ROOT_WAVELET).await
    }

    /// Opens a wavelet and returns a replica built from its snapshot, which
    /// writes under the id the server issued and knows the authors so far.
    async fn open_wavelet(&mut self, wave: &str, wavelet: &str) -> Document {
        let opened = self.request_open_wavelet(wave, wavelet).await;
        let (writer, writers) = match opened {
            ServerMessage::Opened {
                wave: w,
                wavelet: l,
                writer,
                writers,
                ..
            } if w == wave && l == wavelet => (writer, writers),
            other => panic!("unexpected answer to open: {other:?}"),
        };
        let mut document = match self.next().await {
            Incoming::Frame(Frame {
                kind: FrameKind::Snapshot,
                id,
                wave: w,
                wavelet: l,
                payload,
                ..
            }) if w == wave && l == wavelet && id == self.last_id => {
                Document::from_snapshot(&payload).unwrap()
            }
            other => panic!("expected the snapshot, got {other:?}"),
        };
        document.set_writer(writer.parse().unwrap()).unwrap();
        for (writer, address) in &writers {
            document.learn_writer(writer.parse().unwrap(), address);
        }
        document
    }

    /// Sends the replica's pending changes and waits for the server to
    /// confirm them, applying any updates from others that arrive meanwhile.
    async fn submit(&mut self, wave: &str, document: &mut Document) -> Option<u64> {
        self.submit_to(wave, ROOT_WAVELET, document).await
    }

    async fn submit_to(
        &mut self,
        wave: &str,
        wavelet: &str,
        document: &mut Document,
    ) -> Option<u64> {
        let update = document.take_update().unwrap().expect("nothing to submit");
        self.send_update_to(wave, wavelet, update).await;
        loop {
            match self.next().await {
                Incoming::Control(ServerMessage::Submitted {
                    id,
                    wave: w,
                    wavelet: l,
                    logged,
                    seq,
                    ..
                }) if w == wave && l == wavelet && id == self.last_id => {
                    return logged.then_some(seq);
                }
                Incoming::Frame(frame)
                    if frame.kind == FrameKind::Update && frame.wavelet == wavelet =>
                {
                    document.import(&frame.payload).unwrap();
                }
                other => panic!("expected submitted, got {other:?}"),
            }
        }
    }

    /// Applies updates from the server until the blip reads `expected`.
    async fn follow_until(&mut self, document: &mut Document, blip: BlipId, expected: &str) {
        while document.blip(blip).unwrap().text != expected {
            match self.next().await {
                Incoming::Frame(frame) if frame.kind == FrameKind::Update => {
                    document.import(&frame.payload).unwrap();
                }
                other => panic!("expected an update, got {other:?}"),
            }
        }
    }

    /// Asserts that the server has nothing more to say for a moment. Its
    /// asking whether the client is there does not count.
    async fn expect_silence(&mut self) {
        let end = tokio::time::Instant::now() + Duration::from_millis(300);
        while let Ok(heard) = tokio::time::timeout_at(end, self.socket.next()).await {
            assert!(
                matches!(heard, Some(Ok(WsMessage::Ping(_)))),
                "unexpected message: {heard:?}"
            );
        }
    }
}

/// A wavelet at a position of its history, as a client was served it.
struct Past {
    hash: String,
    participants: Vec<(String, RoleName)>,
    document: Document,
}

impl Past {
    /// The text of each blip, in reading order, with its author.
    fn texts(&self) -> Vec<(String, Option<String>)> {
        self.document
            .all_blips()
            .into_iter()
            .map(|id| {
                let blip = self.document.blip(id).unwrap();
                (blip.text, blip.author)
            })
            .collect()
    }
}

/// What an error says, apart from the request's own id and the wavelet the
/// request itself named.
fn refusal(message: &ServerMessage) -> (ErrorCode, String) {
    match message {
        ServerMessage::Error { code, message, .. } => (*code, message.clone()),
        other => panic!("expected an error, got {other:?}"),
    }
}

fn is_error(message: &ServerMessage, expected: ErrorCode) -> bool {
    matches!(message, ServerMessage::Error { code, .. } if *code == expected)
}

#[tokio::test]
async fn two_clients_converge() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut ada_doc = ada.open(&server.wave).await;
    let mut bob_doc = bob.open(&server.wave).await;
    assert_eq!(ada_doc.blip(server.blip).unwrap().text, "Plan");

    // Both edit the same blip before either has seen the other's change.
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    bob_doc.edit_blip(server.blip, 0, 0, "Our ").unwrap();
    bob_doc.reply(server.blip, "Agreed").unwrap();
    assert_eq!(ada.submit(&server.wave, &mut ada_doc).await, Some(4));
    assert_eq!(bob.submit(&server.wave, &mut bob_doc).await, Some(5));

    ada.follow_until(&mut ada_doc, server.blip, "Our Plan A")
        .await;
    bob.follow_until(&mut bob_doc, server.blip, "Our Plan A")
        .await;
    assert_eq!(ada_doc.content(), bob_doc.content());
    assert_eq!(ada_doc.blips_under(Some(server.blip)).unwrap().len(), 1);

    // Neither owes the server anything, and the server sends nothing more.
    assert!(ada_doc.take_update().unwrap().is_none());
    assert!(bob_doc.take_update().unwrap().is_none());
    ada.expect_silence().await;
    bob.expect_silence().await;

    // What was logged is what both clients hold.
    server.assert_log_matches(&ada_doc);
}

#[tokio::test]
async fn late_joiner_gets_current_state_and_then_updates() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut ada_doc = ada.open(&server.wave).await;
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    ada_doc.add_blip("Second thread").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await;

    // Bob opens after the changes were made and starts level with Ada.
    let mut bob = Client::signed_in(&server, BOB).await;
    let opened = bob.request_open(&server.wave).await;
    assert!(
        matches!(
            &opened,
            ServerMessage::Opened { wave, wavelet, seq: 4, .. }
                if *wave == server.wave && wavelet == ROOT_WAVELET
        ),
        "{opened:?}"
    );
    let mut bob_doc = match bob.next().await {
        Incoming::Frame(frame) => Document::from_snapshot(&frame.payload).unwrap(),
        other => panic!("expected the snapshot, got {other:?}"),
    };
    assert_eq!(bob_doc.blip(server.blip).unwrap().text, "Plan A");
    assert_eq!(bob_doc.content(), ada_doc.content());
    assert!(bob_doc.take_update().unwrap().is_none());

    // From then on he receives what Ada writes.
    ada_doc.edit_blip(server.blip, 6, 0, "!").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await;
    bob.follow_until(&mut bob_doc, server.blip, "Plan A!").await;
    assert_eq!(bob_doc.content(), ada_doc.content());
}

#[tokio::test]
async fn unauthenticated_open_is_refused() {
    let server = TestServer::start().await;
    let mut client = Client::connect(&server).await;

    assert!(is_error(
        &client.request_open(&server.wave).await,
        ErrorCode::Unauthenticated
    ));
    client.send_update(&server.wave, b"anything".to_vec()).await;
    assert!(is_error(
        &client.next_control().await,
        ErrorCode::Unauthenticated
    ));

    // A wrong password, or an address with no account, does not sign in.
    assert!(is_error(
        &client.authenticate(ADA, "wrong").await,
        ErrorCode::BadCredentials
    ));
    assert!(is_error(
        &client.authenticate("nobody@example.org", PASSWORD).await,
        ErrorCode::BadCredentials
    ));
    assert!(is_error(
        &client.request_open(&server.wave).await,
        ErrorCode::Unauthenticated
    ));

    // Nothing was written by any of that.
    let store = server.store();
    assert_eq!(
        store
            .changes_after(&server.wave, ROOT_WAVELET, 0)
            .unwrap()
            .len(),
        3
    );

    // The same connection can still sign in properly and then open the wave.
    assert!(matches!(
        client.authenticate("Ada@Example.org", PASSWORD).await,
        ServerMessage::Authenticated { address, .. } if address == ADA
    ));
    let document = client.open(&server.wave).await;
    assert_eq!(document.blip(server.blip).unwrap().text, "Plan");
}

#[tokio::test]
async fn open_and_submit_require_participation() {
    let server = TestServer::start().await;
    let mut eve = Client::signed_in(&server, EVE).await;
    // A wave Eve is not part of and a wave that does not exist look the same.
    let refused = eve.request_open(&server.wave).await;
    assert!(is_error(&refused, ErrorCode::Forbidden));
    assert_eq!(
        refusal(&eve.request_open("example.org/w+none").await),
        refusal(&refused)
    );

    // Ada has the wave open; Eve cannot write to it, nor Ada to one she has
    // not opened.
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut ada_doc = ada.open(&server.wave).await;
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    let update = ada_doc.take_update().unwrap().unwrap();
    eve.send_update(&server.wave, update.clone()).await;
    assert!(is_error(&eve.next_control().await, ErrorCode::Forbidden));
    let mut bob = Client::signed_in(&server, BOB).await;
    bob.send_update(&server.wave, update).await;
    assert!(is_error(&bob.next_control().await, ErrorCode::Forbidden));

    ada.expect_silence().await;
    let store = server.store();
    assert_eq!(
        store
            .changes_after(&server.wave, ROOT_WAVELET, 0)
            .unwrap()
            .len(),
        3
    );
}

#[tokio::test]
async fn bad_requests_are_refused_and_not_passed_on() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut ada_doc = ada.open(&server.wave).await;
    bob.open(&server.wave).await;

    // An update the document engine cannot read.
    ada.send_update(&server.wave, b"not an update".to_vec())
        .await;
    assert!(is_error(&ada.next_control().await, ErrorCode::Rejected));
    // A frame that is not an update, a frame that cannot be read, and text
    // that is not a request.
    let snapshot = Frame {
        kind: FrameKind::Snapshot,
        id: ada.next_id(),
        wave: server.wave.clone(),
        wavelet: ROOT_WAVELET.to_owned(),
        header: Vec::new(),
        payload: Vec::new(),
    };
    ada.send_frame(&snapshot).await;
    assert!(is_error(&ada.next_control().await, ErrorCode::Unsupported));
    ada.socket
        .send(WsMessage::binary(vec![2, 0, 0]))
        .await
        .unwrap();
    assert!(is_error(&ada.next_control().await, ErrorCode::BadRequest));
    ada.socket.send(WsMessage::text("hello")).await.unwrap();
    assert!(is_error(&ada.next_control().await, ErrorCode::BadRequest));
    bob.expect_silence().await;

    // The connection survives all of that, and a repeated update is
    // acknowledged without being logged or passed on twice.
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    let update = ada_doc.take_update().unwrap().unwrap();
    ada.send_update(&server.wave, update.clone()).await;
    assert!(matches!(
        ada.next_control().await,
        ServerMessage::Submitted {
            logged: true,
            seq: 4,
            ..
        }
    ));
    ada.send_update(&server.wave, update).await;
    assert!(matches!(
        ada.next_control().await,
        ServerMessage::Submitted {
            logged: false,
            seq: 4,
            ..
        }
    ));
    assert!(matches!(bob.next().await, Incoming::Frame(_)));
    bob.expect_silence().await;
}

#[tokio::test]
async fn missing_dependencies_are_asked_for_and_nothing_is_held() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut ada_doc = ada.open(&server.wave).await;
    let mut bob_doc = bob.open(&server.wave).await;

    // Bob makes two changes, the second building on the first, and only the
    // second reaches the server.
    bob_doc.edit_blip(server.blip, 4, 0, " B").unwrap();
    let _lost = bob_doc.take_update().unwrap().unwrap();
    bob_doc.reply(server.blip, "Agreed").unwrap();
    let second = bob_doc.take_update().unwrap().unwrap();
    bob.send_update(&server.wave, second).await;

    // He is told what the server has, not that there was nothing new.
    let have = match bob.next_control().await {
        ServerMessage::MissingDependencies { wave, have, .. } if wave == server.wave => {
            from_hex(&have).expect("the version is hexadecimal")
        }
        other => panic!("expected missing-dependencies, got {other:?}"),
    };
    ada.expect_silence().await;

    // Ada then submits a change of her own. It is logged alone: nothing of
    // Bob's refused update was held to ride along with it.
    ada_doc.edit_blip(server.blip, 0, 0, "The ").unwrap();
    assert_eq!(ada.submit(&server.wave, &mut ada_doc).await, Some(4));
    {
        let store = server.store();
        assert_eq!(
            store
                .changes_after(&server.wave, ROOT_WAVELET, 0)
                .unwrap()
                .len(),
            4
        );
        let logged = Wavelet::replay(&store, &server.wave, ROOT_WAVELET).unwrap();
        assert_eq!(logged.blip(server.blip).unwrap().text, "The Plan");
        assert!(logged.blips_under(Some(server.blip)).unwrap().is_empty());
    }
    bob.follow_until(&mut bob_doc, server.blip, "The Plan B")
        .await;

    // Bob answers with everything since the version he was given, and both
    // of his changes arrive together.
    let resent = bob_doc.updates_since(&have).unwrap();
    bob.send_update(&server.wave, resent).await;
    assert!(matches!(
        bob.next_control().await,
        ServerMessage::Submitted {
            logged: true,
            seq: 5,
            ..
        }
    ));
    ada.follow_until(&mut ada_doc, server.blip, "The Plan B")
        .await;
    assert_eq!(ada_doc.blips_under(Some(server.blip)).unwrap().len(), 1);
    assert_eq!(ada_doc.content(), bob_doc.content());
    server.assert_log_matches(&ada_doc);
}

#[tokio::test]
async fn wavelet_access_is_decided_wavelet_by_wavelet() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut bob_root = bob.open(&server.wave).await;

    // Bob is in the wave's main conversation but not in Ada's private one.
    // He is refused exactly as for a wavelet that does not exist.
    let refused = bob
        .request_open_wavelet(&server.wave, &server.private)
        .await;
    assert!(is_error(&refused, ErrorCode::Forbidden));
    assert_eq!(
        refusal(&bob.request_open_wavelet(&server.wave, "conv+none").await),
        refusal(&refused)
    );

    // Ada opens it and writes. Bob, who has the main conversation open,
    // hears nothing of it and cannot write to it.
    let mut ada_private = ada.open_wavelet(&server.wave, &server.private).await;
    assert_eq!(
        ada_private.blips_under(None).unwrap()[0].text,
        "A surprise for Bob"
    );
    assert!(bob_root.blips_under(None).unwrap().len() == 1);
    ada_private.add_blip("Cake at four").unwrap();
    assert_eq!(
        ada.submit_to(&server.wave, &server.private, &mut ada_private)
            .await,
        Some(3)
    );
    bob.expect_silence().await;
    let stolen = ada_private
        .updates_since(&Document::new().version())
        .unwrap();
    bob.send_update_to(&server.wave, &server.private, stolen)
        .await;
    assert!(is_error(&bob.next_control().await, ErrorCode::Forbidden));

    // What Bob writes in the main conversation does not reach the private one.
    let mut ada_root = ada.open(&server.wave).await;
    bob_root.edit_blip(server.blip, 4, 0, " B").unwrap();
    assert_eq!(bob.submit(&server.wave, &mut bob_root).await, Some(4));
    ada.follow_until(&mut ada_root, server.blip, "Plan B").await;
    ada.expect_silence().await;

    // Each wavelet's log holds only its own changes.
    let store = server.store();
    assert_eq!(
        store
            .changes_after(&server.wave, ROOT_WAVELET, 0)
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        store
            .changes_after(&server.wave, &server.private, 0)
            .unwrap()
            .len(),
        3
    );
    let logged = Wavelet::replay(&store, &server.wave, &server.private).unwrap();
    assert_eq!(logged.content(), ada_private.content());
}

#[tokio::test]
async fn wavelet_access_to_own_data_is_for_its_owner_alone() {
    let server = TestServer::start().await;
    let adas = format!("user+{ADA}");
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut eve = Client::signed_in(&server, EVE).await;

    // Ada's own wavelet is made when she first opens it, and starts empty.
    let mut ada_own = ada.open_wavelet(&server.wave, &adas).await;
    assert!(ada_own.blips_under(None).unwrap().is_empty());
    ada_own.add_blip("note to self").unwrap();
    assert_eq!(
        ada.submit_to(&server.wave, &adas, &mut ada_own).await,
        Some(2)
    );

    // Bob takes part in the wave but may not open Ada's wavelet.
    assert!(is_error(
        &bob.request_open_wavelet(&server.wave, &adas).await,
        ErrorCode::Forbidden
    ));
    // He has one of his own, with nothing of Ada's in it.
    let bob_own = bob.open_wavelet(&server.wave, &format!("user+{BOB}")).await;
    assert!(bob_own.blips_under(None).unwrap().is_empty());
    bob.expect_silence().await;

    // Eve takes no part in the wave, so she gets no wavelet in it, not even
    // one named after her, and none is created by her asking.
    assert!(is_error(
        &eve.request_open_wavelet(&server.wave, &format!("user+{EVE}"))
            .await,
        ErrorCode::Forbidden
    ));
    let store = server.store();
    let wavelets = store.wavelets(&server.wave).unwrap();
    assert_eq!(wavelets.len(), 4, "{wavelets:?}");
    assert!(!wavelets.iter().any(|id| id.contains(EVE)));

    // Ada's wavelet is there when she comes back on a new connection.
    let mut again = Client::signed_in(&server, ADA).await;
    let reopened = again.open_wavelet(&server.wave, &adas).await;
    assert_eq!(reopened.content(), ada_own.content());
}

/// Opens the wave's main conversation and returns the writer id issued and
/// the authors named, leaving the snapshot frame read.
async fn open_for_writer(
    client: &mut Client,
    wave: &str,
) -> (u64, std::collections::BTreeMap<String, String>, Document) {
    let (writer, writers) = match client.request_open(wave).await {
        ServerMessage::Opened {
            writer, writers, ..
        } => (writer, writers),
        other => panic!("unexpected answer to open: {other:?}"),
    };
    let document = match client.next().await {
        Incoming::Frame(frame) => Document::from_snapshot(&frame.payload).unwrap(),
        other => panic!("expected the snapshot, got {other:?}"),
    };
    (writer.parse().unwrap(), writers, document)
}

#[tokio::test]
async fn unowned_writer_updates_are_refused_and_not_logged() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let (ada_writer, authors, _) = open_for_writer(&mut ada, &server.wave).await;
    let (bob_writer, _, snapshot) = open_for_writer(&mut bob, &server.wave).await;
    assert_ne!(ada_writer, bob_writer);
    // So far only the blip the wave started with, which Ada wrote.
    let first_author: Vec<&str> = authors.values().map(String::as_str).collect();
    assert_eq!(first_author, [ADA]);
    let logged = || {
        server
            .store()
            .changes_after(&server.wave, ROOT_WAVELET, 0)
            .unwrap()
            .len()
    };
    let before = logged();

    // Bob writes under an id nobody was issued, then under the one issued
    // to Ada's connection. Either would make the reply someone else's.
    let snapshot = snapshot.export_snapshot().unwrap();
    for stolen in [None, Some(ada_writer)] {
        let mut forged = Document::from_snapshot(&snapshot).unwrap();
        if let Some(writer) = stolen {
            forged.set_writer(writer).unwrap();
        }
        forged.reply(server.blip, "Ada agrees").unwrap();
        let update = forged.take_update().unwrap().unwrap();
        bob.send_update(&server.wave, update).await;
        assert!(
            matches!(
                bob.next_control().await,
                ServerMessage::Error {
                    code: ErrorCode::UnownedWriter,
                    ..
                }
            ),
            "writer {stolen:?}"
        );
    }
    // Nothing was logged and nothing reached Ada.
    assert_eq!(logged(), before);
    ada.expect_silence().await;
    {
        let store = server.store();
        let replayed = Wavelet::replay(&store, &server.wave, ROOT_WAVELET).unwrap();
        assert!(replayed.blips_under(Some(server.blip)).unwrap().is_empty());
    }

    // Under his own id the reply is accepted, and it is his.
    let mut bob_doc = Document::from_snapshot(&snapshot).unwrap();
    bob_doc.set_writer(bob_writer).unwrap();
    let reply = bob_doc.reply(server.blip, "Agreed").unwrap();
    assert!(bob.submit(&server.wave, &mut bob_doc).await.is_some());
    assert_eq!(logged(), before + 1);
    {
        let store = server.store();
        let replayed = Wavelet::replay(&store, &server.wave, ROOT_WAVELET).unwrap();
        let blip = replayed.blip(reply).unwrap();
        assert_eq!(blip.author.as_deref(), Some(BOB));
        assert_eq!(blip.writer, bob_writer);
        assert_eq!(
            replayed.blip(server.blip).unwrap().author.as_deref(),
            Some(ADA)
        );
    }

    // Opening again on the same connection keeps the writer id. A second
    // connection gets its own, and is told who wrote what so far.
    let (again, _, _) = open_for_writer(&mut bob, &server.wave).await;
    assert_eq!(again, bob_writer);
    let mut second = Client::signed_in(&server, ADA).await;
    let mut second_doc = second.open(&server.wave).await;
    assert_ne!(second_doc.writer(), ada_writer);
    assert_ne!(second_doc.writer(), bob_writer);
    assert_eq!(second_doc.blip(reply).unwrap().author.as_deref(), Some(BOB));
    assert_eq!(
        second_doc.blip(server.blip).unwrap().author.as_deref(),
        Some(ADA)
    );
    // Ada cannot use Bob's id either.
    second_doc.set_writer(bob_writer).unwrap();
    second_doc.reply(server.blip, "Bob agrees twice").unwrap();
    let update = second_doc.take_update().unwrap().unwrap();
    second.send_update(&server.wave, update).await;
    assert!(matches!(
        second.next_control().await,
        ServerMessage::Error {
            code: ErrorCode::UnownedWriter,
            ..
        }
    ));
    assert_eq!(logged(), before + 1);
}

#[tokio::test]
async fn protocol_version_hello_is_required_first() {
    let server = TestServer::start().await;

    // Signing in, opening and sending a frame are all refused before hello,
    // and the connection is closed.
    let mut early = Client::connect_raw(&server).await;
    assert!(matches!(
        early.authenticate(ADA, PASSWORD).await,
        ServerMessage::Error {
            id: 1,
            code: ErrorCode::HelloRequired,
            ..
        }
    ));
    early.expect_closed().await;

    let mut early = Client::connect_raw(&server).await;
    assert!(is_error(
        &early.request_open(&server.wave).await,
        ErrorCode::HelloRequired
    ));
    early.expect_closed().await;

    let mut early = Client::connect_raw(&server).await;
    early.send_update(&server.wave, b"x".to_vec()).await;
    assert!(matches!(
        early.next_control().await,
        ServerMessage::Error {
            id: 1,
            code: ErrorCode::HelloRequired,
            ..
        }
    ));
    early.expect_closed().await;

    let mut early = Client::connect_raw(&server).await;
    early.socket.send(WsMessage::text("hello")).await.unwrap();
    assert!(is_error(
        &early.next_control().await,
        ErrorCode::HelloRequired
    ));
    early.expect_closed().await;

    // After hello the session works, and saying hello again is harmless.
    let mut client = Client::connect(&server).await;
    client
        .send(&ClientMessage::Hello {
            id: 40,
            version: PROTOCOL_VERSION,
        })
        .await;
    assert_eq!(
        client.next_control().await,
        ServerMessage::Welcome {
            id: 40,
            version: PROTOCOL_VERSION
        }
    );
    assert!(matches!(
        client.authenticate(ADA, PASSWORD).await,
        ServerMessage::Authenticated { .. }
    ));
    client.open(&server.wave).await;
}

#[tokio::test]
async fn protocol_version_unsupported_is_refused() {
    let server = TestServer::start().await;
    for version in [0, PROTOCOL_VERSION + 1, u32::MAX] {
        let mut client = Client::connect_raw(&server).await;
        client.send(&ClientMessage::Hello { id: 9, version }).await;
        match client.next_control().await {
            ServerMessage::Error {
                id,
                code,
                supported,
                ..
            } => {
                assert_eq!(id, 9);
                assert_eq!(code, ErrorCode::UnsupportedVersion);
                // The refusal says what the server does speak.
                assert_eq!(supported, Some(vec![PROTOCOL_VERSION]));
            }
            other => panic!("version {version} was not refused: {other:?}"),
        }
        client.expect_closed().await;
    }
    // Others are not affected.
    let mut ada = Client::signed_in(&server, ADA).await;
    ada.open(&server.wave).await;
}

#[tokio::test]
async fn request_id_answers_pipelined_updates_each_under_its_own_id() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut ada_doc = ada.open(&server.wave).await;
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    let good = ada_doc.take_update().unwrap().unwrap();

    // Two updates are sent before either answer is read: a bad one under
    // id 500 and a good one under id 77.
    for (id, payload) in [(500, b"not an update".to_vec()), (77, good)] {
        ada.send_frame(&Frame {
            kind: FrameKind::Update,
            id,
            wave: server.wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            header: Vec::new(),
            payload,
        })
        .await;
    }
    // The error carries the bad one's id and names the wavelet.
    assert_eq!(
        ada.next_control().await,
        ServerMessage::Error {
            id: 500,
            code: ErrorCode::Rejected,
            message: "the update was not accepted".to_owned(),
            wave: Some(server.wave.clone()),
            wavelet: Some(ROOT_WAVELET.to_owned()),
            supported: None,
        }
    );
    assert!(matches!(
        ada.next_control().await,
        ServerMessage::Submitted {
            id: 77,
            logged: true,
            seq: 4,
            ..
        }
    ));

    // Control requests echo their ids too, in answers and in refusals.
    ada.send(&ClientMessage::Open {
        id: 4_000_000_000,
        wave: server.wave.clone(),
        wavelet: server.private.clone(),
        version: None,
    })
    .await;
    ada.send(&ClientMessage::Open {
        id: 12,
        wave: "example.org/w+none".to_owned(),
        wavelet: ROOT_WAVELET.to_owned(),
        version: None,
    })
    .await;
    assert!(matches!(
        ada.next_control().await,
        ServerMessage::Opened { id: 4_000_000_000, wavelet, .. } if wavelet == server.private
    ));
    // The frame that follows an open carries the open's id.
    match ada.next().await {
        Incoming::Frame(frame) => {
            assert_eq!((frame.kind, frame.id), (FrameKind::Snapshot, 4_000_000_000));
            assert_eq!(frame.wavelet, server.private);
        }
        other => panic!("expected the snapshot, got {other:?}"),
    }
    assert_eq!(
        ada.next_control().await,
        ServerMessage::Error {
            id: 12,
            code: ErrorCode::Forbidden,
            message: "there is no such wavelet, or you may not do this with it".to_owned(),
            wave: Some("example.org/w+none".to_owned()),
            wavelet: Some(ROOT_WAVELET.to_owned()),
            supported: None,
        }
    );
    // A request that cannot be understood still has its id echoed.
    ada.socket
        .send(WsMessage::text(r#"{"type":"dance","id":31}"#))
        .await
        .unwrap();
    assert!(matches!(
        ada.next_control().await,
        ServerMessage::Error {
            id: 31,
            code: ErrorCode::BadRequest,
            ..
        }
    ));
    let mut eve = Client::connect(&server).await;
    eve.send(&ClientMessage::Authenticate {
        id: 8,
        address: EVE.to_owned(),
        password: "wrong".to_owned(),
    })
    .await;
    assert!(matches!(
        eve.next_control().await,
        ServerMessage::Error {
            id: 8,
            code: ErrorCode::BadCredentials,
            ..
        }
    ));
}

#[tokio::test]
async fn open_from_version_sends_only_what_the_client_lacks() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut ada_doc = ada.open(&server.wave).await;

    // Bob opens the wave, then goes away with his copy.
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut bob_doc = bob.open(&server.wave).await;
    drop(bob);

    // Meanwhile Ada writes.
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    let second = ada_doc.add_blip("Second thread").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();

    // Bob comes back and says what he holds.
    let mut bob = Client::signed_in(&server, BOB).await;
    let version = bob_doc.version();
    let opened = bob
        .request_open_from(&server.wave, ROOT_WAVELET, Some(&version))
        .await;
    assert!(
        matches!(
            &opened,
            ServerMessage::Opened {
                seq: 5,
                catch_up: CatchUp::Update,
                ..
            }
        ),
        "{opened:?}"
    );
    let catch_up = match bob.next().await {
        Incoming::Frame(frame) => {
            assert_eq!((frame.kind, frame.id), (FrameKind::Update, bob.last_id));
            frame.payload
        }
        other => panic!("expected an update, got {other:?}"),
    };
    // It is not the whole document: a replica that holds nothing cannot use
    // it, and it is smaller than a snapshot.
    let whole = ada_doc.export_snapshot().unwrap();
    assert!(catch_up.len() < whole.len());
    assert!(Document::new().import(&catch_up).is_err());
    // It holds what Bob lacked: with it his copy equals Ada's.
    bob_doc.import(&catch_up).unwrap().unwrap();
    assert_eq!(bob_doc.content(), ada_doc.content());
    assert_eq!(bob_doc.blip(server.blip).unwrap().text, "Plan A");
    assert_eq!(bob_doc.blip(second).unwrap().text, "Second thread");

    // He is subscribed from there on.
    ada_doc.edit_blip(server.blip, 6, 0, "!").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    bob.follow_until(&mut bob_doc, server.blip, "Plan A!").await;

    // A client that lacks nothing is sent no frame at all.
    let mut again = Client::signed_in(&server, BOB).await;
    let version = bob_doc.version();
    let opened = again
        .request_open_from(&server.wave, ROOT_WAVELET, Some(&version))
        .await;
    assert!(
        matches!(
            &opened,
            ServerMessage::Opened {
                seq: 6,
                catch_up: CatchUp::None,
                ..
            }
        ),
        "{opened:?}"
    );
    again.expect_silence().await;

    // Without a version the whole document is sent, as before.
    let fresh = again.open_wavelet(&server.wave, ROOT_WAVELET).await;
    assert_eq!(fresh.content(), ada_doc.content());

    // A version that cannot be read is refused, naming the wavelet.
    for bad in ["zz", "ff"] {
        again
            .send(&ClientMessage::Open {
                id: 90,
                wave: server.wave.clone(),
                wavelet: ROOT_WAVELET.to_owned(),
                version: Some(bad.to_owned()),
            })
            .await;
        assert!(
            matches!(
                again.next_control().await,
                ServerMessage::Error { id: 90, code: ErrorCode::BadRequest, wavelet: Some(wavelet), .. }
                    if wavelet == ROOT_WAVELET
            ),
            "version {bad:?}"
        );
    }
}

#[tokio::test]
async fn log_position_and_hash_match_the_stores_chain() {
    let server = TestServer::start().await;
    let head = |wavelet: &str| server.store().head(&server.wave, wavelet).unwrap();
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;

    // Opened reports where the log stands, and so does the snapshot frame.
    let at_open = head(ROOT_WAVELET);
    let opened = ada.request_open(&server.wave).await;
    match &opened {
        ServerMessage::Opened { seq, hash, .. } => {
            assert_eq!((*seq, hash.as_str()), (3, to_hex(&at_open.hash).as_str()));
        }
        other => panic!("unexpected answer to open: {other:?}"),
    }
    let mut ada_doc = match ada.next().await {
        Incoming::Frame(frame) => {
            let position = frame.position().unwrap();
            assert_eq!((position.seq, position.hash), (3, at_open.hash));
            Document::from_snapshot(&frame.payload).unwrap()
        }
        other => panic!("expected the snapshot, got {other:?}"),
    };
    let mut bob_doc = bob.open(&server.wave).await;
    // Ada's replica must write under the id she was issued.
    let ServerMessage::Opened { writer, .. } = opened else {
        unreachable!()
    };
    ada_doc.set_writer(writer.parse().unwrap()).unwrap();

    // Submitted reports the position and hash of the entry just logged.
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    let update = ada_doc.take_update().unwrap().unwrap();
    ada.send_update(&server.wave, update.clone()).await;
    let answer = ada.next_control().await;
    let logged = head(ROOT_WAVELET);
    assert_eq!(
        answer,
        ServerMessage::Submitted {
            id: ada.last_id,
            wave: server.wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            logged: true,
            seq: 4,
            hash: to_hex(&logged.hash),
        }
    );
    assert_ne!(logged.hash, at_open.hash);
    // The hash is the chain's: the store verifies its log to the same head.
    let store = server.store();
    assert_eq!(
        store.verify_log(&server.wave, ROOT_WAVELET).unwrap().head,
        logged
    );
    assert_eq!(
        store.changes_after(&server.wave, ROOT_WAVELET, 3).unwrap()[0].hash,
        logged.hash
    );

    // The update passed on to Bob carries the same position and hash, and
    // nobody's request id.
    match bob.next().await {
        Incoming::Frame(frame) => {
            assert_eq!((frame.kind, frame.id), (FrameKind::Update, 0));
            let position = frame.position().unwrap();
            assert_eq!((position.seq, position.hash), (4, logged.hash));
            bob_doc.import(&frame.payload).unwrap();
        }
        other => panic!("expected an update, got {other:?}"),
    }

    // An update that brings nothing new is not logged, and the answer says
    // where the log stands.
    ada.send_update(&server.wave, update).await;
    assert_eq!(
        ada.next_control().await,
        ServerMessage::Submitted {
            id: ada.last_id,
            wave: server.wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            logged: false,
            seq: 4,
            hash: to_hex(&logged.hash),
        }
    );

    // Each wavelet has its own position and chain.
    let private_head = head(&server.private);
    match ada
        .request_open_wavelet(&server.wave, &server.private)
        .await
    {
        ServerMessage::Opened { seq, hash, .. } => {
            assert_eq!((seq, hash), (2, to_hex(&private_head.hash)));
        }
        other => panic!("unexpected answer to open: {other:?}"),
    }
    assert_ne!(private_head.hash, logged.hash);
    // A later open of the main conversation reports the new head.
    let mut late = Client::signed_in(&server, BOB).await;
    match late.request_open(&server.wave).await {
        ServerMessage::Opened { seq, hash, .. } => {
            assert_eq!((seq, hash), (4, to_hex(&logged.hash)));
        }
        other => panic!("unexpected answer to open: {other:?}"),
    }
}

#[tokio::test]
async fn frame_wavelet_id_is_carried_and_unknown_kinds_are_skipped() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut ada_root = ada.open(&server.wave).await;
    let mut ada_private = ada.open_wavelet(&server.wave, &server.private).await;
    let mut bob_root = bob.open(&server.wave).await;

    // A frame of a kind from some later version: refused under its own id,
    // naming its wavelet, and the connection carries on.
    for kind in [0, 9, 200] {
        ada.send_frame(&Frame {
            kind: FrameKind::Unknown(kind),
            id: 600 + u32::from(kind),
            wave: server.wave.clone(),
            wavelet: server.private.clone(),
            header: vec![1, 2, 3],
            payload: b"something new".to_vec(),
        })
        .await;
        assert_eq!(
            ada.next_control().await,
            ServerMessage::Error {
                id: 600 + u32::from(kind),
                code: ErrorCode::Unsupported,
                message: "the server does not take frames of this kind".to_owned(),
                wave: Some(server.wave.clone()),
                wavelet: Some(server.private.clone()),
                supported: None,
            }
        );
    }
    bob.expect_silence().await;

    // Frames say which wavelet of the wave they are for. The same
    // connection writes to two wavelets of one wave, and each change goes
    // only where its frame says.
    ada_private.add_blip("Cake at four").unwrap();
    ada_root.edit_blip(server.blip, 4, 0, " A").unwrap();
    assert_eq!(
        ada.submit_to(&server.wave, &server.private, &mut ada_private)
            .await,
        Some(3)
    );
    assert_eq!(ada.submit(&server.wave, &mut ada_root).await, Some(4));
    match bob.next().await {
        Incoming::Frame(frame) => {
            assert_eq!(frame.kind, FrameKind::Update);
            assert_eq!(
                (frame.wave.as_str(), frame.wavelet.as_str()),
                (server.wave.as_str(), ROOT_WAVELET)
            );
            bob_root.import(&frame.payload).unwrap();
        }
        other => panic!("expected an update, got {other:?}"),
    }
    assert_eq!(bob_root.blip(server.blip).unwrap().text, "Plan A");
    bob.expect_silence().await;
    let store = server.store();
    let private = Wavelet::replay(&store, &server.wave, &server.private).unwrap();
    assert_eq!(private.content(), ada_private.content());

    // A reader that meets a kind it does not know can still read the frame
    // around it and pass over it.
    let later = Frame {
        kind: FrameKind::Unknown(9),
        id: 0,
        wave: server.wave.clone(),
        wavelet: ROOT_WAVELET.to_owned(),
        header: vec![7; 12],
        payload: vec![8; 30],
    };
    let read = Frame::decode(&later.encode().unwrap()).unwrap();
    assert_eq!(read, later);
    assert_eq!(read.position(), None);
}

#[tokio::test]
async fn oversized_message_is_refused_without_closing_other_connections() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut ada_doc = ada.open(&server.wave).await;
    let mut bob_doc = bob.open(&server.wave).await;
    let logged = || {
        server
            .store()
            .changes_after(&server.wave, ROOT_WAVELET, 0)
            .unwrap()
            .len()
    };
    let before = logged();

    // A frame just over the limit is refused under its id, naming its
    // wavelet. One at the limit is read (and refused for what it holds).
    let frame = |id, total: usize| {
        let mut frame = Frame {
            kind: FrameKind::Update,
            id,
            wave: server.wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            header: Vec::new(),
            payload: Vec::new(),
        };
        let empty = frame.encode().unwrap().len();
        frame.payload = vec![0; total - empty];
        assert_eq!(frame.encode().unwrap().len(), total);
        frame
    };
    ada.send_frame(&frame(70, MAX_MESSAGE_BYTES + 1)).await;
    assert!(matches!(
        ada.next_control().await,
        ServerMessage::Error { id: 70, code: ErrorCode::TooLarge, wavelet: Some(wavelet), .. }
            if wavelet == ROOT_WAVELET
    ));
    ada.send_frame(&frame(71, MAX_MESSAGE_BYTES)).await;
    assert!(matches!(
        ada.next_control().await,
        ServerMessage::Error {
            id: 71,
            code: ErrorCode::Rejected,
            ..
        }
    ));
    // Text over the limit is refused too.
    let long = format!(
        r#"{{"type":"open","id":72,"wave":"{}"}}"#,
        "w".repeat(MAX_MESSAGE_BYTES)
    );
    ada.socket.send(WsMessage::text(long)).await.unwrap();
    assert!(is_error(&ada.next_control().await, ErrorCode::TooLarge));

    // Ada's connection is still usable, nothing was logged, and Bob heard
    // nothing of it.
    assert_eq!(logged(), before);
    bob.expect_silence().await;
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    bob.follow_until(&mut bob_doc, server.blip, "Plan A").await;

    // A message more than twice the limit is not read at all: that
    // connection is closed.
    let mut eve = Client::signed_in(&server, EVE).await;
    let huge = frame(73, 2 * MAX_MESSAGE_BYTES + 1).encode().unwrap();
    // The server may close while this is still being sent.
    let _ = eve.socket.send(WsMessage::binary(huge)).await;
    eve.expect_closed().await;

    // Everyone else carries on, and so does the server.
    bob_doc.edit_blip(server.blip, 6, 0, "!").unwrap();
    bob.submit(&server.wave, &mut bob_doc).await.unwrap();
    ada.follow_until(&mut ada_doc, server.blip, "Plan A!").await;
    assert_eq!(logged(), before + 2);
    let mut late = Client::signed_in(&server, ADA).await;
    assert_eq!(late.open(&server.wave).await.content(), ada_doc.content());
}

#[tokio::test]
async fn unread_count_is_reported_and_read_state_is_private() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let adas = format!("user+{ADA}");

    // Ada wrote everything so far, so nothing is unread for her, and one
    // blip is for Bob. (He is not in her private conversation.)
    assert_eq!(ada.unread(&server.wave).await, 0);
    assert_eq!(bob.unread(&server.wave).await, 1);

    // Bob changes the blip and adds a reply: two unread for Ada.
    let mut bob_doc = bob.open(&server.wave).await;
    bob_doc.edit_blip(server.blip, 4, 0, " B").unwrap();
    assert_eq!(bob.submit(&server.wave, &mut bob_doc).await, Some(4));
    let reply = bob_doc.reply(server.blip, "Agreed").unwrap();
    assert_eq!(bob.submit(&server.wave, &mut bob_doc).await, Some(5));
    assert_eq!(ada.unread(&server.wave).await, 2);
    // His own changes are not unread for him.
    assert_eq!(bob.unread(&server.wave).await, 1);

    // Ada records what she has read in her own wavelet, which she opens
    // and changes like any other: first one blip, as it stood at 5.
    let mut ada_own = ada.open_wavelet(&server.wave, &adas).await;
    assert!(
        ada_own
            .mark_blip_read(ROOT_WAVELET, server.blip, 5)
            .unwrap()
    );
    ada.submit_to(&server.wave, &adas, &mut ada_own)
        .await
        .unwrap();
    assert_eq!(ada.unread(&server.wave).await, 1);
    // Then the whole conversation.
    assert!(ada_own.mark_all_read(ROOT_WAVELET, 5).unwrap());
    ada.submit_to(&server.wave, &adas, &mut ada_own)
        .await
        .unwrap();
    assert_eq!(ada.unread(&server.wave).await, 0);
    // Bob's count is his own, and a later change is unread again.
    assert_eq!(bob.unread(&server.wave).await, 1);
    bob_doc.edit_blip(reply, 0, 0, "Yes. ").unwrap();
    assert_eq!(bob.submit(&server.wave, &mut bob_doc).await, Some(6));
    assert_eq!(ada.unread(&server.wave).await, 1);
    // Her own change to the conversation does not add to it.
    let mut ada_doc = ada.open(&server.wave).await;
    ada_doc.edit_blip(server.blip, 0, 0, "The ").unwrap();
    assert_eq!(ada.submit(&server.wave, &mut ada_doc).await, Some(7));
    assert_eq!(ada.unread(&server.wave).await, 1);
    assert_eq!(bob.unread(&server.wave).await, 1);

    // Nobody else can open Ada's wavelet, so nobody else can see or change
    // what she has read: not Bob, who is in the wave, nor Eve, who is not.
    let refused = bob.request_open_wavelet(&server.wave, &adas).await;
    assert!(
        matches!(
            &refused,
            ServerMessage::Error { code: ErrorCode::Forbidden, wavelet: Some(wavelet), .. }
                if *wavelet == adas
        ),
        "{refused:?}"
    );
    let mut forged = Document::from_snapshot(&ada_own.export_snapshot().unwrap()).unwrap();
    forged.mark_all_read(ROOT_WAVELET, 99).unwrap();
    let update = forged.take_update().unwrap().unwrap();
    bob.send_update_to(&server.wave, &adas, update).await;
    assert!(is_error(&bob.next_control().await, ErrorCode::Forbidden));
    assert_eq!(ada.unread(&server.wave).await, 1);
    let mut eve = Client::signed_in(&server, EVE).await;
    assert!(is_error(
        &eve.request_open_wavelet(&server.wave, &adas).await,
        ErrorCode::Forbidden
    ));

    // Someone outside the wave gets no count, and is told no more than for
    // a wave that does not exist. A count needs a sign-in.
    let refused = eve.request_unread(&server.wave).await;
    assert_eq!(
        refused,
        ServerMessage::Error {
            id: eve.last_id,
            code: ErrorCode::Forbidden,
            message: "there is no such wavelet, or you may not do this with it".to_owned(),
            wave: Some(server.wave.clone()),
            wavelet: None,
            supported: None,
        }
    );
    assert_eq!(
        refusal(&eve.request_unread("example.org/w+none").await),
        refusal(&refused)
    );
    let mut anonymous = Client::connect(&server).await;
    assert!(is_error(
        &anonymous.request_unread(&server.wave).await,
        ErrorCode::Unauthenticated
    ));
}

/// The participants an answer lists, as addresses and roles.
fn listed(answer: &ServerMessage) -> Vec<(&str, RoleName)> {
    match answer {
        ServerMessage::Participants { participants, .. } => participants
            .iter()
            .map(|Participant { address, role }| (address.as_str(), *role))
            .collect(),
        other => panic!("expected the participants, got {other:?}"),
    }
}

/// How many entries the main conversation's log holds.
fn log_length(server: &TestServer) -> usize {
    server
        .store()
        .changes_after(&server.wave, ROOT_WAVELET, 0)
        .unwrap()
        .len()
}

#[tokio::test]
async fn non_participant_cannot_open_a_wave() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut ada_doc = ada.open(&server.wave).await;
    let mut eve = Client::signed_in(&server, EVE).await;
    let before = log_length(&server);

    // Eve is not in the wave. She cannot open its main conversation, nor
    // its private one, and is told no more than for a wave that does not
    // exist.
    let refused = eve.request_open(&server.wave).await;
    assert_eq!(
        refused,
        ServerMessage::Error {
            id: eve.last_id,
            code: ErrorCode::Forbidden,
            message: "there is no such wavelet, or you may not do this with it".to_owned(),
            wave: Some(server.wave.clone()),
            wavelet: Some(ROOT_WAVELET.to_owned()),
            supported: None,
        }
    );
    eve.expect_silence().await;
    for (wave, wavelet) in [
        (server.wave.as_str(), server.private.as_str()),
        ("example.org/w+none", ROOT_WAVELET),
        (server.wave.as_str(), "conv+none"),
    ] {
        assert_eq!(
            refusal(&eve.request_open_wavelet(wave, wavelet).await),
            refusal(&refused)
        );
    }
    // Saying what version she holds does not help.
    let version = ada_doc.version();
    assert!(is_error(
        &eve.request_open_from(&server.wave, ROOT_WAVELET, Some(&version))
            .await,
        ErrorCode::Forbidden
    ));
    // Nor can she change it, add herself to it, or hear what happens in it.
    let mut forged = Document::from_snapshot(&ada_doc.export_snapshot().unwrap()).unwrap();
    forged
        .edit_blip(server.blip, 0, 0, "Eve was here. ")
        .unwrap();
    eve.send_update(&server.wave, forged.take_update().unwrap().unwrap())
        .await;
    assert!(is_error(&eve.next_control().await, ErrorCode::Forbidden));
    assert!(is_error(
        &eve.add_participant(&server.wave, EVE, RoleName::Full).await,
        ErrorCode::Forbidden
    ));
    assert!(is_error(
        &eve.remove_participant(&server.wave, BOB).await,
        ErrorCode::Forbidden
    ));
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    eve.expect_silence().await;
    assert_eq!(log_length(&server), before + 1);
    server.assert_log_matches(&ada_doc);
    // Without signing in, nothing opens either.
    let mut anonymous = Client::connect(&server).await;
    assert!(is_error(
        &anonymous.request_open(&server.wave).await,
        ErrorCode::Unauthenticated
    ));

    // Once a participant adds her, she can open it, as a participant.
    let answer = ada.add_participant(&server.wave, EVE, RoleName::Full).await;
    assert_eq!(
        listed(&answer),
        [
            (ADA, RoleName::Full),
            (BOB, RoleName::Full),
            (EVE, RoleName::Full)
        ]
    );
    let eve_doc = eve.open(&server.wave).await;
    assert_eq!(eve_doc.blip(server.blip).unwrap().text, "Plan A");
    // Being in the main conversation does not open the private one.
    assert!(is_error(
        &eve.request_open_wavelet(&server.wave, &server.private)
            .await,
        ErrorCode::Forbidden
    ));
}

#[tokio::test]
async fn read_only_participant_cannot_edit() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut eve = Client::signed_in(&server, EVE).await;
    let mut ada_doc = ada.open(&server.wave).await;
    let mut bob_doc = bob.open(&server.wave).await;

    // Ada adds Eve as a read-only participant. Both steps are in the log.
    let answer = ada
        .add_participant(&server.wave, EVE, RoleName::ReadOnly)
        .await;
    assert_eq!(
        listed(&answer),
        [
            (ADA, RoleName::Full),
            (BOB, RoleName::Full),
            (EVE, RoleName::ReadOnly)
        ]
    );
    let head = server.store().head(&server.wave, ROOT_WAVELET).unwrap();
    assert!(matches!(
        &answer,
        ServerMessage::Participants { seq: 5, hash, .. } if *hash == to_hex(&head.hash)
    ));

    // Eve can open the wave, is told her role, and is sent its changes.
    let opened = eve.request_open(&server.wave).await;
    let writer = match &opened {
        ServerMessage::Opened {
            role: RoleName::ReadOnly,
            writer,
            ..
        } => writer.parse::<u64>().unwrap(),
        other => panic!("unexpected answer to open: {other:?}"),
    };
    let mut eve_doc = match eve.next().await {
        Incoming::Frame(frame) => Document::from_snapshot(&frame.payload).unwrap(),
        other => panic!("expected the snapshot, got {other:?}"),
    };
    eve_doc.set_writer(writer).unwrap();
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    assert_eq!(ada.submit(&server.wave, &mut ada_doc).await, Some(6));
    eve.follow_until(&mut eve_doc, server.blip, "Plan A").await;
    bob.follow_until(&mut bob_doc, server.blip, "Plan A").await;

    // Her own change is refused, under its id and naming the wavelet. It
    // is not stored and reaches nobody.
    let before = log_length(&server);
    eve_doc.edit_blip(server.blip, 0, 0, "Eve's ").unwrap();
    let update = eve_doc.take_update().unwrap().unwrap();
    eve.send_update(&server.wave, update.clone()).await;
    assert_eq!(
        eve.next_control().await,
        ServerMessage::Error {
            id: eve.last_id,
            code: ErrorCode::ReadOnly,
            message: "you may read this wavelet but not change it".to_owned(),
            wave: Some(server.wave.clone()),
            wavelet: Some(ROOT_WAVELET.to_owned()),
            supported: None,
        }
    );
    assert_eq!(log_length(&server), before);
    ada.expect_silence().await;
    bob.expect_silence().await;
    server.assert_log_matches(&ada_doc);
    // She cannot change who takes part or what they may do, herself
    // included.
    for answer in [
        eve.set_role(&server.wave, EVE, RoleName::Full).await,
        eve.remove_participant(&server.wave, BOB).await,
        eve.add_participant(&server.wave, "zed@elsewhere.example", RoleName::Full)
            .await,
    ] {
        assert!(is_error(&answer, ErrorCode::ReadOnly), "{answer:?}");
    }
    assert_eq!(log_length(&server), before);
    // Her own wavelet is still hers to change: she can record what she
    // has read.
    let eves = format!("user+{EVE}");
    assert_eq!(eve.unread(&server.wave).await, 1);
    let mut eve_own = eve.open_wavelet(&server.wave, &eves).await;
    eve_own.mark_all_read(ROOT_WAVELET, 6).unwrap();
    eve.submit_to(&server.wave, &eves, &mut eve_own)
        .await
        .unwrap();
    assert_eq!(eve.unread(&server.wave).await, 0);

    // Given full access, the same change is accepted.
    let answer = ada.set_role(&server.wave, EVE, RoleName::Full).await;
    assert_eq!(listed(&answer)[2], (EVE, RoleName::Full));
    eve.send_update(&server.wave, update).await;
    assert!(matches!(
        eve.next_control().await,
        ServerMessage::Submitted { logged: true, .. }
    ));
    ada.follow_until(&mut ada_doc, server.blip, "Eve's Plan A")
        .await;
    bob.follow_until(&mut bob_doc, server.blip, "Eve's Plan A")
        .await;

    // A participant made read-only while connected is refused from their
    // next change on.
    let answer = ada.set_role(&server.wave, BOB, RoleName::ReadOnly).await;
    assert_eq!(listed(&answer)[1], (BOB, RoleName::ReadOnly));
    let before = log_length(&server);
    bob_doc.edit_blip(server.blip, 0, 0, "Bob's ").unwrap();
    bob.send_update(&server.wave, bob_doc.take_update().unwrap().unwrap())
        .await;
    assert!(is_error(&bob.next_control().await, ErrorCode::ReadOnly));
    assert_eq!(log_length(&server), before);
    // He still reads.
    ada_doc.edit_blip(server.blip, 0, 0, "So: ").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    eve.follow_until(&mut eve_doc, server.blip, "So: Eve's Plan A")
        .await;
    match bob.next().await {
        Incoming::Frame(frame) => assert_eq!(frame.kind, FrameKind::Update),
        other => panic!("expected an update, got {other:?}"),
    }
    server.assert_log_matches(&ada_doc);
}

#[tokio::test]
async fn removed_participant_loses_access_at_once() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let bobs = format!("user+{BOB}");
    let mut ada_doc = ada.open(&server.wave).await;
    let mut bob_doc = bob.open(&server.wave).await;
    let mut bob_own = bob.open_wavelet(&server.wave, &bobs).await;
    // A second connection of Bob's has the wave open too.
    let mut bob_again = Client::signed_in(&server, BOB).await;
    bob_again.open(&server.wave).await;

    // While he is a participant, Bob is sent Ada's changes.
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    bob.follow_until(&mut bob_doc, server.blip, "Plan A").await;
    assert!(matches!(bob_again.next().await, Incoming::Frame(_)));

    // Ada removes him.
    let answer = ada.remove_participant(&server.wave, BOB).await;
    assert_eq!(listed(&answer), [(ADA, RoleName::Full)]);

    // From that moment his open connections are sent nothing more.
    ada_doc.edit_blip(server.blip, 6, 0, "!").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    let after_removal = ada_doc.add_blip("Not for Bob").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    bob.expect_silence().await;
    bob_again.expect_silence().await;
    assert_eq!(bob_doc.blip(server.blip).unwrap().text, "Plan A");
    assert!(bob_doc.blip(after_removal).is_err());

    // What he sends is refused and not stored, on the connection that had
    // the wave open and on a new one.
    let before = log_length(&server);
    bob_doc.edit_blip(server.blip, 0, 0, "Bob's ").unwrap();
    let update = bob_doc.take_update().unwrap().unwrap();
    bob.send_update(&server.wave, update.clone()).await;
    assert_eq!(
        bob.next_control().await,
        ServerMessage::Error {
            id: bob.last_id,
            code: ErrorCode::Forbidden,
            message: "there is no such wavelet, or you may not do this with it".to_owned(),
            wave: Some(server.wave.clone()),
            wavelet: Some(ROOT_WAVELET.to_owned()),
            supported: None,
        }
    );
    // He cannot open it again, catch up on what he missed, or put himself
    // back.
    assert!(is_error(
        &bob.request_open(&server.wave).await,
        ErrorCode::Forbidden
    ));
    let version = bob_doc.version();
    assert!(is_error(
        &bob.request_open_from(&server.wave, ROOT_WAVELET, Some(&version))
            .await,
        ErrorCode::Forbidden
    ));
    assert!(is_error(
        &bob.add_participant(&server.wave, BOB, RoleName::Full).await,
        ErrorCode::Forbidden
    ));
    let mut fresh = Client::signed_in(&server, BOB).await;
    assert!(is_error(
        &fresh.request_open(&server.wave).await,
        ErrorCode::Forbidden
    ));
    fresh.send_update(&server.wave, update).await;
    assert!(is_error(&fresh.next_control().await, ErrorCode::Forbidden));
    // No longer in any conversation of the wave, he has lost his own
    // wavelet in it and his unread count too.
    bob_own.mark_all_read(ROOT_WAVELET, 9).unwrap();
    bob.send_update_to(&server.wave, &bobs, bob_own.take_update().unwrap().unwrap())
        .await;
    assert!(is_error(&bob.next_control().await, ErrorCode::Forbidden));
    assert!(is_error(
        &bob.request_unread(&server.wave).await,
        ErrorCode::Forbidden
    ));
    assert_eq!(log_length(&server), before);
    bob.expect_silence().await;
    server.assert_log_matches(&ada_doc);

    // The removal is in the log, by Ada, and the log still says who was
    // there before it.
    {
        let store = server.store();
        let log = store.changes_after(&server.wave, ROOT_WAVELET, 0).unwrap();
        let removal = log
            .iter()
            .find(|change| change.kind == toskr_store::KIND_REMOVE_PARTICIPANT)
            .unwrap();
        assert_eq!(removal.author.as_deref(), Some(ADA));
        assert_eq!(removal.bytes.as_deref(), Some(BOB.as_bytes()));
        assert_eq!(
            store
                .participants_at(&server.wave, ROOT_WAVELET, removal.seq - 1)
                .unwrap(),
            [ADA, BOB]
        );
        assert_eq!(
            store.participants(&server.wave, ROOT_WAVELET).unwrap(),
            [ADA]
        );
        store.verify_log(&server.wave, ROOT_WAVELET).unwrap();
    }

    // Added back, he opens the wave again and is sent its changes again.
    ada.add_participant(&server.wave, BOB, RoleName::Full).await;
    let mut bob_doc = bob.open(&server.wave).await;
    assert_eq!(bob_doc.blip(after_removal).unwrap().text, "Not for Bob");
    ada_doc.edit_blip(server.blip, 0, 0, "The ").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    bob.follow_until(&mut bob_doc, server.blip, "The Plan A!")
        .await;

    // A removal made straight in the store, not through this server's
    // connections, counts as well: the next change does not reach him.
    assert!(
        server
            .store()
            .remove_participant(&server.wave, ROOT_WAVELET, BOB, None)
            .unwrap()
    );
    ada_doc.edit_blip(server.blip, 0, 0, "Now: ").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    bob.expect_silence().await;
    bob_doc.edit_blip(server.blip, 0, 0, "x").unwrap();
    bob.send_update(&server.wave, bob_doc.take_update().unwrap().unwrap())
        .await;
    assert!(is_error(&bob.next_control().await, ErrorCode::Forbidden));
    server.assert_log_matches(&ada_doc);

    // A participant can also leave.
    ada.add_participant(&server.wave, EVE, RoleName::Full).await;
    let mut eve = Client::signed_in(&server, EVE).await;
    eve.open(&server.wave).await;
    let answer = eve.remove_participant(&server.wave, EVE).await;
    assert_eq!(listed(&answer), [(ADA, RoleName::Full)]);
    ada_doc.edit_blip(server.blip, 0, 0, "Alone: ").unwrap();
    ada.submit(&server.wave, &mut ada_doc).await.unwrap();
    eve.expect_silence().await;
}

/// Fetches a path from the server over plain HTTP and returns the status,
/// the headers as sent, and the body.
async fn http_get(server: &TestServer, path: &str) -> (u16, String, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(server.address).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(PATIENCE, stream.read_to_end(&mut response))
        .await
        .expect("the server did not answer in time")
        .unwrap();
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("no end of headers");
    let head = String::from_utf8(response[..split].to_vec()).unwrap();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("no status");
    (status, head.to_lowercase(), response[split + 4..].to_vec())
}

/// Every file under a directory, as paths relative to it with `/` between
/// the parts.
fn files_under(root: &std::path::Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap();
                let parts: Vec<_> = relative
                    .components()
                    .map(|part| part.as_os_str().to_str().unwrap())
                    .collect();
                found.push(parts.join("/"));
            }
        }
    }
    found.sort();
    found
}

#[tokio::test]
async fn web_assets_are_embedded_and_served_from_the_binary() {
    use crate::web::{ASSETS, asset};
    let server = TestServer::start().await;

    // The page is at the root, and is the embedded file.
    let (status, head, body) = http_get(&server, "/").await;
    assert_eq!(status, 200);
    assert!(
        head.contains("content-type: text/html; charset=utf-8"),
        "{head}"
    );
    assert_eq!(body, asset("index.html").unwrap().bytes);
    // It may load only its own files and reach only its own server.
    assert!(
        head.contains("content-security-policy: default-src 'self'"),
        "{head}"
    );
    assert!(head.contains("x-content-type-options: nosniff"), "{head}");
    assert!(head.contains("cache-control: no-cache"), "{head}");

    // Every embedded file is served as it was compiled in, with its type.
    assert!(ASSETS.len() >= 10);
    for file in ASSETS {
        let (status, head, body) = http_get(&server, &format!("/assets/{}", file.path)).await;
        assert_eq!(status, 200, "{}", file.path);
        assert!(
            head.contains(&format!("content-type: {}", file.content_type)),
            "{}: {head}",
            file.path
        );
        assert_eq!(body.len(), file.bytes.len(), "{}", file.path);
        assert!(
            body == file.bytes,
            "{} is not served as embedded",
            file.path
        );
        assert!(!file.bytes.is_empty(), "{} is empty", file.path);
    }
    let engine = asset("vendor/loro/loro_wasm_bg.wasm").unwrap();
    assert_eq!(engine.content_type, "application/wasm");
    assert_eq!(&engine.bytes[..4], b"\0asm");

    // Nothing the page needs is anywhere else: every file it names, and
    // every file those import, is embedded.
    let page = std::str::from_utf8(asset("index.html").unwrap().bytes).unwrap();
    let mut named: Vec<String> = page
        .split('"')
        .filter_map(|part| part.strip_prefix("/assets/"))
        .map(str::to_owned)
        .collect();
    assert!(named.contains(&"app.js".to_owned()) && named.contains(&"app.css".to_owned()));
    assert!(
        !page.contains("http://") && !page.contains("https://"),
        "the page names another site"
    );
    let mut checked = 0;
    while let Some(path) = named.pop() {
        let file = asset(&path).unwrap_or_else(|| panic!("{path} is named but not embedded"));
        checked += 1;
        if !path.ends_with(".js") {
            continue;
        }
        let directory = path.rsplit_once('/').map_or("", |(directory, _)| directory);
        let source = std::str::from_utf8(file.bytes).unwrap();
        for line in source.lines().filter(|line| line.contains(" from ")) {
            let Some(import) = line
                .rsplit(" from ")
                .next()
                .and_then(|rest| rest.split(['"', '\'']).nth(1))
                .and_then(|import| import.strip_prefix("./"))
            else {
                continue;
            };
            let imported = if directory.is_empty() {
                import.to_owned()
            } else {
                format!("{directory}/{import}")
            };
            assert!(
                asset(&imported).is_some(),
                "{path} imports {imported}, which is not embedded"
            );
        }
    }
    assert!(checked >= 2);

    // Every file of the client in the source tree is embedded, so none can
    // be forgotten; and the vendored engine is what its checksums say.
    let web = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    let notes = ["vendor/loro/README.md", "vendor/loro/SHA256SUMS"];
    for path in files_under(&web) {
        if notes.contains(&path.as_str()) {
            continue;
        }
        assert!(asset(&path).is_some(), "{path} is in web/ but not embedded");
    }
    let sums = std::fs::read_to_string(web.join("vendor/loro/SHA256SUMS")).unwrap();
    let mut verified = 0;
    for line in sums.lines() {
        let (sum, name) = line.split_once("  ").unwrap();
        let file = asset(&format!("vendor/loro/{name}")).unwrap();
        assert_eq!(
            to_hex(&toskr_store::content_hash(file.bytes)),
            sum,
            "{name}"
        );
        verified += 1;
    }
    assert_eq!(verified, 10);

    // Nothing else is served: no other path, and no way out of the list.
    for path in [
        "/assets/nothing.js",
        "/assets/",
        "/assets/../Cargo.toml",
        "/assets/vendor/loro/README.md",
        "/assets/%2e%2e/Cargo.toml",
        "/index.html",
        "/web/app.js",
    ] {
        let (status, _, body) = http_get(&server, path).await;
        assert_eq!(status, 404, "{path}");
        assert!(body.len() < 100, "{path}");
    }
    // The live protocol is still there beside it.
    let mut ada = Client::signed_in(&server, ADA).await;
    ada.open(&server.wave).await;
}

#[tokio::test]
async fn unread_state_follows_changes_and_reading_in_the_wave_list() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut eve = Client::signed_in(&server, EVE).await;
    let blip = server.blip.to_string();
    let list = |unread| vec![("Trip plan".to_owned(), unread)];

    // Eve joins. The one blip, Ada's, is unread for Bob and for Eve, and
    // each wave list says so. It is not unread for Ada, who wrote it.
    ada.add_participant(&server.wave, EVE, RoleName::Full).await;
    assert_eq!(ada.unread_blips(&server.wave).await, [""; 0]);
    assert_eq!(ada.waves().await, list(0));
    for other in [&mut bob, &mut eve] {
        assert_eq!(other.unread_blips(&server.wave).await, [blip.as_str()]);
        assert_eq!(other.waves().await, list(1));
    }

    // Bob reads it: he records that in his own wavelet. It is read for him
    // and still unread for Eve.
    let bobs = format!("user+{BOB}");
    let mut bob_doc = bob.open(&server.wave).await;
    let mut bob_own = bob.open_wavelet(&server.wave, &bobs).await;
    bob_own
        .mark_blip_read(ROOT_WAVELET, server.blip, 4)
        .unwrap();
    bob.submit_to(&server.wave, &bobs, &mut bob_own)
        .await
        .unwrap();
    assert_eq!(bob.unread_blips(&server.wave).await, [""; 0]);
    assert_eq!(bob.waves().await, list(0));
    assert_eq!(eve.unread_blips(&server.wave).await, [blip.as_str()]);
    assert_eq!(eve.waves().await, list(1));

    // Bob changes the blip and replies to it. For Ada both are now unread;
    // for Eve the blip was unread already and the reply is too; for Bob,
    // who made the changes, nothing is.
    bob_doc.edit_blip(server.blip, 4, 0, " B").unwrap();
    let reply = bob_doc.reply(server.blip, "Agreed").unwrap().to_string();
    assert_eq!(bob.submit(&server.wave, &mut bob_doc).await, Some(5));
    let mut both = vec![blip.clone(), reply.clone()];
    both.sort();
    for other in [&mut ada, &mut eve] {
        let mut unread = other.unread_blips(&server.wave).await;
        unread.sort();
        assert_eq!(unread, both);
        assert_eq!(other.waves().await, list(2));
    }
    assert_eq!(bob.unread_blips(&server.wave).await, [""; 0]);
    assert_eq!(bob.waves().await, list(0));

    // Ada reads the blip but not the reply.
    let adas = format!("user+{ADA}");
    let mut ada_doc = ada.open(&server.wave).await;
    let mut ada_own = ada.open_wavelet(&server.wave, &adas).await;
    ada_own
        .mark_blip_read(ROOT_WAVELET, server.blip, 5)
        .unwrap();
    ada.submit_to(&server.wave, &adas, &mut ada_own)
        .await
        .unwrap();
    assert_eq!(ada.unread_blips(&server.wave).await, [reply.as_str()]);
    assert_eq!(ada.waves().await, list(1));
    // Eve reads the whole wave.
    let eves = format!("user+{EVE}");
    let mut eve_own = eve.open_wavelet(&server.wave, &eves).await;
    eve_own.mark_all_read(ROOT_WAVELET, 5).unwrap();
    eve.submit_to(&server.wave, &eves, &mut eve_own)
        .await
        .unwrap();
    assert_eq!(eve.waves().await, list(0));

    // Ada changes the reply she has not read. It stays unread for her
    // because of Bob's change, becomes unread for Eve, and for Bob too,
    // whose own blip someone else has now changed.
    ada_doc
        .edit_blip(reply.parse().unwrap(), 0, 0, "Yes. ")
        .unwrap();
    assert_eq!(ada.submit(&server.wave, &mut ada_doc).await, Some(6));
    assert_eq!(ada.unread_blips(&server.wave).await, [reply.as_str()]);
    assert_eq!(eve.unread_blips(&server.wave).await, [reply.as_str()]);
    assert_eq!(bob.unread_blips(&server.wave).await, [reply.as_str()]);
    for client in [&mut ada, &mut bob, &mut eve] {
        assert_eq!(client.waves().await, list(1));
    }
    // Each reads it, one after another, and each list follows its reader.
    ada_own.mark_all_read(ROOT_WAVELET, 6).unwrap();
    ada.submit_to(&server.wave, &adas, &mut ada_own)
        .await
        .unwrap();
    assert_eq!(ada.waves().await, list(0));
    assert_eq!(bob.waves().await, list(1));
    bob_own
        .mark_blip_read(ROOT_WAVELET, reply.parse().unwrap(), 6)
        .unwrap();
    bob.submit_to(&server.wave, &bobs, &mut bob_own)
        .await
        .unwrap();
    assert_eq!(bob.waves().await, list(0));
    assert_eq!(eve.waves().await, list(1));

    // A new wave is listed for whoever is in it, the most recently changed
    // first, each with its own count.
    let id = bob.next_id();
    bob.send(&ClientMessage::CreateWave {
        id,
        title: "  Bob's notes ".to_owned(),
    })
    .await;
    let created = match bob.next_answer().await {
        ServerMessage::WaveCreated { id: answered, wave } if answered == id => wave,
        other => panic!("expected the new wave, got {other:?}"),
    };
    assert_eq!((created.title.as_str(), created.unread), ("Bob's notes", 0));
    assert!(created.wave.starts_with("example.org/w+"));
    let mut notes = bob.open(&created.wave).await;
    notes.add_blip("Remember the tickets").unwrap();
    bob.submit(&created.wave, &mut notes).await.unwrap();
    // (Both waves changed within the same second here, so their order is
    // not looked at.)
    let mut listed = bob.waves().await;
    listed.sort();
    assert_eq!(
        listed,
        [("Bob's notes".to_owned(), 0), ("Trip plan".to_owned(), 0)]
    );
    assert_eq!(ada.waves().await, list(0));
    bob.add_participant(&created.wave, ADA, RoleName::ReadOnly)
        .await;
    let listed = ada.waves().await;
    assert_eq!(listed.len(), 2);
    assert!(listed.contains(&("Bob's notes".to_owned(), 1)));
    assert!(listed.contains(&("Trip plan".to_owned(), 0)));
    // A wave needs a title, and a list needs a sign-in.
    for title in ["", "   "] {
        let id = bob.next_id();
        bob.send(&ClientMessage::CreateWave {
            id,
            title: title.to_owned(),
        })
        .await;
        assert!(is_error(&bob.next_answer().await, ErrorCode::BadRequest));
    }
    let mut anonymous = Client::connect(&server).await;
    anonymous.send(&ClientMessage::Waves { id: 5 }).await;
    assert!(is_error(
        &anonymous.next_control().await,
        ErrorCode::Unauthenticated
    ));
}

#[tokio::test]
async fn presence_is_passed_on_with_its_sender_and_not_kept() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut eve = Client::signed_in(&server, EVE).await;
    ada.open(&server.wave).await;
    bob.open(&server.wave).await;
    ada.keep_presence = true;
    let before = log_length(&server);
    let presence = |id, payload: &[u8]| Frame {
        kind: FrameKind::Presence,
        id,
        wave: server.wave.clone(),
        wavelet: ROOT_WAVELET.to_owned(),
        // A sender cannot say who it is: the server writes the header.
        header: format!("1\n{ADA}").into_bytes(),
        payload: payload.to_vec(),
    };

    // Bob's presence reaches Ada, named as Bob's, and not Bob himself.
    bob.send_frame(&presence(0, br#"{"blip":"0@1","at":null}"#))
        .await;
    let passed_on = match ada.next().await {
        Incoming::Frame(frame) => frame,
        other => panic!("expected a presence, got {other:?}"),
    };
    assert_eq!((passed_on.kind, passed_on.id), (FrameKind::Presence, 0));
    assert_eq!(passed_on.payload, br#"{"blip":"0@1","at":null}"#);
    let header = String::from_utf8(passed_on.header).unwrap();
    let (conn, address) = header.split_once('\n').unwrap();
    assert_eq!(address, BOB);
    assert!(conn.parse::<u64>().is_ok(), "{conn}");
    bob.expect_silence().await;
    assert_eq!(log_length(&server), before);

    // Someone who has not opened the wavelet, or may not, cannot send one,
    // and one that is too long is refused.
    eve.send_frame(&presence(7, b"{}")).await;
    assert!(matches!(
        eve.next_control().await,
        ServerMessage::Error {
            id: 7,
            code: ErrorCode::Forbidden,
            ..
        }
    ));
    bob.send_frame(&presence(
        8,
        &vec![b'x'; crate::protocol::MAX_PRESENCE_BYTES + 1],
    ))
    .await;
    assert!(matches!(
        bob.next_control().await,
        ServerMessage::Error {
            id: 8,
            code: ErrorCode::TooLarge,
            ..
        }
    ));
    ada.expect_silence().await;

    // When Bob's connection closes, Ada is told it has gone: a presence of
    // his with nothing in it.
    drop(bob);
    match ada.next().await {
        Incoming::Frame(frame) => {
            assert_eq!(frame.kind, FrameKind::Presence);
            assert!(frame.payload.is_empty());
            assert_eq!(String::from_utf8(frame.header).unwrap(), header);
        }
        other => panic!("expected a presence, got {other:?}"),
    }
}

/// Blips and their threads as the server's model reads them, in the shape
/// the web client's test prints them, without authors.
fn describe(blips: Vec<(toskr_wave::Blip, Vec<toskr_wave::Thread>)>) -> serde_json::Value {
    let described: Vec<serde_json::Value> = blips
        .into_iter()
        .map(|(blip, threads)| {
            serde_json::json!({
                "id": blip.id.to_string(),
                "thread": blip.thread.map(|thread| thread.to_string()),
                "parent": blip.parent.map(|parent| parent.to_string()),
                "text": blip.text,
                "spans": blip.spans.iter().map(|span| serde_json::json!({
                    "text": span.text,
                    "bold": span.bold,
                    "italic": span.italic,
                    "link": span.link,
                })).collect::<Vec<_>>(),
                "deleted": blip.deleted,
                "threads": threads.iter().map(|thread| serde_json::json!({
                    "id": thread.id.to_string(),
                    "anchor": thread.anchor,
                    "blips": thread.blips.iter().map(ToString::to_string).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::Value::Array(described)
}

/// Runs the web client's own model and connection code under Node, as two
/// participants against this server, and checks that what the client ends
/// up holding is what the server's model reads from the store.
///
/// Node is not needed to build or run the server. Where it is missing this
/// test says so and passes, unless `TOSKR_REQUIRE_NODE` is set, as it is in
/// the hosted checks.
#[tokio::test]
async fn web_client_model_agrees_with_the_server() {
    let server = TestServer::start().await;
    // A wave whose history takes more than one answer, for the client to
    // read in parts.
    let long = long_wave(&server);
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web-test/conformance.mjs");
    let run = tokio::process::Command::new("node")
        .arg(&script)
        .arg(format!("ws://{}/ws", server.address))
        .args([ADA, BOB, PASSWORD])
        .arg(&long.0)
        .output();
    let output = match tokio::time::timeout(Duration::from_secs(120), run).await {
        Ok(Ok(output)) => output,
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            assert!(
                std::env::var_os("TOSKR_REQUIRE_NODE").is_none(),
                "node is required here and was not found"
            );
            eprintln!("skipped: node was not found, so the web client's model was not run");
            return;
        }
        Ok(Err(err)) => panic!("node could not be run: {err}"),
        Err(_) => panic!("the web client's test did not finish in time"),
    };
    assert!(
        output.status.success(),
        "the web client's test failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let said: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let wave = said["wave"].as_str().unwrap();
    let store = server.store();

    // The client's description without the authors, which a client only
    // knows for writers it was told about.
    let without_authors = |described: &serde_json::Value| -> serde_json::Value {
        let mut blips = described["blips"].clone();
        for blip in blips.as_array_mut().unwrap() {
            blip.as_object_mut().unwrap().remove("author");
        }
        blips
    };

    // The conversation as it ended.
    let replayed = Wavelet::replay(&store, wave, ROOT_WAVELET).unwrap();
    let now = replayed
        .all_blips()
        .into_iter()
        .map(|id| (replayed.blip(id).unwrap(), replayed.threads(id).unwrap()))
        .collect();
    assert_eq!(describe(now), without_authors(&said["conversation"]));
    let root: Vec<String> = replayed
        .blips_in(None)
        .unwrap()
        .iter()
        .map(|blip| blip.id.to_string())
        .collect();
    assert_eq!(serde_json::json!(root), said["conversation"]["root"]);
    assert!(said["conversation"]["blips"].as_array().unwrap().len() >= 4);

    // The conversation as it stood half way, before the deletions: inline
    // anchors, formatting over a character outside the basic plane, and
    // threads. The server's model rebuilds that moment from the log.
    let middle_seq = said["middle"]["seq"].as_u64().unwrap();
    let mut then = Document::new();
    for change in store.changes_after(wave, ROOT_WAVELET, 0).unwrap() {
        if change.kind == toskr_store::KIND_UPDATE && change.seq <= middle_seq {
            then.import(change.bytes.as_deref().unwrap()).unwrap();
        }
    }
    let then_blips = then
        .all_blips()
        .into_iter()
        .map(|id| (then.blip(id).unwrap(), then.threads(id).unwrap()))
        .collect();
    assert_eq!(
        describe(then_blips),
        without_authors(&said["middle"]["conversation"])
    );
    let anchored = said["middle"]["conversation"]["blips"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|blip| blip["threads"].as_array().unwrap())
        .filter(|thread| thread["anchor"].is_u64())
        .count();
    assert_eq!(
        anchored, 1,
        "the half-way state should hold one inline thread"
    );

    // Playback: at every position of the history, from before anything
    // happened to now, the client read what the server's model reads there:
    // the same blips, text, formatting, threads and anchors, the same
    // authors, the same participants, under the same hash.
    // (The client read the history before its last message, the one it
    // then searched for, so the log is one entry longer now.)
    let end = said["history"]["seq"].as_u64().unwrap();
    assert_eq!(store.head(wave, ROOT_WAVELET).unwrap().seq, end + 1);
    let past = said["history"]["past"].as_array().unwrap();
    assert_eq!(past.len() as u64, end + 1);
    assert!(
        end >= 10,
        "the history should be long enough to mean something"
    );
    let mut differing = std::collections::HashSet::new();
    for (seq, read) in past.iter().enumerate() {
        let then = Wavelet::at(&store, wave, ROOT_WAVELET, seq as u64).unwrap();
        assert_eq!(read["seq"].as_u64(), Some(seq as u64));
        assert_eq!(read["hash"].as_str().unwrap(), to_hex(&then.head().hash));
        let participants: Vec<serde_json::Value> = then
            .roles()
            .iter()
            .map(|(address, role)| {
                serde_json::json!({
                    "address": address,
                    "role": if *role == toskr_store::Role::Full { "full" } else { "read-only" },
                })
            })
            .collect();
        assert_eq!(read["participants"], serde_json::json!(participants));
        let blips: Vec<_> = then
            .all_blips()
            .into_iter()
            .map(|id| (then.blip(id).unwrap(), then.threads(id).unwrap()))
            .collect();
        let authors: Vec<serde_json::Value> = blips
            .iter()
            .map(|(blip, _)| serde_json::json!(blip.author))
            .collect();
        let read_authors: Vec<serde_json::Value> = read["conversation"]["blips"]
            .as_array()
            .unwrap()
            .iter()
            .map(|blip| blip["author"].clone())
            .collect();
        assert_eq!(read_authors, authors, "authors at position {seq}");
        assert_eq!(
            describe(blips),
            without_authors(&read["conversation"]),
            "position {seq}"
        );
        let root: Vec<String> = then
            .blips_in(None)
            .unwrap()
            .iter()
            .map(|blip| blip.id.to_string())
            .collect();
        assert_eq!(serde_json::json!(root), read["conversation"]["root"]);
        differing.insert(read["conversation"].to_string());
    }
    assert!(
        differing.len() >= 8,
        "the positions should not all read the same"
    );
    let entries = said["history"]["entries"].as_array().unwrap();
    for (entry, logged) in entries
        .iter()
        .zip(store.changes_after(wave, ROOT_WAVELET, 0).unwrap())
    {
        assert_eq!(entry["seq"].as_u64(), Some(logged.seq));
        assert_eq!(entry["hash"].as_str().unwrap(), to_hex(&logged.hash));
        assert_eq!(entry["author"].as_str(), logged.author.as_deref());
    }

    // What the client's search found is where the store's search finds it,
    // and the contact the client left is the one the store holds.
    let hits = store
        .search(BOB, said["found"]["query"].as_str().unwrap(), 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0].place,
        Some((
            ROOT_WAVELET.to_owned(),
            said["found"]["blip"].as_str().unwrap().to_owned()
        ))
    );
    // The mode the client chose for Bob is the one the store holds.
    assert_eq!(
        store.notification_setting(BOB).unwrap().mode,
        toskr_store::NotifyMode::Daily
    );
    let kept: Vec<String> = store
        .contacts(BOB)
        .unwrap()
        .into_iter()
        .map(|contact| contact.address)
        .collect();
    assert_eq!(kept, ["zed@elsewhere.example"]);

    // The client read the whole of a history longer than one answer.
    assert_eq!(said["history"]["long"].as_u64(), Some(long.1));

    // Who wrote what: the writer ids the clients were issued are theirs,
    // and the blips made under them are theirs in the server's eyes.
    for (address, writer) in said["writers"].as_object().unwrap() {
        let writer: u64 = writer.as_str().unwrap().parse().unwrap();
        assert_eq!(
            store
                .writer_owner(wave, ROOT_WAVELET, writer)
                .unwrap()
                .as_deref(),
            Some(address.as_str())
        );
    }
    for blip in replayed.all_blips() {
        let blip = replayed.blip(blip).unwrap();
        assert!([Some(ADA), Some(BOB)].contains(&blip.author.as_deref()));
    }

    // What Ada's client recorded as read is what the server reads from her
    // wavelet, and the position the client holds is the head of the log.
    let adas = Wavelet::replay(&store, wave, &format!("user+{ADA}")).unwrap();
    let first: BlipId = said["conversation"]["root"][0]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        serde_json::json!(adas.read_position(ROOT_WAVELET, first)),
        said["read"]["first"]
    );
    let head = store.head(wave, ROOT_WAVELET).unwrap();
    // The client's last change, the message it searched for, is the last
    // entry: nothing was logged for the read-only edit that was refused.
    assert_eq!(head.seq, said["seq"].as_u64().unwrap());
    store.verify_log(wave, ROOT_WAVELET).unwrap();
    // Before it comes the change of Bob's role.
    let logged = store
        .changes_after(wave, ROOT_WAVELET, said["seq"].as_u64().unwrap() - 2)
        .unwrap();
    assert_eq!(logged.len(), 2);
    assert_eq!(logged[0].kind, toskr_store::KIND_SET_PARTICIPANT_ROLE);
    assert_eq!(to_hex(&logged[1].hash), said["hash"].as_str().unwrap());
}

/// Makes a wave of Ada's with Bob in it whose main conversation has a
/// history longer than one `history` answer carries, written straight to
/// the store. Returns its id and the length of its log.
fn long_wave(server: &TestServer) -> (String, u64) {
    let store = server.store();
    let wave = Wave::create(&store, "A long history", ADA).unwrap();
    let mut root = wave.root().unwrap();
    root.add_participant(ADA, BOB).unwrap();
    let blip = root.add_blip(ADA, "").unwrap();
    for at in 0..MAX_HISTORY_ENTRIES + 20 {
        root.edit_blip(blip, ADA, at, 0, "x").unwrap();
    }
    let end = store.head(wave.id(), ROOT_WAVELET).unwrap().seq;
    (wave.id().to_owned(), end)
}

#[tokio::test]
async fn playback_history_longer_than_one_answer_is_served_in_parts() {
    let server = TestServer::start().await;
    let (wave, end) = long_wave(&server);
    let limit = MAX_HISTORY_ENTRIES as u64;
    assert!(end > limit);
    let mut bob = Client::signed_in(&server, BOB).await;

    // One answer carries no more than the limit, and says where the log
    // ends, so the client knows there is more.
    let (said_end, first) = bob.history(&wave, ROOT_WAVELET, 0).await;
    assert_eq!(said_end, end);
    assert_eq!(first.len(), MAX_HISTORY_ENTRIES);
    assert_eq!((first[0].seq, first[first.len() - 1].seq), (1, limit));
    // Asked from the last entry it was given, the rest.
    let (said_end, rest) = bob.history(&wave, ROOT_WAVELET, limit).await;
    assert_eq!(said_end, end);
    assert_eq!(rest.len() as u64, end - limit);
    assert_eq!((rest[0].seq, rest[rest.len() - 1].seq), (limit + 1, end));
    // Together they are the store's chain, with nothing missed or repeated.
    let log = server
        .store()
        .changes_after(&wave, ROOT_WAVELET, 0)
        .unwrap();
    let served: Vec<_> = first.iter().chain(&rest).collect();
    assert_eq!(served.len(), log.len());
    for (entry, logged) in served.iter().zip(&log) {
        assert_eq!(
            (entry.seq, &entry.hash),
            (logged.seq, &to_hex(&logged.hash))
        );
    }
    // A position far into it reads as it stood.
    let past = bob.history_at(&wave, ROOT_WAVELET, 103).await;
    assert_eq!(past.texts(), [("x".repeat(100), Some(ADA.to_owned()))]);
}

/// The whole of a wavelet's log as the store holds it.
fn whole_log(server: &TestServer, wavelet: &str) -> Vec<toskr_store::Change> {
    server
        .store()
        .changes_after(&server.wave, wavelet, 0)
        .unwrap()
}

#[tokio::test]
async fn playback_respects_access_and_serves_history_only_to_participants() {
    let server = TestServer::start().await;
    let wave = server.wave.clone();
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut eve = Client::signed_in(&server, EVE).await;
    let mut ada_doc = ada.open(&wave).await;

    // The wave starts with three entries: Ada added, Bob added, the first
    // blip. Ada makes two more changes.
    ada_doc.edit_blip(server.blip, 4, 0, " A").unwrap();
    assert_eq!(ada.submit(&wave, &mut ada_doc).await, Some(4));
    ada_doc.add_blip("Second").unwrap();
    assert_eq!(ada.submit(&wave, &mut ada_doc).await, Some(5));
    let log = whole_log(&server, ROOT_WAVELET);
    assert_eq!(log.len(), 5);

    // A participant is served the history: one entry for each position,
    // with the hashes of the store's chain, saying what happened and who
    // did it. Bob never opened the wave: reading history does not need it.
    let (end, entries) = bob.history(&wave, ROOT_WAVELET, 0).await;
    assert_eq!(end, 5);
    assert_eq!(entries.len(), 5);
    for (entry, logged) in entries.iter().zip(&log) {
        assert_eq!(
            (entry.seq, &entry.hash),
            (logged.seq, &to_hex(&logged.hash))
        );
        assert_eq!(entry.at, logged.recorded_at);
        assert_eq!(entry.author.as_deref(), Some(ADA));
    }
    let events: Vec<_> = entries
        .iter()
        .map(|entry| (entry.event.as_str(), entry.address.as_deref()))
        .collect();
    assert_eq!(
        events,
        [
            ("add-participant", Some(ADA)),
            ("add-participant", Some(BOB)),
            ("update", None),
            ("update", None),
            ("update", None),
        ]
    );
    // Asked from a position, only what comes after it.
    let (end, later) = bob.history(&wave, ROOT_WAVELET, 3).await;
    assert_eq!((end, later.as_slice()), (5, &entries[3..]));
    assert_eq!(bob.history(&wave, ROOT_WAVELET, 5).await, (5, Vec::new()));

    // And the wavelet at each position, as it stood then.
    let full = |address: &str| (address.to_owned(), RoleName::Full);
    let said = |text: &str| (text.to_owned(), Some(ADA.to_owned()));
    let start = bob.history_at(&wave, ROOT_WAVELET, 0).await;
    assert_eq!(
        start.hash,
        to_hex(&toskr_store::chain_start(&wave, ROOT_WAVELET))
    );
    assert_eq!((start.participants.len(), start.texts().len()), (0, 0));
    let mut served = Vec::new();
    for seq in 1..=5 {
        let past = bob.history_at(&wave, ROOT_WAVELET, seq).await;
        assert_eq!(past.hash, entries[seq as usize - 1].hash);
        served.push(past);
    }
    assert_eq!(served[0].participants, [full(ADA)]);
    assert_eq!(served[1].participants, [full(ADA), full(BOB)]);
    assert_eq!(served[1].texts(), []);
    assert_eq!(served[2].texts(), [said("Plan")]);
    assert_eq!(served[3].texts(), [said("Plan A")]);
    assert_eq!(served[4].texts(), [said("Plan A"), said("Second")]);
    // The last position is the wavelet as it is now.
    assert_eq!(served[4].document.content(), ada_doc.content());
    server.assert_log_matches(&served[4].document);

    // A position the log does not have, or a hash it does not have there,
    // is refused, and the right hash is not.
    let no_such = ServerMessage::Error {
        id: 0,
        code: ErrorCode::NoSuchPosition,
        message: "this wavelet's history has no such position".to_owned(),
        wave: Some(wave.clone()),
        wavelet: Some(ROOT_WAVELET.to_owned()),
        supported: None,
    };
    let with_id = |message: &ServerMessage, id: u32| match message.clone() {
        ServerMessage::Error {
            code,
            message,
            wave,
            wavelet,
            supported,
            ..
        } => ServerMessage::Error {
            id,
            code,
            message,
            wave,
            wavelet,
            supported,
        },
        other => other,
    };
    for (seq, hash) in [
        (6, None),
        (u64::MAX, None),
        (4, Some(entries[2].hash.clone())),
        (0, Some(entries[0].hash.clone())),
    ] {
        let (answer, frame) = bob.request_history_at(&wave, ROOT_WAVELET, seq, hash).await;
        assert_eq!(answer, with_id(&no_such, bob.last_id));
        assert!(frame.is_none());
    }
    let (answer, frame) = bob
        .request_history_at(&wave, ROOT_WAVELET, 4, Some(entries[3].hash.clone()))
        .await;
    assert!(matches!(answer, ServerMessage::HistoryAt { seq: 4, .. }));
    assert!(frame.is_some());
    let (answer, _) = bob
        .request_history_at(&wave, ROOT_WAVELET, 4, Some("not hex".to_owned()))
        .await;
    assert!(is_error(&answer, ErrorCode::BadRequest));

    // Someone who is not a participant is served none of it: not the list,
    // not the start, not a position, not the present, with or without the
    // right hash. The refusal is the one for a wave that does not exist,
    // so it does not say the wave is there.
    let forbidden = |wave: &str, wavelet: &str| ServerMessage::Error {
        id: 0,
        code: ErrorCode::Forbidden,
        message: "there is no such wavelet, or you may not do this with it".to_owned(),
        wave: Some(wave.to_owned()),
        wavelet: Some(wavelet.to_owned()),
        supported: None,
    };
    let refused_everything = async |client: &mut Client, wave: &str, wavelet: &str| {
        let expected = forbidden(wave, wavelet);
        for after in [0, 3] {
            let answer = client.request_history(wave, wavelet, after).await;
            assert_eq!(answer, with_id(&expected, client.last_id));
        }
        for (seq, hash) in [
            (0, None),
            (3, None),
            (5, None),
            (3, Some(entries[2].hash.clone())),
            (99, None),
        ] {
            let (answer, frame) = client.request_history_at(wave, wavelet, seq, hash).await;
            assert_eq!(answer, with_id(&expected, client.last_id));
            assert!(frame.is_none());
        }
        // Nothing else was sent with the refusals.
        client.expect_silence().await;
    };
    refused_everything(&mut eve, &wave, ROOT_WAVELET).await;
    refused_everything(&mut eve, "w+nothing", ROOT_WAVELET).await;
    refused_everything(&mut eve, &wave, "conv+nothing").await;

    // A conversation within the wave is its own participants' alone: Bob
    // takes part in the wave but not in Ada's private conversation.
    refused_everything(&mut bob, &wave, &server.private).await;
    let (_, private) = ada.history(&wave, &server.private, 0).await;
    assert_eq!(private.len(), 2);
    let surprise = ada.history_at(&wave, &server.private, 2).await;
    assert_eq!(surprise.texts(), [said("A surprise for Bob")]);

    // A participant's own data is theirs alone, history included.
    let bobs = format!("user+{BOB}");
    refused_everything(&mut ada, &wave, &bobs).await;
    refused_everything(&mut eve, &wave, &bobs).await;
    // Before he has ever opened it, it has no history yet.
    assert_eq!(bob.history(&wave, &bobs, 0).await, (0, Vec::new()));
    assert_eq!(bob.history_at(&wave, &bobs, 0).await.texts(), []);
    let (answer, _) = bob.request_history_at(&wave, &bobs, 1, None).await;
    assert!(is_error(&answer, ErrorCode::NoSuchPosition));
    let (answer, _) = bob
        .request_history_at(&wave, &bobs, 0, Some(entries[0].hash.clone()))
        .await;
    assert!(is_error(&answer, ErrorCode::NoSuchPosition));
    bob.open_wavelet(&wave, &bobs).await;
    let (end, own) = bob.history(&wave, &bobs, 0).await;
    assert_eq!(end, own.len() as u64);
    refused_everything(&mut ada, &wave, &bobs).await;

    // Without signing in, nothing; and before hello, nothing.
    let mut stranger = Client::connect(&server).await;
    let answer = stranger.request_history(&wave, ROOT_WAVELET, 0).await;
    assert!(is_error(&answer, ErrorCode::Unauthenticated));
    let (answer, frame) = stranger
        .request_history_at(&wave, ROOT_WAVELET, 3, None)
        .await;
    assert!(is_error(&answer, ErrorCode::Unauthenticated));
    assert!(frame.is_none());
    for first in [
        ClientMessage::History {
            id: 1,
            wave: wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            after: 0,
        },
        ClientMessage::HistoryAt {
            id: 1,
            wave: wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            seq: 3,
            hash: None,
        },
    ] {
        let mut unannounced = Client::connect_raw(&server).await;
        unannounced.send(&first).await;
        assert!(is_error(
            &unannounced.next_control().await,
            ErrorCode::HelloRequired
        ));
        unannounced.expect_closed().await;
    }

    // Someone added later reads the whole history, including what happened
    // before they were added, as in Wave: the owner's choice of 2026-12-28.
    // A read-only participant reads it like any other.
    ada.add_participant(&wave, EVE, RoleName::ReadOnly).await;
    let (end, eves) = eve.history(&wave, ROOT_WAVELET, 0).await;
    // (Adding someone as read-only is two entries: added, then the role.)
    assert_eq!((end, eves.len()), (7, 7));
    assert_eq!(
        (eves[5].event.as_str(), eves[5].address.as_deref()),
        ("add-participant", Some(EVE))
    );
    assert_eq!(
        (
            eves[6].event.as_str(),
            eves[6].address.as_deref(),
            eves[6].role
        ),
        ("set-role", Some(EVE), Some(RoleName::ReadOnly))
    );
    assert_eq!(
        eve.history_at(&wave, ROOT_WAVELET, 6).await.participants,
        [full(ADA), full(BOB), full(EVE)]
    );
    assert_eq!(
        eve.history_at(&wave, ROOT_WAVELET, 3).await.texts(),
        [said("Plan")]
    );
    let now = eve.history_at(&wave, ROOT_WAVELET, 7).await;
    assert_eq!(
        now.participants,
        [full(ADA), full(BOB), (EVE.to_owned(), RoleName::ReadOnly)]
    );
    // She still cannot read the private conversation.
    refused_everything(&mut eve, &wave, &server.private).await;

    // Reading history subscribed nobody to anything and changed nothing:
    // the log is as it was but for Eve's joining, and a change Ada makes
    // now reaches none of the connections that only read history.
    let log_now = whole_log(&server, ROOT_WAVELET);
    assert_eq!(log_now[..5], log[..]);
    assert_eq!(log_now.len(), 7);
    ada_doc.edit_blip(server.blip, 6, 0, "!").unwrap();
    assert_eq!(ada.submit(&wave, &mut ada_doc).await, Some(8));
    bob.expect_silence().await;
    eve.expect_silence().await;
    // What was served for an earlier position is still what is served.
    assert_eq!(
        bob.history_at(&wave, ROOT_WAVELET, 4).await.texts(),
        [said("Plan A")]
    );

    // A removed participant is refused everything they could read before,
    // on the connection they read it with.
    ada.remove_participant(&wave, BOB).await;
    refused_everything(&mut bob, &wave, ROOT_WAVELET).await;
    // He no longer takes part in the wave at all, so his own data in it is
    // closed to him as well.
    refused_everything(&mut bob, &wave, &bobs).await;
    // The others are not affected.
    assert_eq!(
        eve.history_at(&wave, ROOT_WAVELET, 8).await.texts(),
        [said("Plan A!"), said("Second")]
    );
}

#[tokio::test]
async fn search_over_the_wire_finds_what_clients_type_and_only_for_participants() {
    let server = TestServer::start().await;
    let wave = server.wave.clone();
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut eve = Client::signed_in(&server, EVE).await;
    let nothing: [String; 0] = [];

    // What was in the store when the server started is found: the wave's
    // title and its first message.
    assert_eq!(ada.finds("trip").await, [wave.as_str()]);
    let hits = bob.search("plan").await;
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].wave.as_str(), hits[0].title.as_str()),
        (wave.as_str(), "Trip plan")
    );

    // Text a client types is found as soon as the server has accepted it,
    // at each keystroke, by a query that is itself still being typed.
    let mut ada_doc = ada.open(&wave).await;
    assert_eq!(ada.finds("lisbon").await, nothing);
    let blip = ada_doc.add_blip("").unwrap();
    ada.submit(&wave, &mut ada_doc).await.unwrap();
    for (at, c) in "Lisbon".chars().enumerate() {
        ada_doc.edit_blip(blip, at, 0, &c.to_string()).unwrap();
        ada.submit(&wave, &mut ada_doc).await.unwrap();
        let typed = &"lisbon"[..=at];
        assert_eq!(bob.finds(typed).await, [wave.as_str()], "{typed}");
    }
    let hits = bob.search("LISB").await;
    assert_eq!(hits[0].wavelet.as_deref(), Some(ROOT_WAVELET));
    assert_eq!(hits[0].blip, Some(blip.to_string()));
    let marked: Vec<&str> = hits[0]
        .snippet
        .iter()
        .filter(|piece| piece.hit)
        .map(|piece| piece.text.as_str())
        .collect();
    assert_eq!(marked, ["Lisbon"]);
    // Typed over, it is no longer found.
    ada_doc.edit_blip(blip, 0, 6, "Porto").unwrap();
    ada.submit(&wave, &mut ada_doc).await.unwrap();
    assert_eq!(bob.finds("lisbon").await, nothing);
    assert_eq!(bob.finds("porto").await, [wave.as_str()]);

    // Someone who takes no part finds none of it, by text or by title.
    for query in ["porto", "plan", "trip", "surprise", "p"] {
        assert_eq!(eve.finds(query).await, nothing, "{query}");
    }
    // A conversation within the wave is its own participants' alone.
    assert_eq!(ada.finds("surprise").await, [wave.as_str()]);
    assert_eq!(bob.finds("surprise").await, nothing);
    // What a participant keeps for themselves is not searched.
    let bobs = format!("user+{BOB}");
    let mut bob_own = bob.open_wavelet(&wave, &bobs).await;
    bob_own.add_blip("xylophone").unwrap();
    bob.submit_to(&wave, &bobs, &mut bob_own).await.unwrap();
    for client in [&mut ada, &mut bob, &mut eve] {
        assert_eq!(client.finds("xylophone").await, nothing);
    }

    // A wave made over the wire is found by its title by its maker alone.
    let id = eve.next_id();
    eve.send(&ClientMessage::CreateWave {
        id,
        title: "Eve's porto notes".to_owned(),
    })
    .await;
    let eves = match eve.next_answer().await {
        ServerMessage::WaveCreated { wave, .. } => wave.wave,
        other => panic!("expected the new wave, got {other:?}"),
    };
    assert_eq!(eve.finds("porto").await, [eves.as_str()]);
    assert_eq!(bob.finds("porto").await, [wave.as_str()]);
    assert_eq!(bob.finds("notes").await, nothing);

    // Added, a participant finds the wave, read-only or not; removed, they
    // stop finding it at once, on the connection they searched with.
    ada.add_participant(&wave, EVE, RoleName::ReadOnly).await;
    let mut both = eve.finds("porto").await;
    both.sort();
    let mut expected = vec![wave.clone(), eves.clone()];
    expected.sort();
    assert_eq!(both, expected);
    ada.remove_participant(&wave, BOB).await;
    for query in ["porto", "plan", "trip"] {
        assert_eq!(bob.finds(query).await, nothing, "{query}");
    }

    // Queries with nothing to search for, or too long, find nothing and
    // are not errors; what is typed is not read as a query language.
    for query in ["", "   ", "\"*", "porto OR notes", &"x".repeat(201)] {
        assert_eq!(eve.finds(query).await, nothing, "{query:?}");
    }

    // Without signing in, nothing; and before hello, nothing.
    let mut stranger = Client::connect(&server).await;
    assert!(is_error(
        &stranger.request_search("porto").await,
        ErrorCode::Unauthenticated
    ));
    let mut unannounced = Client::connect_raw(&server).await;
    unannounced
        .send(&ClientMessage::Search {
            id: 1,
            query: "porto".to_owned(),
        })
        .await;
    assert!(is_error(
        &unannounced.next_control().await,
        ErrorCode::HelloRequired
    ));
    unannounced.expect_closed().await;
}

#[tokio::test]
async fn search_index_deleted_while_stopped_is_rebuilt_when_the_server_starts() {
    // A store with a wave in it, as a stopped server leaves it, and its
    // index deleted.
    let path = std::env::temp_dir().join(format!(
        "toskr-server-reindex-{}-{}.sqlite",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    let index = Store::search_index_path(&path);
    let wave = {
        let store = Store::open(&path, DOMAIN).unwrap();
        store.create_account(ADA, "Ada", PASSWORD).unwrap();
        let wave = Wave::create(&store, "Trip plan", ADA).unwrap();
        wave.root().unwrap().add_blip(ADA, "Lisbon in May").unwrap();
        wave.id().to_owned()
    };
    std::fs::remove_file(&index).unwrap();

    let store = Store::open(&path, DOMAIN).unwrap();
    assert!(store.search(ADA, "lisbon", 10).unwrap().is_empty());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        crate::serve(listener, store, &Limits::default(), std::future::pending())
            .await
            .unwrap();
    });
    let server = TestServer {
        address,
        path: path.clone(),
        wave: wave.clone(),
        blip: "0@0".parse().unwrap(),
        private: String::new(),
        mail: Arc::default(),
        task,
        stop: None,
    };
    let mut ada = Client::signed_in(&server, ADA).await;
    assert_eq!(ada.finds("lisbon").await, [wave.as_str()]);
    assert_eq!(ada.finds("trip").await, [wave.as_str()]);
    assert_eq!(server.store().search_index_behind().unwrap(), []);
    drop(server);
    let _ = std::fs::remove_file(index);
}

#[tokio::test]
async fn contacts_over_the_wire_are_kept_for_and_shown_to_their_owner_alone() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let pair = |address: &str, name: &str| (address.to_owned(), name.to_owned());

    assert_eq!(ada.contacts().await, []);
    // Each change is answered with the list as it then stands.
    assert_eq!(
        ada.add_contact(BOB, "Bob").await.unwrap(),
        [pair(BOB, "Bob")]
    );
    assert_eq!(
        ada.add_contact("Zed@Elsewhere.Example", "").await.unwrap(),
        [pair(BOB, "Bob"), pair("zed@elsewhere.example", "")]
    );
    // Added again, a contact is renamed, not repeated.
    assert_eq!(
        ada.add_contact(BOB, "Robert").await.unwrap(),
        [pair(BOB, "Robert"), pair("zed@elsewhere.example", "")]
    );
    assert_eq!(ada.contacts().await.len(), 2);

    // The list is its owner's: Bob sees and changes only his own, and
    // nothing he sends reaches Ada's. There is no way to name another
    // account's list: the account is the one signed in.
    assert_eq!(bob.contacts().await, []);
    assert_eq!(
        bob.add_contact(ADA, "Ada").await.unwrap(),
        [pair(ADA, "Ada")]
    );
    assert_eq!(bob.remove_contact(BOB).await.unwrap(), [pair(ADA, "Ada")]);
    assert_eq!(
        bob.remove_contact("zed@elsewhere.example").await.unwrap(),
        [pair(ADA, "Ada")]
    );
    assert_eq!(ada.contacts().await.len(), 2);
    // A second connection of Ada's sees the same list.
    let mut ada_again = Client::signed_in(&server, ADA).await;
    assert_eq!(ada_again.contacts().await, ada.contacts().await);

    // Removed, a contact is gone; removing one who is not there changes
    // nothing.
    assert_eq!(
        ada.remove_contact(BOB).await.unwrap(),
        [pair("zed@elsewhere.example", "")]
    );
    assert_eq!(
        ada.remove_contact(BOB).await.unwrap(),
        [pair("zed@elsewhere.example", "")]
    );

    // What cannot be a contact is refused and changes nothing.
    for (address, name) in [("not an address", "x"), (BOB, "two\nlines")] {
        let refused = ada.add_contact(address, name).await.unwrap_err();
        assert!(is_error(&refused, ErrorCode::BadRequest), "{refused:?}");
    }
    let long = "n".repeat(121);
    assert!(is_error(
        &ada.add_contact(BOB, &long).await.unwrap_err(),
        ErrorCode::BadRequest
    ));
    let endless = format!("{}@example.net", "a".repeat(5000));
    assert!(is_error(
        &ada.add_contact(&endless, "").await.unwrap_err(),
        ErrorCode::BadRequest
    ));
    assert!(is_error(
        &ada.remove_contact("not an address").await.unwrap_err(),
        ErrorCode::BadRequest
    ));
    assert_eq!(ada.contacts().await, [pair("zed@elsewhere.example", "")]);
    // Being a contact gives no access: Zed is not a participant of
    // anything, and Bob being Ada's contact earlier changed no wave.
    assert_eq!(
        server
            .store()
            .participants(&server.wave, ROOT_WAVELET)
            .unwrap(),
        [ADA, BOB]
    );

    // Without signing in, nothing; and before hello, nothing.
    let mut stranger = Client::connect(&server).await;
    for refused in [
        stranger
            .contacts_after(|id| ClientMessage::Contacts { id })
            .await,
        stranger.add_contact(BOB, "Bob").await,
        stranger.remove_contact(BOB).await,
    ] {
        assert!(is_error(&refused.unwrap_err(), ErrorCode::Unauthenticated));
    }
    for first in [
        ClientMessage::Contacts { id: 1 },
        ClientMessage::AddContact {
            id: 1,
            address: BOB.to_owned(),
            name: String::new(),
        },
        ClientMessage::RemoveContact {
            id: 1,
            address: BOB.to_owned(),
        },
    ] {
        let mut unannounced = Client::connect_raw(&server).await;
        unannounced.send(&first).await;
        assert!(is_error(
            &unannounced.next_control().await,
            ErrorCode::HelloRequired
        ));
        unannounced.expect_closed().await;
    }
}

/// Marks the whole of the test wave's main conversation read for
/// `address`, as their client does when they have looked at it: on a
/// connection of its own, which does not open the conversation.
async fn read_all(server: &TestServer, address: &str) {
    let mut reader = Client::signed_in(server, address).await;
    let own = format!("user+{address}");
    let seq = server.store().head(&server.wave, ROOT_WAVELET).unwrap().seq;
    let mut read = reader.open_wavelet(&server.wave, &own).await;
    read.mark_all_read(ROOT_WAVELET, seq).unwrap();
    reader
        .submit_to(&server.wave, &own, &mut read)
        .await
        .unwrap();
}

/// Asks how the signed-in account is notified, or with `set` chooses a
/// mode. Returns the mode, the address for mail and whether the server
/// sends mail, or the refusal.
async fn notifications(
    client: &mut Client,
    set: Option<&str>,
) -> Result<(String, Option<String>, bool), Box<ServerMessage>> {
    let id = client.next_id();
    client
        .send(&match set {
            None => ClientMessage::Notifications { id },
            Some(mode) => ClientMessage::SetNotifications {
                id,
                mode: mode.to_owned(),
            },
        })
        .await;
    match client.next_answer().await {
        ServerMessage::Notifications {
            id: said,
            mode,
            email,
            sending,
        } if said == id => Ok((mode, email, sending)),
        other => Err(Box::new(other)),
    }
}

#[tokio::test]
async fn notification_mail_is_sent_for_changes_but_not_to_their_author_or_an_open_wave() {
    let server = TestServer::start_with_mail().await;
    let wave = server.wave.clone();
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut eve = Client::signed_in(&server, EVE).await;
    ada.add_participant(&wave, EVE, RoleName::Full).await;

    // To begin with nobody is notified, and nobody has an address for
    // mail. The server says it sends mail.
    assert_eq!(
        notifications(&mut bob, None).await.unwrap(),
        ("never".to_owned(), None, true)
    );
    // Whoever runs the server says where each account's mail goes. There
    // is no request that sets it.
    {
        let store = server.store();
        for (address, mailbox) in [
            (ADA, "ada@mail.example.net"),
            (BOB, "bob@mail.example.net"),
            (EVE, "eve@mail.example.net"),
        ] {
            store
                .set_notification_email(address, Some(mailbox))
                .unwrap();
        }
    }
    // Each chooses to be told immediately, and is answered with the choice
    // and where the mail will go.
    for client in [&mut ada, &mut bob, &mut eve] {
        let (mode, email, sending) = notifications(client, Some("immediately")).await.unwrap();
        assert_eq!((mode.as_str(), sending), ("immediately", true));
        assert!(email.unwrap().ends_with("@mail.example.net"));
    }
    assert_eq!(
        notifications(&mut bob, None).await.unwrap(),
        (
            "immediately".to_owned(),
            Some("bob@mail.example.net".to_owned()),
            true
        )
    );
    // What was in the wave before they chose is news to Bob and Eve, who
    // have not read it: one mail each, and none to Ada, who wrote it.
    let first = server.mail_count(2).await;
    let mut to: Vec<&str> = first.iter().map(|(to, _)| to.as_str()).collect();
    to.sort_unstable();
    assert_eq!(to, ["bob@mail.example.net", "eve@mail.example.net"]);
    for (_, text) in &first {
        assert!(
            text.starts_with("DKIM-Signature: v=1; a=rsa-sha256;"),
            "{text}"
        );
        assert!(text.contains("d=example.org; s=toskr;"));
        assert!(
            text.contains("\r\nSubject: Trip plan: Ada wrote\r\n"),
            "{text}"
        );
        assert!(text.contains("  Ada: Plan"), "{text}");
        assert!(text.contains("https://waves.example.org/#/w/"));
        // Never what they may not read: Ada's private conversation.
        assert!(!text.contains("surprise"));
    }
    server.no_more_mail_than(2).await;

    // Bob opens the wave and reads it; Eve reads it and closes it again.
    let _bob_doc = bob.open(&wave).await;
    read_all(&server, BOB).await;
    read_all(&server, EVE).await;
    server.no_more_mail_than(2).await;

    // Ada writes. Eve, who does not have the wave open, is told. Bob, who
    // has it open, is not, and neither is Ada, who wrote it.
    let mut ada_doc = ada.open(&wave).await;
    ada_doc.add_blip("Tickets are booked").unwrap();
    ada.submit(&wave, &mut ada_doc).await.unwrap();
    let sent = server.mail_count(3).await;
    assert_eq!(sent[2].0, "eve@mail.example.net");
    assert!(sent[2].1.contains("  Ada: Tickets are booked"));
    assert!(!sent[2].1.contains("  Ada: Plan"));
    server.no_more_mail_than(3).await;

    // When Bob closes the wave without having read that, he is told,
    // though he is still connected: it is the wave being open that counts,
    // not the connection.
    match bob.request_close(&wave).await {
        ServerMessage::Closed {
            id,
            wave: said,
            wavelet,
        } => assert_eq!(
            (id, said.as_str(), wavelet.as_str()),
            (bob.last_id, wave.as_str(), "conv+root")
        ),
        other => panic!("expected closed, got {other:?}"),
    }
    let sent = server.mail_count(4).await;
    assert_eq!(sent[3].0, "bob@mail.example.net");
    assert!(sent[3].1.contains("  Ada: Tickets are booked"));
    server.no_more_mail_than(4).await;
    // Closing what is not open is answered the same, and changes nothing.
    assert!(matches!(
        bob.request_close(&wave).await,
        ServerMessage::Closed { .. }
    ));

    // Bob and Eve have each had a mail about the wave and not been back,
    // so more written now brings neither a second mail; and Bob, having
    // closed the wave, is not sent the change itself either.
    ada_doc.add_blip("While nobody looks").unwrap();
    ada.submit(&wave, &mut ada_doc).await.unwrap();
    bob.expect_silence().await;
    server.no_more_mail_than(4).await;
    // Bob opens it again, reading nothing: that is having been back. Ada
    // writes more. Bob is not told while he has it open; when he goes, by
    // disconnecting this time, he is told of what is new since his last
    // mail. Eve, who has not looked since hers, is not told again.
    let _bob_doc = bob.open(&wave).await;
    ada_doc.add_blip("Seats too").unwrap();
    ada.submit(&wave, &mut ada_doc).await.unwrap();
    server.no_more_mail_than(4).await;
    drop(bob);
    let sent = server.mail_count(5).await;
    assert_eq!(sent[4].0, "bob@mail.example.net");
    assert!(sent[4].1.contains("  Ada: Seats too"));
    assert!(sent[4].1.contains("  Ada: While nobody looks"));
    assert!(!sent[4].1.contains("Tickets are booked"));
    server.no_more_mail_than(5).await;

    // The queue's record: five handed over, none waiting or given up.
    let counts = server.store().mail_counts().unwrap();
    assert_eq!((counts.sent, counts.waiting, counts.failed), (5, 0, 0));

    // Choosing never stops it.
    let mut bob = Client::signed_in(&server, BOB).await;
    assert_eq!(
        notifications(&mut bob, Some("never")).await.unwrap().0,
        "never"
    );
    read_all(&server, BOB).await;
    ada_doc.add_blip("Bob will not hear of this").unwrap();
    ada.submit(&wave, &mut ada_doc).await.unwrap();
    server.no_more_mail_than(5).await;

    // What is not a mode is refused, and so is asking without signing in
    // or before hello.
    let refused = notifications(&mut bob, Some("weekly")).await.unwrap_err();
    assert!(is_error(&refused, ErrorCode::BadRequest));
    assert_eq!(notifications(&mut bob, None).await.unwrap().0, "never");
    let mut stranger = Client::connect(&server).await;
    for set in [None, Some("daily")] {
        let refused = notifications(&mut stranger, set).await.unwrap_err();
        assert!(is_error(&refused, ErrorCode::Unauthenticated));
    }
    let refused = stranger.request_close(&wave).await;
    assert!(is_error(&refused, ErrorCode::Unauthenticated));
    for first in [
        ClientMessage::Close {
            id: 1,
            wave: wave.clone(),
            wavelet: "conv+root".to_owned(),
        },
        ClientMessage::Notifications { id: 1 },
        ClientMessage::SetNotifications {
            id: 1,
            mode: "daily".to_owned(),
        },
    ] {
        let mut unannounced = Client::connect_raw(&server).await;
        unannounced.send(&first).await;
        assert!(is_error(
            &unannounced.next_control().await,
            ErrorCode::HelloRequired
        ));
        unannounced.expect_closed().await;
    }
}

#[tokio::test]
async fn a_server_without_mail_keeps_the_choice_and_sends_nothing() {
    let server = TestServer::start().await;
    let mut bob = Client::signed_in(&server, BOB).await;
    server
        .store()
        .set_notification_email(BOB, Some("bob@mail.example.net"))
        .unwrap();
    // The choice is kept, and the answer says no mail is sent here.
    assert_eq!(
        notifications(&mut bob, Some("hourly")).await.unwrap(),
        (
            "hourly".to_owned(),
            Some("bob@mail.example.net".to_owned()),
            false
        )
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let counts = server.store().mail_counts().unwrap();
    assert_eq!((counts.sent, counts.waiting, counts.failed), (0, 0, 0));
}

/// Whether an answer refuses the request made last for being one too many.
fn is_limited(client: &Client, answer: &ServerMessage) -> bool {
    matches!(
        answer,
        ServerMessage::Error { id, code: ErrorCode::RateLimited, .. } if *id == client.last_id
    )
}

/// What one attempt to sign in, on a connection of its own from the address
/// `from`, is answered with: signed in, or the error's code.
async fn try_sign_in(
    server: &TestServer,
    from: &str,
    account: &str,
    password: &str,
) -> Result<(), ErrorCode> {
    let mut client = Client::connect_raw_from(server, Some(from))
        .await
        .greeted()
        .await;
    match client.authenticate(account, password).await {
        ServerMessage::Authenticated { .. } => Ok(()),
        ServerMessage::Error { code, .. } => Err(code),
        other => panic!("expected an answer to signing in, got {other:?}"),
    }
}

#[tokio::test]
async fn sign_in_attempts_are_limited() {
    const WRONG: Result<(), ErrorCode> = Err(ErrorCode::BadCredentials);
    const LIMITED: Result<(), ErrorCode> = Err(ErrorCode::RateLimited);
    const HOME: &str = "192.0.2.1";
    let minute = Duration::from_secs(60);
    let (server, clock) = TestServer::start_limited(Limits {
        sign_ins_per_address: 3,
        sign_ins_per_account: 5,
        sign_in_window: 15 * minute,
        ..Limits::default()
    })
    .await;
    let guess = |from: &'static str, account: &'static str| {
        let server = &server;
        async move { try_sign_in(server, from, account, "a guess").await }
    };
    let right = |from: &'static str, account: &'static str| {
        let server = &server;
        async move { try_sign_in(server, from, account, PASSWORD).await }
    };

    // Signing in rightly is not limited, and does not make room for more
    // wrong attempts either.
    for _ in 0..6 {
        assert_eq!(right(HOME, ADA).await, Ok(()));
    }

    // One address: three wrong attempts, on whichever accounts. After them
    // nothing more is taken from it, the right password included.
    assert_eq!(guess("198.51.100.1", ADA).await, WRONG);
    assert_eq!(right("198.51.100.1", EVE).await, Ok(()));
    assert_eq!(guess("198.51.100.1", BOB).await, WRONG);
    assert_eq!(guess("198.51.100.1", "nobody@example.org").await, WRONG);
    assert_eq!(guess("198.51.100.1", EVE).await, LIMITED);
    assert_eq!(right("198.51.100.1", EVE).await, LIMITED);
    // Another address is not held to that.
    assert_eq!(right("198.51.100.2", EVE).await, Ok(()));
    // One connection that goes on trying is no different from many.
    let mut client = Client::connect_raw_from(&server, Some("198.51.100.3"))
        .await
        .greeted()
        .await;
    for _ in 0..3 {
        let answer = client.authenticate("ghost@example.org", "a guess").await;
        assert!(!is_limited(&client, &answer), "{answer:?}");
    }
    let answer = client.authenticate(BOB, PASSWORD).await;
    assert!(is_limited(&client, &answer), "{answer:?}");

    // Then one more is allowed, once a third of the window has passed.
    clock.advance(5 * minute - Duration::from_secs(1));
    assert_eq!(right("198.51.100.1", EVE).await, LIMITED);
    clock.advance(Duration::from_secs(1));
    assert_eq!(right("198.51.100.1", EVE).await, Ok(()));

    // One account, guessed at from many addresses: five wrong attempts,
    // and then nothing more is taken for it from an address its owner has
    // not used, however the account is written.
    clock.advance(15 * minute);
    for from in ["203.0.113.1", "203.0.113.2"] {
        assert_eq!(guess(from, ADA).await, WRONG);
        assert_eq!(guess(from, " ADA@example.org").await, WRONG);
    }
    assert_eq!(guess("203.0.113.3", ADA).await, WRONG);
    assert_eq!(guess("203.0.113.4", ADA).await, LIMITED);
    assert_eq!(right("203.0.113.4", "Ada@Example.org").await, LIMITED);
    // The owner still gets in from where they have before, and the
    // attacker does not lock anyone else out.
    assert_eq!(right(HOME, ADA).await, Ok(()));
    assert_eq!(right("203.0.113.4", BOB).await, Ok(()));
    // From there too, guesses are held to the address's limit.
    for _ in 0..3 {
        assert_eq!(guess(HOME, ADA).await, WRONG);
    }
    assert_eq!(guess(HOME, ADA).await, LIMITED);
    // An address that is no account's is refused in the same way, so that
    // a refusal says nothing about which accounts there are.
    for from in ["203.0.113.5", "203.0.113.6"] {
        for _ in 0..2 {
            assert_eq!(guess(from, "ghost@example.net").await, WRONG);
        }
    }
    assert_eq!(guess("203.0.113.7", "ghost@example.net").await, WRONG);
    assert_eq!(guess("203.0.113.8", "ghost@example.net").await, LIMITED);

    // The account too is open again after a time.
    clock.advance(3 * minute);
    assert_eq!(right("203.0.113.4", ADA).await, Ok(()));
}

#[tokio::test]
async fn requests_are_limited() {
    const LIMIT: u32 = 6;
    let (server, clock) = TestServer::start_limited(Limits {
        requests_per_minute: LIMIT,
        ..Limits::default()
    })
    .await;
    let wave = server.wave.clone();
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut bobs = bob.open(&wave).await;

    // Searches, playback and opens all count, on one count.
    let mut ada = Client::signed_in(&server, ADA).await;
    assert_eq!(ada.finds("plan").await.len(), 1);
    ada.history(&wave, ROOT_WAVELET, 0).await;
    ada.history_at(&wave, ROOT_WAVELET, 2).await;
    ada.open(&wave).await;
    ada.request_close(&wave).await;
    ada.waves().await;
    ada.unread(&wave).await;

    // That was six. Each kind is now refused, naming what it was about.
    let answer = ada.request_search("plan").await;
    assert!(is_limited(&ada, &answer), "{answer:?}");
    let answer = ada.request_history(&wave, ROOT_WAVELET, 0).await;
    assert!(is_limited(&ada, &answer), "{answer:?}");
    let (answer, frame) = ada.request_history_at(&wave, ROOT_WAVELET, 2, None).await;
    assert!(is_limited(&ada, &answer) && frame.is_none(), "{answer:?}");
    let answer = ada.request_open(&wave).await;
    assert!(is_limited(&ada, &answer), "{answer:?}");
    assert!(
        matches!(
            &answer,
            ServerMessage::Error { wave: Some(about), wavelet: Some(wavelet), message, .. }
                if *about == wave && wavelet == ROOT_WAVELET && message.contains("again in 10 s")
        ),
        "{answer:?}"
    );
    // And not run: had the wavelet been opened, this change would arrive.
    bobs.add_blip("Did anyone see this?").unwrap();
    bob.submit(&wave, &mut bobs).await.unwrap();
    ada.expect_silence().await;
    // Closing is always allowed.
    let answer = ada.request_close(&wave).await;
    assert!(matches!(answer, ServerMessage::Closed { .. }), "{answer:?}");

    // Bob is not held to what Ada has used, nor is Ada's next connection.
    bob.waves().await;
    let mut again = Client::signed_in(&server, ADA).await;
    again.waves().await;

    // After a sixth of a minute there is room for one more, and only one.
    clock.advance(Duration::from_secs(10));
    ada.waves().await;
    let answer = ada.request_search("plan").await;
    assert!(is_limited(&ada, &answer), "{answer:?}");

    // More connections do not make for more requests without end: all of an
    // account's together are held to a few times what one is. Signing in
    // counts as one, and is refused when there are none left.
    let mut served = 0;
    'connections: for _ in 0..2 * ACCOUNT_SHARE {
        let mut client = Client::connect(&server).await;
        let answer = client.authenticate(EVE, PASSWORD).await;
        if is_limited(&client, &answer) {
            break;
        }
        served += 1;
        for _ in 0..LIMIT {
            let answer = client.request_search("plan").await;
            if is_limited(&client, &answer) {
                break 'connections;
            }
            served += 1;
        }
    }
    assert_eq!(served, ACCOUNT_SHARE * LIMIT);
    let mut client = Client::connect(&server).await;
    let answer = client.authenticate(EVE, PASSWORD).await;
    assert!(is_limited(&client, &answer), "{answer:?}");
    clock.advance(Duration::from_secs(60));
    Client::signed_in(&server, EVE).await.waves().await;
}

#[tokio::test]
async fn password_check_does_not_hold_up_waves() {
    // A password check that says when it has begun and then waits to be let
    // go, for Eve only, who is known by a password of her own.
    let (begun, mut has_begun) = tokio::sync::mpsc::unbounded_channel();
    let (let_go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let mut guard = Guard::new(&Limits::default());
    guard.checker = Arc::new(move |check, password| {
        if password == "slow" {
            begun.send(()).unwrap();
            let _ = wait.lock().unwrap().recv_timeout(3 * PATIENCE);
            return true;
        }
        check.verify(password).unwrap()
    });
    let server = TestServer::start_inner(false, guard).await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut eve = Client::connect(&server).await;
    let id = eve.next_id();
    eve.send(&ClientMessage::Authenticate {
        id,
        address: EVE.to_owned(),
        password: "slow".to_owned(),
    })
    .await;
    tokio::time::timeout(PATIENCE, has_begun.recv())
        .await
        .expect("the password was not checked")
        .unwrap();

    // While it is being checked, a wave is opened, changed and followed.
    let mut adas = ada.open(&server.wave).await;
    let mut bobs = bob.open(&server.wave).await;
    let blip = adas.add_blip("Still here?").unwrap();
    ada.submit(&server.wave, &mut adas).await.unwrap();
    match bob.next().await {
        Incoming::Frame(frame) if frame.kind == FrameKind::Update => {
            bobs.import(&frame.payload).unwrap();
        }
        other => panic!("expected Ada's change, got {other:?}"),
    }
    assert_eq!(bobs.blip(blip).unwrap().text, "Still here?");
    // The check was still going on all that time.
    eve.expect_silence().await;
    let_go.send(()).unwrap();
    let answer = eve.next_control().await;
    assert!(
        matches!(&answer, ServerMessage::Authenticated { address, .. } if address == EVE),
        "{answer:?}"
    );
}

#[tokio::test]
async fn sign_in_attempts_are_limited_before_they_wait_their_turn() {
    // One password is checked at a time, and each check waits to be let go.
    let (mut guard, _clock) = TestServer::limited(Limits {
        sign_ins_per_address: 3,
        ..Limits::default()
    });
    let (begun, mut has_begun) = tokio::sync::mpsc::unbounded_channel();
    let (let_go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    guard.checks = tokio::sync::Semaphore::new(1);
    guard.checker = Arc::new(move |_, _| {
        begun.send(()).unwrap();
        let _ = wait.lock().unwrap().recv_timeout(3 * PATIENCE);
        false
    });
    let server = TestServer::start_inner(false, guard).await;
    let ask = |from: &'static str, account: &'static str| {
        let server = &server;
        async move {
            let mut client = Client::connect_raw_from(server, Some(from))
                .await
                .greeted()
                .await;
            let id = client.next_id();
            client
                .send(&ClientMessage::Authenticate {
                    id,
                    address: account.to_owned(),
                    password: "a guess".to_owned(),
                })
                .await;
            client
        }
    };
    let code = |answer: ServerMessage| match answer {
        ServerMessage::Error { code, .. } => code,
        other => panic!("expected a refusal, got {other:?}"),
    };

    // An address uses up its attempts, on no account, which needs no check.
    for _ in 0..3 {
        let mut client = ask("198.51.100.1", "nobody@example.org").await;
        assert_eq!(code(client.next_control().await), ErrorCode::BadCredentials);
    }
    // Someone else's password is being checked, and that takes its time.
    let mut slow = ask("198.51.100.2", EVE).await;
    has_begun.recv().await.unwrap();
    // One more from the first address is refused without waiting for it.
    let mut client = ask("198.51.100.1", ADA).await;
    assert_eq!(code(client.next_control().await), ErrorCode::RateLimited);

    // Six made at once from another address are all under the limit when
    // they are made, and have to wait. No more than three are checked.
    let mut waiting = Vec::new();
    for _ in 0..6 {
        waiting.push(ask("198.51.100.3", ADA).await);
    }
    for client in &mut waiting {
        let early = tokio::time::timeout(Duration::from_millis(20), client.socket.next()).await;
        assert!(early.is_err(), "{early:?}");
    }
    for _ in 0..7 {
        let_go.send(()).unwrap();
    }
    assert_eq!(code(slow.next_control().await), ErrorCode::BadCredentials);
    let mut wrong = 0;
    for client in &mut waiting {
        match code(client.next_control().await) {
            ErrorCode::BadCredentials => wrong += 1,
            other => assert_eq!(other, ErrorCode::RateLimited),
        }
    }
    assert_eq!(wrong, 3);
    for _ in 0..3 {
        has_begun.try_recv().unwrap();
    }
    assert!(has_begun.try_recv().is_err());
}

#[tokio::test]
async fn updates_are_limited() {
    const LIMIT: u32 = 6;
    let (server, clock) = TestServer::start_limited(Limits {
        updates_per_minute: LIMIT,
        ..Limits::default()
    })
    .await;
    let wave = server.wave.clone();
    let store = server.store();
    let logged = || store.head(&wave, ROOT_WAVELET).unwrap().seq;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let mut adas = ada.open(&wave).await;
    let mut bobs = bob.open(&wave).await;

    // Within the rate, each is taken as it comes.
    let start = logged();
    for n in 0..LIMIT {
        adas.add_blip(&format!("Within {n}")).unwrap();
        assert!(ada.submit(&wave, &mut adas).await.is_some());
    }
    assert_eq!(logged(), start + u64::from(LIMIT));

    // Ten more, sent without waiting, do not grow the wave, however long
    // the client goes on.
    for n in 0..10 {
        adas.add_blip(&format!("Over {n}")).unwrap();
        let update = adas.take_update().unwrap().unwrap();
        ada.send_update(&wave, update).await;
    }
    ada.expect_silence().await;
    assert_eq!(logged(), start + u64::from(LIMIT));
    // Meanwhile she is still sent what others write.
    let bobs_blip = bobs.add_blip("From Bob").unwrap();
    bob.submit(&wave, &mut bobs).await.unwrap();
    bob.request_close(&wave).await;
    match ada.next().await {
        Incoming::Frame(frame) if frame.kind == FrameKind::Update => {
            adas.import(&frame.payload).unwrap();
        }
        other => panic!("expected Bob's change, got {other:?}"),
    }
    assert_eq!(adas.blip(bobs_blip).unwrap().text, "From Bob");

    // They are taken one at a time as there is room, and none is lost.
    let before = logged();
    for taken in 1..=10 {
        clock.advance(Duration::from_secs(9));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(logged(), before + taken - 1);
        clock.advance(Duration::from_secs(1));
        let answer = ada.next_answer().await;
        assert!(
            matches!(answer, ServerMessage::Submitted { logged: true, .. }),
            "{answer:?}"
        );
        assert_eq!(logged(), before + taken);
    }
    server.assert_log_matches(&adas);

    // A long update counts for as many as its length is worth: after one,
    // the next has to wait for them all.
    clock.advance(Duration::from_secs(60));
    adas.add_blip(&"long ".repeat(8 * 4096 / 5)).unwrap();
    ada.submit(&wave, &mut adas).await.unwrap();
    let before = logged();
    adas.add_blip("Next").unwrap();
    ada.send_update(&wave, adas.take_update().unwrap().unwrap())
        .await;
    clock.advance(Duration::from_secs(20));
    ada.expect_silence().await;
    assert_eq!(logged(), before);
    clock.advance(Duration::from_secs(30));
    ada.next_answer().await;
    assert_eq!(logged(), before + 1);

    // Presence counts too. One that comes too soon is dropped, and one
    // that comes later is passed on. (Ada leaves first, so that the server
    // finding her connection gone does not send one as well.)
    ada.request_close(&wave).await;
    let mut watcher = Client::signed_in(&server, BOB).await;
    watcher.open(&wave).await;
    watcher.keep_presence = true;
    clock.advance(Duration::from_secs(80));
    let presence = |n: u32| Frame {
        kind: FrameKind::Presence,
        id: 0,
        wave: wave.clone(),
        wavelet: ROOT_WAVELET.to_owned(),
        header: Vec::new(),
        payload: n.to_string().into_bytes(),
    };
    let mut sender = Client::signed_in(&server, ADA).await;
    sender.open(&wave).await;
    for n in 0..LIMIT + 3 {
        sender.send_frame(&presence(n)).await;
    }
    for n in 0..LIMIT {
        match watcher.next().await {
            Incoming::Frame(frame) => assert_eq!(frame.payload, n.to_string().into_bytes()),
            other => panic!("expected presence, got {other:?}"),
        }
    }
    watcher.expect_silence().await;
    clock.advance(Duration::from_secs(10));
    sender.send_frame(&presence(100)).await;
    match watcher.next().await {
        Incoming::Frame(frame) => assert_eq!(frame.payload, b"100"),
        other => panic!("expected presence, got {other:?}"),
    }

    // More connections do not make for more without end. Eve may not write
    // here, but what she sends is work all the same.
    let mut taken = 0;
    for _ in 0..ACCOUNT_SHARE + 2 {
        let mut client = Client::signed_in(&server, EVE).await;
        for _ in 0..LIMIT {
            client.send_update(&wave, b"anything".to_vec()).await;
        }
        while let Ok(Some(Ok(answer))) =
            tokio::time::timeout(Duration::from_millis(300), client.socket.next()).await
        {
            assert!(matches!(answer, WsMessage::Text(_)), "{answer:?}");
            taken += 1;
        }
    }
    assert_eq!(taken, ACCOUNT_SHARE * LIMIT);
}

#[tokio::test]
async fn connections_are_limited() {
    const OFFICE: Option<&str> = Some("192.0.2.1");
    let (server, clock) = TestServer::start_limited(Limits {
        connections_per_address: 2,
        ..Limits::default()
    })
    .await;
    /// Waits until the address has a place again, and takes it.
    async fn freed(server: &TestServer) -> Client {
        for _ in 0..200 {
            match Client::try_connect(server, OFFICE).await {
                Ok(client) => return client,
                Err(status) => assert_eq!(status, 429),
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the connection that ended still counts");
    }
    let refused = async || Client::try_connect(&server, OFFICE).await.err() == Some(429);

    let first = Client::connect_raw_from(&server, OFFICE).await;
    let mut kept = Client::connect_raw_from(&server, OFFICE)
        .await
        .greeted()
        .await;
    kept.authenticate(ADA, PASSWORD).await;
    assert!(refused().await);
    // Being refused takes no place, and another address has its own.
    assert!(refused().await);
    Client::connect_raw_from(&server, Some("192.0.2.2")).await;

    // However a connection ends, its place is free again. The client
    // closes it:
    let mut first = first;
    first.socket.close(None).await.unwrap();
    let second = freed(&server).await;
    assert!(refused().await);
    // the client is cut off:
    drop(second);
    let mut third = freed(&server).await;
    assert!(refused().await);
    // the server closes it, for not saying hello first:
    let id = third.next_id();
    third.send(&ClientMessage::Waves { id }).await;
    // (Its time begins once the server has it, which its hello shows.)
    let fourth = freed(&server).await.greeted().await;
    assert!(refused().await);
    // it is not signed in in time:
    clock.advance(Limits::default().sign_in_time);
    let mut fifth = freed(&server).await.greeted().await;
    fifth.authenticate(ADA, PASSWORD).await;
    drop(fourth);
    assert!(refused().await);
    // or its machine is gone without a word: nothing answers when the
    // server asks. The one that does answer is kept. (The clock moves on
    // only when both have been asked.)
    for _ in 0..2 {
        clock.advance(crate::PING_EVERY);
        kept.expect_ping().await;
        fifth.arrives().await;
        kept.waves().await;
    }
    let _sixth = freed(&server).await;
    assert!(refused().await);
    kept.waves().await;
}

#[tokio::test]
async fn unsigned_connections_are_closed() {
    let second = Duration::from_secs(1);
    let (server, clock) = TestServer::start_limited(Limits {
        sign_in_time: 20 * second,
        ..Limits::default()
    })
    .await;
    let mut signed_in = Client::signed_in(&server, ADA).await;
    let mut silent = Client::connect(&server).await;
    let mut busy = Client::connect(&server).await;
    clock.advance(19 * second);
    // Asking for things, or failing to sign in, does not win more time.
    let answer = busy.authenticate(BOB, "a guess").await;
    assert!(
        matches!(
            answer,
            ServerMessage::Error {
                code: ErrorCode::BadCredentials,
                ..
            }
        ),
        "{answer:?}"
    );
    silent.expect_silence().await;
    busy.expect_silence().await;
    clock.advance(second);
    silent.expect_closed().await;
    busy.expect_closed().await;

    // One that has signed in stays.
    signed_in.waves().await;
    clock.advance(20 * second);
    signed_in.waves().await;
    // If it then fails to, it has the same time again, and no more.
    signed_in.authenticate(ADA, "a guess").await;
    clock.advance(19 * second);
    signed_in.expect_ping().await;
    signed_in.expect_silence().await;
    clock.advance(second);
    signed_in.expect_closed().await;
}

#[tokio::test]
async fn signing_in_again_closes_what_was_open() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    ada.keep_presence = true;
    let _ada_doc = ada.open(&server.wave).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    bob.keep_presence = true;
    let mut bob_doc = bob.open(&server.wave).await;

    // The connection that had the wave open as Ada signs in as Eve, who
    // takes no part in it. It is sent nothing more of the wave.
    assert!(matches!(
        ada.authenticate(EVE, PASSWORD).await,
        ServerMessage::Authenticated { .. }
    ));
    // (Bob is told Ada's connection has left: a presence with nothing in
    // it.)
    match bob.next().await {
        Incoming::Frame(frame) => {
            assert_eq!(frame.kind, FrameKind::Presence);
            assert!(frame.payload.is_empty());
        }
        other => panic!("expected an empty presence, got {other:?}"),
    }
    bob_doc.add_blip("For participants only").unwrap();
    bob.submit(&server.wave, &mut bob_doc).await.unwrap();
    ada.expect_silence().await;
    // Nor does anything it says of itself there reach Bob, under any name.
    ada.send_frame(&Frame {
        kind: FrameKind::Presence,
        id: 7,
        wave: server.wave.clone(),
        wavelet: ROOT_WAVELET.to_owned(),
        header: Vec::new(),
        payload: b"{}".to_vec(),
    })
    .await;
    assert!(is_error(&ada.next_control().await, ErrorCode::Forbidden));
    bob.expect_silence().await;

    // The same when the sign-in fails: the connection is nobody's then.
    let mut again = Client::signed_in(&server, ADA).await;
    let _doc = again.open(&server.wave).await;
    assert!(is_error(
        &again.authenticate(ADA, "not the password").await,
        ErrorCode::BadCredentials
    ));
    match bob.next().await {
        Incoming::Frame(frame) => assert!(frame.payload.is_empty()),
        other => panic!("expected an empty presence, got {other:?}"),
    }
    bob_doc.add_blip("Again").unwrap();
    bob.submit(&server.wave, &mut bob_doc).await.unwrap();
    again.expect_silence().await;
}

#[tokio::test]
async fn one_wave_that_cannot_be_read_does_not_take_the_wave_list_away() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let before = ada.waves().await;
    assert!(!before.is_empty());
    // Another wave, whose log is then damaged by hand.
    let id = ada.next_id();
    ada.send(&ClientMessage::CreateWave {
        id,
        title: "Damaged".to_owned(),
    })
    .await;
    let ServerMessage::WaveCreated { wave, .. } = ada.next_control().await else {
        panic!("expected a new wave");
    };
    let mut doc = ada.open(&wave.wave).await;
    doc.add_blip("About to be unreadable").unwrap();
    ada.submit(&wave.wave, &mut doc).await.unwrap();
    {
        let damage = rusqlite::Connection::open(&server.path).unwrap();
        let triggers: Vec<String> = damage
            .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for trigger in triggers {
            damage
                .execute_batch(&format!("DROP TRIGGER \"{trigger}\""))
                .unwrap();
        }
        let changed = damage
            .execute(
                "UPDATE wavelet_change SET bytes = x'00' WHERE wave_id = ?1 AND kind = 'update'",
                [&wave.wave],
            )
            .unwrap();
        assert!(changed > 0);
    }
    let listed = ada.waves().await;
    assert_eq!(listed.len(), before.len() + 1);
    for entry in &before {
        assert!(
            listed.contains(entry),
            "{entry:?} is no longer listed as it was"
        );
    }
    assert!(listed.contains(&("Damaged".to_owned(), 0)));
}

#[tokio::test]
async fn a_stopped_hub_is_not_reported_as_a_wrong_password() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let id = ada.next_id();
    ada.send(&ClientMessage::CreateWave {
        id,
        title: FAULT_TITLE.to_owned(),
    })
    .await;
    assert!(is_error(&ada.next_control().await, ErrorCode::Internal));
    // Outside tests the process ends here. In a test it stays, and must not
    // tell people their password is wrong.
    let mut bob = Client::connect(&server).await;
    assert!(is_error(
        &bob.authenticate(BOB, PASSWORD).await,
        ErrorCode::Internal
    ));
}

#[tokio::test]
async fn a_store_that_cannot_be_read_is_not_reported_as_a_wrong_password() {
    let spare = TestServer::start().await;
    let (server, _clock) = TestServer::start_limited(Limits {
        sign_ins_per_address: 1,
        ..Limits::default()
    })
    .await;
    // Nothing can be read while another connection has the file to itself,
    // as when the system refuses the server its own files.
    let other = rusqlite::Connection::open(&server.path).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    // Twice, where one failure is all that is allowed: it is not counted.
    for _ in 0..2 {
        let mut ada = Client::connect(&server).await;
        assert!(is_error(
            &ada.authenticate(ADA, PASSWORD).await,
            ErrorCode::Internal
        ));
    }
    // Whoever runs the server is told why, in its log.
    let hub = Hub::start_guarded(
        Store::open(&spare.path, DOMAIN).unwrap(),
        None,
        Guard::new(&Limits::default()),
    )
    .unwrap();
    let spared = rusqlite::Connection::open(&spare.path).unwrap();
    spared.execute_batch("BEGIN EXCLUSIVE").unwrap();
    match hub
        .authenticate([127, 0, 0, 1].into(), ADA.to_owned(), PASSWORD.to_owned())
        .await
    {
        crate::hub::SignIn::Unavailable(crate::hub::Refusal::Internal(reason)) => {
            assert!(reason.contains("database is locked"), "{reason}");
        }
        _ => panic!("expected the sign-in to say why the store could not be read"),
    }
    other.execute_batch("ROLLBACK").unwrap();
    let mut ada = Client::signed_in(&server, ADA).await;
    // What is no address at all is still a wrong address or password.
    assert!(is_error(
        &ada.authenticate("not an address", PASSWORD).await,
        ErrorCode::BadCredentials
    ));
}

#[tokio::test]
async fn a_server_asked_to_stop_finishes_and_closes_the_store() {
    let mut server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut document = ada.open(&server.wave).await;
    document.add_blip("Just before the end").unwrap();
    ada.submit(&server.wave, &mut document).await.unwrap();
    // A connection that is open and idle does not hold it up.
    let _idle = Client::connect(&server).await;
    server.stop.take().unwrap().send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(4), &mut server.task)
        .await
        .expect("the server did not stop")
        .unwrap();
    // It takes no more connections, and lets go of the store: another can
    // have the file to itself, with everything in it.
    assert!(
        tokio::net::TcpStream::connect(server.address)
            .await
            .is_err()
    );
    let other = rusqlite::Connection::open(&server.path).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE; ROLLBACK").unwrap();
    drop(other);
    server.assert_log_matches(&document);
}

#[tokio::test]
async fn a_change_being_saved_when_the_server_is_asked_to_stop_is_answered() {
    let mut server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut document = ada.open(&server.wave).await;
    document.add_blip("On its way").unwrap();
    // The store is busy, so that the change is still being saved when the
    // server is asked to stop.
    let other = rusqlite::Connection::open(&server.path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let stop = server.stop.take().unwrap();
    let ending = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        stop.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        other.execute_batch("ROLLBACK").unwrap();
    });
    ada.submit(&server.wave, &mut document).await.unwrap();
    ending.join().unwrap();
    tokio::time::timeout(Duration::from_secs(4), &mut server.task)
        .await
        .expect("the server did not stop")
        .unwrap();
    server.assert_log_matches(&document);
}

#[tokio::test]
async fn a_passing_store_fault_takes_no_open_wave_away() {
    let server = TestServer::start().await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let mut document = ada.open(&server.wave).await;
    let mut bob = Client::signed_in(&server, BOB).await;
    let _bob_doc = bob.open(&server.wave).await;
    document.add_blip("Written during the fault").unwrap();
    let update = document.take_update().unwrap().unwrap();
    let frame = |id| Frame {
        kind: FrameKind::Update,
        id,
        wave: server.wave.clone(),
        wavelet: ROOT_WAVELET.to_owned(),
        header: Vec::new(),
        payload: update.clone(),
    };

    let other = rusqlite::Connection::open(&server.path).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    // The server could not do it, which is not the same as Ada not being
    // allowed to: a client told that would give the wave and the text up.
    let id = ada.next_id();
    ada.send_frame(&frame(id)).await;
    assert!(is_error(&ada.next_control().await, ErrorCode::Internal));
    other.execute_batch("ROLLBACK").unwrap();

    // The same change is then taken, and Bob, who has the wave open
    // still, is sent it.
    let id = ada.next_id();
    ada.send_frame(&frame(id)).await;
    assert!(matches!(
        ada.next_control().await,
        ServerMessage::Submitted { logged: true, .. }
    ));
    match bob.next().await {
        Incoming::Frame(frame) => assert_eq!(frame.payload, update),
        other => panic!("expected the change, got {other:?}"),
    }
}

#[tokio::test]
async fn stopping_waits_for_connections_and_for_the_store() {
    // Only for its store file; the server under test is started below.
    let made = TestServer::start().await;
    let hub = Hub::start_guarded(made.store(), None, Guard::new(&Limits::default())).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, asked) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(crate::serve_hub(listener, hub.clone(), async move {
        let _ = asked.await;
    }));
    let (_idle, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
        .await
        .unwrap();

    // The store is busy, and something other than a connection waits on it.
    let other = rusqlite::Connection::open(&made.path).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let asking = hub.clone();
    let asker = tokio::spawn(async move {
        asking
            .authenticate([127, 0, 0, 1].into(), ADA.to_owned(), PASSWORD.to_owned())
            .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    stop.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!serving.is_finished(), "it stopped with the store in use");
    // The connections are let go of first, while the store can still
    // answer them.
    assert_eq!(hub.stopping.receiver_count(), 0);
    assert!(!hub.has_ended());
    other.execute_batch("ROLLBACK").unwrap();
    serving.await.unwrap().unwrap();
    assert!(hub.has_ended());
    // What was asked before the end was answered.
    assert!(matches!(
        asker.await.unwrap(),
        crate::hub::SignIn::Done { .. }
    ));
}

#[tokio::test]
async fn stopping_waits_for_what_a_connection_is_doing() {
    let made = TestServer::start().await;
    let hub = Hub::start_guarded(made.store(), None, Guard::new(&Limits::default())).unwrap();
    // As a connection does for as long as it lasts.
    let connection = hub.stopping.subscribe();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let serving = tokio::spawn(crate::serve_hub(listener, hub.clone(), async {}));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(*connection.borrow());
    assert!(!hub.has_ended(), "the store was closed under a connection");
    drop(connection);
    serving.await.unwrap().unwrap();
    assert!(hub.has_ended());
}

#[tokio::test]
async fn requests_that_are_slow_to_answer_count_for_more() {
    let (mut guard, _clock) = TestServer::limited(Limits {
        requests_per_minute: 25,
        ..Limits::default()
    });
    // Anything at all takes longer than this: one request uses up what the
    // account has.
    guard.request_time = Duration::from_nanos(1);
    let server = TestServer::start_inner(false, guard).await;
    let mut ada = Client::signed_in(&server, ADA).await;
    let _document = ada.open(&server.wave).await;
    // What is counted by its number alone does not add to it, nor does one
    // account's use count against another.
    let mut bob = Client::signed_in(&server, BOB).await;
    bob.waves().await;
    bob.waves().await;
    let id = ada.next_id();
    ada.send(&ClientMessage::Waves { id }).await;
    assert!(is_error(&ada.next_control().await, ErrorCode::RateLimited));
}

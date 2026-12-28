//! End-to-end tests: a real server on a local port, real WebSocket clients,
//! and each client holding its own replica of the wave's document.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use toskr_store::{ROOT_WAVELET, Store};
use toskr_wave::{BlipId, Document, Wave, Wavelet};

use crate::protocol::{ClientMessage, ErrorCode, Frame, FrameKind, ServerMessage, from_hex};

const ADA: &str = "ada@example.org";
const BOB: &str = "bob@example.org";

// Log positions in these tests: the main conversation starts with the
// adding of Ada and of Bob and the first blip, positions 1 to 3. A further
// conversation and a participant's own wavelet start with one addition.
const EVE: &str = "eve@example.org";
const PASSWORD: &str = "correct horse";
const DOMAIN: &str = "example.org";
const PATIENCE: Duration = Duration::from_secs(10);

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
    task: tokio::task::JoinHandle<()>,
}

impl TestServer {
    /// Ada, Bob and Eve have accounts. Ada and Bob are participants of one
    /// wave holding one blip.
    async fn start() -> Self {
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
        let task = tokio::spawn(async move {
            crate::serve(listener, store).await.unwrap();
        });
        Self {
            address,
            path,
            wave,
            blip,
            private,
            task,
        }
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
}

impl Client {
    async fn connect(server: &TestServer) -> Self {
        let (socket, _) = connect_async(format!("ws://{}/ws", server.address))
            .await
            .unwrap();
        Self { socket }
    }

    async fn signed_in(server: &TestServer, address: &str) -> Self {
        let mut client = Self::connect(server).await;
        assert_eq!(
            client.authenticate(address, PASSWORD).await,
            ServerMessage::Authenticated {
                address: address.to_owned()
            }
        );
        client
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
            wave: wave.to_owned(),
            wavelet: wavelet.to_owned(),
            payload,
        };
        let bytes = frame.encode().unwrap();
        self.socket.send(WsMessage::binary(bytes)).await.unwrap();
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
                    return Incoming::Frame(Frame::decode(&bytes).unwrap());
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
        self.send(&ClientMessage::Authenticate {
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
        self.send(&ClientMessage::Open {
            wave: wave.to_owned(),
            wavelet: wavelet.to_owned(),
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
                wave: w,
                wavelet: l,
                payload,
            }) if w == wave && l == wavelet => Document::from_snapshot(&payload).unwrap(),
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
                    wave: w,
                    wavelet: l,
                    seq,
                }) if w == wave && l == wavelet => {
                    return seq;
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

    /// Asserts that the server has nothing more to say for a moment.
    async fn expect_silence(&mut self) {
        let waited = tokio::time::timeout(Duration::from_millis(300), self.socket.next()).await;
        assert!(waited.is_err(), "unexpected message: {waited:?}");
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
    assert_eq!(
        client.authenticate("Ada@Example.org", PASSWORD).await,
        ServerMessage::Authenticated {
            address: ADA.to_owned()
        }
    );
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
    assert_eq!(eve.request_open("example.org/w+none").await, refused);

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
    // A frame that is not an update, and text that is not a request.
    let snapshot = Frame {
        kind: FrameKind::Snapshot,
        wave: server.wave.clone(),
        wavelet: ROOT_WAVELET.to_owned(),
        payload: Vec::new(),
    };
    ada.socket
        .send(WsMessage::binary(snapshot.encode().unwrap()))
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
    assert_eq!(
        ada.next_control().await,
        ServerMessage::Submitted {
            wave: server.wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            seq: Some(4)
        }
    );
    ada.send_update(&server.wave, update).await;
    assert_eq!(
        ada.next_control().await,
        ServerMessage::Submitted {
            wave: server.wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            seq: None
        }
    );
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
    assert_eq!(
        bob.next_control().await,
        ServerMessage::Submitted {
            wave: server.wave.clone(),
            wavelet: ROOT_WAVELET.to_owned(),
            seq: Some(5)
        }
    );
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
        bob.request_open_wavelet(&server.wave, "conv+none").await,
        refused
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

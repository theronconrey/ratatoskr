//! Search and contacts, tested with real waves: the text is typed through
//! the wave model, which is what hands it to the index.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use toskr_store::{MAX_CONTACTS, ROOT_WAVELET, SearchHit, Store, StoreError};
use toskr_wave::{Document, Wave, Wavelet, catch_up_search_index, rebuild_search_index};

const DOMAIN: &str = "example.org";
const ADA: &str = "ada@example.org";
const BOB: &str = "bob@example.org";
const EVE: &str = "eve@example.org";

fn accounts(store: &Store) {
    for (address, name) in [(ADA, "Ada"), (BOB, "Bob"), (EVE, "Eve")] {
        store
            .create_account(address, name, "correct horse")
            .unwrap();
    }
}

fn store() -> Store {
    let store = Store::open_in_memory(DOMAIN).unwrap();
    accounts(&store);
    store
}

/// The ids of the waves a search finds for someone, best first.
fn found(store: &Store, address: &str, query: &str) -> Vec<String> {
    store
        .search(address, query, 50)
        .unwrap()
        .into_iter()
        .map(|hit| hit.wave)
        .collect()
}

/// The words a hit marks as matched.
fn matched(hit: &SearchHit) -> Vec<&str> {
    hit.snippet
        .iter()
        .filter(|(_, matched)| *matched)
        .map(|(text, _)| text.as_str())
        .collect()
}

#[test]
fn search_finds_wave_text_as_it_is_typed_changed_and_deleted() {
    let store = store();
    let trip = Wave::create(&store, "Trip plan", ADA).unwrap();
    let trip_id = trip.id().to_owned();
    let mut root = trip.root().unwrap();
    let other = Wave::create(&store, "Budget", ADA).unwrap();
    let other_id = other.id().to_owned();
    other
        .root()
        .unwrap()
        .add_blip(ADA, "Numbers for the year")
        .unwrap();
    let nothing: [String; 0] = [];

    // Nothing has been typed about Lisbon yet.
    assert_eq!(found(&store, ADA, "lisbon"), nothing);

    // A message is found by a word of it, straight away.
    let blip = root.add_blip(ADA, "We could go to Lisbon in May").unwrap();
    assert_eq!(found(&store, ADA, "lisbon"), [trip_id.as_str()]);
    let hits = store.search(ADA, "lisbon", 50).unwrap();
    assert_eq!(hits[0].title, "Trip plan");
    assert_eq!(
        hits[0].place,
        Some((ROOT_WAVELET.to_owned(), blip.to_string()))
    );
    assert_eq!(matched(&hits[0]), ["Lisbon"]);
    let whole: String = hits[0]
        .snippet
        .iter()
        .map(|(text, _)| text.as_str())
        .collect();
    assert_eq!(whole, "We could go to Lisbon in May");

    // As it is typed: the last word of a query may be unfinished, and the
    // answer narrows as more is typed.
    for typed in [
        "l",
        "li",
        "lis",
        "lisb",
        "lisbon",
        "LISBON",
        "go lis",
        "may  go Lisb",
    ] {
        assert_eq!(found(&store, ADA, typed), [trip_id.as_str()], "{typed}");
    }
    assert_eq!(found(&store, ADA, "lisbonx"), nothing);
    // Every word must be there, and only the last may be unfinished.
    assert_eq!(found(&store, ADA, "lisbon june"), nothing);
    assert_eq!(found(&store, ADA, "lis go"), nothing);
    assert_eq!(found(&store, ADA, "go lis"), [trip_id.as_str()]);
    // Nothing to search for finds nothing.
    for empty in ["", "   ", "\"", "* - ( )"] {
        assert_eq!(found(&store, ADA, empty), nothing);
    }
    // What is typed is never read as the index's own query language.
    for odd in [
        "lisbon OR numbers",
        "text:lisbon",
        "lisbon NOT may",
        "\"lisbon",
        "lisbon*",
    ] {
        let hits = found(&store, ADA, odd);
        assert!(hits.len() <= 1, "{odd}: {hits:?}");
    }
    assert_eq!(found(&store, ADA, "lisbon OR numbers"), nothing);

    // Text typed into a message later is found, and text typed over is
    // not found any more.
    root.edit_blip(blip, ADA, 15, 6, "Porto").unwrap();
    assert_eq!(root.blip(blip).unwrap().text, "We could go to Porto in May");
    assert_eq!(found(&store, ADA, "porto"), [trip_id.as_str()]);
    assert_eq!(found(&store, ADA, "lisbon"), nothing);
    // One character at a time, as someone types.
    let end = root.blip(blip).unwrap().text.chars().count();
    for (at, c) in " by train".chars().enumerate() {
        root.edit_blip(blip, ADA, end + at, 0, &c.to_string())
            .unwrap();
    }
    assert_eq!(found(&store, ADA, "train"), [trip_id.as_str()]);
    assert_eq!(found(&store, ADA, "porto train"), [trip_id.as_str()]);

    // Accents and case do not matter, in the text or in the query.
    let cafe = root.reply(blip, BOB_OR_ADA, "Café Größe ÅNGSTRÖM").unwrap();
    for typed in ["cafe", "CAFÉ", "grosse", "größe", "angstrom"] {
        let expect: &[String] = if typed == "grosse" {
            &[]
        } else {
            std::slice::from_ref(&trip_id)
        };
        assert_eq!(found(&store, ADA, typed), expect, "{typed}");
    }

    // A change that arrives from a participant's own replica, as it does
    // from a browser, is found too.
    let mut replica = Document::from_snapshot(&root.export_snapshot().unwrap()).unwrap();
    replica.set_writer(root.issue_writer(ADA).unwrap()).unwrap();
    replica.add_blip("Sent from a replica: zanzibar").unwrap();
    let update = replica.take_update().unwrap().unwrap();
    root.apply_update(ADA, &update).unwrap().unwrap();
    assert_eq!(found(&store, ADA, "zanzibar"), [trip_id.as_str()]);

    // A wave is found by its title, and no longer by a title it had.
    assert_eq!(found(&store, ADA, "budget"), [other_id.as_str()]);
    assert_eq!(store.search(ADA, "budg", 50).unwrap()[0].place, None);
    store.set_wave_title(&other_id, "Accounts").unwrap();
    assert_eq!(found(&store, ADA, "budget"), nothing);
    assert_eq!(found(&store, ADA, "accounts"), [other_id.as_str()]);

    // A wave is given once however many of its messages match, and a word
    // in two waves finds both.
    root.add_blip(ADA, "Numbers of people: four").unwrap();
    root.add_blip(ADA, "More numbers").unwrap();
    let mut both = found(&store, ADA, "numbers");
    both.sort();
    let mut expected = vec![trip_id.clone(), other_id.clone()];
    expected.sort();
    assert_eq!(both, expected);
    assert_eq!(store.search(ADA, "numbers", 1).unwrap().len(), 1);
    assert_eq!(store.search(ADA, "numbers", 0).unwrap().len(), 0);

    // A deleted message is not found.
    root.delete_blip(cafe, ADA).unwrap();
    assert_eq!(found(&store, ADA, "cafe"), nothing);
    root.delete_blip(blip, ADA).unwrap();
    assert_eq!(found(&store, ADA, "porto"), nothing);
    assert_eq!(found(&store, ADA, "train"), nothing);
    // What is left is still found.
    assert_eq!(found(&store, ADA, "zanzibar"), [trip_id.as_str()]);
    // Deleting a message takes the inline replies in it with it, and
    // leaves the replies after it, under an empty placeholder: the first
    // two stop being found and the last does not.
    let parent = root.add_blip(ADA, "Parent wombat").unwrap();
    root.reply_inline(parent, 3, ADA, "Inline quokka").unwrap();
    root.reply(parent, ADA, "Kept numbat").unwrap();
    for word in ["wombat", "quokka", "numbat"] {
        assert_eq!(found(&store, ADA, word), [trip_id.as_str()], "{word}");
    }
    root.delete_blip(parent, ADA).unwrap();
    assert_eq!(found(&store, ADA, "wombat"), nothing);
    assert_eq!(found(&store, ADA, "quokka"), nothing);
    assert_eq!(found(&store, ADA, "numbat"), [trip_id.as_str()]);

    // The index says it is level with every conversation.
    assert!(store.search_index_behind().unwrap().is_empty());

    // Two handles on one conversation, each writing without having seen
    // what the other just wrote, as two processes would: what is found is
    // the text as it really is, with both their words, never one handle's
    // out-of-date view of a message the other changed.
    let mut one = Wavelet::open(&store, &trip_id, ROOT_WAVELET).unwrap();
    let mut two = Wavelet::open(&store, &trip_id, ROOT_WAVELET).unwrap();
    let shared = one.add_blip(ADA, "ocelot").unwrap();
    two.refresh().unwrap();
    for round in 0..3 {
        one.edit_blip(shared, ADA, 0, 0, &format!("narwhal{round} "))
            .unwrap();
        // `two` has not seen that edit when it makes its own.
        two.edit_blip(shared, ADA, 0, 0, &format!("pangolin{round} "))
            .unwrap();
        for word in [format!("narwhal{round}"), format!("pangolin{round}")] {
            assert_eq!(found(&store, ADA, &word), [trip_id.as_str()], "{word}");
        }
        assert_eq!(found(&store, ADA, "ocelot"), [trip_id.as_str()]);
    }
    let text = Wavelet::open(&store, &trip_id, ROOT_WAVELET)
        .unwrap()
        .blip(shared)
        .unwrap()
        .text;
    let hit = &store.search(ADA, "ocelot", 50).unwrap()[0];
    let indexed: String = hit.snippet.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(indexed, text);
    assert!(store.search_index_behind().unwrap().is_empty());

    // Everything above was indexed a change at a time. Indexed whole, from
    // the store alone, every search answers the same.
    let words = [
        "ocelot",
        "narwhal0",
        "pangolin2",
        "numbat",
        "quokka",
        "wombat",
        "zanzibar",
        "numbers",
        "accounts",
        "budget",
        "porto",
        "cafe",
        "trip",
        "n",
    ];
    let as_typed: Vec<_> = words
        .iter()
        .map(|word| store.search(ADA, word, 50).unwrap())
        .collect();
    rebuild_search_index(&store).unwrap();
    let rebuilt: Vec<_> = words
        .iter()
        .map(|word| store.search(ADA, word, 50).unwrap())
        .collect();
    assert_eq!(as_typed, rebuilt);

    // Text cannot pass itself off as a match by holding the marks that
    // surround one.
    root.add_blip(ADA, "mark \u{2}fake\u{3} axolotl here")
        .unwrap();
    assert_eq!(
        matched(&store.search(ADA, "axolotl", 50).unwrap()[0]),
        ["axolotl"]
    );
}

/// Ada writes everything in these tests; the name says a reply could be
/// anyone's.
const BOB_OR_ADA: &str = ADA;

#[test]
fn search_respects_access_and_never_returns_a_wave_of_someone_else() {
    let store = store();
    let nothing: [String; 0] = [];

    // Ada's wave, with Bob in its main conversation and a private
    // conversation of Ada's alone. Eve's wave, with nobody else.
    let shared = Wave::create(&store, "Shared picnic", ADA).unwrap();
    let shared_id = shared.id().to_owned();
    let mut root = shared.root().unwrap();
    root.add_participant(ADA, BOB).unwrap();
    root.add_blip(ADA, "Sandwiches and lemonade").unwrap();
    let mut private = shared.new_conversation(ADA).unwrap();
    private.add_blip(ADA, "A surprise cake for Bob").unwrap();
    let eves = Wave::create(&store, "Eve's diary picnic", EVE).unwrap();
    let eves_id = eves.id().to_owned();
    eves.root()
        .unwrap()
        .add_blip(EVE, "Lemonade alone")
        .unwrap();

    // Each finds only what they take part in: by text and by title.
    assert_eq!(found(&store, ADA, "lemonade"), [shared_id.as_str()]);
    assert_eq!(found(&store, BOB, "lemonade"), [shared_id.as_str()]);
    assert_eq!(found(&store, EVE, "lemonade"), [eves_id.as_str()]);
    assert_eq!(found(&store, ADA, "picnic"), [shared_id.as_str()]);
    assert_eq!(found(&store, EVE, "picnic"), [eves_id.as_str()]);
    assert_eq!(found(&store, EVE, "sandwiches"), nothing);
    assert_eq!(found(&store, EVE, "shared"), nothing);
    assert_eq!(found(&store, ADA, "diary"), nothing);
    assert_eq!(found(&store, BOB, "alone"), nothing);

    // A conversation within a wave is its own participants' alone: Bob
    // takes part in the wave and still does not find Ada's private one,
    // by any word of it.
    assert_eq!(found(&store, ADA, "surprise cake"), [shared_id.as_str()]);
    for word in ["surprise", "cake", "surprise cake", "sur"] {
        assert_eq!(found(&store, BOB, word), nothing, "{word}");
    }
    // Not even as a second-best match under a wave he does find: the hit
    // he gets for a word in both is the text he may read.
    private.add_blip(ADA, "Hide the lemonade").unwrap();
    let hits = store.search(BOB, "lemonade", 50).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].place.as_ref().unwrap().0, ROOT_WAVELET);
    let shown: String = hits[0]
        .snippet
        .iter()
        .map(|(text, _)| text.as_str())
        .collect();
    assert_eq!(shown, "Sandwiches and lemonade");

    // Someone with no account, or an address that is not one, finds
    // nothing or is refused; nobody finds everything.
    assert_eq!(found(&store, "nobody@example.org", "lemonade"), nothing);
    assert!(matches!(
        store.search("not an address", "lemonade", 50),
        Err(StoreError::InvalidAddress(_))
    ));
    // An address is compared whole: one made of the pattern characters
    // of the store's query language matches nobody.
    for odd in ["%", "%@example.org", "_da@example.org", "%@%"] {
        assert_eq!(
            store
                .search(odd, "lemonade", 50)
                .map_or(0, |hits| hits.len()),
            0
        );
    }

    // What a participant keeps for themselves in a wave, such as what they
    // have read, is never indexed, for them or anyone.
    let mut own = shared.user_data(BOB).unwrap();
    own.add_blip(BOB, "xylophone notes to self").unwrap();
    for who in [ADA, BOB, EVE] {
        assert_eq!(found(&store, who, "xylophone"), nothing);
    }
    assert!(
        store
            .index_items(
                &shared_id,
                own.id(),
                1,
                &[("0@1".to_owned(), Some("xylophone".to_owned()))]
            )
            .unwrap()
    );
    store
        .index_wavelet(
            &shared_id,
            own.id(),
            1,
            &[("0@1".to_owned(), "xylophone".to_owned())],
        )
        .unwrap();
    assert_eq!(found(&store, BOB, "xylophone"), nothing);

    // Added to a conversation, a participant finds it, read-only or not;
    // added to the wave's main conversation only, still not the private
    // one.
    root.add_participant(ADA, EVE).unwrap();
    root.set_role(ADA, EVE, toskr_store::Role::ReadOnly)
        .unwrap();
    let mut eve_finds = found(&store, EVE, "lemonade");
    eve_finds.sort();
    let mut expected = vec![shared_id.clone(), eves_id.clone()];
    expected.sort();
    assert_eq!(eve_finds, expected);
    assert_eq!(found(&store, EVE, "cake"), nothing);

    // Removed, they stop finding it at once: its text and its title, with
    // nothing done to the index in between.
    assert_eq!(found(&store, BOB, "sandwiches"), [shared_id.as_str()]);
    assert_eq!(found(&store, BOB, "shared"), [shared_id.as_str()]);
    root.remove_participant(ADA, BOB).unwrap();
    for word in ["sandwiches", "lemonade", "shared", "picnic"] {
        assert_eq!(found(&store, BOB, word), nothing, "{word}");
    }
    // The others are not affected.
    assert_eq!(found(&store, ADA, "sandwiches"), [shared_id.as_str()]);

    // Someone who takes part only in a private conversation of a wave
    // finds that conversation and the wave's title, not the main one.
    private.add_participant(ADA, BOB).unwrap();
    assert_eq!(found(&store, BOB, "cake"), [shared_id.as_str()]);
    assert_eq!(found(&store, BOB, "shared"), [shared_id.as_str()]);
    assert_eq!(found(&store, BOB, "sandwiches"), nothing);

    // After a rebuild the same holds: access is not something the index
    // remembers.
    rebuild_search_index(&store).unwrap();
    assert_eq!(found(&store, BOB, "sandwiches"), nothing);
    assert_eq!(found(&store, BOB, "cake"), [shared_id.as_str()]);
    assert_eq!(found(&store, EVE, "cake"), nothing);
    assert_eq!(found(&store, EVE, "xylophone"), nothing);
}

/// A store file in the temporary directory, removed with its index when
/// dropped.
struct TempStore(PathBuf);

impl TempStore {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        Self(std::env::temp_dir().join(format!(
            "toskr-search-test-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }

    fn index(&self) -> PathBuf {
        Store::search_index_path(&self.0)
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        for path in [self.0.clone(), self.index()] {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[test]
fn index_rebuilds_from_store_with_the_same_results_after_being_deleted() {
    let file = TempStore::new();
    let queries = [
        (ADA, "lisbon"),
        (ADA, "lis"),
        (ADA, "porto"),
        (ADA, "trip"),
        (ADA, "numbers"),
        (ADA, "cake"),
        (ADA, "cafe"),
        (ADA, "go may"),
        (ADA, "deleted"),
        (ADA, "accounts"),
        (ADA, "budget"),
        (BOB, "lisbon"),
        (BOB, "cake"),
        (BOB, "numbers"),
        (BOB, "trip"),
        (EVE, "lisbon"),
        (EVE, "trip"),
        (EVE, "xylophone"),
    ];
    let search_all = |store: &Store| -> Vec<Vec<SearchHit>> {
        queries
            .iter()
            .map(|(who, query)| store.search(who, query, 50).unwrap())
            .collect()
    };

    // Waves with everything search has to cope with: several
    // conversations, edits, a deletion, a changed title, a snapshot,
    // someone's own data, a wave with no messages.
    let before = {
        let store = Store::open(&file.0, DOMAIN).unwrap();
        accounts(&store);
        let trip = Wave::create(&store, "Trip plan", ADA).unwrap();
        let mut root = trip.root().unwrap();
        root.add_participant(ADA, BOB).unwrap();
        let first = root.add_blip(ADA, "We could go to Lisbon in May").unwrap();
        root.reply(first, BOB, "Or Porto? Café there").unwrap();
        let gone = root.add_blip(BOB, "This will be deleted").unwrap();
        root.snapshot().unwrap();
        root.edit_blip(first, BOB, 0, 2, "Shall we").unwrap();
        root.delete_blip(gone, ADA).unwrap();
        let mut private = trip.new_conversation(ADA).unwrap();
        private.add_blip(ADA, "A surprise cake for Bob").unwrap();
        trip.user_data(BOB)
            .unwrap()
            .add_blip(BOB, "xylophone")
            .unwrap();
        let budget = Wave::create(&store, "Budget", ADA).unwrap();
        budget
            .root()
            .unwrap()
            .add_blip(ADA, "Numbers for the trip")
            .unwrap();
        store.set_wave_title(budget.id(), "Accounts").unwrap();
        Wave::create(&store, "Empty trip notes", EVE).unwrap();
        assert!(store.search_index_behind().unwrap().is_empty());
        let before = search_all(&store);
        // The searches do find things, and differ by who asks.
        assert!(!before[0].is_empty() && !before[3].is_empty() && !before[5].is_empty());
        assert!(before[8].is_empty() && before[12].is_empty() && before[15].is_empty());
        assert_eq!(before[16].len(), 1);
        before
    };

    // Closing and opening the store again leaves the index as it was: it
    // is kept, not rebuilt each time.
    {
        let store = Store::open(&file.0, DOMAIN).unwrap();
        assert!(store.search_index_behind().unwrap().is_empty());
        assert_eq!(search_all(&store), before);
        // A second connection to the same store reads the same index.
        let second = Store::open(&file.0, DOMAIN).unwrap();
        assert_eq!(search_all(&second), before);
        assert_eq!(search_all(&store), before);
    }

    // The index is a file of its own beside the store. With the server
    // stopped, it is deleted.
    assert!(file.index().is_file());
    assert_ne!(file.index(), file.0);
    let store_bytes = std::fs::read(&file.0).unwrap();
    std::fs::remove_file(file.index()).unwrap();

    // The store opens without it and is whole; search finds nothing, and
    // the store can tell that every conversation with text is unindexed.
    let store = Store::open(&file.0, DOMAIN).unwrap();
    for wave in store.waves_of(ADA).unwrap() {
        for wavelet in store.wavelets(&wave.id).unwrap() {
            store.verify_log(&wave.id, &wavelet).unwrap();
        }
    }
    assert!(search_all(&store).iter().all(Vec::is_empty));
    assert_eq!(store.search_index_behind().unwrap().len(), 3);

    // Rebuilt from the store, every search answers exactly as before:
    // the same waves in the same order, the same places and snippets.
    assert_eq!(catch_up_search_index(&store).unwrap(), 3);
    assert_eq!(search_all(&store), before);
    assert!(store.search_index_behind().unwrap().is_empty());
    // Catching up again finds nothing to do.
    assert_eq!(catch_up_search_index(&store).unwrap(), 0);

    // The same from an index emptied in place, and from one that has
    // fallen behind in one conversation and holds a stale title.
    assert_eq!(rebuild_search_index(&store).unwrap(), 3);
    assert_eq!(search_all(&store), before);
    let trip = store.waves_of(BOB).unwrap().remove(0).id;
    store
        .index_wavelet(
            &trip,
            ROOT_WAVELET,
            1,
            &[("0@1".to_owned(), "stale zebra".to_owned())],
        )
        .unwrap();
    assert_eq!(store.search(ADA, "zebra", 50).unwrap().len(), 1);
    assert_eq!(
        store.search_index_behind().unwrap(),
        [(trip.clone(), ROOT_WAVELET.to_owned())]
    );
    assert_eq!(catch_up_search_index(&store).unwrap(), 1);
    assert_eq!(search_all(&store), before);
    assert!(store.search(ADA, "zebra", 50).unwrap().is_empty());

    // A conversation that fell behind is also put right by its next
    // change, without a catch-up.
    store
        .index_wavelet(
            &trip,
            ROOT_WAVELET,
            1,
            &[("0@1".to_owned(), "stale zebra".to_owned())],
        )
        .unwrap();
    let mut root = Wavelet::open(&store, &trip, ROOT_WAVELET).unwrap();
    root.add_blip(ADA, "One more message").unwrap();
    assert!(store.search(ADA, "zebra", 50).unwrap().is_empty());
    assert_eq!(store.search(ADA, "lisbon", 50).unwrap(), before[0]);
    assert!(store.search_index_behind().unwrap().is_empty());
    drop(root);
    drop(store);

    // Rebuilding wrote nothing to the store that the new message did not:
    // deleting the index again and reopening changes no byte of it.
    let after_message = std::fs::read(&file.0).unwrap();
    assert_ne!(after_message, store_bytes);
    std::fs::remove_file(file.index()).unwrap();
    let store = Store::open(&file.0, DOMAIN).unwrap();
    rebuild_search_index(&store).unwrap();
    assert_eq!(store.search(ADA, "lisbon", 50).unwrap(), before[0]);
    drop(store);
    assert_eq!(std::fs::read(&file.0).unwrap(), after_message);

    // A file that is not an index is reported as such, by its path, and
    // deleting it is the cure.
    std::fs::write(
        file.index(),
        b"this is not a search index at all, not at all",
    )
    .unwrap();
    match Store::open(&file.0, DOMAIN) {
        Err(StoreError::SearchIndex { path, .. }) => {
            assert_eq!(path, file.index().display().to_string());
        }
        other => panic!(
            "expected the index to be refused, got {:?}",
            other.map(|_| ())
        ),
    }
    std::fs::remove_file(file.index()).unwrap();
    let store = Store::open(&file.0, DOMAIN).unwrap();
    catch_up_search_index(&store).unwrap();
    assert_eq!(store.search(ADA, "lisbon", 50).unwrap(), before[0]);
}

/// A second, plain connection to a store's file or its index, for doing to
/// them what the store itself never would.
fn raw(path: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(path).unwrap()
}

#[test]
fn index_rebuilds_from_store_after_it_breaks_and_the_store_is_unharmed_meanwhile() {
    let file = TempStore::new();
    let store = Store::open(&file.0, DOMAIN).unwrap();
    accounts(&store);
    let wave = Wave::create(&store, "Before", ADA).unwrap();
    let wave_id = wave.id().to_owned();
    let mut root = wave.root().unwrap();
    root.add_blip(ADA, "heron").unwrap();
    assert_eq!(found(&store, ADA, "heron"), [wave_id.as_str()]);

    // The index breaks under a running store: its tables are gone.
    raw(&file.index())
        .execute_batch("DROP TABLE body; DROP TABLE item; DROP TABLE indexed;")
        .unwrap();
    assert!(store.search(ADA, "heron", 50).is_err());

    // Everything that is not search goes on working, and is kept: changes
    // are logged, waves are made with their makers in them, titles are
    // set. None of it is refused because it could not be indexed.
    let blip = root.add_blip(ADA, "egret").unwrap();
    root.edit_blip(blip, ADA, 5, 0, " and ibis").unwrap();
    root.delete_blip(blip, ADA).unwrap();
    root.add_blip(ADA, "kingfisher").unwrap();
    let during = Wave::create(&store, "During", ADA).unwrap();
    let during_id = during.id().to_owned();
    assert_eq!(during.root().unwrap().participants().unwrap(), [ADA]);
    during.root().unwrap().add_blip(ADA, "osprey").unwrap();
    assert_eq!(
        store.set_wave_title(&during_id, "Meanwhile").unwrap().title,
        "Meanwhile"
    );
    for id in [&wave_id, &during_id] {
        store.verify_log(id, ROOT_WAVELET).unwrap();
    }
    let texts = |id: &str| -> Vec<String> {
        let wavelet = Wavelet::replay(&store, id, ROOT_WAVELET).unwrap();
        wavelet
            .blips_in(None)
            .unwrap()
            .into_iter()
            .map(|blip| blip.text)
            .collect()
    };
    assert_eq!(texts(&wave_id), ["heron", "kingfisher"]);
    assert_eq!(texts(&during_id), ["osprey"]);
    drop(root);
    drop(store);

    // The cure is to delete the index. Opened again and caught up, search
    // finds everything, including what happened while it was broken.
    std::fs::remove_file(file.index()).unwrap();
    let store = Store::open(&file.0, DOMAIN).unwrap();
    assert_eq!(catch_up_search_index(&store).unwrap(), 2);
    assert_eq!(found(&store, ADA, "heron"), [wave_id.as_str()]);
    assert_eq!(found(&store, ADA, "kingfisher"), [wave_id.as_str()]);
    assert_eq!(found(&store, ADA, "osprey"), [during_id.as_str()]);
    assert_eq!(found(&store, ADA, "meanwhile"), [during_id.as_str()]);
    assert!(found(&store, ADA, "egret").is_empty());
    assert!(found(&store, ADA, "during").is_empty());

    // An index that claims a position it does not hold the log of, as one
    // left beside a restored store would, is known to be behind: the
    // position alone does not pass.
    raw(&file.index())
        .execute(
            "UPDATE indexed SET hash = zeroblob(32) WHERE wave_id = ?1",
            [&wave_id],
        )
        .unwrap();
    assert_eq!(
        store.search_index_behind().unwrap(),
        [(wave_id.clone(), ROOT_WAVELET.to_owned())]
    );
    assert_eq!(catch_up_search_index(&store).unwrap(), 1);
    assert!(store.search_index_behind().unwrap().is_empty());

    // A conversation that cannot be read does not stop the others being
    // indexed: the failure is reported, and the rest are found.
    let third = Wave::create(&store, "Third", ADA).unwrap();
    let third_id = third.id().to_owned();
    third.root().unwrap().add_blip(ADA, "avocet").unwrap();
    drop(third);
    drop(store);
    std::fs::remove_file(file.index()).unwrap();
    let mut ids = [wave_id.clone(), during_id.clone(), third_id.clone()];
    ids.sort();
    {
        // The first conversation in order is damaged, by hand, in a way
        // the store's own code cannot do.
        let damage = raw(&file.0);
        damage
            .execute_batch(
                "DROP TRIGGER IF EXISTS wavelet_change_no_update;
                 DROP TRIGGER IF EXISTS wave_change_no_update;",
            )
            .unwrap();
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
                [&ids[0]],
            )
            .unwrap();
        assert!(changed > 0);
    }
    let store = Store::open(&file.0, DOMAIN).unwrap();
    assert!(catch_up_search_index(&store).is_err());
    assert_eq!(
        store.search_index_behind().unwrap(),
        [(ids[0].clone(), ROOT_WAVELET.to_owned())]
    );
    let word = |id: &str| {
        if id == wave_id {
            "kingfisher"
        } else if id == during_id {
            "osprey"
        } else {
            "avocet"
        }
    };
    assert!(found(&store, ADA, word(&ids[0])).is_empty());
    for id in &ids[1..] {
        assert_eq!(found(&store, ADA, word(id)), [id.as_str()]);
    }
}

#[test]
fn index_rebuilds_from_store_and_holds_nothing_the_store_does_not() {
    let file = TempStore::new();
    {
        let store = Store::open(&file.0, DOMAIN).unwrap();
        accounts(&store);
        let wave = Wave::create(&store, "Old secrets", ADA).unwrap();
        wave.root()
            .unwrap()
            .add_blip(ADA, "the old cormorant")
            .unwrap();
    }
    // The store is replaced by a new one, and the index beside it is left.
    std::fs::remove_file(&file.0).unwrap();
    let store = Store::open(&file.0, DOMAIN).unwrap();
    accounts(&store);
    let wave = Wave::create(&store, "New", ADA).unwrap();
    wave.root().unwrap().add_blip(ADA, "a new plover").unwrap();
    // Nobody finds what the old store held.
    assert!(found(&store, ADA, "cormorant").is_empty());
    assert!(found(&store, ADA, "secrets").is_empty());
    let held = |index: &std::path::Path| -> i64 {
        raw(index)
            .query_row("SELECT COUNT(*) FROM item", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(held(&file.index()), 4);
    // And catching up removes it from the index's file: what is left is
    // the new store's title and message.
    catch_up_search_index(&store).unwrap();
    assert_eq!(held(&file.index()), 2);
    assert_eq!(store.prune_search_index().unwrap(), 0);
    assert_eq!(found(&store, ADA, "plover").len(), 1);
    drop(store);

    // A store path that SQLite would read as naming the store itself for
    // the index is refused, and the store is not touched by the attempt.
    let plain = Store::open(&file.0, DOMAIN).unwrap();
    let version = plain.schema_version().unwrap();
    drop(plain);
    let tricky = format!("file:{}?x=1", file.0.display());
    assert!(matches!(
        Store::open(&tricky, DOMAIN),
        Err(StoreError::StorePathNotPlain(_))
    ));
    // A title with the marks of a snippet in it is indexed once, cleaned,
    // and is not thought stale at every catch-up after.
    let store = Store::open(&file.0, DOMAIN).unwrap();
    let odd = Wave::create(&store, "Odd \u{2}title\u{3} gannet", ADA).unwrap();
    assert_eq!(found(&store, ADA, "gannet"), [odd.id()]);
    assert_eq!(store.index_titles().unwrap(), 0);
    drop(odd);
    drop(store);
    let store = Store::open(&file.0, DOMAIN).unwrap();
    assert_eq!(store.schema_version().unwrap(), version);
    assert_eq!(found(&store, ADA, "plover").len(), 1);
    let _ = std::fs::remove_file(format!("{tricky}.search"));
    let _ = std::fs::remove_file(&tricky);
}

#[test]
fn contact_round_trip_add_list_and_remove() {
    let store = store();
    let listed = |owner: &str| -> Vec<(String, String)> {
        store
            .contacts(owner)
            .unwrap()
            .into_iter()
            .map(|contact| (contact.address, contact.name))
            .collect()
    };
    let pair = |address: &str, name: &str| (address.to_owned(), name.to_owned());

    // Nobody has contacts to begin with.
    assert_eq!(listed(ADA), []);

    // Added, a contact is listed, with the name given and the address as
    // the store writes addresses. A contact need not have an account here.
    assert!(store.add_contact(ADA, BOB, "Bob").unwrap());
    assert!(
        store
            .add_contact(ADA, " Zed@Elsewhere.Example ", "  Zed  ")
            .unwrap()
    );
    assert!(store.add_contact(ADA, EVE, "").unwrap());
    assert_eq!(
        listed(ADA),
        [
            pair(BOB, "Bob"),
            pair("zed@elsewhere.example", "Zed"),
            pair(EVE, "")
        ]
    );
    assert!(
        store
            .contacts(ADA)
            .unwrap()
            .iter()
            .all(|contact| contact.added_at > 0)
    );

    // Adding someone again does not list them twice: it gives the name.
    assert!(!store.add_contact(ADA, "BOB@example.org", "Robert").unwrap());
    assert_eq!(
        listed(ADA),
        [
            pair(BOB, "Robert"),
            pair("zed@elsewhere.example", "Zed"),
            pair(EVE, "")
        ]
    );
    // (Names are in order whatever their case; no name comes last.)
    assert!(store.add_contact(ADA, "amy@example.org", "amy").unwrap());
    assert_eq!(listed(ADA)[0], pair("amy@example.org", "amy"));

    // A list is its owner's: Bob's is separate, and listing or changing
    // one never shows or touches another.
    assert_eq!(listed(BOB), []);
    assert!(store.add_contact(BOB, ADA, "Ada").unwrap());
    assert_eq!(listed(BOB), [pair(ADA, "Ada")]);
    assert_eq!(listed(ADA).len(), 4);
    assert!(!store.remove_contact(BOB, EVE).unwrap());
    assert_eq!(listed(ADA).len(), 4);

    // Removed, a contact is gone, and only that one.
    assert!(store.remove_contact(ADA, "Bob@Example.org").unwrap());
    assert!(!store.remove_contact(ADA, BOB).unwrap());
    assert_eq!(
        listed(ADA),
        [
            pair("amy@example.org", "amy"),
            pair("zed@elsewhere.example", "Zed"),
            pair(EVE, "")
        ]
    );
    assert_eq!(listed(BOB), [pair(ADA, "Ada")]);
    // And can be added again.
    assert!(store.add_contact(ADA, BOB, "Bob").unwrap());
    assert!(store.remove_contact(ADA, BOB).unwrap());

    // What cannot be a contact, or have contacts, is refused and changes
    // nothing.
    assert!(matches!(
        store.add_contact(ADA, "not an address", "x"),
        Err(StoreError::InvalidAddress(_))
    ));
    assert!(matches!(
        store.add_contact(ADA, BOB, &"n".repeat(121)),
        Err(StoreError::InvalidContactName(_))
    ));
    assert!(matches!(
        store.add_contact(ADA, BOB, "two\nlines"),
        Err(StoreError::InvalidContactName(_))
    ));
    // An address has a longest length, so a list cannot be made huge.
    let longest = format!("{}@example.net", "a".repeat(254 - "@example.net".len()));
    assert!(store.add_contact(ADA, &longest, "").unwrap());
    assert!(store.remove_contact(ADA, &longest).unwrap());
    assert!(matches!(
        store.add_contact(ADA, &format!("a{longest}"), ""),
        Err(StoreError::ContactAddressTooLong(254))
    ));
    for refused in [
        store
            .add_contact("ghost@example.org", BOB, "Bob")
            .map(|_| ()),
        store.contacts("ghost@example.org").map(|_| ()),
        store.remove_contact("ghost@example.org", BOB).map(|_| ()),
    ] {
        assert!(
            matches!(refused, Err(StoreError::UnknownAccount(_))),
            "{refused:?}"
        );
    }
    assert_eq!(listed(ADA).len(), 3);

    // A list has a limit.
    for n in 0..MAX_CONTACTS - 3 {
        assert!(
            store
                .add_contact(ADA, &format!("c{n}@example.net"), "")
                .unwrap()
        );
    }
    assert_eq!(listed(ADA).len(), MAX_CONTACTS);
    assert!(matches!(
        store.add_contact(ADA, "one-too-many@example.net", ""),
        Err(StoreError::TooManyContacts(_))
    ));
    // Someone already there can still be renamed at the limit.
    assert!(!store.add_contact(ADA, EVE, "Eve").unwrap());
    assert_eq!(listed(ADA).len(), MAX_CONTACTS);

    // Contacts are kept in the store, not the index: they are there when
    // a store file is opened again.
    let file = TempStore::new();
    {
        let store = Store::open(&file.0, DOMAIN).unwrap();
        accounts(&store);
        store.add_contact(ADA, BOB, "Bob").unwrap();
    }
    std::fs::remove_file(file.index()).unwrap();
    let store = Store::open(&file.0, DOMAIN).unwrap();
    assert_eq!(store.contacts(ADA).unwrap()[0].address, BOB);
}

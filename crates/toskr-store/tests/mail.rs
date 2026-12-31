//! What the store keeps for notification mail.

use toskr_store::{MailCounts, Notified, NotifyMode, Store, StoreError};

const ADA: &str = "ada@example.org";
const BOB: &str = "bob@example.org";

fn store() -> Store {
    let store = Store::open_in_memory("example.org").unwrap();
    store.create_account(ADA, "Ada", "correct horse").unwrap();
    store.create_account(BOB, "Bob", "correct horse").unwrap();
    store
}

#[test]
fn notification_settings_are_kept_for_each_account() {
    let store = store();
    // An account that has chosen nothing is never notified and has no
    // address for mail.
    let setting = store.notification_setting(ADA).unwrap();
    assert_eq!((setting.mode, setting.email), (NotifyMode::Never, None));
    assert!(store.notification_settings().unwrap().is_empty());

    // The mode and the address are set apart from each other, and only an
    // account with both is one that could be sent mail.
    store
        .set_notification_mode(ADA, NotifyMode::Hourly, 1000)
        .unwrap();
    assert!(store.notification_settings().unwrap().is_empty());
    store
        .set_notification_email(ADA, Some(" Ada@Mail.Example.NET "))
        .unwrap();
    store
        .set_notification_email(BOB, Some("bob@mail.example.net"))
        .unwrap();
    let all = store.notification_settings().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (
            all[0].address.as_str(),
            all[0].mode,
            all[0].email.as_deref()
        ),
        (ADA, NotifyMode::Hourly, Some("ada@mail.example.net"))
    );
    assert_eq!((all[0].mode_set_at, all[0].last_digest_at), (1000, None));
    // Setting the address did not choose a mode for Bob.
    assert_eq!(
        store.notification_setting(BOB).unwrap().mode,
        NotifyMode::Never
    );

    // Choosing the mode in force again changes nothing; choosing another
    // counts from the new moment and forgets the last digest.
    store.set_last_digest(ADA, 5000).unwrap();
    store
        .set_notification_mode(ADA, NotifyMode::Hourly, 9000)
        .unwrap();
    let same = store.notification_setting(ADA).unwrap();
    assert_eq!((same.mode_set_at, same.last_digest_at), (1000, Some(5000)));
    store
        .set_notification_mode(ADA, NotifyMode::Daily, 9000)
        .unwrap();
    let changed = store.notification_setting(ADA).unwrap();
    assert_eq!(
        (changed.mode, changed.mode_set_at, changed.last_digest_at),
        (NotifyMode::Daily, 9000, None)
    );
    // The address survives a change of mode, and can be taken away.
    assert_eq!(changed.email.as_deref(), Some("ada@mail.example.net"));
    store.set_notification_email(ADA, None).unwrap();
    assert_eq!(store.notification_setting(ADA).unwrap().email, None);
    assert!(store.notification_settings().unwrap().is_empty());

    // Every mode has a name, and only those names are modes.
    for mode in [
        NotifyMode::Never,
        NotifyMode::Immediately,
        NotifyMode::Hourly,
        NotifyMode::Daily,
    ] {
        assert_eq!(NotifyMode::from_name(mode.name()), Some(mode));
    }
    assert_eq!(NotifyMode::from_name("weekly"), None);
    assert_eq!(NotifyMode::from_name("Hourly"), None);

    // What is not an account has no settings, and what is not an address,
    // or could carry a second recipient or a header, is not accepted as
    // one.
    for refused in [
        store.notification_setting("ghost@example.org").map(|_| ()),
        store.set_notification_mode("ghost@example.org", NotifyMode::Daily, 0),
        store.set_notification_email("ghost@example.org", Some("g@example.net")),
    ] {
        assert!(
            matches!(refused, Err(StoreError::UnknownAccount(_))),
            "{refused:?}"
        );
    }
    let long = format!("{}@example.net", "a".repeat(250));
    for bad in [
        "not an address",
        "a@b, c@d",
        "a@b>\r\nBcc: x@y",
        "<a@b>",
        "a@b;c@d",
        "\"quoted\"@example.net",
        long.as_str(),
    ] {
        assert!(
            matches!(
                store.set_notification_email(ADA, Some(bad)),
                Err(StoreError::InvalidAddress(_))
            ),
            "{bad}"
        );
    }
    assert_eq!(store.notification_setting(ADA).unwrap().email, None);
}

#[test]
fn what_was_told_and_the_mail_queue_are_kept() {
    let store = store();
    let wave = store.create_wave("A wave", ADA).unwrap();
    // Nothing told yet.
    assert_eq!(store.notified(BOB, &wave.id).unwrap(), None);
    let told = Notified {
        waiting: true,
        read_seq: 3,
        positions: vec![("conv+root".to_owned(), 7)],
    };
    store.set_notified(BOB, &wave.id, &told).unwrap();
    assert_eq!(store.notified(BOB, &wave.id).unwrap(), Some(told));
    // It is each participant's own.
    assert_eq!(store.notified(ADA, &wave.id).unwrap(), None);
    // Having the wave open again is having been back to it: they are no
    // longer waiting, and what they were told stays told. It is their own
    // visit that counts, not someone else's.
    store.visited(ADA, &wave.id).unwrap();
    assert!(store.notified(BOB, &wave.id).unwrap().unwrap().waiting);
    store.visited(BOB, &wave.id).unwrap();
    assert_eq!(
        store.notified(BOB, &wave.id).unwrap(),
        Some(Notified {
            waiting: false,
            read_seq: 3,
            positions: vec![("conv+root".to_owned(), 7)],
        })
    );
    // A visit by someone never told anything records nothing.
    assert_eq!(store.notified(ADA, &wave.id).unwrap(), None);
    // A position told is never lowered; whether they are waiting is as
    // last recorded.
    store
        .set_notified(
            BOB,
            &wave.id,
            &Notified {
                waiting: true,
                read_seq: 4,
                positions: vec![("conv+root".to_owned(), 5), ("conv+x".to_owned(), 2)],
            },
        )
        .unwrap();
    assert_eq!(
        store.notified(BOB, &wave.id).unwrap(),
        Some(Notified {
            waiting: true,
            read_seq: 4,
            positions: vec![("conv+root".to_owned(), 7), ("conv+x".to_owned(), 2)],
        })
    );

    // A notification is queued together with the record of what it told,
    // or not at all.
    let other = store.create_wave("Another", ADA).unwrap();
    store
        .set_notification_mode(BOB, NotifyMode::Hourly, 10)
        .unwrap();
    let news = |wave: &str, seq| {
        (
            wave.to_owned(),
            Notified {
                waiting: false,
                read_seq: 0,
                positions: vec![("conv+root".to_owned(), seq)],
            },
        )
    };
    let refused = store.enqueue_notification(
        "from@example.org",
        "bob@example.net",
        b"mail",
        500,
        BOB,
        &[news(&other.id, 4), news("w+nothing", 1)],
        true,
    );
    assert!(refused.is_err());
    assert_eq!(store.mail_counts().unwrap(), MailCounts::default());
    assert_eq!(store.notified(BOB, &other.id).unwrap(), None);
    assert_eq!(
        store.notification_setting(BOB).unwrap().last_digest_at,
        None
    );
    let id = store
        .enqueue_notification(
            "from@example.org",
            "bob@example.net",
            b"mail",
            500,
            BOB,
            &[news(&other.id, 4), news(&wave.id, 9)],
            true,
        )
        .unwrap();
    assert_eq!(store.due_mail(500, 10).unwrap()[0].id, id);
    assert_eq!(
        store.notified(BOB, &other.id).unwrap().unwrap().positions,
        [("conv+root".to_owned(), 4)]
    );
    assert_eq!(
        store.notified(BOB, &wave.id).unwrap().unwrap().positions[0],
        ("conv+root".to_owned(), 9)
    );
    assert_eq!(
        store.notification_setting(BOB).unwrap().last_digest_at,
        Some(500)
    );
    store.mail_sent(id, 600).unwrap();
    // Without the digest flag, when the last digest was made is untouched.
    let id = store
        .enqueue_notification("f@example.org", "b@example.net", b"m", 700, BOB, &[], false)
        .unwrap();
    assert_eq!(
        store.notification_setting(BOB).unwrap().last_digest_at,
        Some(500)
    );
    store.mail_sent(id, 700).unwrap();
    assert_eq!(store.mail_counts().unwrap().sent, 2);
    let sent_before = store.mail_counts().unwrap().sent;
    assert!(
        store
            .set_notified(BOB, "w+nothing", &Notified::default())
            .is_err()
    );

    // The queue: first in, first due; not due before its time.
    assert_eq!(store.mail_counts().unwrap().waiting, 0);
    let first = store
        .enqueue_mail("from@example.org", "one@example.net", b"one", 100)
        .unwrap();
    let second = store
        .enqueue_mail("from@example.org", "two@example.net", b"two", 200)
        .unwrap();
    assert!(store.due_mail(99, 10).unwrap().is_empty());
    let due = store.due_mail(150, 10).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(
        (
            due[0].id,
            due[0].recipient.as_str(),
            due[0].message.as_slice(),
            due[0].attempts
        ),
        (first, "one@example.net", &b"one"[..], 0)
    );
    let due = store.due_mail(200, 1).unwrap();
    assert_eq!(due[0].id, first);
    assert_eq!(store.due_mail(200, 10).unwrap().len(), 2);
    // Sent, it leaves the queue for good and its content is dropped.
    store.mail_sent(first, 300).unwrap();
    store.mail_sent(first, 400).unwrap();
    assert_eq!(store.due_mail(i64::MAX, 10).unwrap().len(), 1);
    // Failed with a time to retry, it waits until then; given up, it is
    // gone from the queue.
    store
        .mail_failed(second, "451 busy", 300, Some(900))
        .unwrap();
    assert!(store.due_mail(899, 10).unwrap().is_empty());
    assert_eq!(store.due_mail(900, 10).unwrap()[0].attempts, 1);
    assert_eq!(
        store.mail_error(second).unwrap().as_deref(),
        Some("451 busy")
    );
    store.mail_failed(second, "550 no", 900, None).unwrap();
    assert!(store.due_mail(i64::MAX, 10).unwrap().is_empty());
    assert_eq!(
        store.mail_counts().unwrap(),
        MailCounts {
            waiting: 0,
            sent: sent_before + 1,
            failed: 1,
            withheld: 0,
        }
    );
    // A given-up message is not revived by a late report.
    store.mail_sent(second, 1000).unwrap();
    store.mail_failed(second, "late", 1000, Some(1100)).unwrap();
    assert_eq!(
        store.mail_counts().unwrap(),
        MailCounts {
            waiting: 0,
            sent: sent_before + 1,
            failed: 1,
            withheld: 0,
        }
    );
}

#[test]
fn mail_that_has_been_sent_or_given_up_keeps_no_content() {
    // In a file, to look at what is kept without going through the store.
    let path = std::env::temp_dir().join(format!("toskr-store-mail-{}.sqlite", std::process::id()));
    let cleanup = |path: &std::path::Path| {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(Store::search_index_path(path));
    };
    cleanup(&path);
    let store = Store::open(&path, "example.org").unwrap();
    let sent = store
        .enqueue_mail("from@example.org", "to@example.net", b"what was said", 10)
        .unwrap();
    let given_up = store
        .enqueue_mail("from@example.org", "to@example.net", b"what was said", 10)
        .unwrap();
    let lengths = || -> Vec<i64> {
        let conn = rusqlite::Connection::open(&path).unwrap();
        let mut rows = conn
            .prepare("SELECT length(message) FROM outbound_mail ORDER BY id")
            .unwrap();
        rows.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(lengths(), [13, 13]);
    store.mail_sent(sent, 20).unwrap();
    store.mail_failed(given_up, "refused", 20, None).unwrap();
    assert_eq!(lengths(), [0, 0]);
    drop(store);
    cleanup(&path);
}

#[cfg(unix)]
#[test]
fn the_files_of_a_new_store_are_their_owners_alone() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!("toskr-store-mode-{}.sqlite", std::process::id()));
    let index = Store::search_index_path(&path);
    let cleanup = || {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&index);
    };
    cleanup();
    let store = Store::open(&path, "example.org").unwrap();
    store
        .create_account("ada@example.org", "Ada", "correct horse")
        .unwrap();
    for file in [&path, &index] {
        let mode = std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{}", file.display());
    }
    drop(store);
    // A file that is already there keeps the mode it was given.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    drop(Store::open(&path, "example.org").unwrap());
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
    cleanup();
}

#[cfg(unix)]
#[test]
fn a_store_is_private_whatever_its_path_looks_like() {
    use std::os::unix::fs::PermissionsExt;
    let directory = std::env::temp_dir().join(format!("toskr-store-paths-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir(&directory).unwrap();
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    // A name that SQLite would take for an address, and open another file,
    // is refused, and neither file is made.
    let other = format!("toskr-test-{}.sqlite", std::process::id());
    assert!(Store::open(format!("file:{other}"), "example.org").is_err());
    let made: Vec<_> = std::fs::read_dir(".")
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains(&other))
        .collect();
    assert_eq!(made, Vec::<String>::new());
    // The same name given as the plain path it can be is private.
    let odd = directory.join("file:odd.sqlite");
    drop(Store::open(&odd, "example.org").unwrap());
    assert_eq!(mode(&odd), 0o600);
    // A link to a file that is not there yet.
    let link = directory.join("link.sqlite");
    std::os::unix::fs::symlink("real.sqlite", &link).unwrap();
    drop(Store::open(&link, "example.org").unwrap());
    assert_eq!(mode(&directory.join("real.sqlite")), 0o600);
    std::fs::remove_dir_all(&directory).unwrap();
}

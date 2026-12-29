//! Notification mail, tested against real waves in a real store: who is
//! told what and when, that the mail is signed so that another
//! implementation verifies it, and that it is handed to a relay.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mail_auth::common::parse::TxtRecordParser;
use mail_auth::common::resolver::ToFqdn;
use mail_auth::common::verify::DomainKey;
use mail_auth::{
    AuthenticatedMessage, DkimResult, MessageAuthenticator, Parameters, ResolverCache, Txt,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use toskr_mail::{
    DkimError, DkimKey, MAX_ATTEMPTS, MailConfig, Relay, SendError, SmtpRelay, Timing, Transport,
    compose, due_notices, mail_to_send, notify, record_outcome, retry_delay,
};
use toskr_store::{NotifyMode, QueuedMail, ROOT_WAVELET, Store};
use toskr_wave::{Wave, Wavelet};

const DOMAIN: &str = "example.org";
const ADA: &str = "ada@example.org";
const BOB: &str = "bob@example.org";
const CAT: &str = "cat@example.org";
const DAN: &str = "dan@example.org";
const EVE: &str = "eve@example.org";
const FAY: &str = "fay@example.org";
const KEY: &str = include_str!("fixtures/test-only-dkim-key.pem");
const KEY_PKCS1: &str = include_str!("fixtures/test-only-dkim-key-pkcs1.pem");
const PUBLIC: &str = include_str!("fixtures/test-only-dkim-key.pub.b64");

fn store() -> Store {
    let store = Store::open_in_memory(DOMAIN).unwrap();
    for (address, name) in [
        (ADA, "Ada"),
        (BOB, "Bob"),
        (CAT, "Cat"),
        (DAN, "Dan"),
        (EVE, "Eve"),
        (FAY, "Fay"),
    ] {
        store
            .create_account(address, name, "correct horse")
            .unwrap();
    }
    store
}

/// The mailbox, somewhere else, that an account's notifications go to.
fn mailbox(address: &str) -> String {
    format!("{}@mail.example.net", address.split('@').next().unwrap())
}

fn config() -> MailConfig {
    MailConfig {
        from: "notifications@example.org".to_owned(),
        from_name: "Ratatoskr".to_owned(),
        key: DkimKey::from_pem(KEY, DOMAIN, "toskr").unwrap(),
        public_url: Some("https://waves.example.org/".to_owned()),
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn nobody_has_anything_open(_: &str, _: &str) -> bool {
    false
}

/// A mail as someone reading it sees it: decoded, not as on the wire.
#[derive(Debug)]
struct Read {
    to: String,
    from: String,
    subject: String,
    body: String,
}

fn read(mail: &QueuedMail) -> Read {
    let parsed = mail_parser::MessageParser::default()
        .parse(&mail.message)
        .unwrap();
    Read {
        to: mail.recipient.clone(),
        from: mail.sender.clone(),
        subject: parsed.subject().unwrap_or_default().to_owned(),
        body: parsed
            .body_text(0)
            .unwrap_or_default()
            .replace("\r\n", "\n"),
    }
}

/// Runs the agent at `at` and returns the mail it made, read, taking it
/// out of the queue as sending it would.
fn tick_with(store: &Store, at: i64, is_open: &dyn Fn(&str, &str) -> bool) -> Vec<Read> {
    // Asking what is due changes nothing: asked twice, the same answer.
    let due = due_notices(store, at, &Timing::default(), is_open).unwrap();
    assert_eq!(
        due,
        due_notices(store, at, &Timing::default(), is_open).unwrap()
    );
    let queued = notify(store, &config(), at, &Timing::default(), is_open).unwrap();
    assert_eq!(queued, due.len());
    let mails = store.due_mail(i64::MAX, 100).unwrap();
    assert_eq!(mails.len(), queued);
    for mail in &mails {
        store.mail_sent(mail.id, at).unwrap();
    }
    // Once made, a mail is not made again.
    assert_eq!(
        notify(store, &config(), at, &Timing::default(), is_open).unwrap(),
        0
    );
    let mut read: Vec<Read> = mails.iter().map(read).collect();
    read.sort_by(|a, b| a.to.cmp(&b.to));
    read
}

fn tick(store: &Store, at: i64) -> Vec<Read> {
    tick_with(store, at, &nobody_has_anything_open)
}

fn recipients(mails: &[Read]) -> Vec<&str> {
    mails.iter().map(|mail| mail.to.as_str()).collect()
}

const HOUR: i64 = 3600;
const DAY: i64 = 86_400;

#[test]
fn notification_modes_send_the_right_mail_at_the_right_time() {
    let store = store();
    let t0 = now();
    // Everyone takes part in Ada's wave. Bob is told immediately, Cat
    // hourly, Dan daily, Eve never; Fay would be told immediately but
    // nobody has said where her mail goes.
    let wave = Wave::create(&store, "Friday lunch", ADA).unwrap();
    let wave_id = wave.id().to_owned();
    let mut root = wave.root().unwrap();
    for (address, mode) in [
        (BOB, NotifyMode::Immediately),
        (CAT, NotifyMode::Hourly),
        (DAN, NotifyMode::Daily),
        (EVE, NotifyMode::Never),
        (FAY, NotifyMode::Immediately),
    ] {
        root.add_participant(ADA, address).unwrap();
        store.set_notification_mode(address, mode, t0).unwrap();
        if address != FAY {
            store
                .set_notification_email(address, Some(&mailbox(address)))
                .unwrap();
        }
    }
    // Nothing has changed yet: nobody is told anything, now or later.
    assert!(tick(&store, t0).is_empty());
    assert!(tick(&store, t0 + 2 * DAY).is_empty());

    // Ada writes.
    let first = root.add_blip(ADA, "Shall we try the new place?").unwrap();

    // Immediately means once the wave has been quiet for a minute, so that
    // the mail does not carry half a sentence.
    assert!(tick(&store, t0 + 10).is_empty());
    assert!(tick(&store, t0 + 59).is_empty());
    let mails = tick(&store, t0 + 75);
    // Bob, and only Bob: the hourly and daily mails are not due, Eve wants
    // none, and Fay has nowhere to send one.
    assert_eq!(recipients(&mails), [mailbox(BOB)]);
    let mail = &mails[0];
    assert_eq!(mail.from, "notifications@example.org");
    assert_eq!(mail.subject, "Friday lunch: Ada wrote");
    assert!(mail.body.contains("Friday lunch\n"), "{}", mail.body);
    assert!(mail.body.contains("  Ada: Shall we try the new place?\n"));
    // The link is the web client's own form of a link to the wave.
    assert!(mail.body.contains(&format!(
        "https://waves.example.org/#/w/{}\n",
        wave_id.replace('/', "%2F").replace('+', "%2B")
    )));
    assert!(mail.body.contains("as they happen"));
    assert!(
        mail.body
            .contains(&format!("sent to {} for {BOB}", mailbox(BOB)))
    );

    // He is not told the same thing twice.
    assert!(tick(&store, t0 + 120).is_empty());
    assert!(tick(&store, t0 + 30 * 60).is_empty());

    // Ada writes more. Bob has had his one mail about this wave and has
    // not been back, so there is no second, however much is written.
    root.edit_blip(first, ADA, 27, 0, " On Friday.").unwrap();
    let second = root.add_blip(ADA, "My treat.").unwrap();
    assert!(tick(&store, t0 + 40 * 60).is_empty());

    // The hourly mail comes an hour after Cat chose it, not before, with
    // everything so far in one mail.
    assert!(tick(&store, t0 + HOUR - 1).is_empty());
    let mails = tick(&store, t0 + HOUR);
    assert_eq!(recipients(&mails), [mailbox(CAT)]);
    assert_eq!(mails[0].subject, "Friday lunch: Ada wrote");
    assert!(
        mails[0]
            .body
            .contains("  Ada: Shall we try the new place? On Friday.\n")
    );
    assert!(mails[0].body.contains("  Ada: My treat.\n"));
    assert!(mails[0].body.contains("at most once an hour"));
    // And then not again within the hour, whatever happens.
    root.edit_blip(second, ADA, 9, 0, " Really.").unwrap();
    assert!(tick(&store, t0 + HOUR + 61).is_empty());
    assert!(tick(&store, t0 + 2 * HOUR - 1).is_empty());
    // At the next hour, only what is new since the last: the message that
    // changed, not the one Cat was already told about.
    let mails = tick(&store, t0 + 2 * HOUR);
    assert_eq!(recipients(&mails), [mailbox(CAT)]);
    assert!(mails[0].body.contains("  Ada: My treat. Really.\n"));
    assert!(!mails[0].body.contains("new place"));
    // With nothing new, the hours pass without mail.
    assert!(tick(&store, t0 + 3 * HOUR).is_empty());
    assert!(tick(&store, t0 + 9 * HOUR).is_empty());

    // Bob comes back and reads the wave. Reading sends nothing.
    Wave::open(&store, &wave_id)
        .unwrap()
        .mark_read(BOB)
        .unwrap();
    assert!(tick(&store, t0 + 10 * HOUR).is_empty());
    // Now that he has been back, the next change is told to him at once,
    // and says only what is new.
    root.add_blip(ADA, "Table booked for one o'clock.").unwrap();
    // (The hourly mail for Cat is also due: more than an hour has passed.)
    let mails = tick(&store, t0 + 10 * HOUR + 61);
    assert_eq!(recipients(&mails), [mailbox(BOB), mailbox(CAT)]);
    assert!(
        mails[0]
            .body
            .contains("  Ada: Table booked for one o'clock.\n")
    );
    assert!(!mails[0].body.contains("My treat"));
    assert!(
        mails[1]
            .body
            .contains("  Ada: Table booked for one o'clock.\n")
    );

    // A second wave, so that the daily mail has two to tell of.
    let other = Wave::create(&store, "Budget", ADA).unwrap();
    let mut other_root = other.root().unwrap();
    other_root.add_participant(ADA, DAN).unwrap();
    other_root.add_blip(ADA, "Numbers attached.").unwrap();

    // The daily mail comes a day after Dan chose it, not before, with
    // every wave in one mail.
    assert!(tick(&store, t0 + DAY - 1).is_empty());
    let mails = tick(&store, t0 + DAY);
    assert_eq!(recipients(&mails), [mailbox(DAN)]);
    assert_eq!(mails[0].subject, "2 of your waves have news");
    for said in [
        "Friday lunch\n",
        "Budget\n",
        "  Ada: Shall we try the new place? On Friday.\n",
        "  Ada: My treat. Really.\n",
        "  Ada: Table booked for one o'clock.\n",
        "  Ada: Numbers attached.\n",
        "at most once a day",
    ] {
        assert!(
            mails[0].body.contains(said),
            "{said:?} in {}",
            mails[0].body
        );
    }
    // Then not again for a day, and after it only what is new.
    root.add_blip(ADA, "See you there.").unwrap();
    // (Bob has not been back since his second mail, so he gets nothing;
    // Cat's hour has long passed.)
    let mails = tick(&store, t0 + DAY + HOUR);
    assert_eq!(recipients(&mails), [mailbox(CAT)]);
    assert!(tick(&store, t0 + 2 * DAY - 1).is_empty());
    let mails = tick(&store, t0 + 2 * DAY);
    assert_eq!(recipients(&mails), [mailbox(DAN)]);
    assert_eq!(mails[0].subject, "Friday lunch: Ada wrote");
    assert!(mails[0].body.contains("  Ada: See you there.\n"));
    assert!(!mails[0].body.contains("Numbers attached"));

    // Through all of that, Eve, who chose never, and Fay, who has no
    // address for mail, were sent nothing: every mail made went to Bob,
    // Cat or Dan.
    assert_eq!(store.mail_counts().unwrap().sent, 8);
    assert_eq!(store.mail_counts().unwrap().waiting, 0);

    // Choosing another mode takes effect from then. Eve chooses hourly:
    // nothing for an hour, then everything she has not read.
    let t1 = t0 + 2 * DAY + 100;
    store
        .set_notification_mode(EVE, NotifyMode::Hourly, t1)
        .unwrap();
    assert!(tick(&store, t1 + HOUR - 1).is_empty());
    assert_eq!(recipients(&tick(&store, t1 + HOUR)), [mailbox(EVE)]);
    // Choosing the mode already chosen does not put the next mail off.
    root.add_blip(ADA, "Bring an umbrella.").unwrap();
    store
        .set_notification_mode(EVE, NotifyMode::Hourly, t1 + 2 * HOUR - 5)
        .unwrap();
    // (Cat's hourly mail is due as well.)
    assert_eq!(
        recipients(&tick(&store, t1 + 2 * HOUR)),
        [mailbox(CAT), mailbox(EVE)]
    );
    // Choosing never stops it, and Fay, given an address, starts.
    store
        .set_notification_mode(EVE, NotifyMode::Never, t1 + 3 * HOUR)
        .unwrap();
    store
        .set_notification_email(FAY, Some(&mailbox(FAY)))
        .unwrap();
    root.add_blip(ADA, "Running late.").unwrap();
    let mails = tick(&store, t1 + 4 * HOUR);
    assert_eq!(recipients(&mails), [mailbox(CAT), mailbox(FAY)]);
    // Taking the address away stops it again.
    store.set_notification_email(FAY, None).unwrap();
    Wave::open(&store, &wave_id)
        .unwrap()
        .mark_read(FAY)
        .unwrap();
    root.add_blip(ADA, "Here now.").unwrap();
    assert_eq!(recipients(&tick(&store, t1 + 6 * HOUR)), [mailbox(CAT)]);

    // A wave that never goes quiet is still told of, once its oldest news
    // has waited long enough.
    let busy = Wave::create(&store, "Busy", ADA).unwrap();
    let mut busy_root = busy.root().unwrap();
    busy_root.add_participant(ADA, BOB).unwrap();
    let at = now();
    busy_root.add_blip(ADA, "Typing and typing").unwrap();
    let never_quiet = Timing {
        settle: 1000,
        max_wait: 50,
        ..Timing::default()
    };
    let due = |at: i64| {
        due_notices(&store, at, &never_quiet, &nobody_has_anything_open)
            .unwrap()
            .into_iter()
            .filter(|notice| notice.address == BOB)
            .flat_map(|notice| notice.waves)
            .map(|wave| wave.title)
            .collect::<Vec<_>>()
    };
    assert_eq!(due(at + 49), Vec::<String>::new());
    assert_eq!(due(at + 60), ["Busy"]);

    // And a message that is still being written counts as news from its
    // first word, not its latest: with a change every half second, the
    // wave is never quiet for two, and is told of once the first change is
    // three old. (This part runs in real time.)
    let typing = Wave::create(&store, "Being written", ADA).unwrap();
    let mut typing_root = typing.root().unwrap();
    typing_root.add_participant(ADA, BOB).unwrap();
    let message = typing_root.add_blip(ADA, "").unwrap();
    let brisk = Timing {
        settle: 2,
        max_wait: 3,
        ..Timing::default()
    };
    let due_now = || {
        due_notices(&store, now(), &brisk, &nobody_has_anything_open)
            .unwrap()
            .into_iter()
            .filter(|notice| notice.address == BOB)
            .flat_map(|notice| notice.waves)
            .any(|wave| wave.title == "Being written")
    };
    let started = std::time::Instant::now();
    let mut typed = 0;
    let mut told_after = None;
    while started.elapsed().as_millis() < 9000 {
        typing_root.edit_blip(message, ADA, typed, 0, "x").unwrap();
        typed += 1;
        if due_now() {
            told_after = Some(started.elapsed().as_secs_f32());
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let told_after = told_after.expect("a wave that never goes quiet was never told of");
    // (Wide at the top for a busy machine; without the rule it is never.)
    assert!((1.9..8.5).contains(&told_after), "{told_after}");

    // Someone who may only read a wave is told of its news like anyone
    // else.
    root.set_role(ADA, DAN, toskr_store::Role::ReadOnly)
        .unwrap();
    store
        .set_notification_mode(DAN, NotifyMode::Immediately, t1)
        .unwrap();
    Wave::open(&store, &wave_id)
        .unwrap()
        .mark_read(DAN)
        .unwrap();
    root.add_blip(ADA, "For readers too").unwrap();
    assert!(
        tick(&store, now() + 75)
            .iter()
            .any(|mail| mail.to == mailbox(DAN) && mail.body.contains("For readers too"))
    );

    // Having been back is having had the wave open, whether or not
    // anything in it was read: here the message Bob was mailed about is
    // deleted before he looks, so there is nothing for him to mark read.
    let fleeting = Wave::create(&store, "Fleeting", ADA).unwrap();
    let fleeting_id = fleeting.id().to_owned();
    let mut fleeting_root = fleeting.root().unwrap();
    fleeting_root.add_participant(ADA, BOB).unwrap();
    let gone = fleeting_root.add_blip(ADA, "Soon deleted").unwrap();
    let about = |mails: &[Read], title: &str| {
        mails
            .iter()
            .filter(|mail| mail.to == mailbox(BOB) && mail.body.contains(title))
            .count()
    };
    assert_eq!(about(&tick(&store, now() + 75), "Fleeting"), 1);
    fleeting_root.delete_blip(gone, ADA).unwrap();
    fleeting_root.add_blip(ADA, "More, while he waits").unwrap();
    // He has had his mail and not been back: nothing.
    assert_eq!(about(&tick(&store, now() + 150), "Fleeting"), 0);
    // Someone else having it open is not his having been back.
    store.visited(ADA, &fleeting_id).unwrap();
    assert_eq!(about(&tick(&store, now() + 225), "Fleeting"), 0);
    // He opens the wave. There is nothing of the first mail left to read,
    // and he reads nothing; he has still been back, and the news since is
    // his to hear, once.
    store.visited(BOB, &fleeting_id).unwrap();
    let mails = tick(&store, now() + 300);
    assert_eq!(about(&mails, "Fleeting"), 1);
    assert!(
        mails
            .iter()
            .any(|mail| mail.body.contains("More, while he waits"))
    );
    assert!(!mails.iter().any(|mail| mail.body.contains("Soon deleted")));
    fleeting_root.add_blip(ADA, "And more again").unwrap();
    assert_eq!(about(&tick(&store, now() + 375), "Fleeting"), 0);

    // How long news has waited is counted from the news, not from what
    // was there before it and has been read: here Bob has read a wave's
    // first message, and seconds later a second is begun. The longest
    // wait has not passed for it, though it has for the first. (Real
    // time again.)
    // Read as the web client marks it, one message at a time, and as a
    // whole wave at once.
    let mut read_before = Vec::new();
    for (title, one_at_a_time) in [("Read message by message", true), ("Read whole", false)] {
        let wave = Wave::create(&store, title, ADA).unwrap();
        let mut wave_root = wave.root().unwrap();
        wave_root.add_participant(ADA, BOB).unwrap();
        let first = wave_root.add_blip(ADA, "Read by Bob").unwrap();
        let reader = Wave::open(&store, wave.id()).unwrap();
        if one_at_a_time {
            reader.mark_blip_read(BOB, "conv+root", first).unwrap();
        } else {
            reader.mark_read(BOB).unwrap();
        }
        read_before.push((title, wave_root));
    }
    std::thread::sleep(std::time::Duration::from_secs(3));
    for (_, wave_root) in &mut read_before {
        wave_root.add_blip(ADA, "Begun just now").unwrap();
    }
    let patient = Timing {
        settle: 10_000,
        max_wait: 3,
        ..Timing::default()
    };
    let due_at = |at: i64| -> Vec<String> {
        let mut titles: Vec<String> = due_notices(&store, at, &patient, &nobody_has_anything_open)
            .unwrap()
            .into_iter()
            .filter(|notice| notice.address == BOB)
            .flat_map(|notice| notice.waves)
            .map(|wave| wave.title)
            .filter(|title| title.starts_with("Read "))
            .collect();
        titles.sort();
        titles
    };
    let at = now();
    assert_eq!(due_at(at), Vec::<String>::new());
    assert_eq!(due_at(at + 4), ["Read message by message", "Read whole"]);
}

#[test]
fn own_and_open_changes_are_not_notified() {
    let store = store();
    let t0 = now();
    let wave = Wave::create(&store, "Shared", ADA).unwrap();
    let wave_id = wave.id().to_owned();
    let mut root = wave.root().unwrap();
    root.add_participant(ADA, BOB).unwrap();
    root.add_participant(ADA, CAT).unwrap();
    for address in [ADA, BOB] {
        store
            .set_notification_mode(address, NotifyMode::Immediately, t0)
            .unwrap();
        store
            .set_notification_email(address, Some(&mailbox(address)))
            .unwrap();
    }
    store
        .set_notification_mode(CAT, NotifyMode::Hourly, t0)
        .unwrap();
    store
        .set_notification_email(CAT, Some(&mailbox(CAT)))
        .unwrap();

    // Bob writes. Ada is told. Bob is not told about his own change.
    let bobs = root.add_blip(BOB, "Bob's own words").unwrap();
    let mails = tick(&store, t0 + 75);
    assert_eq!(recipients(&mails), [mailbox(ADA)]);
    assert_eq!(mails[0].subject, "Shared: Bob wrote");
    // However long passes, and whatever else he does to it himself.
    root.edit_blip(bobs, BOB, 0, 0, "Edited: ").unwrap();
    root.reply(bobs, BOB, "And a reply to myself").unwrap();
    assert!(tick(&store, t0 + 200).is_empty());
    assert!(tick(&store, t0 + 30 * 60).is_empty());

    // Ada answers. Bob is told about what she wrote, and the mail quotes
    // her words only, not his own.
    Wave::open(&store, &wave_id)
        .unwrap()
        .mark_read(ADA)
        .unwrap();
    root.reply(bobs, ADA, "Ada's answer").unwrap();
    let mails = tick(&store, t0 + 40 * 60);
    assert_eq!(recipients(&mails), [mailbox(BOB)]);
    assert_eq!(mails[0].subject, "Shared: Ada wrote");
    assert!(mails[0].body.contains("  Ada: Ada's answer\n"));
    assert!(!mails[0].body.contains("Bob's own words"));
    assert!(!mails[0].body.contains("reply to myself"));
    // The hourly mail likewise never tells its reader of their own
    // changes: Cat writes, and an hour on is told of Ada's and Bob's
    // messages and not of hers.
    root.add_blip(CAT, "Cat's own note").unwrap();
    let mails = tick(&store, t0 + HOUR);
    // (Ada has been back since her mail, so she is told of Cat's note at
    // once. Bob has had his one mail and not been back.)
    assert_eq!(recipients(&mails), [mailbox(ADA), mailbox(CAT)]);
    assert_eq!(mails[0].subject, "Shared: Cat wrote");
    assert!(mails[0].body.contains("  Cat: Cat's own note\n"));
    assert!(!mails[0].body.contains("Ada's answer"));
    assert!(mails[1].body.contains("Ada's answer"));
    assert!(mails[1].body.contains("Bob's own words"));
    assert!(!mails[1].body.contains("Cat's own note"));

    // A wave someone has open is not mailed about. Everyone catches up
    // first.
    for address in [ADA, BOB, CAT] {
        Wave::open(&store, &wave_id)
            .unwrap()
            .mark_read(address)
            .unwrap();
    }
    let other = Wave::create(&store, "Elsewhere", ADA).unwrap();
    let other_id = other.id().to_owned();
    let mut other_root = other.root().unwrap();
    other_root.add_participant(ADA, BOB).unwrap();
    // Ada writes in both waves. Bob has the first open, not the second.
    root.add_blip(ADA, "Written while Bob watches").unwrap();
    other_root.add_blip(ADA, "Written elsewhere").unwrap();
    let bob_has_shared_open = |address: &str, wave: &str| address == BOB && wave == wave_id;
    let t1 = t0 + 2 * HOUR;
    let mails = tick_with(&store, t1, &bob_has_shared_open);
    // Bob is told about the wave he does not have open, and only that
    // one; Cat, who has nothing open, gets her hourly mail about the
    // first.
    assert_eq!(recipients(&mails), [mailbox(BOB), mailbox(CAT)]);
    assert_eq!(mails[0].subject, "Elsewhere: Ada wrote");
    assert!(mails[0].body.contains("Written elsewhere"));
    assert!(!mails[0].body.contains("Written while Bob watches"));
    assert!(!mails[0].body.contains("Shared"));
    // For as long as he has it open, nothing, however long.
    assert!(tick_with(&store, t1 + 600, &bob_has_shared_open).is_empty());
    assert!(tick_with(&store, t1 + 50 * 60, &bob_has_shared_open).is_empty());
    // Having one wave open says nothing about another participant, or
    // another wave: with someone else's wave open, the rule does not
    // apply.
    let ada_has_it_open = |address: &str, wave: &str| address == ADA && wave == wave_id;
    assert_eq!(
        due_notices(&store, t1 + 50 * 60, &Timing::default(), &ada_has_it_open)
            .unwrap()
            .iter()
            .map(|notice| notice.address.as_str())
            .collect::<Vec<_>>(),
        [BOB]
    );
    // If he read it while it was open, there is nothing to tell him when
    // he closes it.
    Wave::open(&store, &wave_id)
        .unwrap()
        .mark_read(BOB)
        .unwrap();
    assert!(tick(&store, t1 + 55 * 60).is_empty());
    // If he closes it without having read what came in, he is told then.
    root.add_blip(ADA, "Written just before Bob left").unwrap();
    assert!(tick_with(&store, t1 + 56 * 60, &bob_has_shared_open).is_empty());
    let mails = tick(&store, t1 + 57 * 60);
    assert_eq!(recipients(&mails), [mailbox(BOB)]);
    assert!(mails[0].body.contains("Written just before Bob left"));
    // The hourly mail respects an open wave in the same way.
    let cat_has_it_open = |address: &str, wave: &str| address == CAT && wave == wave_id;
    assert!(tick_with(&store, t1 + HOUR, &cat_has_it_open).is_empty());
    assert_eq!(recipients(&tick(&store, t1 + HOUR + 1)), [mailbox(CAT)]);

    // Nobody is told about what they may not read. A conversation of
    // Ada's alone within the wave: Bob and Cat take part in the wave and
    // hear nothing of it.
    for address in [BOB, CAT] {
        Wave::open(&store, &wave_id)
            .unwrap()
            .mark_read(address)
            .unwrap();
    }
    let mut private = Wave::open(&store, &wave_id)
        .unwrap()
        .new_conversation(ADA)
        .unwrap();
    private.add_blip(ADA, "A surprise for Bob").unwrap();
    assert!(tick(&store, t1 + 3 * HOUR).is_empty());
    // A change of one's own to a message one has been told of, and has
    // still not read, is not news either.
    let draft = root.add_blip(ADA, "A draft by Ada").unwrap();
    let mails = tick(&store, t1 + 4 * HOUR);
    assert!(recipients(&mails).contains(&mailbox(CAT).as_str()));
    root.edit_blip(draft, CAT, 0, 0, "Cat adds: ").unwrap();
    // (It is news to Ada, and to nobody else.)
    assert_eq!(recipients(&tick(&store, t1 + 6 * HOUR)), [mailbox(ADA)]);
    // Someone removed from a wave is told nothing more about it.
    root.remove_participant(ADA, BOB).unwrap();
    root.add_blip(ADA, "After Bob left the wave").unwrap();
    let mails = tick(&store, t1 + 8 * HOUR);
    assert_eq!(recipients(&mails), [mailbox(CAT)]);
    assert!(!mails[0].body.contains("surprise"));
    let _ = other_id;
}

/// The public keys a verifier would find in DNS, by the name they are
/// published under.
struct Published(Mutex<HashMap<Box<str>, Txt>>);

impl Published {
    fn new(name: &str, record: &str) -> Self {
        let key = DomainKey::parse(record.as_bytes()).unwrap();
        let mut map = HashMap::new();
        map.insert(
            name.to_fqdn().into_owned().into_boxed_str(),
            Txt::DomainKey(Arc::new(key)),
        );
        Self(Mutex::new(map))
    }
}

impl ResolverCache<Box<str>, Txt> for Published {
    fn get<Q>(&self, key: &Q) -> Option<Txt>
    where
        Box<str>: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.0.lock().unwrap().get(key).cloned()
    }

    fn remove<Q>(&self, key: &Q) -> Option<Txt>
    where
        Box<str>: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.0.lock().unwrap().remove(key)
    }

    fn insert(&self, key: Box<str>, value: Txt, _: std::time::Instant) {
        self.0.lock().unwrap().insert(key, value);
    }
}

/// Whether a message's DKIM signature verifies against a published key.
async fn verifies(message: &[u8], name: &str, record: &str) -> bool {
    verdict(message, name, record).await == "pass"
}

/// What the `mail-auth` crate's verifier, an implementation that shares no
/// code with the signer, says of a message's DKIM signature against a
/// published key: `pass`, `fail` when the signature or the body's hash
/// does not match, or how else it could not be checked.
async fn verdict(message: &[u8], name: &str, record: &str) -> String {
    let verifier = MessageAuthenticator::new_cloudflare().unwrap();
    let published = Published::new(name, record);
    let parsed = AuthenticatedMessage::parse(message).unwrap();
    let results = verifier
        .verify_dkim(Parameters::new(&parsed).with_txt_cache(&published))
        .await;
    assert_eq!(results.len(), 1, "one signature: {results:?}");
    match results[0].result() {
        DkimResult::Pass => "pass".to_owned(),
        DkimResult::Fail(_) | DkimResult::Neutral(_) => "fail".to_owned(),
        other => format!("{other:?}"),
    }
}

/// A notice with awkward content, for the mail to carry.
fn awkward_mail(store: &Store, at: i64) -> QueuedMail {
    // The title starts with a dot, so that a line of the mail does: mail
    // on the wire doubles such a dot, and what arrives must have it once.
    let wave = Wave::create(store, ".Café plans – 東京 trip: who's in?", ADA).unwrap();
    let mut root = wave.root().unwrap();
    root.add_participant(ADA, BOB).unwrap();
    store
        .set_notification_mode(BOB, NotifyMode::Immediately, at)
        .unwrap();
    store
        .set_notification_email(BOB, Some(&mailbox(BOB)))
        .unwrap();
    root.add_blip(
        ADA,
        "Line one, with trailing spaces   \n.A line that starts with a dot\n\nÅngström — “quotes” \
         and a very long line that goes on and on and on and on and on and on and on and on and \
         on and on and on, past where mail likes its lines to end.\nFrom the start of a line\n",
    )
    .unwrap();
    root.add_blip(ADA, "").unwrap();
    assert_eq!(
        notify(
            store,
            &config(),
            at + 75,
            &Timing::default(),
            &nobody_has_anything_open
        )
        .unwrap(),
        1
    );
    store.due_mail(i64::MAX, 10).unwrap().remove(0)
}

#[tokio::test]
async fn message_is_dkim_signed_and_the_signature_verifies() {
    let store = store();
    let mail = awkward_mail(&store, now());
    let message = mail.message.clone();
    let text = String::from_utf8_lossy(&message).into_owned();
    let key = config().key;

    // The public half, as it would be published, is the key that openssl
    // derives from the same private key.
    assert_eq!(key.dns_name(), "toskr._domainkey.example.org");
    assert_eq!(
        key.dns_record(),
        format!("v=DKIM1; k=rsa; p={}", PUBLIC.trim())
    );
    let record = key.dns_record();

    // The mail carries one signature, first, for this domain and selector,
    // over the headers a reader sees.
    assert!(text.starts_with(
        "DKIM-Signature: v=1; a=rsa-sha256; c=relaxed/relaxed; d=example.org; s=toskr;"
    ));
    assert_eq!(text.matches("DKIM-Signature:").count(), 1);
    let signed_headers = text
        .split("h=")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    for name in [
        "From:From",
        "To:To",
        "Subject:Subject",
        "Reply-To",
        "Date",
        "Message-ID",
        "Auto-Submitted",
    ] {
        assert!(signed_headers.contains(name), "{name} in {signed_headers}");
    }
    // It is mail as mail must be: lines end CRLF, none too long, and
    // nothing but ASCII on the wire.
    assert!(
        text.split("\r\n")
            .all(|line| line.len() <= 998 && !line.contains('\n'))
    );
    assert!(message.is_ascii());
    assert!(text.contains("\r\nAuto-Submitted: auto-generated\r\n"));

    // An independent verifier, given the published key, passes it.
    assert!(verifies(&message, &key.dns_name(), &record).await);

    // And what it protects is what the reader gets: the awkward title and
    // text arrive whole.
    let read = read(&mail);
    assert_eq!(
        read.subject,
        ".Café plans – 東京 trip: who's in?: Ada wrote"
    );
    assert!(
        read.body
            .starts_with(".Café plans – 東京 trip: who's in?\n")
    );
    assert!(text.contains("\r\n.Caf=C3=A9 plans"));
    assert!(read.body.contains(
        "Ada: Line one, with trailing spaces .A line that starts with a dot Ångström — “quotes”"
    ));
    assert!(read.body.contains("  Ada changed a message.\n"));

    // Changed on the way, it no longer verifies: the body, a signed
    // header, or a second From slipped in front.
    let changed = |from: &str, to: &str| {
        assert!(text.contains(from), "{from}");
        text.replacen(from, to, 1).into_bytes()
    };
    for tampered in [
        changed("Ada changed a message", "Ada deleted everything"),
        changed("\r\nSubject: ", "\r\nSubject: URGENT "),
        changed("\r\nTo: ", "\r\nTo: someone-else@example.net, "),
        changed("\r\nFrom: ", "\r\nFrom: Boss <boss@example.org>\r\nFrom: "),
        changed("auto-generated", "no"),
        // A header added where there was none, or a second of one there
        // was, which a reader's program might show in place of the first.
        changed(
            "\r\nSubject: ",
            "\r\nReply-To: someone-else@example.net\r\nSubject: ",
        ),
        changed("\r\nSubject: ", "\r\nSubject: Pay now\r\nSubject: "),
        changed("\r\nTo: ", "\r\nTo: second@example.net\r\nTo: "),
    ] {
        assert_eq!(verdict(&tampered, &key.dns_name(), &record).await, "fail");
    }
    // White space changed on the way, as relays do, does not break it.
    let rewrapped = changed(
        "\r\nAuto-Submitted: auto-generated\r\n",
        "\r\nAuto-Submitted:   auto-generated  \r\n",
    );
    assert!(verifies(&rewrapped, &key.dns_name(), &record).await);

    // Against another key published under the same name, it fails.
    let other = DkimKey::from_pem(KEY_PKCS1, DOMAIN, "toskr").unwrap();
    assert_ne!(other.dns_record(), record);
    assert_eq!(
        verdict(&message, &key.dns_name(), &other.dns_record()).await,
        "fail"
    );
    // That other key, in the older form openssl writes, signs mail that
    // verifies against its own public half.
    let plain = b"From: a@example.org\r\nTo: b@example.net\r\nSubject: Hi\r\n\r\nHello.\r\n";
    let signed = other.sign(plain, 1_800_000_000).unwrap();
    assert!(signed.ends_with(plain));
    assert!(verifies(&signed, &other.dns_name(), &other.dns_record()).await);
    // A message with no body, or all headers, can be signed too.
    for odd in [
        &b"From: a@example.org\r\nSubject: empty\r\n\r\n"[..],
        &b"From: a@example.org\r\nSubject: headers only\r\n"[..],
        &b"From: a@example.org\r\nSubject: folded\r\n header\r\n\r\ntext \t \r\n\r\n\r\n"[..],
    ] {
        let signed = key.sign(odd, 1_800_000_000).unwrap();
        assert!(verifies(&signed, &key.dns_name(), &record).await, "{odd:?}");
    }

    // What cannot be signed or is not a key is refused, by name.
    assert_eq!(
        key.sign(b"To: b@example.net\r\n\r\nNo From.\r\n", 0),
        Err(DkimError::BadMessage("it has no From header"))
    );
    assert!(matches!(
        key.sign(b"From: a@example.org", 0),
        Err(DkimError::BadMessage(_))
    ));
    // Line ends that are not CRLF are not line ends to a verifier.
    for bare in [
        &b"From: a@example.org\nSubject: x\n\nbody\n"[..],
        &b"From: a@example.org\r\n\r\nbody\nmore\r\n"[..],
        &b"From: a@example.org\r\n\r\nbody\rmore\r\n"[..],
    ] {
        assert_eq!(
            key.sign(bare, 0),
            Err(DkimError::BadMessage("its lines do not all end CRLF"))
        );
    }
    for (domain, selector) in [
        ("example.org; x=y", "toskr"),
        (DOMAIN, "to skr"),
        (DOMAIN, "a:b"),
        ("", "toskr"),
    ] {
        assert!(matches!(
            DkimKey::from_pem(KEY, domain, selector),
            Err(DkimError::BadKey(_))
        ));
    }
    assert!(matches!(
        DkimKey::from_pem("not a key", DOMAIN, "toskr"),
        Err(DkimError::NotPem)
    ));
    assert!(matches!(
        DkimKey::from_pem(
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
            DOMAIN,
            "toskr"
        ),
        Err(DkimError::BadKey(_))
    ));
    assert!(matches!(
        DkimKey::from_pem(KEY, DOMAIN, "bad.selector"),
        Err(DkimError::BadKey(_))
    ));
    // The key is never printed.
    let shown = format!("{:?}", config());
    assert!(shown.contains("toskr") && !shown.contains("PRIVATE") && shown.len() < 400);

    // The composer and the agent make the same kind of mail: one composed
    // directly verifies too.
    let notices = {
        store
            .set_notification_mode(BOB, NotifyMode::Hourly, 0)
            .unwrap();
        Wavelet::open(&store, &store.waves_of(BOB).unwrap()[0].id, ROOT_WAVELET)
            .unwrap()
            .add_blip(ADA, "One more")
            .unwrap();
        due_notices(
            &store,
            now() + 100,
            &Timing::default(),
            &nobody_has_anything_open,
        )
        .unwrap()
    };
    assert_eq!(notices.len(), 1);
    let composed = compose(&config(), &notices[0], now()).unwrap();
    assert!(verifies(&composed, &key.dns_name(), &record).await);
}

/// What a relay is to say to the message it is given.
#[derive(Clone, Copy)]
enum Answer {
    Accept,
    RefuseRecipient,
    Busy,
    /// Refuses everyone at the door: says 554 in place of a greeting.
    RefuseAtTheDoor,
    /// Refuses the sender, as a relay that wants a password does.
    RefuseSender,
    /// Takes the envelope and refuses the message itself.
    RefuseMessage,
    /// Accepts the connection and says nothing.
    Silent,
    /// Takes the message, and then does not answer the goodbye.
    AcceptAndHang,
}

/// A relay that speaks enough SMTP to be handed one message, and keeps
/// what it was given: the envelope and the message as it arrived.
async fn relay(answer: Answer) -> (u16, tokio::task::JoinHandle<(String, String, Vec<u8>)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (reading, mut writing) = stream.into_split();
        let mut lines = BufReader::new(reading);
        let (mut from, mut to, mut data) = (String::new(), String::new(), Vec::new());
        match answer {
            Answer::Silent => {
                // Holds the connection open without a word.
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                return (from, to, data);
            }
            Answer::RefuseAtTheDoor => {
                let _ = writing.write_all(b"554 5.7.1 not you\r\n").await;
            }
            _ => writing
                .write_all(b"220 relay.test ESMTP\r\n")
                .await
                .unwrap(),
        }
        let mut line = String::new();
        loop {
            line.clear();
            if lines.read_line(&mut line).await.unwrap() == 0 {
                break;
            }
            let upper = line.to_ascii_uppercase();
            let reply: &[u8] = if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                b"250-relay.test\r\n250 8BITMIME\r\n"
            } else if upper.starts_with("MAIL FROM:") {
                from = line[10..].trim().to_owned();
                match answer {
                    Answer::RefuseSender => b"530 5.7.0 authentication required\r\n",
                    _ => b"250 2.1.0 ok\r\n",
                }
            } else if upper.starts_with("RCPT TO:") {
                to = line[8..].trim().to_owned();
                match answer {
                    Answer::RefuseRecipient => b"550 5.1.1 no such user here\r\n",
                    _ => b"250 2.1.5 ok\r\n",
                }
            } else if upper.starts_with("DATA") {
                writing.write_all(b"354 go ahead\r\n").await.unwrap();
                let mut raw = Vec::new();
                loop {
                    let mut chunk = Vec::new();
                    if lines.read_until(b'\n', &mut chunk).await.unwrap() == 0 {
                        break;
                    }
                    if chunk == b".\r\n" {
                        break;
                    }
                    // A leading dot was doubled for the wire.
                    let unstuffed = chunk.strip_prefix(b".").unwrap_or(&chunk);
                    raw.extend_from_slice(unstuffed);
                }
                data = raw;
                match answer {
                    Answer::Busy => b"451 4.3.0 try again later\r\n",
                    Answer::RefuseMessage => b"554 5.6.0 message refused\r\n",
                    _ => b"250 2.0.0 queued\r\n",
                }
            } else if upper.starts_with("QUIT") && matches!(answer, Answer::AcceptAndHang) {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                break;
            } else if upper.starts_with("QUIT") {
                writing.write_all(b"221 bye\r\n").await.unwrap();
                break;
            } else if upper.starts_with("RSET") {
                b"250 ok\r\n"
            } else {
                b"502 not implemented\r\n"
            };
            writing.write_all(reply).await.unwrap();
        }
        (from, to, data)
    });
    (port, task)
}

fn smtp(port: u16) -> SmtpRelay {
    SmtpRelay::new(
        Relay::parse(&format!("smtp://127.0.0.1:{port}")).unwrap(),
        "toskr.test",
    )
}

#[tokio::test]
async fn queued_mail_is_handed_to_a_relay_whole_and_what_happens_is_recorded() {
    let store = store();
    let t0 = now();
    let mail = awkward_mail(&store, t0);
    let key = config().key;
    assert_eq!(store.mail_counts().unwrap().waiting, 1);

    // A relay that is busy: the mail stays queued, to be tried again
    // after a wait, with the relay's words kept.
    let (port, served) = relay(Answer::Busy).await;
    let outcome = smtp(port).send(&mail).await;
    let err = outcome.clone().unwrap_err();
    assert!(!err.permanent, "{err:?}");
    assert!(
        err.reason.contains("451") || err.reason.contains("try again"),
        "{err:?}"
    );
    served.await.unwrap();
    record_outcome(&store, &mail, &outcome, t0 + 100).unwrap();
    assert_eq!(store.mail_counts().unwrap().waiting, 1);
    assert!(store.mail_error(mail.id).unwrap().is_some());
    // Not before the wait is over, and then again.
    assert!(store.due_mail(t0 + 100 + 59, 10).unwrap().is_empty());
    let again = store.due_mail(t0 + 100 + 60, 10).unwrap();
    assert_eq!(again.len(), 1);
    assert_eq!((again[0].id, again[0].attempts), (mail.id, 1));
    assert_eq!(again[0].message, mail.message);

    // A relay that is not there at all is the same: try later.
    let outcome = smtp(1).send(&again[0]).await;
    assert!(!outcome.clone().unwrap_err().permanent);
    record_outcome(&store, &again[0], &outcome, t0 + 200).unwrap();
    let again = store.due_mail(t0 + 200 + 5 * 60, 10).unwrap();
    assert_eq!(again[0].attempts, 2);
    assert!(
        store
            .due_mail(t0 + 200 + 5 * 60 - 1, 10)
            .unwrap()
            .is_empty()
    );

    // A relay that takes it: what arrives is the message as it was
    // queued, byte for byte, addressed as it should be, and it still
    // verifies after the journey.
    let (port, served) = relay(Answer::Accept).await;
    let outcome = smtp(port).send(&again[0]).await;
    assert_eq!(outcome, Ok(()));
    let (from, to, arrived) = served.await.unwrap();
    assert!(from.starts_with("<notifications@example.org>"), "{from}");
    assert!(to.starts_with(&format!("<{}>", mailbox(BOB))), "{to}");
    assert_eq!(
        String::from_utf8_lossy(&arrived),
        String::from_utf8_lossy(&mail.message)
    );
    assert!(verifies(&arrived, &key.dns_name(), &key.dns_record()).await);
    record_outcome(&store, &again[0], &outcome, t0 + 900).unwrap();
    let counts = store.mail_counts().unwrap();
    assert_eq!((counts.waiting, counts.sent, counts.failed), (0, 1, 0));
    // It is not sent twice, and its content is not kept once sent.
    assert!(store.due_mail(i64::MAX, 10).unwrap().is_empty());
    assert_eq!(store.mail_error(mail.id).unwrap(), None);

    // A relay that refuses the recipient outright: given up at once, not
    // tried again.
    let id = store
        .enqueue_mail(
            "notifications@example.org",
            "gone@mail.example.net",
            &mail.message,
            t0,
        )
        .unwrap();
    let refused = store.due_mail(t0, 10).unwrap().remove(0);
    assert_eq!(refused.id, id);
    let (port, served) = relay(Answer::RefuseRecipient).await;
    let outcome = smtp(port).send(&refused).await;
    let err = outcome.clone().unwrap_err();
    assert!(err.permanent, "{err:?}");
    served.await.unwrap();
    record_outcome(&store, &refused, &outcome, t0 + 10).unwrap();
    let counts = store.mail_counts().unwrap();
    assert_eq!((counts.waiting, counts.sent, counts.failed), (0, 1, 1));
    assert!(store.due_mail(i64::MAX, 10).unwrap().is_empty());
    assert!(store.mail_error(id).unwrap().unwrap().contains("550"));

    // A refusal means "not this mail" only when it is said of the
    // recipient or of the message. Said earlier, at the door or of the
    // sender, it is about this server and how it is set up, such as a
    // password not yet given: the mail is kept and tried again, so that a
    // mistake in setting up does not throw the queue away.
    for (answer, permanent) in [
        (Answer::RefuseAtTheDoor, false),
        (Answer::RefuseSender, false),
        (Answer::RefuseMessage, true),
    ] {
        let (port, served) = relay(answer).await;
        let err = smtp(port).send(&mail).await.unwrap_err();
        assert_eq!(err.permanent, permanent, "{err:?}");
        assert!(
            err.reason.contains("55") || err.reason.contains("530"),
            "{err:?}"
        );
        served.abort();
    }
    // A relay that takes the connection and then says nothing does not
    // hold up the mail behind it: the attempt ends, to be tried again.
    let (port, served) = relay(Answer::Silent).await;
    let began = std::time::Instant::now();
    let err = smtp(port)
        .with_time_limit(std::time::Duration::from_millis(700))
        .send(&mail)
        .await
        .unwrap_err();
    assert!(
        !err.permanent && err.reason.contains("did not finish"),
        "{err:?}"
    );
    assert!(began.elapsed() < std::time::Duration::from_secs(5));
    served.abort();

    // A relay that has taken the message and then goes quiet has still
    // taken it: that is success, not a reason to send it again.
    let (port, served) = relay(Answer::AcceptAndHang).await;
    let began = std::time::Instant::now();
    smtp(port)
        .with_time_limit(std::time::Duration::from_millis(1500))
        .send(&mail)
        .await
        .unwrap();
    assert!(began.elapsed() < std::time::Duration::from_secs(5));
    served.abort();

    // A mail that keeps failing is tried a limited number of times, at
    // growing intervals, and then given up.
    let id = store
        .enqueue_mail(
            "notifications@example.org",
            "slow@mail.example.net",
            b"x",
            t0,
        )
        .unwrap();
    let busy = Err(toskr_mail::SendError {
        permanent: false,
        reason: "451 busy".to_owned(),
    });
    let mut at = t0;
    let mut tries = 0;
    while let Some(mail) = store.due_mail(at, 10).unwrap().pop() {
        assert_eq!(mail.id, id);
        tries += 1;
        record_outcome(&store, &mail, &busy, at).unwrap();
        match retry_delay(tries) {
            Some(wait) => {
                assert!(store.due_mail(at + wait - 1, 10).unwrap().is_empty());
                at += wait;
            }
            None => break,
        }
    }
    assert_eq!(tries, MAX_ATTEMPTS);
    assert!(store.due_mail(i64::MAX, 10).unwrap().is_empty());
    assert_eq!(store.mail_counts().unwrap().failed, 2);
}

#[test]
fn one_wave_that_cannot_be_read_does_not_stop_the_rest_being_told() {
    // A store in a file, so that one wave's log can be damaged by hand in
    // a way the store's own code never would.
    let path = std::env::temp_dir().join(format!(
        "toskr-mail-test-{}-{}.sqlite",
        std::process::id(),
        now()
    ));
    let cleanup = |path: &std::path::Path| {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(Store::search_index_path(path));
    };
    cleanup(&path);
    let store = Store::open(&path, DOMAIN).unwrap();
    for (address, name) in [(ADA, "Ada"), (BOB, "Bob"), (CAT, "Cat")] {
        store
            .create_account(address, name, "correct horse")
            .unwrap();
    }
    let mut ids = Vec::new();
    for title in ["Sound", "Damaged"] {
        let wave = Wave::create(&store, title, ADA).unwrap();
        let mut root = wave.root().unwrap();
        root.add_participant(ADA, BOB).unwrap();
        root.add_participant(ADA, CAT).unwrap();
        root.add_blip(ADA, &format!("News in {title}")).unwrap();
        ids.push(wave.id().to_owned());
    }
    let t0 = now();
    for address in [BOB, CAT] {
        store
            .set_notification_mode(address, NotifyMode::Immediately, t0)
            .unwrap();
        store
            .set_notification_email(address, Some(&mailbox(address)))
            .unwrap();
    }
    {
        let damage = rusqlite::Connection::open(&path).unwrap();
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
                [&ids[1]],
            )
            .unwrap();
        assert!(changed > 0);
    }
    // The round reports the failure, and has still made the mail it could:
    // one each for Bob and Cat, about the wave that can be read.
    let made = notify(
        &store,
        &config(),
        t0 + 75,
        &Timing::default(),
        &nobody_has_anything_open,
    );
    assert!(made.is_err());
    let queued = store.due_mail(i64::MAX, 10).unwrap();
    assert_eq!(queued.len(), 2);
    for mail in &queued {
        let read = read(mail);
        assert!(read.body.contains("News in Sound"), "{}", read.body);
        assert!(!read.body.contains("Damaged"));
    }
    // And does not make it again at the next round.
    let _ = notify(
        &store,
        &config(),
        t0 + 150,
        &Timing::default(),
        &nobody_has_anything_open,
    );
    assert_eq!(store.due_mail(i64::MAX, 10).unwrap().len(), 2);
    drop(store);
    cleanup(&path);
}

#[test]
fn mail_to_one_recipient_is_limited() {
    const LIMIT: u32 = 3;
    let store = store();
    let t0 = now();
    let shared = "shared@mail.example.net";
    let other = "other@mail.example.net";
    let queue = |to: &str, count: usize, at: i64| {
        for _ in 0..count {
            store
                .enqueue_mail("notifications@example.org", to, b"news", at)
                .unwrap();
        }
    };
    // One round of the agent, with a relay that takes everything: how many
    // mails went to each of the two.
    let round = |at: i64, room: usize| {
        let sending = mail_to_send(&store, at, room, LIMIT).unwrap();
        for mail in &sending {
            assert_eq!(mail.message, b"news");
            record_outcome(&store, mail, &Ok(()), at).unwrap();
        }
        let to = |who: &str| sending.iter().filter(|mail| mail.recipient == who).count();
        (to(shared), to(other))
    };

    // Three go to one recipient; the rest do not, and are counted. They do
    // not stand in the way of someone else's mail behind them, even in a
    // round with room for few.
    queue(shared, 8, t0);
    queue(other, 1, t0);
    assert_eq!(round(t0, 4), (3, 1));
    let counts = store.mail_counts().unwrap();
    assert_eq!((counts.sent, counts.withheld), (4, 5));
    assert_eq!((counts.waiting, counts.failed), (0, 0));

    // More on the same day is withheld too, and what was withheld does not
    // go out later.
    queue(shared, 1, t0 + HOUR);
    assert_eq!(round(t0 + HOUR, 20), (0, 0));
    assert_eq!(round(t0 + DAY - 1, 20), (0, 0));
    assert_eq!(store.mail_counts().unwrap().withheld, 6);

    // A day after the first ones, there is room again.
    queue(shared, 1, t0 + DAY);
    assert_eq!(round(t0 + DAY, 20), (1, 0));

    // Mail that waited out a relay's absence, made over several days, is
    // still held to one day's worth when the relay is back.
    let away = Err(SendError {
        permanent: false,
        reason: "out of reach".to_owned(),
    });
    let t1 = t0 + 10 * DAY;
    queue(other, 2, t1);
    for mail in mail_to_send(&store, t1, 20, LIMIT).unwrap() {
        record_outcome(&store, &mail, &away, t1).unwrap();
    }
    queue(other, 2, t1 + DAY);
    assert_eq!(round(t1 + DAY, 20), (0, 3));
    assert_eq!(store.mail_counts().unwrap().withheld, 7);
}

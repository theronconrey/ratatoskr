// Runs the web client's model and connection code under Node against a
// real server, as two participants, and prints what the client ends up
// holding as JSON. The Rust test that starts this compares it with what the
// server's own model reads from the store, so the two implementations of
// the conversation's rules are held together.
//
// Usage: node conformance.mjs ws://HOST:PORT/ws ADA BOB PASSWORD LONG
//
// LONG is the id of a wave both take part in whose history is longer than
// one `history` answer carries.

import { readFileSync } from "node:fs";
import { Conversation, changedSpan, loadEngine } from "../web/model.js";
import { Connection, ServerError, Session } from "../web/net.js";

const [url, ADA, BOB, PASSWORD, LONG] = process.argv.slice(2);
const ROOT = "conv+root";

function check(condition, what) {
  if (!condition) throw new Error(`check failed: ${what}`);
}

async function until(condition, what) {
  const deadline = Date.now() + 10000;
  while (!condition()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

function same(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

// A signed-in client with the wave's main conversation open.
class Client {
  static async signIn(address) {
    const client = new Client();
    client.address = address;
    client.connection = new Connection(url);
    await client.connection.connect();
    const answer = await client.connection.authenticate(address, PASSWORD);
    check(answer.address === address, "signed in as the right account");
    client.presence = [];
    client.connection.onPresence = (presence) => client.presence.push(presence);
    client.connection.onUpdate = (update) => {
      const session = update.wavelet === ROOT ? client.root : client.own;
      const touched = session.receive(update);
      if (update.wavelet === ROOT) client.touched.push(...touched);
    };
    client.touched = [];
    return client;
  }

  async open(wave) {
    const make = () => new Conversation();
    this.wave = wave;
    this.root = await Session.open(this.connection, wave, ROOT, make, this.address);
    this.own = await Session.open(this.connection, wave, `user+${this.address}`, make, this.address);
  }

  get doc() {
    return this.root.conversation;
  }
}

// The number of characters before a UTF-16 offset, which is how the server
// counts positions.
function characters(text, offset) {
  return [...text.slice(0, offset)].length;
}

// The conversation as plain data, in reading order.
function describe(conversation) {
  const blips = conversation.allBlips().map((id) => {
    const blip = conversation.blip(id);
    return {
      id,
      thread: blip.thread,
      parent: blip.parent,
      author: blip.author,
      text: blip.text,
      spans: blip.spans,
      deleted: blip.deleted,
      threads: conversation.threads(id).map((thread) => ({
        id: thread.id,
        anchor: thread.anchor === null ? null : characters(blip.text, thread.anchor),
        blips: thread.blips,
      })),
    };
  });
  return { root: conversation.blipsIn(null).map((blip) => blip.id), blips };
}

await loadEngine(readFileSync(new URL("../web/vendor/loro/loro_wasm_bg.wasm", import.meta.url)));

const ada = await Client.signIn(ADA);
const bob = await Client.signIn(BOB);

// Ada starts a wave, adds Bob, and both open it.
const created = await ada.connection.createWave("Trip plan");
const wave = created.wave;
const members = await ada.connection.addParticipant(wave, ROOT, BOB);
check(same(members.participants.map((p) => p.address), [ADA, BOB]), "Bob was added");
await ada.open(wave);
await bob.open(wave);
check(bob.root.role === "full" && bob.root.participants.length === 2, "Bob opened it");
const level = async (what) => {
  await until(() => same(ada.doc.content(), bob.doc.content()), what);
};

// Ada writes two blips. The text has a character outside the basic plane,
// which the browser and the server count differently.
const first = ada.doc.addBlip("Hello 😀 brave world");
const second = ada.doc.addBlip("Nobody answers this");
check((await ada.root.push()).logged === true, "Ada's blips were logged");
await level("Bob to receive Ada's blips");
check(bob.doc.blip(first).text === "Hello 😀 brave world", "Bob reads the first blip");
check(bob.doc.blip(first).author === null, "the author is unknown until the writer is learnt");
// Opening again is how a client learns who owns a writer that first wrote
// after it opened.
await bob.root.refresh();
check(bob.doc.blip(first).author === ADA, "the author is known after asking again");
check(same(bob.touched.sort(), [first, second].sort()), "the update touched both blips");

// Bob replies, continues his reply's thread, replies inline, formats and
// edits, all in one update.
const reply = bob.doc.reply(first, "Sounds good");
const thread = bob.doc.blip(reply).thread;
const more = bob.doc.continueThread(thread, "Doesn't it");
const at = "Hello 😀".length;
const inline = bob.doc.replyInline(first, at, "which world?");
bob.doc.formatBlip(first, at + 1, at + 6, "bold", true);
bob.doc.formatBlip(first, 0, 5, "italic", true);
bob.doc.formatBlip(first, at + 7, at + 12, "link", "https://example.org/");
bob.doc.editBlip(first, 0, 0, "Oh. ");
ada.touched = [];
await bob.root.push();
await level("Ada to receive Bob's changes");
check(ada.doc.blip(first).text === "Oh. Hello 😀 brave world", "Ada sees Bob's edit");
check(same(ada.doc.threads(first).map((t) => t.blips), [[reply, more], [inline]]), "the threads");
check(ada.doc.threads(first)[1].anchor === at + 4, "the inline anchor moved with the edit");
check(same([...new Set(ada.touched)].sort(), [first, reply, more, inline].sort()), "what was touched");

// Both type into the same blip at once and end up with the same text.
ada.doc.editBlip(first, 0, 0, "A:");
bob.doc.editBlip(first, bob.doc.blip(first).text.length, 0, " :B");
await Promise.all([ada.root.push(), bob.root.push()]);
await level("concurrent typing to settle");
check(ada.doc.blip(first).text === "A:Oh. Hello 😀 brave world :B", "both edits are kept");

// The conversation as it stands now, before anything is deleted, with the
// log position it stands at.
const middle = { seq: ada.root.seq, conversation: describe(ada.doc) };

// Presence is passed on with who sent it, and kept by nobody.
bob.connection.presence(wave, ROOT, { blip: first, at: "AAAA" });
await until(() => ada.presence.length === 1, "Bob's presence to reach Ada");
check(ada.presence[0].address === BOB, "presence names its sender");
check(new TextDecoder().decode(ada.presence[0].payload).includes(first), "presence payload");
check(bob.presence.length === 0, "presence does not come back to its sender");

// Unread: what Bob wrote is unread for Ada until she marks it read in her
// own wavelet.
let unread = await ada.connection.unread(wave);
check(same([...unread.blips[ROOT]].sort(), [first, reply, more, inline].sort()), "Ada's unread");
// (Found by its id: waves changed in the same second come in any order.)
const entry = (await ada.connection.waves()).find((listed) => listed.wave === wave);
check(entry?.unread === 4, "the wave list counts them");
ada.own.conversation.markBlipRead(ROOT, first, ada.root.seq);
await ada.own.push();
unread = await ada.connection.unread(wave);
check(unread.count === 3, "one blip marked read");
ada.own.conversation.markAllRead(ROOT, ada.root.seq);
check(ada.own.conversation.markAllRead(ROOT, 1) === false, "a position does not move back");
await ada.own.push();
check((await ada.connection.unread(wave)).count === 0, "the whole wave marked read");
check((await bob.connection.unread(wave)).count === 2, "Bob's unread is his own");

// Deleting, by the rule of Wave's specification: the inline thread goes,
// the blip with other replies stays as a placeholder, a blip with none is
// removed.
ada.doc.deleteBlip(first);
ada.doc.deleteBlip(second);
await ada.root.push();
await level("Bob to receive the deletions");
check(bob.doc.blip(second) === null, "the unanswered blip is gone");
check(bob.doc.blip(first).deleted === true && bob.doc.blip(first).text === "", "placeholder");
check(bob.doc.blip(inline) === null, "the inline reply went with its blip");
check(same(bob.doc.threads(first).map((t) => t.blips), [[reply, more]]), "replies remain");
let refused = null;
try {
  bob.doc.editBlip(first, 0, 0, "x");
} catch (error) {
  refused = error;
}
check(refused !== null, "a deleted blip cannot be edited");

// A third blip with formatting, left in place for the server to read.
const third = bob.doc.addBlip("Plain bold italic link");
bob.doc.formatBlip(third, 6, 10, "bold", true);
bob.doc.formatBlip(third, 11, 17, "italic", true);
bob.doc.formatBlip(third, 18, 22, "link", "mailto:ada@example.org");
await bob.root.push();
await level("Ada to receive the third blip");

// Malformed content. Bob writes straight into the document, as a client
// that ignores the conversation's rules could, and the server takes it. The
// client must still show what it can, and what it shows must be what the
// server's model reads, which the Rust test checks from the description
// printed at the end.
{
  const { LoroText } = await import("../web/vendor/loro/index.js");
  const tree = bob.doc.tree();
  const withText = (node, text) => node.data.setContainer("text", new LoroText()).insert(0, text);
  // A thread at the top level, with a blip in it.
  const strayThread = tree.createNode();
  strayThread.data.set("kind", "thread");
  withText(tree.createNode(strayThread.id), "in a thread that hangs from nothing");
  // A blip directly under a blip, and a thread inside a thread.
  withText(tree.createNode(third), "a blip where a thread belongs");
  const nested = tree.createNode(thread);
  nested.data.set("kind", "thread");
  withText(tree.createNode(nested.id), "too deep");
  // Blips with no text, with text that is not text, and of an odd kind.
  const noText = tree.createNode();
  const wrongText = tree.createNode();
  wrongText.data.set("text", 42);
  const oddKind = tree.createNode();
  oddKind.data.set("kind", "banana");
  // A thread with nothing in it, and one whose anchor is not an anchor.
  const emptyThread = tree.createNode(third);
  emptyThread.data.set("kind", "thread");
  const badAnchor = tree.createNode(third);
  badAnchor.data.set("kind", "thread");
  badAnchor.data.set("anchor", "not an anchor");
  const anchored = tree.createNode(badAnchor.id);
  withText(anchored, "anchored to nothing");
  await bob.root.push();
  await level("Ada to receive the malformed content");

  const shown = describe(ada.doc);
  const texts = shown.blips.map((blip) => blip.text);
  check(same(shown.root, [first, third, noText.id, wrongText.id, oddKind.id]), "the root thread");
  check(!texts.some((text) => text.includes("hangs from nothing")), "the stray thread is passed over");
  check(!texts.some((text) => text.includes("where a thread belongs")), "the misplaced blip");
  check(!texts.includes("too deep"), "the thread inside a thread is passed over");
  check(ada.doc.blip(noText.id).text === "" && ada.doc.blip(wrongText.id).text === "", "empty");
  check(
    same(
      ada.doc.threads(third).map((t) => [t.id, t.anchor, t.blips]),
      [
        [emptyThread.id, null, []],
        [badAnchor.id, null, [anchored.id]],
      ],
    ),
    "the threads under the third blip",
  );
  check(ada.doc.thread(strayThread.id) === null && ada.doc.blip(strayThread.id) === null, "stray");
  // The wavelet is still usable.
  ada.doc.continueThread(emptyThread.id, "first in here");
  ada.doc.reply(noText.id, "what was this?");
  await ada.root.push();
  await level("Bob to receive Ada's additions");
}

// A client that reopens with its version is sent only what it lacks.
const before = bob.doc.version();
ada.doc.editBlip(third, 0, 0, "> ");
await ada.root.push();
await level("the last edit to arrive");
const again = await Client.signIn(BOB);
const caughtUp = await again.connection.open(wave, ROOT, before);
check(caughtUp.opened.catch_up === "update", "the reopening is answered with an update");
const fresh = new Conversation();
let rejected = false;
try {
  fresh.import(caughtUp.frame.payload);
} catch {
  rejected = true;
}
check(rejected, "the catch-up is not a whole document");

// A read-only participant's change is refused.
await ada.connection.setRole(wave, ROOT, BOB, "read-only");
bob.doc.editBlip(third, 0, 0, "no ");
let readOnly = null;
try {
  await bob.root.push();
} catch (error) {
  readOnly = error;
}
check(readOnly instanceof ServerError && readOnly.code === "read-only", "read-only is refused");

// Playback: the wave's history, and the conversation as the client reads
// it at every position, from before anything happened to now.
const history = await bob.connection.history(wave, ROOT);
// (The change of Bob's role just above is in the log after the last update
// the sessions saw.)
check(history.seq >= ada.root.seq, "history reaches the head");
check(history.entries.length === history.seq, "one entry for each position");
check(
  history.entries.every((entry, at) => entry.seq === at + 1),
  "the entries are in order with none missing",
);
const inParts = await bob.connection.history(wave, ROOT, 3);
check(same(inParts.entries, history.entries.slice(3)), "history from a position");
const past = [];
for (let seq = 0; seq <= history.seq; seq += 1) {
  const expected = seq === 0 ? null : history.entries[seq - 1].hash;
  const { at, snapshot } = await bob.connection.historyAt(wave, ROOT, seq, expected);
  check(at.seq === seq && (expected === null || at.hash === expected), `position ${seq}`);
  const then = Conversation.fromSnapshot(snapshot);
  for (const [writer, owner] of Object.entries(at.writers)) then.learnWriter(writer, owner);
  past.push({ seq, hash: at.hash, participants: at.participants, conversation: describe(then) });
}
check(same(past[middle.seq].conversation.root, middle.conversation.root), "half way, again");
check(
  same(
    past[middle.seq].conversation.blips.map((blip) => [blip.id, blip.text, blip.spans]),
    middle.conversation.blips.map((blip) => [blip.id, blip.text, blip.spans]),
  ),
  "the half-way state read from history is the one seen at the time",
);
check(
  same(past[history.seq].conversation.root, describe(ada.doc).root),
  "the last position is the wave as it is now",
);
let wrongHash = null;
try {
  await bob.connection.historyAt(wave, ROOT, 2, history.entries[0].hash);
} catch (error) {
  wrongHash = error;
}
check(wrongHash instanceof ServerError && wrongHash.code === "no-such-position", "a wrong hash");
// The live replicas were not disturbed by any of that.
check(bob.root.seq <= history.seq, "the live session is where it was");

// A history longer than one answer is read to its end, in order.
const long = await bob.connection.history(LONG, ROOT);
check(long.entries.length === long.seq && long.seq > 500, "the long history is read whole");
check(
  long.entries.every((entry, at) => entry.seq === at + 1),
  "the long history is in order with nothing missed or repeated",
);
const longTail = await bob.connection.history(LONG, ROOT, long.seq - 7);
check(same(longTail.entries, long.entries.slice(-7)), "the end of the long history");

// Search, through the client's own connection code: a word typed just now
// is found, by a query still being typed, with the place it was typed.
// (The connection that reopened above holds no replica to apply it to.)
again.connection.onUpdate = () => {};
const sighting = ada.doc.addBlip("A quetzal sighting, at last");
await ada.root.push();
const foundIt = await bob.connection.search("sighting quetz");
check(foundIt.type === "search-results" && foundIt.query === "sighting quetz", "the answer names its query");
check(foundIt.hits.length === 1 && foundIt.hits[0].wave === wave, "the wave is found");
check(foundIt.hits[0].wavelet === ROOT && foundIt.hits[0].blip === sighting, "at the message typed");
check(
  same(
    foundIt.hits[0].snippet.filter((piece) => piece.hit).map((piece) => piece.text),
    ["quetzal", "sighting"],
  ),
  "with the words marked",
);
check((await bob.connection.search("quetzalcoatl")).hits.length === 0, "and not what is not there");

// Notification settings, likewise. This server sends no mail and nobody
// has given Bob an address for it, which the answer says.
const told = await bob.connection.notifications();
check(same([told.mode, told.email ?? null, told.sending], ["never", null, false]), "not notified to begin with");
const chosen = await bob.connection.setNotifications("daily");
check(chosen.mode === "daily", "a mode is chosen");
check((await bob.connection.notifications()).mode === "daily", "and kept");
let badMode = null;
try {
  await bob.connection.setNotifications("weekly");
} catch (error) {
  badMode = error;
}
check(badMode instanceof ServerError && badMode.code === "bad-request", "what is not a mode is refused");
check((await ada.connection.notifications()).mode === "never", "each account's choice is its own");

// Contacts, likewise.
check(same(await bob.connection.contacts(), []), "no contacts to begin with");
await bob.connection.addContact(ADA, "Ada L.");
const kept = await bob.connection.addContact("Zed@Elsewhere.Example");
check(
  same(kept, [
    { address: ADA, name: "Ada L." },
    { address: "zed@elsewhere.example", name: "" },
  ]),
  "contacts are listed as kept",
);
check(same(await ada.connection.contacts(), []), "and are their owner's alone");
check(
  same(await bob.connection.removeContact(ADA), [{ address: "zed@elsewhere.example", name: "" }]),
  "a contact is removed",
);

// What an input method changed is applied without cutting a character
// that takes two units in half, which the engine refuses.
{
  const cases = [
    // One emoji for another that shares its first half.
    ["a😀b", "a😁b", { start: 1, removed: 2, inserted: "😁" }],
    ["😀", "😁", { start: 0, removed: 2, inserted: "😁" }],
    // One character for another that shares its second half.
    ["a\u{1F600}", "a\u{1FA00}", { start: 1, removed: 2, inserted: "\u{1FA00}" }],
    ["\u{1F600}b", "\u{1FA00}b", { start: 0, removed: 2, inserted: "\u{1FA00}" }],
    ["abc", "abXc", { start: 2, removed: 0, inserted: "X" }],
    ["abc", "ac", { start: 1, removed: 1, inserted: "" }],
    ["aa", "aaa", { start: 2, removed: 0, inserted: "a" }],
  ];
  const scratch = new Conversation();
  for (const [was, now, expected] of cases) {
    const span = changedSpan(was, now);
    check(
      span.start === expected.start && span.removed === expected.removed && span.inserted === expected.inserted,
      `the change from ${JSON.stringify(was)} to ${JSON.stringify(now)} is one whole replacement`,
    );
    const blip = scratch.addBlip(was);
    scratch.editBlip(blip, span.start, span.removed, span.inserted);
    check(scratch.blip(blip).text === now, `and applying it gives ${JSON.stringify(now)}`);
  }
}

// What is written while the connection is down is sent once there is a
// connection again, with the same replica, as the page does it.
{
  const signIn = async () => {
    const connection = new Connection(url);
    await connection.connect();
    await connection.authenticate(ADA, PASSWORD);
    return connection;
  };
  const make = () => new Conversation();
  let connection = await signIn();
  const lossy = (await connection.createWave("Lossy line")).wave;
  let session = await Session.open(connection, lossy, ROOT, make, ADA);
  session.conversation.addBlip("written on line");
  check((await session.push()).logged === true, "a blip written on line is logged");
  connection.close();
  await new Promise((resolve) => setTimeout(resolve, 100));
  session.conversation.addBlip("written while the connection was down");
  const failed = await session.push().then(
    () => false,
    () => true,
  );
  check(failed, "a push without a connection fails");
  // Nothing more is written before the line is back: a later change would
  // bring this one along with it, and here it must go by itself.
  connection = await signIn();
  session = await Session.open(connection, lossy, ROOT, make, ADA, session.conversation);
  const sent = await session.push();
  check(sent !== null && sent.logged === true, "what was written while down is sent on reconnecting");
  check((await session.push()) === null, "and then nothing is left to send");
  const elsewhere = await signIn();
  const seen = await Session.open(elsewhere, lossy, ROOT, make, ADA);
  check(
    same(
      seen.conversation.blipsIn(null).map((blip) => blip.text),
      ["written on line", "written while the connection was down"],
    ),
    "the server has everything that is on the screen",
  );

  // The same when somebody else's change arrives before the push: after
  // reopening, the replica writes under a new id, and what was written
  // under the old one is still to be sent. And when the line drops a
  // second time before anything could be sent.
  const wired = (conn, get) => {
    conn.onUpdate = (update) => get().receive(update);
  };
  let other = seen;
  wired(elsewhere, () => other);
  connection.close();
  await new Promise((resolve) => setTimeout(resolve, 100));
  session.conversation.addBlip("written down, then others wrote");
  await session.push().catch(() => {});
  connection = await signIn();
  wired(connection, () => session);
  session = await Session.open(connection, lossy, ROOT, make, ADA, session.conversation);
  // The line drops again before the push.
  connection.close();
  await new Promise((resolve) => setTimeout(resolve, 100));
  other.conversation.addBlip("from elsewhere, meanwhile");
  check((await other.push()).logged === true, "someone else writes meanwhile");
  connection = await signIn();
  wired(connection, () => session);
  session = await Session.open(connection, lossy, ROOT, make, ADA, session.conversation);
  other.conversation.addBlip("from elsewhere, again");
  check((await other.push()).logged === true, "and again");
  await until(
    () => session.conversation.blipsIn(null).some((blip) => blip.text === "from elsewhere, again"),
    "the other's change arrives before the push",
  );
  const late = await session.push();
  check(late !== null && late.logged === true, "what was written while down is still sent after others' changes arrive");
  const third = await signIn();
  const fresh = await Session.open(third, lossy, ROOT, make, ADA);
  check(
    fresh.conversation.blipsIn(null).some((blip) => blip.text === "written down, then others wrote"),
    "and the server has it",
  );
  connection.close();
  elsewhere.close();
  third.close();
}

process.stdout.write(
  `${JSON.stringify({
    wave,
    found: { query: "sighting quetz", blip: sighting },
    history: { seq: history.seq, entries: history.entries, past, long: long.seq },
    writers: { [ADA]: ada.doc.writer, [BOB]: bob.doc.writer },
    middle,
    conversation: describe(ada.doc),
    read: {
      all: ada.own.conversation.allReadPosition(ROOT),
      first: ada.own.conversation.readPosition(ROOT, first),
    },
    seq: ada.root.seq,
    hash: ada.root.hash,
  })}\n`,
);
ada.connection.close();
bob.connection.close();
again.connection.close();

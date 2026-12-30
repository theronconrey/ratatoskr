// The conversation model in the browser: a replica of one wavelet's
// document, with the same rules as the server's `toskr-wave` crate.
//
// This is the second implementation of those rules. Whatever changes here
// must change there, and the other way round. The test in
// `crates/toskr-server/web-test/` runs this file under Node against a real
// server to hold the two together.
//
// Nothing in this file touches the page: it can run anywhere the document
// engine can.

import init, { Cursor, LoroDoc, LoroText, VersionVector } from "./vendor/loro/index.js";

const BLIPS = "blips";
const TEXT = "text";
const ANCHOR = "anchor";
const KIND = "kind";
const KIND_THREAD = "thread";
const DELETED = "deleted";
const READ_PREFIX = "read:";

// The formatting marks, and how each behaves at its edges. The server sets
// its engine up the same way.
export const MARKS = {
  bold: { expand: "after" },
  italic: { expand: "after" },
  link: { expand: "none" },
};

let engine = null;

// Loads the document engine. In a browser it fetches the WebAssembly file
// that sits beside the engine's JavaScript; elsewhere the bytes are passed
// in.
export function loadEngine(wasm) {
  if (!engine) {
    engine = wasm === undefined ? init() : init({ module_or_path: wasm });
  }
  return engine;
}

const NODE_ID = /^\d+@\d+$/;

// A replica of one wavelet's document.
export class Conversation {
  constructor() {
    this.doc = new LoroDoc();
    this.doc.setRecordTimestamp(true);
    this.doc.setChangeMergeInterval(0);
    this.doc.configTextStyle(MARKS);
    this.synced = this.doc.oplogVersion();
    // Who each writer id was issued to, as far as this replica knows.
    this.writers = new Map();
    // While an import runs, the blips its changes touch are gathered here.
    this.touched = null;
    this.doc.subscribe((batch) => {
      if (!this.touched) return;
      for (const event of batch.events) {
        for (const blip of this.blipsOfEvent(event)) this.touched.add(blip);
      }
    });
  }

  static fromSnapshot(bytes) {
    const conversation = new Conversation();
    conversation.import(bytes);
    return conversation;
  }

  // The blips one change event is about: a blip that was created, moved or
  // deleted, or the blip whose map or text changed.
  blipsOfEvent(event) {
    const found = [];
    if (event.diff.type === "tree" && event.path.length === 1 && event.path[0] === BLIPS) {
      for (const change of event.diff.diff) {
        if (!this.isThread(change.target)) found.push(change.target);
      }
      return found;
    }
    for (let at = event.path.length - 1; at >= 0; at -= 1) {
      const part = event.path[at];
      if (typeof part === "string" && NODE_ID.test(part)) {
        if (!this.isThread(part)) found.push(part);
        break;
      }
    }
    return found;
  }

  // Makes later changes under `writer`, the id the server issued to this
  // participant for this wavelet and connection.
  setWriter(writer) {
    this.doc.commit();
    this.doc.setPeerId(String(writer));
  }

  get writer() {
    return this.doc.peerIdStr;
  }

  learnWriter(writer, address) {
    this.writers.set(String(writer), address);
  }

  // Applies an update or snapshot from the server. Returns the ids of the
  // blips it changed. Throws if the update builds on changes this replica
  // does not have, in which case the caller should catch up from the
  // server.
  import(bytes) {
    this.doc.commit();
    const before = this.doc.oplogVersion().toJSON();
    const touched = new Set();
    this.touched = touched;
    let status;
    try {
      status = this.doc.import(bytes);
    } finally {
      this.touched = null;
    }
    const pending = status?.pending;
    const waiting = pending instanceof Map ? pending.size : Object.keys(pending ?? {}).length;
    if (waiting > 0) {
      // The engine keeps such changes aside until what they build on
      // arrives. The caller catches up from the server, which brings it.
      throw new Error("the update builds on changes this replica does not have");
    }
    // What this import brought need not be sent back. Only that: changes
    // made here that have not been sent may sit under a writer id this
    // replica no longer writes with, since each time a wavelet is opened
    // it is given a new one, and they must not be taken for the server's
    // because somebody else's change arrived.
    const now = this.doc.oplogVersion().toJSON();
    const synced = this.synced.toJSON();
    for (const [peer, counter] of now) {
      if (counter > (before.get(peer) ?? 0) && !(synced.get(peer) >= counter)) {
        synced.set(peer, counter);
      }
    }
    this.synced = new VersionVector(synced);
    return [...touched];
  }

  // This replica's version, to send with `open` so that the server sends
  // only what is missing.
  version() {
    this.doc.commit();
    return this.doc.oplogVersion().encode();
  }

  // Everything this replica holds that a replica at `version` lacks.
  updatesSince(version) {
    this.doc.commit();
    return this.doc.export({ mode: "update", from: VersionVector.decode(version) });
  }

  // The changes made here that have not been marked as sent, with the
  // version they bring a replica to, or null if there are none. Nothing is
  // marked: whoever sends them calls markSent(upTo) once the other side
  // has them, so that what was written while a connection was down, or was
  // on its way when it dropped, is still to be sent afterwards.
  pendingUpdate() {
    this.doc.commit();
    const now = this.doc.oplogVersion();
    if (sameVersion(now, this.synced)) return null;
    return { bytes: this.doc.export({ mode: "update", from: this.synced }), upTo: now };
  }

  // Records that the other side has everything up to `version`.
  markSent(version) {
    const synced = this.synced.toJSON();
    for (const [peer, counter] of version.toJSON()) {
      if (!(synced.get(peer) >= counter)) synced.set(peer, counter);
    }
    this.synced = new VersionVector(synced);
  }

  // The changes made here since the last call, or null if there are none,
  // marked as sent at once: for a caller that cannot fail to deliver them.
  takeUpdate() {
    const pending = this.pendingUpdate();
    if (!pending) return null;
    this.markSent(pending.upTo);
    return pending.bytes;
  }

  exportSnapshot() {
    this.doc.commit();
    return this.doc.export({ mode: "snapshot" });
  }

  tree() {
    const tree = this.doc.getTree(BLIPS);
    tree.enableFractionalIndex(0);
    return tree;
  }

  // Reading. The server does not check the structure of what participants
  // submit, so nothing here may fail on a wavelet as a whole: a node in a
  // place its kind does not belong is passed over, and a part that is
  // missing or of the wrong type reads as empty.

  isLive(id) {
    try {
      const tree = this.tree();
      return tree.has(id) && !tree.isNodeDeleted(id);
    } catch {
      return false;
    }
  }

  node(id) {
    try {
      return this.tree().getNodeByID(id) ?? null;
    } catch {
      return null;
    }
  }

  isThread(id) {
    const node = this.node(id);
    if (!node) return false;
    try {
      return node.data.get(KIND) === KIND_THREAD;
    } catch {
      return false;
    }
  }

  childIds(id) {
    try {
      const nodes = id === null ? this.tree().roots() : this.node(id)?.children();
      return (nodes ?? []).map((node) => node.id);
    } catch {
      return [];
    }
  }

  parentId(id) {
    try {
      return this.node(id)?.parent()?.id ?? null;
    } catch {
      return null;
    }
  }

  // The children of the root or of a thread that are blips.
  blipIds(parent) {
    return this.childIds(parent).filter((id) => !this.isThread(id));
  }

  isBlip(id) {
    return typeof id === "string" && this.isLive(id) && !this.isThread(id);
  }

  isDeletedBlip(id) {
    try {
      return this.node(id)?.data.get(DELETED) === true;
    } catch {
      return false;
    }
  }

  // A blip's text container, or null if it has none or is deleted.
  textOf(id) {
    if (!this.isBlip(id) || this.isDeletedBlip(id)) return null;
    try {
      const text = this.node(id).data.get(TEXT);
      return text instanceof LoroText ? text : null;
    } catch {
      return null;
    }
  }

  // One blip as it stands now, or null if there is no such blip.
  blip(id) {
    if (!this.isBlip(id)) return null;
    const [counter, writer] = id.split("@");
    let createdAt = 0;
    try {
      createdAt = this.doc.getChangeAt({ peer: writer, counter: Number(counter) }).timestamp;
    } catch {
      createdAt = 0;
    }
    let thread = null;
    let parent = null;
    const above = this.parentId(id);
    if (above !== null) {
      if (this.isThread(above)) {
        thread = above;
        const holder = this.parentId(above);
        parent = holder !== null && !this.isThread(holder) ? holder : null;
      } else {
        parent = above;
      }
    }
    const deleted = this.isDeletedBlip(id);
    const body = this.textOf(id);
    let text = "";
    let spans = [];
    if (body) {
      try {
        text = body.toString();
        spans = spansOf(body.toDelta());
      } catch {
        text = "";
        spans = [];
      }
    }
    return {
      id,
      thread,
      parent,
      writer,
      author: this.writers.get(writer) ?? null,
      createdAt,
      text,
      spans,
      deleted,
    };
  }

  // One thread as it stands now, or null if there is no such thread. A
  // thread node that is not directly under a blip is not a thread of the
  // conversation.
  thread(id) {
    if (typeof id !== "string" || !this.isLive(id) || !this.isThread(id)) return null;
    const blip = this.parentId(id);
    if (blip === null || this.isThread(blip)) return null;
    return { id, blip, anchor: this.anchorOf(id, blip), blips: this.blipIds(id) };
  }

  // Where a thread is anchored in its blip's text now, in UTF-16 units, or
  // null for a thread that follows the blip.
  anchorOf(thread, blip) {
    try {
      const encoded = this.node(thread).data.get(ANCHOR);
      if (!(encoded instanceof Uint8Array)) return null;
      const cursor = Cursor.decode(encoded);
      const text = this.textOf(blip);
      if (!text || cursor.containerId() !== text.id) return null;
      return this.doc.getCursorPos(cursor).offset;
    } catch {
      return null;
    }
  }

  threads(blip) {
    if (!this.isBlip(blip)) return [];
    return this.childIds(blip)
      .map((id) => this.thread(id))
      .filter((thread) => thread !== null);
  }

  // The blips of a thread, in order: of the root thread for null.
  blipsIn(thread) {
    if (thread !== null && this.thread(thread) === null) return [];
    return this.blipIds(thread)
      .map((id) => this.blip(id))
      .filter((blip) => blip !== null);
  }

  // Every blip of the conversation, in reading order.
  allBlips() {
    const found = [];
    const pending = this.blipIds(null).reverse();
    while (pending.length > 0) {
      const blip = pending.pop();
      found.push(blip);
      const below = this.threads(blip).flatMap((thread) => thread.blips);
      pending.push(...below.reverse());
    }
    return found;
  }

  // A position in a blip's text that follows the text as it changes, as
  // bytes to send to others, or null.
  cursorAt(blip, offset) {
    const text = this.textOf(blip);
    if (!text) return null;
    try {
      const cursor = text.getCursor(Math.max(0, Math.min(offset, text.length)), 0);
      return cursor ? cursor.encode() : null;
    } catch {
      return null;
    }
  }

  // Where a position made by `cursorAt`, here or on another replica, is in
  // a blip's text now, or null if it is not a position in that text.
  offsetOfCursor(blip, encoded) {
    const text = this.textOf(blip);
    if (!text) return null;
    try {
      const cursor = Cursor.decode(encoded);
      if (cursor.containerId() !== text.id) return null;
      return this.doc.getCursorPos(cursor).offset;
    } catch {
      return null;
    }
  }

  // Writing.

  requireBlip(id) {
    if (!this.isBlip(id)) throw new Error(`there is no blip with id ${id}`);
  }

  requireText(id) {
    this.requireBlip(id);
    if (this.isDeletedBlip(id)) throw new Error(`blip ${id} has been deleted`);
    const text = this.textOf(id);
    if (!text) throw new Error(`blip ${id} has no text`);
    return text;
  }

  newBlip(parent, text) {
    const node = parent === null ? this.tree().createNode() : this.tree().createNode(parent);
    const body = node.data.setContainer(TEXT, new LoroText());
    body.insert(0, text);
    return node.id;
  }

  newThread(under, anchor) {
    // A reply starts a change of its own, with its own time.
    this.doc.commit();
    const node = this.tree().createNode(under);
    node.data.set(KIND, KIND_THREAD);
    if (anchor) node.data.set(ANCHOR, anchor.encode());
    return node.id;
  }

  // Adds a blip at the end of the root thread.
  addBlip(text) {
    this.doc.commit();
    return this.newBlip(null, text);
  }

  // Replies to a blip: starts a new thread under it, holding one blip.
  reply(to, text) {
    this.requireBlip(to);
    if (this.isDeletedBlip(to)) throw new Error(`blip ${to} has been deleted`);
    return this.newBlip(this.newThread(to, null), text);
  }

  // Replies in a new thread anchored at `position` (in UTF-16 units) in
  // the blip's text.
  replyInline(to, position, text) {
    const body = this.requireText(to);
    if (position < 0 || position > body.length) throw new Error("the position is out of range");
    const cursor = body.getCursor(position, -1);
    if (!cursor) throw new Error("the position is out of range");
    return this.newBlip(this.newThread(to, cursor), text);
  }

  // Adds a blip at the end of an existing thread.
  continueThread(thread, text) {
    if (this.thread(thread) === null) throw new Error(`there is no thread with id ${thread}`);
    this.doc.commit();
    return this.newBlip(thread, text);
  }

  // Removes `remove` UTF-16 units of a blip's text at `position`, then
  // inserts `insert` there.
  editBlip(id, position, remove, insert) {
    const text = this.requireText(id);
    if (position < 0 || position + remove > text.length) {
      throw new Error("the position is out of range");
    }
    if (remove > 0) text.delete(position, remove);
    if (insert) text.insert(position, insert);
  }

  // Sets or clears a formatting mark on a stretch of a blip's text. For
  // bold and italic `value` is true or false; for a link it is the address
  // or null.
  formatBlip(id, start, end, mark, value) {
    const text = this.requireText(id);
    if (!(mark in MARKS)) throw new Error(`there is no mark called ${mark}`);
    if (start < 0 || end > text.length) throw new Error("the position is out of range");
    if (end <= start) return;
    if (value === false || value === null || value === undefined) {
      text.unmark({ start, end }, mark);
    } else {
      text.mark({ start, end }, mark, value);
    }
  }

  // Deletes a blip, by the rule of Wave's conversation specification: its
  // inline threads go with it; if other replies remain it stays as an
  // empty placeholder marked deleted, otherwise it is removed, and so is a
  // thread left empty and a placeholder left with no replies.
  deleteBlip(id) {
    this.requireBlip(id);
    if (this.isDeletedBlip(id)) return;
    this.doc.commit();
    const tree = this.tree();
    let repliesRemain = false;
    for (const child of this.childIds(id)) {
      let inline = false;
      try {
        inline = this.node(child).data.get(ANCHOR) !== undefined;
      } catch {
        inline = false;
      }
      const empty = this.blipIds(child).length === 0;
      if (this.isThread(child) && !inline && !empty) {
        repliesRemain = true;
      } else {
        tree.delete(child);
      }
    }
    if (repliesRemain) {
      const node = this.node(id);
      const text = node.data.get(TEXT);
      if (text instanceof LoroText && text.length > 0) text.delete(0, text.length);
      node.data.set(DELETED, true);
      return;
    }
    let blip = id;
    for (;;) {
      const thread = this.parentId(blip);
      tree.delete(blip);
      if (thread === null || !this.isThread(thread) || this.blipIds(thread).length > 0) break;
      const holder = this.parentId(thread);
      tree.delete(thread);
      if (holder === null) break;
      const hasReplies = this.childIds(holder).some(
        (child) => this.isThread(child) && this.blipIds(child).length > 0,
      );
      if (!this.isDeletedBlip(holder) || hasReplies) break;
      blip = holder;
    }
  }

  // Read positions. These live in the participant's own wavelet, one map
  // for each conversation wavelet. A position is a key of the map,
  // `all/<position>` or `b/<blip>/<position>`, and the largest present is
  // the one in force, so two devices writing at once cannot undo each
  // other.

  readMap(wavelet) {
    return this.doc.getMap(READ_PREFIX + wavelet);
  }

  readPositions(wavelet, prefix) {
    const stored = [];
    for (const key of this.readMap(wavelet).keys()) {
      if (!key.startsWith(prefix)) continue;
      const rest = key.slice(prefix.length);
      if (/^\d+$/.test(rest)) stored.push(Number(rest));
    }
    return stored;
  }

  raiseRead(wavelet, prefix, seq) {
    const stored = this.readPositions(wavelet, prefix);
    if (seq <= Math.max(0, ...stored)) return false;
    const map = this.readMap(wavelet);
    map.set(prefix + seq, true);
    for (const smaller of stored) map.delete(prefix + smaller);
    return true;
  }

  markAllRead(wavelet, seq) {
    return this.raiseRead(wavelet, "all/", seq);
  }

  markBlipRead(wavelet, blip, seq) {
    return this.raiseRead(wavelet, `b/${blip}/`, seq);
  }

  allReadPosition(wavelet) {
    return Math.max(0, ...this.readPositions(wavelet, "all/"));
  }

  readPosition(wavelet, blip) {
    const own = Math.max(0, ...this.readPositions(wavelet, `b/${blip}/`));
    return Math.max(own, this.allReadPosition(wavelet));
  }

  // The whole document as a plain value, for comparing replicas.
  content() {
    this.doc.commit();
    return this.doc.toJSON();
  }
}

// What turns the text `was` into `now` as one replacement: where it starts,
// how much of `was` it takes out and what it puts in, all in UTF-16 units.
// A character that takes two units is never cut in half, which the engine
// would refuse: replacing one emoji by another that shares its first half
// replaces the whole character.
export function changedSpan(was, now) {
  const high = (text, at) => {
    const unit = text.charCodeAt(at);
    return unit >= 0xd800 && unit <= 0xdbff;
  };
  const low = (text, at) => {
    const unit = text.charCodeAt(at);
    return unit >= 0xdc00 && unit <= 0xdfff;
  };
  const shortest = Math.min(was.length, now.length);
  let prefix = 0;
  while (prefix < shortest && was[prefix] === now[prefix]) prefix += 1;
  // The unchanged start must not end on the first half of a pair.
  if (prefix > 0 && high(was, prefix - 1)) prefix -= 1;
  let suffix = 0;
  while (
    suffix < shortest - prefix &&
    was[was.length - 1 - suffix] === now[now.length - 1 - suffix]
  ) {
    suffix += 1;
  }
  // Nor the unchanged end begin on the second half of one.
  if (suffix > 0 && low(was, was.length - suffix)) suffix -= 1;
  return {
    start: prefix,
    removed: was.length - prefix - suffix,
    inserted: now.slice(prefix, now.length - suffix),
    suffix,
  };
}

function sameVersion(a, b) {
  const left = a.toJSON();
  const right = b.toJSON();
  if (left.size !== right.size) return false;
  for (const [peer, counter] of left) {
    if (right.get(peer) !== counter) return false;
  }
  return true;
}

// A text's runs of one formatting each. A mark whose value is not of the
// expected kind counts as not set.
function spansOf(delta) {
  const spans = [];
  for (const run of delta) {
    if (typeof run.insert !== "string") continue;
    const marks = run.attributes ?? {};
    spans.push({
      text: run.insert,
      bold: marks.bold === true,
      italic: marks.italic === true,
      link: typeof marks.link === "string" ? marks.link : null,
    });
  }
  return spans;
}

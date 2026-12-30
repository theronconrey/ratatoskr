// The connection to the server: protocol version 1, as described in
// `crates/toskr-server/src/protocol.rs`.
//
// Nothing in this file touches the page.

export const PROTOCOL_VERSION = 1;

export const FRAME_SNAPSHOT = 1;
export const FRAME_UPDATE = 2;
export const FRAME_PRESENCE = 3;

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });

export function toHex(bytes) {
  let hex = "";
  for (const byte of bytes) hex += byte.toString(16).padStart(2, "0");
  return hex;
}

export function fromHex(hex) {
  const bytes = new Uint8Array(hex.length / 2);
  for (let at = 0; at < bytes.length; at += 1) {
    bytes[at] = Number.parseInt(hex.slice(at * 2, at * 2 + 2), 16);
  }
  return bytes;
}

// A frame as bytes for the wire.
export function encodeFrame({ kind, id = 0, wave, wavelet, header = new Uint8Array(), payload }) {
  const parts = [encoder.encode(wave), encoder.encode(wavelet), header];
  let length = 5 + payload.length;
  for (const part of parts) length += 2 + part.length;
  const bytes = new Uint8Array(length);
  const view = new DataView(bytes.buffer);
  bytes[0] = kind;
  view.setUint32(1, id);
  let at = 5;
  for (const part of parts) {
    if (part.length > 0xffff) throw new Error("a part of the frame is too long");
    view.setUint16(at, part.length);
    bytes.set(part, at + 2);
    at += 2 + part.length;
  }
  bytes.set(payload, at);
  return bytes;
}

// Reads a frame of any kind from the wire, or returns null if it is
// malformed.
export function decodeFrame(bytes) {
  try {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const kind = view.getUint8(0);
    const id = view.getUint32(1);
    let at = 5;
    const parts = [];
    for (let part = 0; part < 3; part += 1) {
      const length = view.getUint16(at);
      at += 2;
      if (at + length > bytes.length) return null;
      parts.push(bytes.subarray(at, at + length));
      at += length;
    }
    return {
      kind,
      id,
      wave: decoder.decode(parts[0]),
      wavelet: decoder.decode(parts[1]),
      header: parts[2],
      payload: bytes.subarray(at),
    };
  } catch {
    return null;
  }
}

// The log position and hash in the header of a frame from the server.
export function positionOf(frame) {
  if (frame.header.length !== 40) return null;
  const view = new DataView(frame.header.buffer, frame.header.byteOffset, 40);
  return { seq: Number(view.getBigUint64(0)), hash: toHex(frame.header.subarray(8)) };
}

// A refusal from the server.
export class ServerError extends Error {
  constructor(message) {
    super(message.message);
    this.code = message.code;
    this.wave = message.wave ?? null;
    this.wavelet = message.wavelet ?? null;
  }
}

// One connection. Requests are answered by promises; what the server sends
// unasked goes to the handlers.
export class Connection {
  constructor(url, WebSocketImpl = globalThis.WebSocket) {
    this.url = url;
    this.WebSocketImpl = WebSocketImpl;
    this.nextId = 1;
    this.pending = new Map();
    // Called with { wave, wavelet, seq, hash, payload } for each update the
    // server passes on.
    this.onUpdate = () => {};
    // Called with { wave, wavelet, conn, address, payload } for each
    // presence, where an empty payload means the connection has gone.
    this.onPresence = () => {};
    this.onClose = () => {};
    this.closed = false;
  }

  // Connects and says hello.
  connect() {
    return new Promise((resolve, reject) => {
      const socket = new this.WebSocketImpl(this.url);
      socket.binaryType = "arraybuffer";
      this.socket = socket;
      let opened = false;
      socket.onopen = () => {
        opened = true;
        this.request({ type: "hello", version: PROTOCOL_VERSION }).then(resolve, reject);
      };
      socket.onmessage = (event) => this.receive(event.data);
      socket.onerror = () => {
        if (!opened) reject(new Error("could not connect to the server"));
      };
      socket.onclose = () => {
        this.closed = true;
        const gone = new Error("the connection to the server closed");
        for (const waiting of this.pending.values()) waiting.reject(gone);
        this.pending.clear();
        if (!opened) reject(gone);
        this.onClose();
      };
    });
  }

  close() {
    this.socket?.close();
  }

  takeId() {
    const id = this.nextId;
    this.nextId = this.nextId >= 0xffffffff ? 1 : this.nextId + 1;
    return id;
  }

  // Sends a control request and resolves with its answer, or rejects with
  // a ServerError.
  request(message, wantsFrame = false) {
    return new Promise((resolve, reject) => {
      if (this.closed) {
        reject(new Error("the connection to the server closed"));
        return;
      }
      const id = this.takeId();
      this.pending.set(id, { resolve, reject, wantsFrame, answer: null });
      this.socket.send(JSON.stringify({ ...message, id }));
    });
  }

  receive(data) {
    if (typeof data === "string") {
      let message;
      try {
        message = JSON.parse(data);
      } catch {
        return;
      }
      const waiting = this.pending.get(message.id);
      if (!waiting) return;
      if (message.type === "error") {
        this.pending.delete(message.id);
        waiting.reject(new ServerError(message));
      } else if (
        waiting.wantsFrame &&
        (message.type === "history-at" ||
          (message.type === "opened" && message.catch_up !== "none"))
      ) {
        // A frame follows: the one that brings this replica level, or the
        // document at the position of history asked for.
        waiting.answer = message;
      } else {
        this.pending.delete(message.id);
        waiting.resolve(waiting.wantsFrame ? { opened: message, frame: null } : message);
      }
      return;
    }
    const frame = decodeFrame(new Uint8Array(data));
    // A frame that cannot be read, or of a kind this client does not know,
    // is passed over.
    if (!frame) return;
    if (frame.id !== 0) {
      const waiting = this.pending.get(frame.id);
      if (waiting && waiting.answer) {
        this.pending.delete(frame.id);
        waiting.resolve({ opened: waiting.answer, frame });
      }
      return;
    }
    if (frame.kind === FRAME_UPDATE) {
      const position = positionOf(frame);
      this.onUpdate({
        wave: frame.wave,
        wavelet: frame.wavelet,
        seq: position?.seq ?? null,
        hash: position?.hash ?? null,
        payload: frame.payload,
      });
    } else if (frame.kind === FRAME_PRESENCE) {
      let header;
      try {
        header = decoder.decode(frame.header);
      } catch {
        return;
      }
      const split = header.indexOf("\n");
      if (split < 0) return;
      this.onPresence({
        wave: frame.wave,
        wavelet: frame.wavelet,
        conn: header.slice(0, split),
        address: header.slice(split + 1),
        payload: frame.payload,
      });
    }
  }

  hello() {
    return this.request({ type: "hello", version: PROTOCOL_VERSION });
  }

  authenticate(address, password) {
    return this.request({ type: "authenticate", address, password });
  }

  waves() {
    return this.request({ type: "waves" }).then((answer) => answer.waves);
  }

  createWave(title) {
    return this.request({ type: "create-wave", title }).then((answer) => answer.wave);
  }

  unread(wave) {
    return this.request({ type: "unread", wave });
  }

  addParticipant(wave, wavelet, address, role = "full") {
    return this.request({ type: "add-participant", wave, wavelet, address, role });
  }

  removeParticipant(wave, wavelet, address) {
    return this.request({ type: "remove-participant", wave, wavelet, address });
  }

  setRole(wave, wavelet, address, role) {
    return this.request({ type: "set-role", wave, wavelet, address, role });
  }

  // The waves a query is found in. Resolves with the answer, which repeats
  // the query it is for.
  search(query) {
    return this.request({ type: "search", query });
  }

  // Stops having a wavelet open on this connection: its changes are no
  // longer sent, and the server no longer takes the user to have it in
  // front of them.
  closeWavelet(wave, wavelet) {
    return this.request({ type: "close", wave, wavelet });
  }

  // How the signed-in account is told about changes by email: resolves
  // with { mode, email, sending }.
  notifications() {
    return this.request({ type: "notifications" });
  }

  // Chooses when to be told: never, immediately, hourly or daily.
  setNotifications(mode) {
    return this.request({ type: "set-notifications", mode });
  }

  contacts() {
    return this.request({ type: "contacts" }).then((answer) => answer.contacts);
  }

  // Adds a contact, or renames one. Resolves with the list as it then is.
  addContact(address, name = "") {
    return this.request({ type: "add-contact", address, name }).then((answer) => answer.contacts);
  }

  removeContact(address) {
    return this.request({ type: "remove-contact", address }).then((answer) => answer.contacts);
  }

  // Every entry of a wavelet's history, oldest first, and where its log
  // ends. `after` skips the entries up to a position already held. The
  // server answers in parts, which are asked for until the end is reached.
  async history(wave, wavelet, after = 0) {
    const entries = [];
    let end = { seq: after, hash: null };
    for (;;) {
      const answer = await this.request({ type: "history", wave, wavelet, after });
      end = { seq: answer.seq, hash: answer.hash };
      entries.push(...answer.entries);
      if (answer.entries.length === 0) break;
      after = answer.entries[answer.entries.length - 1].seq;
      if (after >= answer.seq) break;
    }
    return { entries, seq: end.seq, hash: end.hash };
  }

  // A wavelet as it stood at a position of its history. With `hash`, only
  // if the log's entry there has it. Resolves with the `history-at`
  // message, as `at`, and the snapshot of the document there.
  historyAt(wave, wavelet, seq, hash = null) {
    const message = { type: "history-at", wave, wavelet, seq };
    if (hash) message.hash = hash;
    return this.request(message, true).then(({ opened, frame }) => ({
      at: opened,
      snapshot: frame.payload,
    }));
  }

  // Opens a wavelet. With `version`, the server sends only what a replica
  // at that version lacks. Resolves with the `opened` message and the
  // frame that followed it, if one did.
  open(wave, wavelet, version = null) {
    const message = { type: "open", wave, wavelet };
    if (version) message.version = toHex(version);
    return this.request(message, true);
  }

  // Submits an update. Resolves with `submitted` or `missing-dependencies`.
  submit(wave, wavelet, payload) {
    return new Promise((resolve, reject) => {
      if (this.closed) {
        reject(new Error("the connection to the server closed"));
        return;
      }
      const id = this.takeId();
      this.pending.set(id, { resolve, reject, wantsFrame: false, answer: null });
      this.socket.send(encodeFrame({ kind: FRAME_UPDATE, id, wave, wavelet, payload }));
    });
  }

  // Says where this user is in a wavelet. Nothing comes back.
  presence(wave, wavelet, state) {
    if (this.closed) return;
    const payload = state === null ? new Uint8Array() : encoder.encode(JSON.stringify(state));
    this.socket.send(encodeFrame({ kind: FRAME_PRESENCE, id: 0, wave, wavelet, payload }));
  }
}

// A replica of one wavelet kept level with the server over a connection:
// it sends what changes here and applies what arrives.
export class Session {
  constructor(connection, wave, wavelet, conversation) {
    this.connection = connection;
    this.wave = wave;
    this.wavelet = wavelet;
    this.conversation = conversation;
    this.seq = 0;
    this.hash = null;
    this.role = "read-only";
    this.participants = [];
    this.sending = Promise.resolve();
  }

  // Opens the wavelet as `address` and brings the replica level. `make`
  // builds an empty replica; it is used when there is no `existing` one to
  // catch up.
  static async open(connection, wave, wavelet, make, address, existing = null) {
    const session = new Session(connection, wave, wavelet, existing ?? make());
    session.address = address;
    await session.refresh(existing ? existing.version() : null);
    return session;
  }

  // Opens the wavelet again on the same connection, sending this replica's
  // version so that only what it lacks comes back. The server answers with
  // where the log stands, who takes part, and who owns each writer id that
  // has written, which is how this replica learns the authors of blips by
  // writers that first wrote after it opened.
  async refresh(version = this.conversation.version()) {
    const { opened, frame } = await this.connection.open(this.wave, this.wavelet, version);
    if (frame) this.conversation.import(frame.payload);
    if (this.conversation.writer !== opened.writer) this.conversation.setWriter(opened.writer);
    for (const [writer, owner] of Object.entries(opened.writers)) {
      this.conversation.learnWriter(writer, owner);
    }
    // This connection's own writer id is its user's, before it has
    // written anything.
    this.conversation.learnWriter(opened.writer, this.address);
    this.seq = Math.max(this.seq, opened.seq);
    this.hash = opened.hash;
    this.role = opened.role;
    this.participants = opened.participants;
  }

  // Applies an update the server passed on. Returns the blips it changed.
  receive(update) {
    const touched = this.conversation.import(update.payload);
    if (update.seq !== null) {
      this.seq = update.seq;
      this.hash = update.hash;
    }
    return touched;
  }

  // Sends what has changed here since the last call. Sends happen one
  // after another, in order. Resolves with the server's answer, or null if
  // there was nothing to send.
  push() {
    const run = async () => {
      // The change counts as sent only when the server says it has it. If
      // the connection drops first, or the server refuses, it is still
      // pending and goes out with the next push.
      const pending = this.conversation.pendingUpdate();
      if (!pending) return null;
      let answer = await this.connection.submit(this.wave, this.wavelet, pending.bytes);
      if (answer.type === "missing-dependencies") {
        // The server lacks something this update builds on: send it
        // everything since the version it has.
        const everything = this.conversation.updatesSince(fromHex(answer.have));
        answer = await this.connection.submit(this.wave, this.wavelet, everything);
      }
      if (answer.type === "submitted") {
        this.conversation.markSent(pending.upTo);
        this.seq = Math.max(this.seq, answer.seq);
        if (answer.seq >= this.seq) this.hash = answer.hash;
      }
      return answer;
    };
    this.sending = this.sending.then(run, run);
    return this.sending;
  }
}

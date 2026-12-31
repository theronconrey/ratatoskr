// The web client's page: sign-in, the wave list, and one open wave.

import { Editor, draw, selectionIn } from "./editor.js";
import { Conversation, loadEngine } from "./model.js";
import { Connection, ServerError, Session } from "./net.js";

const ROOT = "conv+root";
const $ = (id) => document.getElementById(id);

const state = {
  connection: null,
  // Kept in memory only, to sign in again if the connection drops. A
  // reload of the page asks for them again.
  credentials: null,
  user: null,
  waves: [],
  open: null,
  reconnecting: false,
  contacts: [],
  // What the search box last asked for and was answered: null when it is
  // empty and the list of waves is shown.
  found: null,
};

// ---------------------------------------------------------------- helpers

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function button(label, action, title) {
  const node = el("button", null, label);
  node.type = "button";
  if (title) node.title = title;
  node.addEventListener("click", action);
  return node;
}

// Makes `nodes` the children of `container`, in order, touching only what
// has to move. An element that is taken out of the page and put back loses
// the focus, so what is already in place is left alone.
function setChildren(container, nodes) {
  let at = container.firstChild;
  for (const node of nodes) {
    if (node === at) at = at.nextSibling;
    else container.insertBefore(node, at);
  }
  while (at) {
    const next = at.nextSibling;
    at.remove();
    at = next;
  }
}

function shortName(address) {
  if (!address) return "someone";
  const at = address.indexOf("@");
  return at > 0 ? address.slice(0, at) : address;
}

// A colour for a participant, the same everywhere for the same address.
function colourOf(address) {
  let hash = 0;
  for (const unit of address ?? "") hash = (hash * 31 + unit.codePointAt(0)) % 360;
  return `hsl(${hash} 62% 40%)`;
}

function status(text, problem = false) {
  $("status").textContent = text;
  $("status").classList.toggle("problem", problem);
}

function toBase64(bytes) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function fromBase64(text) {
  const binary = atob(text);
  const bytes = new Uint8Array(binary.length);
  for (let at = 0; at < binary.length; at += 1) bytes[at] = binary.charCodeAt(at);
  return bytes;
}

function waveRoute(wave) {
  return `#/w/${encodeURIComponent(wave)}`;
}

function routedWave() {
  const match = /^#\/w\/(.+)$/.exec(location.hash);
  if (!match) return null;
  try {
    return decodeURIComponent(match[1]);
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------- sign-in

async function connect() {
  const scheme = location.protocol === "https:" ? "wss:" : "ws:";
  const connection = new Connection(`${scheme}//${location.host}/ws`);
  await connection.connect();
  connection.onUpdate = receiveUpdate;
  connection.onPresence = receivePresence;
  connection.onClose = () => {
    if (state.connection === connection) lostConnection();
  };
  return connection;
}

async function signIn(address, password) {
  await loadEngine();
  const connection = await connect();
  let answer;
  try {
    answer = await connection.authenticate(address, password);
  } catch (error) {
    connection.onClose = () => {};
    connection.close();
    throw error;
  }
  state.connection = connection;
  state.credentials = { address, password };
  state.user = { address: answer.address, name: answer.name };
  $("who").textContent = `${answer.name} (${answer.address})`;
  $("sign-out").hidden = false;
  $("sign-in").hidden = true;
  $("app").hidden = false;
  status("");
  loadContacts();
  loadNotifications();
  await refreshWaves();
  await route();
}

function signOut() {
  closePlayback();
  const connection = state.connection;
  state.connection = null;
  state.credentials = null;
  state.user = null;
  state.open = null;
  state.waves = [];
  state.contacts = [];
  $("search").value = "";
  $("contact-address").value = "";
  $("contact-name").value = "";
  $("contact-problem").textContent = "";
  showNotifications(null);
  clearTimeout(searchTimer);
  showSearch(null);
  drawContacts();
  if (connection) {
    connection.onClose = () => {};
    connection.close();
  }
  $("who").textContent = "";
  $("sign-out").hidden = true;
  $("app").hidden = true;
  $("sign-in").hidden = false;
  $("password").value = "";
  $("conversation").replaceChildren();
  status("");
}

async function lostConnection() {
  if (state.reconnecting || !state.credentials) return;
  state.reconnecting = true;
  let wait = 500;
  while (state.credentials) {
    status("The connection was lost. Trying again…", true);
    await new Promise((resolve) => setTimeout(resolve, wait));
    wait = Math.min(wait * 2, 8000);
    if (!state.credentials) break;
    let connection = null;
    try {
      connection = await connect();
      await connection.authenticate(state.credentials.address, state.credentials.password);
      state.connection = connection;
      status("");
      const open = state.open;
      if (open) await openWave(open.wave, open);
      await refreshWaves();
      loadContacts();
      loadNotifications();
      break;
    } catch (error) {
      // Refused, for now or for good: the next try has its own connection.
      if (state.connection !== connection) connection?.close();
      if (error instanceof ServerError && error.code === "bad-credentials") {
        signOut();
        $("sign-in-problem").textContent = "Please sign in again.";
        break;
      }
    }
  }
  state.reconnecting = false;
}

// -------------------------------------------------------------- wave list

let refreshTimer = null;

function refreshWavesSoon() {
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(() => refreshWaves().catch(() => {}), 400);
}

async function refreshWaves() {
  if (!state.connection) return;
  state.waves = await state.connection.waves();
  drawWaves();
  // What a search found may have changed with the waves.
  if (state.found) runSearch();
}

// ----------------------------------------------------------------- search

let searchTimer = null;

// Asks again a moment after each keystroke, so the answer follows what is
// typed. An empty box brings the list of waves back at once.
function searchSoon() {
  clearTimeout(searchTimer);
  if ($("search").value.trim() === "") {
    showSearch(null);
    return;
  }
  searchTimer = setTimeout(runSearch, 120);
}

async function runSearch() {
  const query = $("search").value;
  if (!state.connection || query.trim() === "") return;
  let answer;
  try {
    answer = await state.connection.search(query);
  } catch {
    return;
  }
  // An answer to something that has since been typed past is dropped: the
  // one for what is in the box now is on its way.
  if (answer.query !== $("search").value) return;
  showSearch(answer);
}

// Shows what a search found in place of the list of waves, or with null
// the list of waves again.
function showSearch(answer) {
  state.found = answer;
  const results = $("search-results");
  $("wave-list").hidden = answer !== null;
  results.hidden = answer === null;
  $("no-results").hidden = answer === null || answer.hits.length > 0;
  if (answer === null) {
    results.replaceChildren();
    delete results.dataset.query;
    $("no-waves").hidden = state.waves.length > 0;
    return;
  }
  $("no-waves").hidden = true;
  const current = state.open?.wave ?? null;
  results.replaceChildren(
    ...answer.hits.map((hit) => {
      const item = el("li");
      const link = el("a");
      link.href = waveRoute(hit.wave);
      if (hit.wave === current) link.setAttribute("aria-current", "page");
      link.append(el("span", "title", hit.title));
      // The matching text, unless it is the title that matched.
      if (hit.blip) {
        const snippet = el("span", "snippet");
        for (const piece of hit.snippet) {
          snippet.append(piece.hit ? el("mark", null, piece.text) : piece.text);
        }
        link.append(snippet);
      }
      item.append(link);
      return item;
    }),
  );
  // Says, to anything driving the page, which query is on screen.
  results.dataset.query = answer.query;
}

// ---------------------------------------------------------- notifications

// Shows how the account is told about changes by email, or with null
// nothing, as before signing in.
function showNotifications(setting) {
  const mode = $("notify-mode");
  $("notify-problem").textContent = "";
  mode.disabled = setting === null;
  mode.value = setting ? setting.mode : "never";
  let where = "";
  if (setting && !setting.sending) {
    where = "This server does not send mail, so nothing will be sent.";
  } else if (setting && !setting.email) {
    where =
      "Nobody has said where your mail should go yet, so nothing will be sent. " +
      "Ask whoever runs this server.";
  } else if (setting) {
    where = `Mail goes to ${setting.email}.`;
  }
  $("notify-where").textContent = where;
}

async function loadNotifications() {
  const connection = state.connection;
  if (!connection) return;
  try {
    const setting = await connection.notifications();
    if (state.connection === connection) showNotifications(setting);
  } catch {
    if (state.connection === connection) showNotifications(null);
  }
}

async function chooseNotifications() {
  const connection = state.connection;
  if (!connection) return;
  const wanted = $("notify-mode").value;
  try {
    const setting = await connection.setNotifications(wanted);
    if (state.connection === connection) showNotifications(setting);
  } catch (error) {
    if (state.connection !== connection) return;
    // What is in force is shown again, with why the choice was not taken.
    await loadNotifications();
    $("notify-problem").textContent = error.message;
  }
}

// --------------------------------------------------------------- contacts

async function loadContacts() {
  const connection = state.connection;
  if (!connection) return;
  let contacts = [];
  try {
    contacts = await connection.contacts();
  } catch {
    contacts = [];
  }
  // An answer that arrives after signing out, or for a connection since
  // replaced, is someone else's or out of date.
  if (state.connection !== connection) return;
  state.contacts = contacts;
  drawContacts();
}

function drawContacts() {
  const open = state.open;
  const taking = new Set(open ? open.root.participants.map((entry) => entry.address) : []);
  const adding = open && canWrite() && !(open.playback && open.playback.at < open.playback.end);
  $("contact-list").replaceChildren(
    ...state.contacts.map((contact) => {
      const item = el("li");
      item.dataset.address = contact.address;
      const who = el("span", "who-is", contact.name || shortName(contact.address));
      who.append(el("span", "address", contact.address));
      item.append(who);
      if (adding && !taking.has(contact.address)) {
        item.append(
          button(
            "Add to wave",
            () =>
              changeParticipants((connection) =>
                connection.addParticipant(open.wave, ROOT, contact.address, "full"),
              ),
            `Add ${contact.address} to the open wave`,
          ),
        );
      }
      item.append(
        button(
          "Remove",
          () => changeContacts((connection) => connection.removeContact(contact.address)),
          `Remove ${contact.address} from your contacts`,
        ),
      );
      // The buttons of every contact read alike, so each is named with
      // its own words first and then whose it is.
      for (const each of item.querySelectorAll("button")) {
        each.setAttribute("aria-label", `${each.textContent}: ${contact.address}`);
      }
      return item;
    }),
  );
  $("no-contacts").hidden = state.contacts.length > 0;
  // Offered when typing the address of someone to add to a wave.
  $("contact-options").replaceChildren(
    ...state.contacts.map((contact) => {
      const option = el("option");
      option.value = contact.address;
      if (contact.name) option.label = contact.name;
      return option;
    }),
  );
}

async function changeContacts(change) {
  $("contact-problem").textContent = "";
  const connection = state.connection;
  try {
    const contacts = await change(connection);
    if (state.connection !== connection) return false;
    state.contacts = contacts;
    drawContacts();
    return true;
  } catch (error) {
    $("contact-problem").textContent = error.message;
    return false;
  }
}

function drawWaves() {
  const current = state.open?.wave ?? null;
  const items = state.waves.map((wave) => {
    const item = el("li", wave.unread > 0 ? "has-unread" : null);
    const link = el("a");
    link.href = waveRoute(wave.wave);
    if (wave.wave === current) link.setAttribute("aria-current", "page");
    link.append(el("span", "title", wave.title));
    if (wave.unread > 0) {
      const count = el("span", "count", String(wave.unread));
      count.title = `${wave.unread} unread`;
      link.append(count);
    }
    item.append(link);
    return item;
  });
  $("wave-list").replaceChildren(...items);
  $("no-waves").hidden = state.waves.length > 0 || state.found !== null;
  if (state.open) {
    const known = state.waves.find((wave) => wave.wave === state.open.wave);
    if (known) $("wave-title").textContent = known.title;
  }
}

// --------------------------------------------------------------- one wave

async function route() {
  const wave = routedWave();
  if (!state.connection) return;
  if (!wave) {
    leaveWave();
    return;
  }
  if (state.open?.wave === wave) return;
  await openWave(wave, null);
}

// Tells the server that a wave is no longer in front of the user, by
// closing its wavelets on this connection. Until then the server takes
// them to have it open, and sends no mail about it.
function closeOnServer(open) {
  const connection = state.connection;
  if (!open || !connection || !state.user) return;
  for (const wavelet of [ROOT, `user+${state.user.address}`]) {
    connection.closeWavelet(open.wave, wavelet).catch(() => {});
  }
}

function leaveWave() {
  closePlayback();
  if (state.open && state.connection) {
    state.connection.presence(state.open.wave, ROOT, null);
  }
  closeOnServer(state.open);
  state.open = null;
  $("open-wave").hidden = true;
  $("no-wave").hidden = false;
  $("conversation").replaceChildren();
  drawWaves();
  drawContacts();
}

// Whether the address has moved to another wave while `wave` was being
// opened. A reconnection opens what was open, wherever the address points.
function movedOn(wave, previous) {
  if (previous) return false;
  // Another wave, or back to the list.
  return routedWave() !== wave;
}

// Opens a wave: its main conversation, and this participant's own wavelet
// in it, where what they have read is kept. `previous` is the wave as it
// was open before a reconnection, whose replicas are caught up instead of
// fetched again.
async function openWave(wave, previous) {
  const connection = state.connection;
  $("wave-problem").textContent = "";
  let root;
  let own;
  let unread;
  try {
    const make = () => new Conversation();
    const me = state.user.address;
    root = await Session.open(connection, wave, ROOT, make, me, previous?.root.conversation);
    own = await Session.open(connection, wave, `user+${me}`, make, me, previous?.own.conversation);
    unread = await connection.unread(wave);
  } catch (error) {
    if (state.connection !== connection) return;
    if (movedOn(wave, previous)) {
      closeOnServer({ wave });
      return;
    }
    if (previous && state.open === previous && !(error instanceof ServerError)) {
      // The connection was lost again before the wave was open again. It
      // stays on screen with whatever is unsent, for the next connection.
      return;
    }
    if (previous && state.open === previous && (serverTrouble(error) || error.code === "rate-limited")) {
      // It was open before the connection was lost, and what was written
      // meanwhile is only here: it stays on screen until it can be sent.
      $("wave-problem").textContent = NOT_SAVED;
      setTimeout(() => {
        if (state.connection === connection && state.open === previous) openWave(wave, previous);
      }, TRY_AGAIN);
      return;
    }
    closePlayback();
    // Neither the wave that was open before nor whatever part of this one
    // did open is in front of the user now.
    closeOnServer(state.open);
    if (!state.open || state.open.wave !== wave) closeOnServer({ wave });
    state.open = null;
    $("open-wave").hidden = true;
    $("no-wave").hidden = false;
    $("no-wave").textContent =
      error instanceof ServerError && error.code === "forbidden"
        ? "There is no such wave, or you are not a participant of it."
        : `This wave could not be opened: ${error.message}`;
    return;
  }
  if (state.connection !== connection) return;
  // Of two waves asked for in quick succession, the one whose answers come
  // last must not end up on screen under the other's address.
  if (movedOn(wave, previous)) {
    closeOnServer({ wave });
    return;
  }
  // Whatever earlier state the wave open before was showing goes first.
  closePlayback();
  // Another wave that was open is left: the server is told so.
  if (state.open && state.open.wave !== wave) closeOnServer(state.open);
  const now = {
    root,
    own,
    unread: new Set(unread.blips[ROOT] ?? []),
    // Other connections' positions: connection number to
    // { address, blip, at }.
    presence: new Map(),
  };
  // After a reconnection the replicas are the same ones, caught up, so what
  // is on screen stays: the cursor where somebody is typing, and a reply
  // half written, are not taken away.
  const kept = previous !== null && previous !== undefined && state.open === previous;
  if (kept) {
    Object.assign(previous, now);
  } else {
    state.open = {
      wave,
      ...now,
      // Blip id to { element, text, editor, since }.
      blips: new Map(),
      replying: null,
      // Set while the history bar is open: see the playback section.
      playback: null,
    };
  }
  $("no-wave").hidden = true;
  $("open-wave").hidden = false;
  const known = state.waves.find((entry) => entry.wave === wave);
  $("wave-title").textContent = known ? known.title : wave;
  if (!kept) $("conversation").replaceChildren();
  drawParticipants();
  drawConversation();
  drawWaves();
  // Anything written while the connection was down goes out now.
  pushRoot();
  own.push().catch(() => {});
}

function canWrite() {
  return state.open?.root.role === "full";
}

function drawParticipants() {
  const open = state.open;
  // While an earlier position is shown, so is who took part then, and
  // nothing can be changed.
  const playback = open.playback;
  const lookingBack = Boolean(playback) && playback.at < playback.end;
  const past = lookingBack && playback.past?.seq === playback.at ? playback.past : null;
  const writable = canWrite() && !lookingBack;
  $("read-only").hidden = canWrite();
  $("add-participant").hidden = !writable;
  $("add-blip").hidden = !writable;
  // Until the earlier state has arrived, nobody is listed for it.
  const listed = past ? past.participants : lookingBack ? [] : open.root.participants;
  drawContacts();
  const items = listed.map((participant) => {
    const item = el("li");
    item.style.setProperty("--who", colourOf(participant.address));
    item.append(el("span", "name", participant.address));
    if (participant.role === "read-only") item.append(el("span", "role", "read-only"));
    if (writable) {
      const other = participant.role === "full" ? "read-only" : "full";
      item.append(
        button(other === "full" ? "allow edits" : "make read-only", () =>
          changeParticipants((connection) =>
            connection.setRole(open.wave, ROOT, participant.address, other),
          ),
        ),
        button("remove", () =>
          changeParticipants((connection) =>
            connection.removeParticipant(open.wave, ROOT, participant.address),
          ),
        ),
      );
    }
    return item;
  });
  $("participants").replaceChildren(...items);
}

async function changeParticipants(change) {
  const open = state.open;
  $("wave-problem").textContent = "";
  try {
    const answer = await change(state.connection);
    if (state.open !== open) return;
    open.root.participants = answer.participants;
    open.root.seq = Math.max(open.root.seq, answer.seq);
    const mine = answer.participants.find((entry) => entry.address === state.user.address);
    if (!mine) {
      // This participant removed themselves.
      location.hash = "#/";
      await refreshWaves();
      return;
    }
    open.root.role = mine.role;
    drawParticipants();
    drawConversation();
    extendPlayback();
  } catch (error) {
    $("wave-problem").textContent = error.message;
  }
}

// How long to wait before trying again what the server could not do.
const TRY_AGAIN = 3000;

// Whether the server failed at something rather than refusing it: the same
// request may well succeed later.
function serverTrouble(error) {
  return error instanceof ServerError && error.code === "internal";
}

const NOT_SAVED =
  "The server has a problem and your latest changes are not saved yet. Keep this page open: they are sent again until they are.";

// Sends what has changed in the open conversation. If the server cannot
// take it now, what was written stays on screen and is sent again. If the
// server refuses it, the replica here holds something the server never
// will, so the wave is fetched again, and the refusal is shown.
function pushRoot() {
  const open = state.open;
  if (!open) return;
  open.root.push().then(
    () => {
      if (open.unsaved) {
        open.unsaved = false;
        if (state.open === open) $("wave-problem").textContent = "";
      }
      // The history bar, if open, takes in what was just logged.
      if (state.open === open) extendPlayback();
      // And a search on screen is asked again, now that this is in it.
      if (state.found) runSearch();
    },
    (error) => {
      if (state.open !== open) return;
      if (serverTrouble(error)) {
        open.unsaved = true;
        $("wave-problem").textContent = NOT_SAVED;
        clearTimeout(open.retry);
        open.retry = setTimeout(() => {
          if (state.open === open) pushRoot();
        }, TRY_AGAIN);
      } else if (error instanceof ServerError) {
        openWave(open.wave, null).then(() => {
          if (state.open?.wave === open.wave) {
            $("wave-problem").textContent = `Your change was not accepted: ${error.message}`;
          }
        });
      }
    },
  );
}

function receiveUpdate(update) {
  const open = state.open;
  if (!open || update.wave !== open.wave) return;
  if (update.wavelet === open.own.wavelet) {
    try {
      open.own.receive(update);
    } catch {
      // Another device's read positions could not be applied; they are
      // fetched whole when the wave is next opened.
    }
    return;
  }
  if (update.wavelet !== ROOT) return;
  let touched;
  try {
    touched = open.root.receive(update);
  } catch {
    // The update builds on something this replica lacks: catch up.
    openWave(open.wave, open);
    return;
  }
  // What someone else changed is unread until it has been seen.
  for (const blip of touched) {
    if (!open.root.conversation.isBlip(blip)) continue;
    open.unread.add(blip);
    const shown = open.blips.get(blip);
    if (shown) shown.changed = Date.now();
  }
  drawConversation(new Set(touched));
  refreshWavesSoon();
  learnAuthors();
  extendPlayback();
}

let learning = false;

// A blip made under a writer id this replica has not been told the owner
// of shows no author. The server says who owns every writer when a wavelet
// is opened, so it is asked again, once, when such a blip turns up.
async function learnAuthors() {
  const open = state.open;
  if (!open || learning) return;
  const conversation = open.root.conversation;
  const unknown = conversation.allBlips().some((id) => conversation.blip(id)?.author === null);
  if (!unknown) return;
  learning = true;
  try {
    await open.root.refresh();
    if (state.open === open) {
      drawParticipants();
      drawConversation(new Set());
    }
  } catch {
    // Asked again the next time something arrives.
  } finally {
    learning = false;
  }
}

// ----------------------------------------------------------- conversation

// Draws the open conversation, keeping the elements of blips that are
// already shown so that typing is not interrupted. `changed` names the
// blips whose text has to be drawn again.
function drawConversation(changed = null) {
  const open = state.open;
  if (!open) return;
  const conversation = open.root.conversation;
  const seen = new Set();
  const drawThread = (container, thread) => {
    const elements = [];
    for (const blip of conversation.blipsIn(thread)) {
      let element;
      try {
        element = drawBlip(blip, changed, seen, drawThread);
      } catch {
        // Whatever is wrong with this blip, the rest is still shown.
        element = el("p", "blip deleted", "This message could not be shown.");
      }
      elements.push(element);
    }
    const tail = [...container.children].filter((child) => child.dataset.tail);
    setChildren(container, [...elements, ...tail]);
  };
  drawThread($("conversation"), null);
  for (const [id, shown] of open.blips) {
    if (!seen.has(id)) {
      observer.unobserve(shown.main);
      open.blips.delete(id);
      open.unread.delete(id);
    }
  }
}

function drawBlip(blip, changed, seen, drawThread) {
  const open = state.open;
  const conversation = open.root.conversation;
  seen.add(blip.id);
  let shown = open.blips.get(blip.id);
  const editable = canWrite() && !blip.deleted;
  if (!shown || shown.editable !== editable || shown.deleted !== blip.deleted) {
    if (shown) observer.unobserve(shown.main);
    shown = makeBlip(blip, editable);
    open.blips.set(blip.id, shown);
    observer.observe(shown.main);
  } else if (!changed || changed.has(blip.id)) {
    shown.redraw();
  }
  const element = shown.element;
  element.style.setProperty("--who", colourOf(blip.author));
  element.classList.toggle("unread", open.unread.has(blip.id));
  shown.unreadMark.hidden = !open.unread.has(blip.id);
  shown.author.textContent = shortName(blip.author);
  shown.author.title = blip.author ?? "The author is not known yet";
  const here = [...open.presence.values()].filter((other) => other.blip === blip.id);
  shown.here.replaceChildren(
    ...[...new Set(here.map((other) => other.address))].map((address) => {
      const chip = el("span", "here", `${shortName(address)} is here`);
      chip.style.setProperty("--who", colourOf(address));
      return chip;
    }),
  );
  // Its threads, each with a place to continue it.
  const threads = conversation.threads(blip.id).map((thread) => {
    let container = shown.threads.get(thread.id);
    if (!container) {
      container = el("div", "thread");
      container.dataset.thread = thread.id;
      if (canWrite()) container.append(continueBox(thread.id));
      shown.threads.set(thread.id, container);
    }
    drawThread(container, thread.id);
    return container;
  });
  for (const id of shown.threads.keys()) {
    if (!threads.some((container) => container.dataset.thread === id)) shown.threads.delete(id);
  }
  setChildren(shown.below, threads);
  return element;
}

// Builds the element for one blip.
function makeBlip(blip, editable) {
  const open = state.open;
  const conversation = open.root.conversation;
  const element = el("article", blip.deleted ? "blip deleted" : "blip");
  element.dataset.blip = blip.id;
  // The message itself, apart from the threads that hang from it.
  const main = el("div", "blip-main");
  main.dataset.blip = blip.id;
  const head = el("div", "blip-head");
  const author = el("span", "author");
  const time = el("span", "time");
  if (blip.createdAt > 0) time.textContent = new Date(blip.createdAt * 1000).toLocaleString();
  const unreadMark = el("span", "new", "unread");
  const here = el("span", "here-list");
  head.append(author, time, unreadMark, here);
  const text = el("div", "blip-text");
  const tools = el("div", "blip-tools");
  const below = el("div", "below");
  const shown = {
    element,
    main,
    text,
    author,
    unreadMark,
    here,
    below,
    threads: new Map(),
    editor: null,
    editable,
    deleted: blip.deleted,
    since: null,
    changed: null,
    redraw: () => {},
  };
  const marks = () => {
    const carets = [];
    for (const other of open.presence.values()) {
      if (other.blip !== blip.id || !other.at) continue;
      const offset = conversation.offsetOfCursor(blip.id, other.at);
      if (offset !== null) {
        carets.push({ offset, label: shortName(other.address), color: colourOf(other.address) });
      }
    }
    const anchors = conversation
      .threads(blip.id)
      .map((thread) => thread.anchor)
      .filter((anchor) => anchor !== null);
    return { carets, anchors };
  };
  if (blip.deleted) {
    text.textContent = "This message was deleted.";
  } else if (editable && conversation.textOf(blip.id)) {
    const editor = new Editor(text, conversation, blip.id, { changed: pushRoot });
    shown.editor = editor;
    shown.redraw = () => {
      Object.assign(editor, marks());
      editor.redraw();
    };
    shown.redraw();
    tools.append(
      button("B", () => act(editor, () => editor.toggle("bold")), "Bold (Ctrl+B)"),
      button("I", () => act(editor, () => editor.toggle("italic")), "Italic (Ctrl+I)"),
      button("Link", () => act(editor, () => linkSelection(editor)), "Make the selection a link"),
      button("Reply", () => replyBox(shown, blip.id, null)),
      button(
        "Reply here",
        () => {
          const selection = selectionIn(text);
          replyBox(shown, blip.id, selection ? selection.focus : 0);
        },
        "Reply at the place the cursor is in this message",
      ),
      button("Delete", () => {
        conversation.deleteBlip(blip.id);
        conversation.doc.commit();
        drawConversation();
        pushRoot();
      }),
    );
  } else {
    // Read-only, or a blip whose text is missing: shown as it is.
    shown.redraw = () => {
      const now = conversation.blip(blip.id);
      const { carets, anchors } = marks();
      draw(text, now ? now.spans : [], carets, anchors);
    };
    shown.redraw();
  }
  main.append(head, text, tools);
  element.append(main, below);
  return shown;
}

// Runs a formatting action on an editor whose selection the click on the
// button did not take away.
function act(editor, action) {
  action();
  editor.element.focus();
}

function linkSelection(editor) {
  const selection = selectionIn(editor.element);
  if (!selection || selection.end === selection.start) return;
  if (editor.has("link", selection.start, selection.end)) {
    editor.toggle("link");
    return;
  }
  const address = window.prompt("Link to which address?", "https://");
  if (address && /^(https?:|mailto:)/i.test(address.trim())) {
    editor.element.focus();
    editor.conversation.formatBlip(
      editor.blip,
      selection.start,
      selection.end,
      "link",
      address.trim(),
    );
    editor.conversation.doc.commit();
    editor.redraw({ anchor: selection.anchor, focus: selection.focus });
    pushRoot();
  }
}

// A small form under a blip for writing a reply. `position` is where in
// the blip's text an inline reply is anchored, or null for a reply that
// follows the blip.
function replyBox(shown, blip, position) {
  shown.element.querySelector(":scope > .reply-box")?.remove();
  const form = el("form", "reply-box");
  const input = el("textarea");
  input.rows = 2;
  input.placeholder = position === null ? "Your reply" : "Your reply at this place";
  input.setAttribute("aria-label", "Your reply");
  const send = el("button", null, "Reply");
  send.type = "submit";
  form.append(input, send, button("Cancel", () => form.remove()));
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const text = input.value.trim();
    if (!text) return;
    const conversation = state.open.root.conversation;
    try {
      if (position === null) conversation.reply(blip, text);
      else conversation.replyInline(blip, position, text);
      conversation.doc.commit();
    } catch (error) {
      $("wave-problem").textContent = error.message;
      return;
    }
    form.remove();
    drawConversation(new Set([blip]));
    pushRoot();
  });
  shown.element.insertBefore(form, shown.below);
  input.focus();
}

// The form at the end of a thread for adding a blip to it.
function continueBox(thread) {
  const form = el("form", "reply-box");
  form.dataset.tail = "1";
  const input = el("textarea");
  input.rows = 1;
  input.placeholder = "Continue this thread";
  input.setAttribute("aria-label", "Continue this thread");
  const send = el("button", null, "Add");
  send.type = "submit";
  form.append(input, send);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const text = input.value.trim();
    if (!text) return;
    const conversation = state.open.root.conversation;
    try {
      conversation.continueThread(thread, text);
      conversation.doc.commit();
    } catch (error) {
      $("wave-problem").textContent = error.message;
      return;
    }
    input.value = "";
    drawConversation();
    pushRoot();
  });
  return form;
}

// --------------------------------------------------------------- playback

// The history bar steps through the positions of the open conversation's
// change log. The last position is the wave as it is now, and there the
// live conversation is shown and can be edited as usual. At any earlier
// position the wave as it stood then is fetched from the server and shown
// instead, read-only. The live conversation stays connected underneath, so
// nothing is missed while looking back.

function whatHappened(entry) {
  const who = shortName(entry.author);
  const whom = entry.address === entry.author ? "themselves" : shortName(entry.address);
  switch (entry.event) {
    case "update":
      return `${who} changed the conversation`;
    case "add-participant":
      return entry.address === entry.author ? `${who} started the wave` : `${who} added ${whom}`;
    case "remove-participant":
      return `${who} removed ${whom}`;
    case "set-role":
      return entry.role === "read-only"
        ? `${who} made ${whom} read-only`
        : `${who} let ${whom} make changes`;
    default:
      return `${who} made a change`;
  }
}

function closePlayback() {
  const open = state.open;
  if (open?.playback) {
    open.playback.past?.conversation.doc.free?.();
    open.playback = null;
  }
  $("playback").hidden = true;
  $("history-toggle").setAttribute("aria-expanded", "false");
  $("past").hidden = true;
  $("past").replaceChildren();
  delete $("past").dataset.seq;
  $("conversation").hidden = false;
  delete $("playback-where").dataset.seq;
  if (open) drawParticipants();
}

async function openPlayback() {
  const open = state.open;
  if (!open || open.playback) return;
  $("wave-problem").textContent = "";
  let history;
  try {
    history = await state.connection.history(open.wave, ROOT);
  } catch (error) {
    $("wave-problem").textContent = `The history could not be read: ${error.message}`;
    return;
  }
  if (state.open !== open || open.playback) return;
  open.playback = {
    entries: history.entries,
    end: history.seq,
    // The position shown. At the end, it follows the wave as it grows.
    at: history.seq,
    // The earlier position on screen: { seq, conversation, participants }.
    past: null,
    // The position being fetched, and the one wanted after it.
    fetching: false,
    wanted: null,
    // Whether the newer entries are being fetched, and whether the wave
    // changed again meanwhile.
    extending: false,
    extendAgain: false,
  };
  $("playback").hidden = false;
  $("history-toggle").setAttribute("aria-expanded", "true");
  drawPlayback();
  // The wave may have changed while the history was being read.
  if (open.root.seq > history.seq) extendPlayback();
}

// Takes in the entries logged since the history was read, when the wave
// changes while the bar is open. Someone at the end stays at the end.
async function extendPlayback() {
  const open = state.open;
  const playback = open?.playback;
  if (!playback) return;
  if (playback.extending) {
    // A change that arrives while the last ones are being fetched is
    // fetched after them, not dropped.
    playback.extendAgain = true;
    return;
  }
  playback.extending = true;
  try {
    do {
      playback.extendAgain = false;
      const more = await state.connection.history(open.wave, ROOT, playback.end);
      if (state.open !== open || open.playback !== playback) return;
      const atEnd = playback.at === playback.end;
      playback.entries.push(...more.entries.filter((entry) => entry.seq > playback.end));
      playback.end = Math.max(playback.end, more.seq);
      if (atEnd) playback.at = playback.end;
      drawPlayback();
    } while (playback.extendAgain);
  } catch {
    // Tried again the next time the wave changes.
  } finally {
    playback.extending = false;
  }
}

function drawPlayback() {
  const open = state.open;
  const playback = open?.playback;
  if (!playback) return;
  const slider = $("playback-slider");
  slider.max = String(playback.end);
  slider.value = String(playback.at);
  $("playback-back").disabled = playback.at <= 0;
  $("playback-forward").disabled = playback.at >= playback.end;
  $("playback-now").disabled = playback.at >= playback.end;
  const entry = playback.entries.find((candidate) => candidate.seq === playback.at);
  const where = $("playback-where");
  let said = `Step ${playback.at} of ${playback.end}`;
  if (playback.at === 0) said += " · before anything happened";
  else if (entry) {
    said += ` · ${whatHappened(entry)} · ${new Date(entry.at * 1000).toLocaleString()}`;
  }
  if (playback.at === playback.end) said += " · this is the wave as it is now";
  else said += " · an earlier state, shown read-only";
  where.textContent = said;
  slider.setAttribute("aria-valuetext", said);
  // What is on screen: the live conversation at the end, otherwise the
  // earlier state once it has arrived.
  const showingPast = playback.at < playback.end && playback.past?.seq === playback.at;
  if (playback.at === playback.end) {
    if (playback.past) {
      playback.past.conversation.doc.free?.();
      playback.past = null;
    }
    $("past").hidden = true;
    $("past").replaceChildren();
    delete $("past").dataset.seq;
    $("conversation").hidden = false;
    where.dataset.seq = String(playback.at);
    where.dataset.showing = "now";
  } else {
    // An earlier step: the live wave is put away at once, before the
    // earlier state has arrived, so that nothing typed while it is on its
    // way goes into the wave as it is now under a label that says
    // otherwise.
    $("conversation").hidden = true;
    $("past").hidden = false;
    if (document.activeElement && $("conversation").contains(document.activeElement)) {
      document.activeElement.blur();
    }
    if (showingPast) {
      // The step held may have been covered by the notice below while
      // another was on its way: it is drawn again if it is not on screen.
      if ($("past").dataset.seq !== String(playback.at)) {
        drawPast(playback.past.conversation, playback.at);
      }
      where.dataset.seq = String(playback.at);
      where.dataset.showing = "past";
    } else {
      $("past").replaceChildren(el("p", "empty", "Fetching this step…"));
      delete $("past").dataset.seq;
      where.dataset.showing = "loading";
    }
  }
  drawParticipants();
}

// Moves playback to a position, fetching the wave as it stood there. While
// one position is being fetched, only the latest one asked for is fetched
// next, so dragging the slider does not queue a request for every step.
function playTo(seq) {
  const open = state.open;
  const playback = open?.playback;
  if (!playback) return;
  playback.at = Math.max(0, Math.min(playback.end, Math.round(seq)));
  drawPlayback();
  if (playback.at === playback.end || playback.past?.seq === playback.at) return;
  if (playback.fetching) {
    playback.wanted = playback.at;
    return;
  }
  fetchPast(open, playback, playback.at);
}

async function fetchPast(open, playback, seq) {
  playback.fetching = true;
  try {
    const entry = playback.entries.find((candidate) => candidate.seq === seq);
    const { at, snapshot } = await state.connection.historyAt(
      open.wave,
      ROOT,
      seq,
      entry ? entry.hash : null,
    );
    if (state.open !== open || open.playback !== playback) return;
    const conversation = Conversation.fromSnapshot(snapshot);
    for (const [writer, owner] of Object.entries(at.writers)) {
      conversation.learnWriter(writer, owner);
    }
    if (playback.at === seq) {
      playback.past?.conversation.doc.free?.();
      playback.past = { seq, conversation, participants: at.participants };
      drawPast(conversation, seq);
    } else {
      conversation.doc.free?.();
    }
  } catch (error) {
    if (error instanceof ServerError && error.code === "rate-limited") {
      // Dragging the slider can ask faster than the server allows. The step
      // wanted by then is fetched after a moment.
      await new Promise((resolve) => setTimeout(resolve, 1000));
      playback.wanted = playback.at;
    } else if (state.open === open && open.playback === playback) {
      $("wave-problem").textContent = `That step could not be read: ${error.message}`;
      if (error instanceof ServerError && error.code === "forbidden") {
        closePlayback();
      } else if (playback.at === seq) {
        // Back to what was last shown: the earlier state that is still
        // held, or the wave as it is now.
        playback.wanted = null;
        playback.at = playback.past ? playback.past.seq : playback.end;
        if (playback.past) drawPast(playback.past.conversation, playback.past.seq);
      }
    }
  } finally {
    playback.fetching = false;
  }
  if (state.open !== open || open.playback !== playback) return;
  drawPlayback();
  const next = playback.wanted;
  playback.wanted = null;
  if (next !== null && next === playback.at && playback.past?.seq !== next && next < playback.end) {
    fetchPast(open, playback, next);
  }
}

// Draws a conversation as it stood at position `seq`, for reading only.
function drawPast(conversation, seq) {
  const thread = (id) => {
    const nodes = [];
    for (const blip of conversation.blipsIn(id)) {
      const element = el("article", blip.deleted ? "blip deleted" : "blip");
      element.dataset.blip = blip.id;
      element.style.setProperty("--who", colourOf(blip.author));
      const main = el("div", "blip-main");
      const head = el("div", "blip-head");
      const author = el("span", "author", shortName(blip.author));
      author.title = blip.author ?? "The author is not known";
      const time = el("span", "time");
      if (blip.createdAt > 0) time.textContent = new Date(blip.createdAt * 1000).toLocaleString();
      head.append(author, time);
      const text = el("div", "blip-text");
      if (blip.deleted) {
        text.textContent = "This message was deleted.";
      } else {
        const anchors = conversation
          .threads(blip.id)
          .map((under) => under.anchor)
          .filter((anchor) => anchor !== null);
        draw(text, blip.spans, [], anchors);
      }
      main.append(head, text);
      const below = el("div", "below");
      for (const under of conversation.threads(blip.id)) {
        const container = el("div", "thread");
        container.append(...thread(under.id));
        below.append(container);
      }
      element.append(main, below);
      nodes.push(element);
    }
    return nodes;
  };
  const nodes = thread(null);
  $("past").replaceChildren(
    ...(nodes.length > 0 ? nodes : [el("p", "empty", "Nothing had been written yet.")]),
  );
  $("past").dataset.seq = String(seq);
}

// --------------------------------------------------------------- presence

let presenceTimer = null;
let lastPresence = "";

// Tells the others where this user's cursor is, a moment after it moves.
function selectionMoved() {
  const open = state.open;
  if (!open) return;
  for (const shown of open.blips.values()) {
    if (shown.editor && document.activeElement === shown.text) shown.editor.remember();
  }
  clearTimeout(presenceTimer);
  presenceTimer = setTimeout(sendPresence, 120);
}

function sendPresence() {
  const open = state.open;
  if (!open || !state.connection) return;
  let now = null;
  for (const [id, shown] of open.blips) {
    if (!shown.editor || document.activeElement !== shown.text) continue;
    const selection = selectionIn(shown.text);
    if (!selection) continue;
    const at = open.root.conversation.cursorAt(id, selection.focus);
    now = { blip: id, at: at ? toBase64(at) : null };
  }
  const encoded = JSON.stringify(now);
  if (encoded === lastPresence) return;
  lastPresence = encoded;
  state.connection.presence(open.wave, ROOT, now ?? { blip: null, at: null });
}

function receivePresence(presence) {
  const open = state.open;
  if (!open || presence.wave !== open.wave || presence.wavelet !== ROOT) return;
  const before = open.presence.get(presence.conn);
  let now = null;
  if (presence.payload.length > 0) {
    try {
      const said = JSON.parse(new TextDecoder().decode(presence.payload));
      if (typeof said.blip === "string") {
        now = {
          address: presence.address,
          blip: said.blip,
          at: typeof said.at === "string" ? fromBase64(said.at) : null,
        };
      }
    } catch {
      now = null;
    }
  }
  if (now) open.presence.set(presence.conn, now);
  else open.presence.delete(presence.conn);
  const changed = new Set([before?.blip, now?.blip].filter(Boolean));
  if (changed.size > 0) drawConversation(changed);
}

// ------------------------------------------------------------------- read

// A blip is read once it has been on screen, with the page in front, for
// a second.
const observer = new IntersectionObserver(
  (entries) => {
    const open = state.open;
    if (!open) return;
    for (const entry of entries) {
      const shown = open.blips.get(entry.target.dataset.blip);
      if (!shown) continue;
      shown.since = entry.isIntersecting ? (shown.since ?? Date.now()) : null;
    }
  },
  { threshold: 0.5 },
);

function markRead() {
  const open = state.open;
  if (!open || document.visibilityState !== "visible" || !document.hasFocus()) return;
  let marked = false;
  for (const [id, shown] of open.blips) {
    // On screen for a second, and a second since it last changed.
    const settled = Math.max(shown.since ?? Infinity, shown.changed ?? 0);
    if (!open.unread.has(id) || Date.now() - settled < 1000) continue;
    // Read as the conversation stood at the last position this replica
    // has seen.
    open.own.conversation.markBlipRead(ROOT, id, open.root.seq);
    open.unread.delete(id);
    shown.element.classList.remove("unread");
    shown.unreadMark.hidden = true;
    marked = true;
  }
  if (marked) {
    open.own.conversation.doc.commit();
    open.own.push().then(refreshWavesSoon, () => {});
  }
}

// ------------------------------------------------------------------ start

$("sign-in-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  $("sign-in-problem").textContent = "";
  try {
    await signIn($("address").value.trim(), $("password").value);
  } catch (error) {
    $("sign-in-problem").textContent =
      error instanceof ServerError && error.code === "bad-credentials"
        ? "The address or password is wrong."
        : serverTrouble(error)
          ? "The server has a problem and could not check your password. Try again in a moment."
          : error.message;
  }
});

$("sign-out").addEventListener("click", signOut);

$("new-wave").addEventListener("submit", async (event) => {
  event.preventDefault();
  const title = $("new-wave-title").value.trim();
  if (!title) return;
  try {
    const wave = await state.connection.createWave(title);
    $("new-wave-title").value = "";
    await refreshWaves();
    location.hash = waveRoute(wave.wave);
  } catch (error) {
    status(error.message, true);
  }
});

$("add-participant").addEventListener("submit", (event) => {
  event.preventDefault();
  const address = $("participant-address").value.trim();
  const role = $("participant-read-only").checked ? "read-only" : "full";
  if (!address || !state.open) return;
  const wave = state.open.wave;
  changeParticipants((connection) => connection.addParticipant(wave, ROOT, address, role)).then(
    () => {
      $("participant-address").value = "";
    },
  );
});

$("add-blip").addEventListener("submit", (event) => {
  event.preventDefault();
  const text = $("add-blip-text").value.trim();
  if (!text || !state.open) return;
  const conversation = state.open.root.conversation;
  conversation.addBlip(text);
  conversation.doc.commit();
  $("add-blip-text").value = "";
  drawConversation();
  pushRoot();
});

$("search").addEventListener("input", searchSoon);
$("search").addEventListener("keydown", (event) => {
  if (event.key === "Escape" && $("search").value !== "") {
    $("search").value = "";
    searchSoon();
  }
});

$("notify-mode").addEventListener("change", chooseNotifications);

$("add-contact").addEventListener("submit", async (event) => {
  event.preventDefault();
  const address = $("contact-address").value.trim();
  if (!address) return;
  const name = $("contact-name").value.trim();
  if (await changeContacts((connection) => connection.addContact(address, name))) {
    $("contact-address").value = "";
    $("contact-name").value = "";
  }
});

$("history-toggle").addEventListener("click", () => {
  if (state.open?.playback) closePlayback();
  else openPlayback();
});
$("playback-slider").addEventListener("input", () => playTo(Number($("playback-slider").value)));
$("playback-back").addEventListener("click", () => playTo((state.open?.playback?.at ?? 0) - 1));
$("playback-forward").addEventListener("click", () =>
  playTo((state.open?.playback?.at ?? 0) + 1),
);
$("playback-now").addEventListener("click", () => playTo(state.open?.playback?.end ?? 0));

window.addEventListener("hashchange", () => route().catch(() => {}));
document.addEventListener("selectionchange", selectionMoved);
setInterval(markRead, 500);
setInterval(() => refreshWaves().catch(() => {}), 15000);

$("sign-in").hidden = false;
$("address").focus();
// Tells anything driving the page that it is ready to be used.
document.documentElement.dataset.ready = "1";

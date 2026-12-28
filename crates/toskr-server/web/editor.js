// A small rich-text editor for one blip: an editable element kept in step
// with the blip's text in the conversation replica.
//
// The text in the replica is the truth. Typing is turned into changes to
// the replica and the element is drawn again from it; the browser is never
// left to change the element by itself, except while an input method is
// composing, after which the element's text is compared with the replica
// and the difference applied.

// Draws a blip's runs into `element`. `carets` are other people's
// positions to show: [{ offset, label, color }]. `anchors` are the offsets
// of inline replies, shown as small markers.
export function draw(element, spans, carets = [], anchors = []) {
  const marks = [
    ...carets.map((caret) => ({ ...caret, caret: true })),
    ...anchors.map((offset) => ({ offset, caret: false })),
  ].sort((a, b) => a.offset - b.offset);
  const nodes = [];
  let at = 0;
  let next = 0;
  const marker = (mark) => {
    const span = document.createElement("span");
    span.dataset.skip = "1";
    span.contentEditable = "false";
    if (mark.caret) {
      span.className = "caret";
      span.dataset.label = mark.label;
      span.style.setProperty("--who", mark.color);
    } else {
      span.className = "anchor";
      span.title = "An inline reply is anchored here";
    }
    return span;
  };
  for (const span of spans) {
    let text = span.text;
    while (text.length > 0) {
      // Break the run wherever a marker falls inside it.
      let take = text.length;
      while (next < marks.length && marks[next].offset <= at) {
        nodes.push(marker(marks[next]));
        next += 1;
      }
      if (next < marks.length && marks[next].offset < at + take) {
        take = marks[next].offset - at;
      }
      nodes.push(run(span, text.slice(0, take)));
      text = text.slice(take);
      at += take;
    }
  }
  while (next < marks.length) {
    nodes.push(marker(marks[next]));
    next += 1;
  }
  // An element that ends in a line break, or is empty, needs something
  // after it for the caret to sit on.
  const last = spans.length > 0 ? spans[spans.length - 1].text : "";
  if (last === "" || last.endsWith("\n")) {
    const filler = document.createElement("br");
    filler.dataset.skip = "1";
    nodes.push(filler);
  }
  element.replaceChildren(...nodes);
}

function run(span, text) {
  let node = document.createTextNode(text);
  if (span.link) {
    const link = document.createElement("a");
    // Only web and mail links are made live.
    if (/^(https?:|mailto:)/i.test(span.link)) link.href = span.link;
    link.rel = "noopener noreferrer";
    link.target = "_blank";
    link.title = span.link;
    link.append(node);
    node = link;
  }
  if (span.italic) {
    const italic = document.createElement("i");
    italic.append(node);
    node = italic;
  }
  if (span.bold) {
    const bold = document.createElement("b");
    bold.append(node);
    node = bold;
  }
  return node;
}

function skipped(node, root) {
  for (let at = node; at && at !== root; at = at.parentNode) {
    if (at.nodeType === 1 && at.dataset.skip) return true;
  }
  return false;
}

// The text of `root` as the replica holds it: its text nodes joined,
// leaving out markers.
function textOf(root) {
  let text = "";
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (!skipped(node, root)) text += node.data;
  }
  return text;
}

// The offset in the text of a position in the element.
export function offsetOf(root, container, offset) {
  if (!container || !root.contains(container)) return null;
  const range = document.createRange();
  range.setStart(root, 0);
  range.setEnd(container, offset);
  let total = 0;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    // A text node that starts after the position ends the count.
    if (range.comparePoint(node, 0) > 0) break;
    if (skipped(node, root)) continue;
    if (range.comparePoint(node, node.data.length) <= 0) {
      total += node.data.length;
    } else if (node === container) {
      total += offset;
    }
  }
  return total;
}

// The position in the element of an offset in the text.
function positionOf(root, offset) {
  let left = offset;
  let last = null;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (skipped(node, root)) continue;
    if (left <= node.data.length) return [node, left];
    left -= node.data.length;
    last = node;
  }
  return last ? [last, last.data.length] : [root, 0];
}

// The selection inside `root` as offsets in the text, or null if the
// selection is not inside it.
export function selectionIn(root) {
  const selection = document.getSelection();
  if (!selection || selection.rangeCount === 0) return null;
  const anchor = offsetOf(root, selection.anchorNode, selection.anchorOffset);
  const focus = offsetOf(root, selection.focusNode, selection.focusOffset);
  if (anchor === null || focus === null) return null;
  return { anchor, focus, start: Math.min(anchor, focus), end: Math.max(anchor, focus) };
}

export function select(root, anchor, focus = anchor) {
  const selection = document.getSelection();
  if (!selection) return;
  const [anchorNode, anchorOffset] = positionOf(root, anchor);
  const [focusNode, focusOffset] = positionOf(root, focus);
  selection.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset);
}

// Binds an editable element to a blip of a conversation replica.
//
// `options.changed()` is called after each change made here, and
// `options.moved()` when the selection moves.
export class Editor {
  constructor(element, conversation, blip, options) {
    this.element = element;
    this.conversation = conversation;
    this.blip = blip;
    this.options = options;
    this.carets = [];
    this.anchors = [];
    this.composing = false;
    element.contentEditable = "true";
    element.spellcheck = true;
    element.addEventListener("beforeinput", (event) => this.beforeInput(event));
    element.addEventListener("input", () => {
      if (!this.composing) this.reconcile();
    });
    element.addEventListener("compositionstart", () => {
      this.composing = true;
    });
    element.addEventListener("compositionend", () => {
      this.composing = false;
      this.reconcile();
    });
    element.addEventListener("keydown", (event) => this.keyDown(event));
    this.redraw();
  }

  text() {
    return this.conversation.textOf(this.blip);
  }

  // Draws the element again from the replica, keeping the selection where
  // it was in the text even if the text around it changed.
  redraw(place = null) {
    if (this.composing) return;
    const text = this.text();
    const focused = document.activeElement === this.element;
    // The selection as it was last seen here, as positions that follow the
    // text.
    const keep = place === null && focused && text ? this.before : null;
    const blip = this.conversation.blip(this.blip);
    draw(this.element, blip ? blip.spans : [], this.carets, this.anchors);
    if (place !== null) {
      select(this.element, place.anchor, place.focus);
    } else if (keep && text) {
      try {
        const anchor = this.conversation.doc.getCursorPos(keep.anchor).offset;
        const focus = this.conversation.doc.getCursorPos(keep.focus).offset;
        select(this.element, anchor, focus);
      } catch {
        // The text the selection was in is gone.
      }
    }
    this.remember();
  }

  // Remembers the selection as positions that follow the text, so that it
  // can be put back after someone else's change.
  remember() {
    const text = this.text();
    const selection = text ? selectionIn(this.element) : null;
    if (!selection) {
      this.before = null;
      return;
    }
    const length = text.length;
    this.before = {
      anchor: text.getCursor(Math.min(selection.anchor, length), 0),
      focus: text.getCursor(Math.min(selection.focus, length), 0),
    };
    if (!this.before.anchor || !this.before.focus) this.before = null;
  }

  // Replaces the text from `start` to `end` with `insert` and puts the
  // caret after it.
  replace(start, end, insert) {
    const text = this.text();
    if (!text) return;
    const length = text.length;
    const from = Math.max(0, Math.min(start, length));
    const to = Math.max(from, Math.min(end, length));
    this.conversation.editBlip(this.blip, from, to - from, insert);
    this.conversation.doc.commit();
    this.redraw({ anchor: from + insert.length, focus: from + insert.length });
    this.options.changed();
  }

  // The stretch of text an input event is about.
  rangeOf(event) {
    const ranges = event.getTargetRanges ? event.getTargetRanges() : [];
    if (ranges.length > 0) {
      const start = offsetOf(this.element, ranges[0].startContainer, ranges[0].startOffset);
      const end = offsetOf(this.element, ranges[0].endContainer, ranges[0].endOffset);
      if (start !== null && end !== null) return { start: Math.min(start, end), end: Math.max(start, end) };
    }
    return selectionIn(this.element);
  }

  beforeInput(event) {
    if (event.isComposing || event.inputType === "insertCompositionText") return;
    const range = this.rangeOf(event);
    if (!range) {
      event.preventDefault();
      return;
    }
    const type = event.inputType;
    if (type === "formatBold" || type === "formatItalic") {
      event.preventDefault();
      this.toggle(type === "formatBold" ? "bold" : "italic");
      return;
    }
    if (type.startsWith("delete")) {
      event.preventDefault();
      if (range.end > range.start) this.replace(range.start, range.end, "");
      return;
    }
    if (type === "insertParagraph" || type === "insertLineBreak") {
      event.preventDefault();
      this.replace(range.start, range.end, "\n");
      return;
    }
    if (type.startsWith("insert")) {
      event.preventDefault();
      // Pasted and dropped content is taken as plain text.
      const data = event.data ?? event.dataTransfer?.getData("text/plain") ?? "";
      if (data !== "" || range.end > range.start) {
        this.replace(range.start, range.end, data.replace(/\r\n?/g, "\n"));
      }
      return;
    }
    // Anything else the browser would do to the element by itself (history,
    // formatting this editor does not offer) is not let through.
    event.preventDefault();
  }

  // Brings the replica level with the element after the browser changed
  // the element by itself, as it does while an input method composes: the
  // difference between the two texts is applied as one replacement.
  reconcile() {
    const text = this.text();
    if (!text) return;
    const was = text.toString();
    const now = textOf(this.element);
    if (was === now) {
      this.remember();
      return;
    }
    let prefix = 0;
    const shortest = Math.min(was.length, now.length);
    while (prefix < shortest && was[prefix] === now[prefix]) prefix += 1;
    let suffix = 0;
    while (
      suffix < shortest - prefix &&
      was[was.length - 1 - suffix] === now[now.length - 1 - suffix]
    ) {
      suffix += 1;
    }
    const selection = selectionIn(this.element);
    this.conversation.editBlip(
      this.blip,
      prefix,
      was.length - prefix - suffix,
      now.slice(prefix, now.length - suffix),
    );
    this.conversation.doc.commit();
    const caret = selection ? selection.focus : now.length - suffix;
    this.redraw({ anchor: caret, focus: caret });
    this.options.changed();
  }

  keyDown(event) {
    if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
    const key = event.key.toLowerCase();
    if (key === "b" || key === "i") {
      event.preventDefault();
      this.toggle(key === "b" ? "bold" : "italic");
    } else if (key === "z" || key === "y") {
      // Undo would have to be undo of this user's own changes only, which
      // is not built yet; the browser's own would corrupt the element.
      event.preventDefault();
    }
  }

  // Whether every character of a stretch carries a mark.
  has(mark, start, end) {
    const blip = this.conversation.blip(this.blip);
    let at = 0;
    for (const span of blip ? blip.spans : []) {
      const from = at;
      at += span.text.length;
      if (at <= start || from >= end) continue;
      if (mark === "link" ? span.link === null : span[mark] !== true) return false;
    }
    return true;
  }

  // Sets a mark on the selection, or clears it if all of the selection
  // has it.
  toggle(mark, value = true) {
    const selection = selectionIn(this.element);
    if (!selection || selection.end === selection.start) return;
    const clear = this.has(mark, selection.start, selection.end);
    this.conversation.formatBlip(
      this.blip,
      selection.start,
      selection.end,
      mark,
      clear ? null : value,
    );
    this.conversation.doc.commit();
    this.redraw({ anchor: selection.anchor, focus: selection.focus });
    this.options.changed();
  }
}

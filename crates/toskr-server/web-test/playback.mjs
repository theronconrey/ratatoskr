// The slider check for playback, driven through Chrome's debugging
// protocol: one user writes a wave in several steps, opens its history,
// steps back through the earlier states and returns to the current one,
// and the script reports what the page showed at each step.
//
// Usage:
//   node playback.mjs http://HOST:PORT ADDRESS PASSWORD [SHOTS_DIR]
//
// See chrome.mjs for what it needs.

import { join } from "node:path";
import { Browser, sleep } from "./chrome.mjs";

const [site, ADDRESS, PASSWORD, shots] = process.argv.slice(2);

function check(condition, what) {
  if (!condition) throw new Error(`check failed: ${what}`);
}

// The texts of the messages the live conversation shows.
const LIVE = `[...document.querySelectorAll("#conversation .blip-text")].map((text) => text.textContent)`;
// What the page shows while the history bar is open.
const PLAYBACK = `(() => {
  const where = document.querySelector("#playback-where");
  const slider = document.querySelector("#playback-slider");
  const past = document.querySelector("#past");
  const live = document.querySelector("#conversation");
  return {
    seq: Number(where.dataset.seq),
    showing: where.dataset.showing,
    said: where.textContent,
    slider: Number(slider.value),
    end: Number(slider.max),
    pastShown: !past.hidden,
    liveShown: !live.hidden,
    past: [...past.querySelectorAll(".blip-text")].map((text) => text.textContent),
    live: [...live.querySelectorAll(".blip-text")].map((text) => text.textContent),
    editableInPast: past.querySelectorAll('[contenteditable="true"]').length,
    canAddMessage: !document.querySelector("#add-blip").hidden,
    participants: [...document.querySelectorAll("#participants .name")].map((name) => name.textContent),
  };
})()`;

const seen = { steps: [] };
const browser = await Browser.launch(9341);
try {
  const title = `Playback ${new Date().toISOString()}`;
  await browser.signIn(site, ADDRESS, PASSWORD);
  await browser.click("#new-wave-title");
  await browser.type(title);
  await browser.click("#new-wave button[type=submit]");
  await browser.until(`!document.querySelector("#open-wave").hidden`, "the new wave to open");

  // The wave is written in steps, and what it showed after each is kept
  // to compare with what playback shows later.
  const written = [await browser.value(LIVE)];
  const settle = async (texts, what) => {
    await browser.until(`JSON.stringify(${LIVE}) === ${JSON.stringify(JSON.stringify(texts))}`, what);
    // Long enough for the change to have been sent and logged.
    await sleep(400);
    written.push(texts);
  };
  await browser.click("#add-blip-text");
  await browser.type("One");
  await browser.click("#add-blip button");
  await settle(["One"], "the first message");
  await browser.caret(3, "#conversation .blip-text");
  await browser.type(" two");
  await settle(["One two"], "the first message to grow");
  await browser.click("#add-blip-text");
  await browser.type("Second");
  await browser.click("#add-blip button");
  await settle(["One two", "Second"], "the second message");
  await browser.caret(7, "#conversation .blip-text");
  await browser.type(" three");
  await settle(["One two three", "Second"], "the first message to grow again");
  seen.written = written;

  // Open the history. It starts at the end: the wave as it is now.
  await browser.click("#history-toggle");
  await browser.until(`!document.querySelector("#playback").hidden`, "the history bar");
  await browser.until(`document.querySelector("#playback-where").dataset.showing === "now"`, "the end");
  const atOpening = await browser.value(PLAYBACK);
  seen.atOpening = atOpening;
  check(atOpening.seq === atOpening.end && atOpening.end >= 5, "the history has several steps");
  check(atOpening.liveShown && !atOpening.pastShown, "the live wave is shown at the end");
  check(JSON.stringify(atOpening.live) === JSON.stringify(written.at(-1)), "the wave as it is now");

  // Step back, one step at a time, to before anything happened.
  const shownAt = async (seq, what) => {
    await browser.until(
      `(() => { const where = document.querySelector("#playback-where");
        return where.dataset.seq === "${seq}" && where.dataset.showing !== "loading"; })()`,
      what,
    );
    return browser.value(PLAYBACK);
  };
  for (let seq = atOpening.end - 1; seq >= 0; seq -= 1) {
    // From the moment of the click, before the earlier state has arrived,
    // the live wave is put away and cannot be typed in.
    const atOnce = await browser.value(`(() => {
      document.querySelector("#playback-back").click();
      return {
        liveShown: !document.querySelector("#conversation").hidden,
        canAddMessage: !document.querySelector("#add-blip").hidden,
        focusInLive: document.querySelector("#conversation").contains(document.activeElement),
      };
    })()`);
    check(
      !atOnce.liveShown && !atOnce.canAddMessage && !atOnce.focusInLive,
      `the live wave is put away as soon as step ${seq} is asked for`,
    );
    const step = await shownAt(seq, `step ${seq} going back`);
    check(step.showing === "past" && step.pastShown && !step.liveShown, `step ${seq} is an earlier state`);
    check(step.slider === seq, `the slider is at step ${seq}`);
    check(step.editableInPast === 0 && !step.canAddMessage, `step ${seq} cannot be edited`);
    seen.steps.push({ seq, texts: step.past, said: step.said, participants: step.participants });
    if (shots && seq === Math.floor(atOpening.end / 2)) {
      await browser.screenshot(join(shots, "playback-an-earlier-state.png"));
    }
  }
  check(await browser.value(`document.querySelector("#playback-back").disabled`), "nothing before the start");
  if (shots) await browser.screenshot(join(shots, "playback-before-anything.png"));

  // Going back passed through each state the wave was written in, in
  // reverse order, each exactly as it was at the time.
  const distinct = [];
  for (const step of seen.steps) {
    const key = JSON.stringify(step.texts);
    if (distinct.at(-1) !== key) distinct.push(key);
  }
  seen.distinctEarlierStates = distinct.map((key) => JSON.parse(key));
  let from = 0;
  for (const state of written.slice(0, -1).reverse()) {
    const found = distinct.indexOf(JSON.stringify(state), from);
    check(found >= 0, `playback showed ${JSON.stringify(state)} in its place`);
    from = found + 1;
  }
  check(distinct.length >= 3, "at least three different earlier states were shown");
  check(JSON.stringify(seen.steps.at(-1).texts) === "[]", "the start is an empty wave");
  check(seen.steps.at(-1).participants.length === 0, "nobody took part before the wave was made");
  check(seen.steps.at(-2).participants.join() === ADDRESS, "then its maker did");

  // The slider itself: dragged to the middle, it shows that step.
  const middle = Math.floor(atOpening.end / 2);
  await browser.value(`(() => {
    const slider = document.querySelector("#playback-slider");
    slider.value = "${middle}";
    slider.dispatchEvent(new Event("input", { bubbles: true }));
  })()`);
  const dragged = await shownAt(middle, "the slider's step");
  seen.sliderDraggedTo = { seq: middle, texts: dragged.past };
  check(
    JSON.stringify(dragged.past) === JSON.stringify(seen.steps.find((step) => step.seq === middle).texts),
    "the slider shows the same as stepping there",
  );
  // Moving away and straight back, before the other step has arrived,
  // leaves the step that was shown on screen, not a notice in its place.
  await browser.value(`(() => {
    document.querySelector("#playback-forward").click();
    document.querySelector("#playback-back").click();
  })()`);
  await sleep(600);
  const returned = await shownAt(middle, "the step returned to");
  seen.awayAndBack = { seq: middle, texts: returned.past, showing: returned.showing };
  check(
    returned.showing === "past" && JSON.stringify(returned.past) === JSON.stringify(dragged.past),
    "the step returned to is drawn",
  );
  check(
    !(await browser.value(`document.querySelector("#past").textContent.includes("Fetching")`)),
    "no notice is left over it",
  );
  // The slider with the keyboard, as someone using it without a mouse would.
  await browser.value(`document.querySelector("#playback-slider").focus()`);
  await browser.press("ArrowRight", 39);
  const keyed = await shownAt(middle + 1, "one step on with the arrow key");
  seen.arrowKeyTo = { seq: middle + 1, texts: keyed.past.length ? keyed.past : keyed.live };

  // Step forward, then back to now: the current wave, live again.
  await browser.click("#playback-forward");
  await shownAt(middle + 2, "one step forward");
  await browser.click("#playback-now");
  const now = await shownAt(atOpening.end, "the return to now");
  seen.backToNow = { seq: now.seq, showing: now.showing, texts: now.live };
  check(now.showing === "now" && now.liveShown && !now.pastShown, "the live wave is shown again");
  check(JSON.stringify(now.live) === JSON.stringify(written.at(-1)), "it is the wave as it is now");
  check(now.canAddMessage, "and it can be written in");
  check(await browser.value(`document.querySelector("#playback-forward").disabled`), "nothing after now");

  // It really is live: typing changes it, the change is logged, and the
  // history grows by it with playback staying at the end.
  await browser.caret(13, "#conversation .blip-text");
  await browser.type("!");
  await browser.until(`(${LIVE})[0] === "One two three!"`, "the live message to take the typing");
  await browser.until(`Number(document.querySelector("#playback-slider").max) > ${atOpening.end}`, "the history to grow");
  const after = await browser.value(PLAYBACK);
  seen.afterTypingAtNow = { seq: after.seq, end: after.end, showing: after.showing, texts: after.live };
  check(after.seq === after.end && after.showing === "now", "playback stays at the end as the wave grows");
  if (shots) await browser.screenshot(join(shots, "playback-back-to-now.png"));
  // And the state just left is now one step back.
  await browser.click("#playback-back");
  const previous = await shownAt(after.end - 1, "the step before the new one");
  check(previous.past[0] === "One two three", "the state before the last typing");
  await browser.click("#playback-now");
  await shownAt(after.end, "the end again");

  // Closing the bar leaves the live wave.
  await browser.click("#history-toggle");
  await browser.until(`document.querySelector("#playback").hidden`, "the bar to close");
  check(await browser.value(`!document.querySelector("#conversation").hidden && document.querySelector("#past").hidden`), "the live wave remains");

  seen.problems = browser.problems;
  check(browser.problems.length === 0, "the page logged no errors");
  process.stdout.write(`${JSON.stringify(seen, null, 2)}\n`);
} catch (error) {
  if (shots) await browser.screenshot(join(shots, "playback-failure.png")).catch(() => {});
  const state = await browser.value(`({
    status: document.querySelector("#status")?.textContent,
    wave: document.querySelector("#wave-problem")?.textContent,
    where: document.querySelector("#playback-where")?.textContent,
  })`).catch(() => null);
  process.stderr.write(`${error.stack}\nstate: ${JSON.stringify(state)}\nproblems: ${JSON.stringify(browser.problems)}\nseen so far: ${JSON.stringify(seen)}\n`);
  process.exitCode = 1;
} finally {
  browser.close();
}

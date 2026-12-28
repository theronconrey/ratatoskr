// The two-browsers check for the web client, driven through Chrome's
// debugging protocol: two separate Chrome instances sign in as different
// users, open one wave and type into the same message, and the script
// reports what each of them shows.
//
// Usage:
//   node two-browsers.mjs http://HOST:PORT FIRST SECOND PASSWORD [SHOTS_DIR]
//
// FIRST and SECOND are the addresses of two accounts with the same
// password. See chrome.mjs for what it needs.

import { join } from "node:path";
import { Browser } from "./chrome.mjs";

const [site, FIRST, SECOND, PASSWORD, shots] = process.argv.slice(2);

// What a page shows of the first message.
const SHOWN = `(() => {
  const blip = document.querySelector(".blip");
  if (!blip) return null;
  const text = blip.querySelector(".blip-text");
  return {
    text: [...text.childNodes].map((node) => node.textContent).join(""),
    carets: [...text.querySelectorAll(".caret")].map((caret) => caret.dataset.label),
    here: [...blip.querySelectorAll(".here")].map((chip) => chip.textContent),
    bold: [...text.querySelectorAll("b")].map((bold) => bold.textContent),
    unread: blip.classList.contains("unread"),
    author: blip.querySelector(".author").textContent,
  };
})()`;
const LIST = `[...document.querySelectorAll("#wave-list a")].map((link) => ({
  title: link.querySelector(".title").textContent,
  unread: link.querySelector(".count")?.textContent ?? "0",
}))`;

const seen = {};
const first = await Browser.launch(9331);
const second = await Browser.launch(9332);
try {
  const title = `Two browsers ${new Date().toISOString()}`;

  // The first user signs in, starts a wave, adds the second and writes.
  await first.signIn(site, FIRST, PASSWORD);
  await first.click("#new-wave-title");
  await first.type(title);
  await first.click("#new-wave button[type=submit]");
  await first.until(`!document.querySelector("#open-wave").hidden`, "the new wave to open");
  await first.click("#participant-address");
  await first.type(SECOND);
  await first.click("#add-participant button[type=submit]");
  await first.until(`document.querySelectorAll("#participants li").length === 2`, "two participants");
  await first.click("#add-blip-text");
  await first.type("Hello world");
  await first.click("#add-blip button");
  await first.until(`!!document.querySelector(".blip")`, "the first message");

  // The second user signs in, in another browser, and finds the wave in
  // the list with one unread message.
  await second.signIn(site, SECOND, PASSWORD);
  await second.until(`(${LIST}).some((wave) => wave.title === ${JSON.stringify(title)})`, "the wave in the list");
  seen.listBeforeReading = (await second.value(LIST)).find((wave) => wave.title === title);
  await second.click(`#wave-list a`);
  await second.until(`!!document.querySelector(".blip")`, "the message in the second browser");
  seen.secondOnOpening = await second.value(SHOWN);
  // Having been on screen for a moment, it is marked read.
  await second.until(`!document.querySelector(".blip").classList.contains("unread")`, "the message to be read");
  await second.until(`(${LIST}).find((wave) => wave.title === ${JSON.stringify(title)}).unread === "0"`, "the count to clear");
  seen.listAfterReading = (await second.value(LIST)).find((wave) => wave.title === title);

  // The second user types at the end of the message. The first sees the
  // text appear and an indicator of who is typing where.
  await second.caret(11);
  await second.type(" from Bob");
  await first.until(`(${SHOWN}).text === "Hello world from Bob"`, "the first browser to show the typing");
  await first.until(`(${SHOWN}).carets.length === 1`, "the author indicator in the first browser");
  seen.firstWhileSecondTypes = await first.value(SHOWN);
  if (shots) await first.screenshot(join(shots, "first-sees-second-typing.png"));

  // The first user types at the start, at the same time as the second
  // goes on at the end. Both end with the same text.
  await first.caret(0);
  await Promise.all([first.type("Ada says: "), second.type("!")]);
  const whole = "Ada says: Hello world from Bob!";
  await first.until(`(${SHOWN}).text === ${JSON.stringify(whole)}`, "the first browser to settle");
  await second.until(`(${SHOWN}).text === ${JSON.stringify(whole)}`, "the second browser to settle");
  await second.until(`(${SHOWN}).carets.length === 1`, "the author indicator in the second browser");
  seen.secondWhileFirstTypes = await second.value(SHOWN);
  if (shots) await second.screenshot(join(shots, "second-sees-first-typing.png"));

  // Formatting and deleting with the keyboard travel too: the first user
  // removes a character and makes a word bold.
  await first.press("Backspace", 8);
  await first.value(`(() => {
    const text = document.querySelector(".blip-text");
    const walker = document.createTreeWalker(text, NodeFilter.SHOW_TEXT);
    const node = walker.nextNode();
    document.getSelection().setBaseAndExtent(node, 0, node, 3);
  })()`);
  await first.press("b", 66, 2);
  await second.until(`(${SHOWN}).bold.join("") === "Ada"`, "bold to reach the second browser");
  seen.secondAtTheEnd = await second.value(SHOWN);
  seen.firstAtTheEnd = await first.value(SHOWN);
  if (shots) await second.screenshot(join(shots, "second-at-the-end.png"));

  // A reply from the second user appears as a thread for the first.
  await second.click(".blip-tools button:nth-of-type(4)");
  await second.until(`!!document.querySelector(".reply-box textarea")`, "the reply box");
  await second.type("Agreed");
  await second.click(".reply-box button[type=submit]");
  await first.until(`document.querySelectorAll(".thread .blip").length === 1`, "the reply in the first browser");
  seen.replyInFirst = await first.value(`(() => {
    const reply = document.querySelector(".thread .blip");
    return { text: reply.querySelector(".blip-text").textContent, author: reply.querySelector(".author").textContent };
  })()`);
  if (shots) await first.screenshot(join(shots, "first-at-the-end.png"));

  seen.problems = { first: first.problems, second: second.problems };
  process.stdout.write(`${JSON.stringify(seen, null, 2)}\n`);
} catch (error) {
  if (shots) {
    await first.screenshot(join(shots, "failure-first.png")).catch(() => {});
    await second.screenshot(join(shots, "failure-second.png")).catch(() => {});
  }
  const state = `({
    address: document.querySelector("#address")?.value,
    problem: document.querySelector("#sign-in-problem")?.textContent,
    status: document.querySelector("#status")?.textContent,
    wave: document.querySelector("#wave-problem")?.textContent,
  })`;
  for (const browser of [first, second]) {
    seen[browser === first ? "firstState" : "secondState"] = await browser.value(state).catch(() => null);
  }
  process.stderr.write(`${error.stack}\nproblems: ${JSON.stringify({ first: first.problems, second: second.problems })}\nseen so far: ${JSON.stringify(seen)}\n`);
  process.exitCode = 1;
} finally {
  first.close();
  second.close();
}

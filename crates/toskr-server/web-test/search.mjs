// Search, contacts and notification settings in the web client, driven through Chrome's debugging
// protocol: one user writes two waves, types a search a character at a
// time, and keeps and uses a contact. The script reports what the page
// showed. G1.7 has no manual check; this is extra evidence that the page
// does what the server's tests show the server does.
//
// Usage:
//   node search.mjs http://HOST:PORT ADDRESS PASSWORD CONTACT [SHOTS_DIR]
//
// CONTACT is the address of another account. See chrome.mjs for what it
// needs.

import { join } from "node:path";
import { Browser, sleep } from "./chrome.mjs";

const [site, ADDRESS, PASSWORD, CONTACT, shots] = process.argv.slice(2);

function check(condition, what) {
  if (!condition) throw new Error(`check failed: ${what}`);
}

const SEARCH = `(() => {
  const results = document.querySelector("#search-results");
  return {
    query: results.dataset.query ?? null,
    shown: !results.hidden,
    titles: [...results.querySelectorAll(".title")].map((title) => title.textContent),
    marked: [...results.querySelectorAll("mark")].map((mark) => mark.textContent),
    snippets: [...results.querySelectorAll(".snippet")].map((snippet) => snippet.textContent),
    nothing: !document.querySelector("#no-results").hidden,
    listShown: !document.querySelector("#wave-list").hidden,
  };
})()`;
const CONTACTS = `[...document.querySelectorAll("#contact-list li")].map((item) => ({
  text: item.querySelector(".who-is").firstChild.textContent,
  address: item.dataset.address,
  buttons: [...item.querySelectorAll("button")].map((button) => button.textContent),
}))`;

const seen = { typed: [] };
const browser = await Browser.launch(9351);
try {
  const stamp = Date.now().toString(36);
  const garden = `Garden notes ${stamp}`;
  const trip = `Trip plan ${stamp}`;
  await browser.signIn(site, ADDRESS, PASSWORD);

  const newWave = async (title, message) => {
    await browser.click("#new-wave-title");
    await browser.type(title);
    await browser.click("#new-wave button[type=submit]");
    await browser.until(
      `document.querySelector("#wave-title").textContent === ${JSON.stringify(title)} && !document.querySelector("#open-wave").hidden`,
      `${title} to open`,
    );
    await browser.click("#add-blip-text");
    await browser.type(message);
    await browser.click("#add-blip button");
    await browser.until(`document.querySelectorAll("#conversation .blip").length === 1`, "its message");
    await sleep(300);
  };
  await newWave(garden, "Tomatoes and basil by the wall");
  await newWave(trip, "We could go to Lisbon in May");

  // Typing a search one character at a time: after each, the page shows
  // the answer for exactly what has been typed so far.
  const shownFor = async (query) => {
    await browser.until(
      `document.querySelector("#search-results").dataset.query === ${JSON.stringify(query)}`,
      `the answer for ${JSON.stringify(query)}`,
    );
    return browser.value(SEARCH);
  };
  await browser.click("#search");
  let typed = "";
  for (const character of "lisbon") {
    typed += character;
    await browser.type(character);
    const now = await shownFor(typed);
    seen.typed.push({ query: typed, titles: now.titles, marked: now.marked });
    check(now.shown && !now.listShown, `results replace the list at ${typed}`);
    check(now.titles.length === 1 && now.titles[0] === trip, `${typed} finds the trip`);
    check(now.marked.join() === "Lisbon", `${typed} marks the word`);
  }
  if (shots) await browser.screenshot(join(shots, "search-as-typed.png"));
  // Typing on past what is there, the answer empties and says so.
  await browser.type("x");
  const none = await shownFor("lisbonx");
  seen.noMatch = { titles: none.titles, nothing: none.nothing };
  check(none.titles.length === 0 && none.nothing, "nothing is found for lisbonx");
  // Escape clears the box and brings the list of waves back.
  await browser.press("Escape", 27);
  await browser.until(`document.querySelector("#search-results").hidden`, "the list to come back");
  const cleared = await browser.value(SEARCH);
  check(cleared.listShown && !cleared.nothing, "the list of waves is back");
  check(
    (await browser.value(`document.querySelectorAll("#wave-list li").length`)) >= 2,
    "with both waves in it",
  );

  // A word of the other wave, and a word of a title.
  await browser.type("bas");
  const basil = await shownFor("bas");
  seen.otherWave = { titles: basil.titles, snippets: basil.snippets };
  check(basil.titles.join() === garden && basil.marked.join() === "basil", "bas finds the garden");
  await browser.press("Escape", 27);
  await browser.type("garden");
  const byTitle = await shownFor("garden");
  seen.byTitle = { titles: byTitle.titles, snippets: byTitle.snippets };
  check(byTitle.titles.join() === garden, "a wave is found by its title");

  // A result opens its wave.
  await browser.click("#search-results a");
  await browser.until(
    `document.querySelector("#wave-title").textContent === ${JSON.stringify(garden)}`,
    "the found wave to open",
  );
  // The answer on screen follows the waves: with a search showing, a
  // message typed into the open wave is found without touching the box.
  await browser.value(`(() => {
    const box = document.querySelector("#search");
    box.focus();
    box.value = "";
    box.dispatchEvent(new Event("input", { bubbles: true }));
  })()`);
  await browser.type("lisbon");
  check((await shownFor("lisbon")).titles.join() === trip, "only the trip has lisbon so far");
  await browser.click("#add-blip-text");
  await browser.type("Tiles like the ones in Lisbon");
  await browser.click("#add-blip button");
  await browser.until(`(${SEARCH}).titles.length === 2`, "the search on screen to take in the new message");
  const followed = await browser.value(SEARCH);
  seen.followsChanges = { query: followed.query, titles: [...followed.titles].sort() };
  check(followed.titles.includes(garden) && followed.titles.includes(trip), "both waves have it now");
  if (shots) await browser.screenshot(join(shots, "search-two-waves.png"));
  await browser.value(`(() => {
    const box = document.querySelector("#search");
    box.value = "";
    box.dispatchEvent(new Event("input", { bubbles: true }));
  })()`);

  // Contacts: one is added, listed, offered when adding someone to a
  // wave, used to add them, and removed.
  check((await browser.value(CONTACTS)).length === 0, "no contacts to begin with");
  await browser.click("#contact-address");
  await browser.type(CONTACT);
  await browser.click("#contact-name");
  await browser.type("Bob B.");
  await browser.click("#add-contact button[type=submit]");
  await browser.until(`(${CONTACTS}).length === 1`, "the contact to be listed");
  const listed = await browser.value(CONTACTS);
  seen.contactListed = listed;
  check(listed[0].address === CONTACT && listed[0].text === "Bob B.", "listed with its name");
  check(listed[0].buttons.join() === "Add to wave,Remove", "offered for the open wave");
  check(
    (await browser.value(`[...document.querySelectorAll("#contact-options option")].map((option) => option.value).join()`)) === CONTACT,
    "offered where an address is typed for a wave",
  );
  await browser.click("#contact-list button");
  await browser.until(`document.querySelectorAll("#participants li").length === 2`, "the contact to join the wave");
  const joined = await browser.value(`[...document.querySelectorAll("#participants .name")].map((name) => name.textContent)`);
  seen.addedToWave = joined;
  check(joined.includes(CONTACT), "the contact takes part in the wave");
  await browser.until(`(${CONTACTS})[0].buttons.join() === "Remove"`, "no offer to add someone already there");
  if (shots) await browser.screenshot(join(shots, "contacts.png"));
  // Kept by the server: there after the page is loaded again.
  await browser.signIn(site, ADDRESS, PASSWORD);
  await browser.until(`(${CONTACTS}).length === 1`, "the contact after signing in again");
  await browser.click("#contact-list button");
  await browser.until(`(${CONTACTS}).length === 0`, "the contact to be removed");
  seen.contactsAfterRemoval = await browser.value(CONTACTS);
  check(!(await browser.value(`document.querySelector("#no-contacts").hidden`)), "the list says it is empty");

  // Notification settings: the choice is offered, kept by the server, and
  // the page says plainly when nothing will be sent.
  const NOTIFY = `({
    mode: document.querySelector("#notify-mode").value,
    disabled: document.querySelector("#notify-mode").disabled,
    where: document.querySelector("#notify-where").textContent,
  })`;
  await browser.until(`!document.querySelector("#notify-mode").disabled`, "the notification choice");
  const before = await browser.value(NOTIFY);
  seen.notifyBefore = before;
  check(before.where.length > 0, "the page says where mail goes, or that it goes nowhere");
  await browser.value(`(() => {
    const mode = document.querySelector("#notify-mode");
    mode.value = "hourly";
    mode.dispatchEvent(new Event("change", { bubbles: true }));
  })()`);
  await sleep(400);
  await browser.signIn(site, ADDRESS, PASSWORD);
  await browser.until(`document.querySelector("#notify-mode").value === "hourly"`, "the choice to be kept");
  seen.notifyAfter = await browser.value(NOTIFY);
  await browser.value(`(() => {
    const mode = document.querySelector("#notify-mode");
    mode.value = "never";
    mode.dispatchEvent(new Event("change", { bubbles: true }));
  })()`);
  await sleep(300);

  seen.problems = browser.problems;
  check(browser.problems.length === 0, "the page logged no errors");
  process.stdout.write(`${JSON.stringify(seen, null, 2)}\n`);
} catch (error) {
  if (shots) await browser.screenshot(join(shots, "search-failure.png")).catch(() => {});
  const state = await browser.value(`({
    status: document.querySelector("#status")?.textContent,
    wave: document.querySelector("#wave-problem")?.textContent,
    contact: document.querySelector("#contact-problem")?.textContent,
    search: document.querySelector("#search")?.value,
  })`).catch(() => null);
  process.stderr.write(`${error.stack}\nstate: ${JSON.stringify(state)}\nproblems: ${JSON.stringify(browser.problems)}\nseen so far: ${JSON.stringify(seen)}\n`);
  process.exitCode = 1;
} finally {
  browser.close();
}

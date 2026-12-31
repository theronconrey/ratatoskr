// What a signed-in person sees while the server cannot reach its store, and
// that nothing they write meanwhile is lost: driven through Chrome, with
// another connection holding the store's file to itself for a while.
//
// Usage:
//   node store-trouble.mjs http://HOST:PORT ADDRESS PASSWORD STORE_FILE
//
// STORE_FILE is the file the server at that address has open, on this
// machine. See chrome.mjs for what else it needs.

import { DatabaseSync } from "node:sqlite";
import { Browser } from "./chrome.mjs";

const [site, ADDRESS, PASSWORD, file] = process.argv.slice(2);
const TEXTS = `[...document.querySelectorAll(".blip-text")].map((text) => text.textContent)`;
const PROBLEM = `document.querySelector("#wave-problem").textContent`;

// Each thing the server tries waits some seconds for the store, one after
// another.
const SLOW = 60000;

const check = (condition, what) => {
  if (!condition) throw new Error(`check failed: ${what}`);
};
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const store = new DatabaseSync(file);
const page = await Browser.launch(9341);
const other = await Browser.launch(9342);
try {
  await page.signIn(site, ADDRESS, PASSWORD);
  await page.click("#new-wave-title");
  await page.type("Store trouble");
  await page.click("#new-wave button[type=submit]");
  await page.until(`!document.querySelector("#open-wave").hidden`, "the new wave to open");
  await page.click("#add-blip-text");
  await page.type("Before");
  await page.click("#add-blip button");
  await page.until(`(${TEXTS}).length === 1`, "the first message");
  await pause(1000);

  store.exec("BEGIN EXCLUSIVE");
  await page.click("#add-blip-text");
  await page.type("During the trouble");
  await page.click("#add-blip button");
  await page.until(`(${PROBLEM}).includes("not saved yet")`, "to be told it is not saved", SLOW);
  check((await page.value(TEXTS)).includes("During the trouble"), "the text stays on screen");

  // Somebody signing in with the right password is not told it is wrong.
  await other.send("Page.navigate", { url: site });
  await other.until(`document.documentElement?.dataset.ready === "1"`, "the page to be ready");
  await other.click("#address");
  await other.type(ADDRESS);
  await other.click("#password");
  await other.type(PASSWORD);
  await other.click("#sign-in-form button[type=submit]");
  await other.until(`document.querySelector("#sign-in-problem").textContent !== ""`, "an answer", SLOW);
  const said = await other.value(`document.querySelector("#sign-in-problem").textContent`);
  check(said.includes("server has a problem"), `signing in is answered "${said}"`);
  store.exec("ROLLBACK");

  await page.until(`(${PROBLEM}) === ""`, "it to be saved", SLOW);
  // Another browser, which has only what the server has, shows it too.
  await other.signIn(site, ADDRESS, PASSWORD);
  await other.until(`document.querySelectorAll("#wave-list a").length > 0`, "the list");
  await other.click("#wave-list a");
  await other.until(`(${TEXTS}).length === 2`, "both messages");
  const texts = await other.value(TEXTS);
  check(texts.includes("During the trouble"), "what was written during it is on the server");
  process.stdout.write(`${JSON.stringify({ said, texts, problems: page.problems }, null, 2)}\n`);
} catch (error) {
  const state = `({ href: location.href, address: document.querySelector("#address")?.value, focus: document.activeElement?.id, said: document.querySelector("#sign-in-problem")?.textContent, wave: document.querySelector("#wave-problem")?.textContent })`;
  for (const browser of [page, other]) {
    process.stderr.write(`${JSON.stringify(await browser.value(state).catch(() => null))}\n`);
  }
  process.stderr.write(`${error.stack}\n`);
  process.exitCode = 1;
} finally {
  store.close();
  page.close();
  other.close();
}

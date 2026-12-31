// Whether somebody typing notices the server being restarted: driven
// through Chrome, with the server asked to stop and started again twice, the
// second time while the page is still recovering from the first. Every
// letter must end up on the page and on the server, and a reply half written
// must still be there.
//
// Usage:
//   node restarts.mjs TOSKR_BINARY STORE_FILE DOMAIN PORT ADDRESS PASSWORD [GAP]
//
// Starts its own server on 127.0.0.1:PORT with a store that has the account
// ADDRESS. GAP is how many letters are typed between the two stops (110).
// See chrome.mjs for what else it needs.

import { spawn } from "node:child_process";
import { Browser } from "./chrome.mjs";

const [binary, store, domain, port, ADDRESS, PASSWORD, gap = "110"] = process.argv.slice(2);
const site = `http://127.0.0.1:${port}/`;
const TEXT = `document.querySelector(".blip-text")?.textContent`;
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const check = (condition, what) => {
  if (!condition) throw new Error(`check failed: ${what}`);
};

const start = () =>
  spawn(binary, ["serve", "--store", store, "--domain", domain, "--listen", `127.0.0.1:${port}`], {
    stdio: "ignore",
  });
let server = start();
const stops = [];
const restart = () => {
  const asked = Date.now();
  server.once("exit", (code, signal) => {
    stops.push({ code, signal, ms: Date.now() - asked });
    setTimeout(() => {
      server = start();
    }, 1500);
  });
  server.kill("SIGTERM");
};

await pause(1000);
const page = await Browser.launch(9351);
const other = await Browser.launch(9352);
try {
  await page.signIn(site, ADDRESS, PASSWORD);
  await page.click("#new-wave-title");
  await page.type("Restarts");
  await page.click("#new-wave button[type=submit]");
  await page.until(`!document.querySelector("#open-wave").hidden`, "the new wave to open");
  await page.click("#add-blip-text");
  await page.type("Start:");
  await page.click("#add-blip button");
  await page.until(`!!document.querySelector(".blip")`, "the first message");
  await page.value(
    `[...document.querySelectorAll(".blip button")].find((button) => button.textContent === "Reply").click()`,
  );
  await page.type("half a reply");
  await page.caret(6);

  let expected = "Start:";
  for (let typed = 0; typed < 300; typed += 1) {
    const letter = String.fromCharCode(97 + (typed % 26));
    await page.type(letter);
    expected += letter;
    await pause(30);
    if (typed === 80 || typed === 80 + Number(gap)) restart();
  }
  await page.until(
    `document.querySelector("#status").textContent === "" && document.querySelector("#wave-problem").textContent === ""`,
    "the page to have recovered",
    30000,
  );
  check((await page.value(TEXT)) === expected, "every letter typed is on the page");
  check(
    (await page.value(`document.querySelector(".reply-box textarea")?.value`)) === "half a reply",
    "the half-written reply is still there",
  );
  // Another browser has only what the server has.
  await other.signIn(site, ADDRESS, PASSWORD);
  await other.until(`!!document.querySelector("#wave-list a")`, "the list");
  await other.click("#wave-list a");
  await other.until(`(${TEXT}) === ${JSON.stringify(expected)}`, "every letter to be on the server");
  check(
    stops.length === 2 && stops.every((stop) => stop.code === 0),
    `the server stopped by itself: ${JSON.stringify(stops)}`,
  );
  process.stdout.write(`${JSON.stringify({ stops, letters: expected.length })}\n`);
} catch (error) {
  process.stderr.write(`${error.stack}\n${await page.value(TEXT).catch(() => "")}\n`);
  process.exitCode = 1;
} finally {
  page.close();
  other.close();
  server.kill("SIGTERM");
}

// The two-browsers check for the web client, driven through Chrome's
// debugging protocol: two separate Chrome instances sign in as different
// users, open one wave and type into the same message, and the script
// reports what each of them shows.
//
// Usage:
//   node two-browsers.mjs http://HOST:PORT FIRST SECOND PASSWORD [SHOTS_DIR]
//
// FIRST and SECOND are the addresses of two accounts with the same
// password. Chrome is taken from CHROME, or `google-chrome`. Needs Node 22
// or later and nothing from npm.

import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [site, FIRST, SECOND, PASSWORD, shots] = process.argv.slice(2);
const CHROME = process.env.CHROME ?? "google-chrome";
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

class Browser {
  static async launch(port) {
    const browser = new Browser();
    browser.profile = mkdtempSync(join(tmpdir(), "toskr-chrome-"));
    browser.process = spawn(
      CHROME,
      [
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu",
        `--remote-debugging-port=${port}`,
        `--user-data-dir=${browser.profile}`,
        "--window-size=1100,900",
        "--no-first-run",
        "--disable-background-networking",
        "--disable-component-update",
        "about:blank",
      ],
      // Its own process group, so that the processes Chrome starts can
      // be stopped with it.
      { stdio: "ignore", detached: true },
    );
    let targets = null;
    for (let attempt = 0; attempt < 100 && !targets; attempt += 1) {
      await sleep(100);
      try {
        targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      } catch {
        targets = null;
      }
    }
    if (!targets) throw new Error("Chrome did not start");
    const page = targets.find((target) => target.type === "page");
    browser.socket = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      browser.socket.onopen = resolve;
      browser.socket.onerror = () => reject(new Error("could not reach Chrome"));
    });
    browser.next = 1;
    browser.waiting = new Map();
    browser.problems = [];
    browser.socket.onmessage = (event) => {
      const message = JSON.parse(event.data);
      if (message.id && browser.waiting.has(message.id)) {
        const { resolve, reject } = browser.waiting.get(message.id);
        browser.waiting.delete(message.id);
        if (message.error) reject(new Error(message.error.message));
        else resolve(message.result);
      } else if (message.method === "Runtime.exceptionThrown") {
        const details = message.params.exceptionDetails;
        browser.problems.push(details.exception?.description ?? details.text);
      } else if (message.method === "Log.entryAdded" && message.params.entry.level === "error") {
        browser.problems.push(`${message.params.entry.text} ${message.params.entry.url ?? ""}`);
      }
    };
    await browser.send("Runtime.enable");
    await browser.send("Log.enable");
    await browser.send("Page.enable");
    // A headless window does not have the focus a visible one would.
    await browser.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    return browser;
  }

  send(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = this.next;
      this.next += 1;
      this.waiting.set(id, { resolve, reject });
      this.socket.send(JSON.stringify({ id, method, params }));
    });
  }

  // Evaluates an expression in the page and returns its value.
  async value(expression) {
    const result = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (result.exceptionDetails) {
      throw new Error(result.exceptionDetails.exception?.description ?? "evaluation failed");
    }
    return result.result.value;
  }

  async until(expression, what) {
    const deadline = Date.now() + 15000;
    for (;;) {
      if (await this.value(expression)) return;
      if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
      await sleep(50);
    }
  }

  // Types text as the keyboard would, into whatever has the focus.
  async type(text) {
    for (const character of text) {
      await this.send("Input.dispatchKeyEvent", { type: "char", text: character });
    }
  }

  async press(key, code, modifiers = 0) {
    const event = { key, code: key, windowsVirtualKeyCode: code, modifiers };
    await this.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...event });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", ...event });
  }

  // Gives the first element matching a selector the focus and clicks it.
  async click(selector) {
    const found = await this.value(`(() => {
      const element = document.querySelector(${JSON.stringify(selector)});
      if (!element) return false;
      element.scrollIntoView({ block: "center" });
      element.focus();
      element.click();
      return true;
    })()`);
    if (!found) throw new Error(`nothing matches ${selector}`);
  }

  // Puts the caret at an offset in the text of the first message.
  async caret(offset) {
    await this.value(`(() => {
      const text = document.querySelector(".blip-text");
      text.focus();
      const walker = document.createTreeWalker(text, NodeFilter.SHOW_TEXT);
      let left = ${offset};
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (left <= node.data.length) {
          document.getSelection().setBaseAndExtent(node, left, node, left);
          return;
        }
        left -= node.data.length;
      }
    })()`);
    await sleep(250);
  }

  async screenshot(file) {
    const shot = await this.send("Page.captureScreenshot", { format: "png" });
    writeFileSync(file, Buffer.from(shot.data, "base64"));
  }

  async signIn(address) {
    await this.send("Page.navigate", { url: site });
    await this.until(`document.documentElement?.dataset.ready === "1"`, "the page to be ready");
    await this.click("#address");
    await this.type(address);
    await this.click("#password");
    await this.type(PASSWORD);
    await this.click("#sign-in-form button[type=submit]");
    await this.until(`!document.querySelector("#app").hidden`, `${address} to be signed in`);
  }

  close() {
    this.socket.close();
    try {
      process.kill(-this.process.pid);
    } catch {
      this.process.kill();
    }
    // Chrome may still be writing to its profile as it stops.
    try {
      rmSync(this.profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    } catch {
      // A leftover profile in the temporary directory does no harm.
    }
  }
}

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
  await first.signIn(FIRST);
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
  await second.signIn(SECOND);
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

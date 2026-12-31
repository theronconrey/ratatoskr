// A headless Chrome driven through its debugging protocol, for the checks
// that need a real browser. Chrome is taken from CHROME, or
// `google-chrome`. Needs Node 22 or later and nothing from npm.

import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const CHROME = process.env.CHROME ?? "google-chrome";
export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export class Browser {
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

  async until(expression, what, patience = 15000) {
    const deadline = Date.now() + patience;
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

  // Puts the caret at an offset in the text of the first message, or of
  // the first element matching `selector`.
  async caret(offset, selector = ".blip-text") {
    await this.value(`(() => {
      const text = document.querySelector(${JSON.stringify(selector)});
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

  // Loads the site and signs in.
  async signIn(site, address, password) {
    await this.send("Page.navigate", { url: site });
    await this.until(`document.documentElement?.dataset.ready === "1"`, "the page to be ready");
    await this.click("#address");
    await this.type(address);
    await this.click("#password");
    await this.type(password);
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

// A headless browser showing the demo, driven over the DevTools protocol:
// Node's own WebSocket, and whichever Chrome, Chromium or Edge is installed.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function browserPath() {
  if (process.env.BROWSER_PATH) return process.env.BROWSER_PATH;
  const windows = [process.env['ProgramFiles(x86)'], process.env.ProgramFiles].filter(Boolean).flatMap((p) => [join(p, 'Google/Chrome/Application/chrome.exe'), join(p, 'Microsoft/Edge/Application/msedge.exe')]);
  const mac = ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge'];
  const linux = ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser', 'microsoft-edge'].map((n) => `/usr/bin/${n}`);
  const found = [...windows, ...mac, ...linux].find(existsSync);
  if (!found) throw new Error('no Chrome, Chromium or Edge found: set BROWSER_PATH');
  return found;
}

export function freePort() {
  return new Promise((done, fail) => {
    const s = createServer();
    s.on('error', fail);
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => done(port));
    });
  });
}

/// The program tested.
export function paritas() {
  const exe = process.env.PARITAS_BIN || join(ROOT, 'target/debug', process.platform === 'win32' ? 'paritas.exe' : 'paritas');
  if (!existsSync(exe)) throw new Error(`${exe} is not there: cargo build -p paritas-cli`);
  return exe;
}

/// The demo and a page showing it. `errors` collects what went wrong in
/// the page's scripts.
export class Demo {
  static async open() {
    const d = new Demo();
    const exe = paritas();
    const port = await freePort();
    d.url = `http://127.0.0.1:${port}/`;
    d.server = spawn(exe, ['web', '--demo', '--listen', `127.0.0.1:${port}`], { stdio: 'ignore' });
    d.profile = mkdtempSync(join(tmpdir(), 'paritas-web-tests-'));
    d.browser = spawn(browserPath(), ['--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check', ...(process.env.CI ? ['--no-sandbox'] : []), '--remote-debugging-port=0', `--user-data-dir=${d.profile}`, 'about:blank'], { stdio: 'ignore' });
    const portFile = join(d.profile, 'DevToolsActivePort');
    // Locked while the browser writes it, on Windows.
    const written = () => {
      try {
        return readFileSync(portFile, 'utf8');
      } catch {
        return '';
      }
    };
    let ports = '';
    await d.until(() => (ports = written()).includes('\n'), 'the browser starts', 30000);
    const debug = ports.split('\n')[0];
    await d.until(async () => (await fetch(d.url).catch(() => null))?.ok, 'the demo answers');
    const pages = await (await fetch(`http://127.0.0.1:${debug}/json`)).json();
    d.socket = new WebSocket(pages.find((p) => p.type === 'page').webSocketDebuggerUrl);
    await new Promise((done, fail) => {
      d.socket.onopen = done;
      d.socket.onerror = () => fail(new Error('the browser does not answer'));
    });
    d.next = 1;
    d.waiting = new Map();
    d.errors = [];
    d.socket.onmessage = (m) => d.heard(JSON.parse(m.data));
    for (const domain of ['Page', 'Runtime', 'Log']) await d.send(`${domain}.enable`);
    await d.size(1440, 950);
    return d;
  }

  heard(m) {
    if (m.id) {
      if (!this.waiting.has(m.id)) return;
      const [done, fail] = this.waiting.get(m.id);
      this.waiting.delete(m.id);
      if (m.error) fail(new Error(m.error.message));
      else done(m.result);
    } else if (m.method === 'Runtime.exceptionThrown') {
      const e = m.params.exceptionDetails;
      this.errors.push(e.exception?.description || e.text);
    } else if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') {
      this.errors.push(m.params.args.map((a) => a.value ?? a.description).join(' '));
    } else if (m.method === 'Log.entryAdded' && m.params.entry.level === 'error' && m.params.entry.source !== 'network') {
      this.errors.push(m.params.entry.text);
    } else if (m.method === 'Fetch.requestPaused') {
      setTimeout(() => this.send('Fetch.continueRequest', { requestId: m.params.requestId }), this.slow);
    } else if (m.method === 'Page.loadEventFired') {
      this.loads = (this.loads || 0) + 1;
    } else if (m.method === 'Page.javascriptDialogOpening') {
      // Questions are answered with yes.
      this.asked = m.params.message;
      this.send('Page.handleJavaScriptDialog', { accept: true });
    }
  }

  send(method, params = {}, limit = 20000) {
    const id = this.next++;
    return new Promise((done, fail) => {
      // One asked of a page as it goes away may never be answered.
      const timer = setTimeout(() => {
        this.waiting.delete(id);
        fail(new Error(`no answer to ${method}`));
      }, limit);
      const ends = (f) => (v) => {
        clearTimeout(timer);
        f(v);
      };
      this.waiting.set(id, [ends(done), ends(fail)]);
      this.socket.send(JSON.stringify({ id, method, params }));
    });
  }

  /// What `code`, an expression, comes to in the page.
  async js(code, limit) {
    const r = await this.send('Runtime.evaluate', { expression: code, awaitPromise: true, returnByValue: true, userGesture: true }, limit);
    if (r.exceptionDetails) throw new Error(`${r.exceptionDetails.exception?.description || r.exceptionDetails.text}\n  in: ${code}`);
    return r.result.value;
  }

  /// Waits until `check` (code, or a function) holds.
  async until(check, what, wait = 15000) {
    const end = Date.now() + wait;
    for (;;) {
      if (typeof check === 'string' ? await this.js(check, 3000).catch(() => false) : await check()) return;
      if (Date.now() > end) {
        // What the page shows instead, to tell why.
        const shown = this.socket ? await this.js(`[...document.querySelectorAll('.page:not([hidden]), #gate:not([hidden])')].map((p) => (p.dataset.page || 'login') + ': ' + p.innerText.replace(/\\s+/g, ' ').slice(0, 600)).join(' | ')`, 3000).catch(() => '') : '';
        throw new Error(`waited too long: ${what || check}${shown ? `\n  the page shows ${shown}` : ''}`);
      }
      await sleep(100);
    }
  }

  /// Has files whose address has `part` in it come `ms` late; none, if 0.
  async delay(part, ms) {
    this.slow = ms;
    if (ms) await this.send('Fetch.enable', { patterns: [{ urlPattern: `*${part}*` }] });
    else await this.send('Fetch.disable');
  }

  size(width, height) {
    return this.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
  }

  async load(hash = '') {
    // A change of the hash alone would not load the page again.
    for (const url of ['about:blank', `${this.url}#/${hash}`]) {
      const before = this.loads || 0;
      await this.send('Page.navigate', { url });
      await this.until(() => this.loads > before, `${url} loads`);
    }
    await this.until('document.readyState === "complete" && typeof session !== "undefined" && session !== null', 'the page loads');
  }

  async login() {
    await this.load();
    await this.until('!document.getElementById("login-form").hidden');
    await this.js('document.getElementById("login-password").value = "demo"; document.getElementById("login-form").requestSubmit()');
    await this.until('!document.body.classList.contains("gated") && session.logged_in');
  }

  async go(route) {
    await this.js(`location.hash = ${JSON.stringify(`#/${route}`)}`);
    await sleep(150);
  }

  click(selector) {
    return this.js(`(() => { const e = document.querySelector(${JSON.stringify(selector)}); if (!e) throw new Error('nothing at ' + ${JSON.stringify(selector)}); e.click(); })()`);
  }

  /// Presses the button in `within` that says `text`.
  press(within, text) {
    return this.js(`(() => { const b = [...document.querySelectorAll(${JSON.stringify(`${within} button`)})].find((b) => b.textContent.trim() === ${JSON.stringify(text)}); if (!b) throw new Error('no button says ' + ${JSON.stringify(text)}); if (b.disabled) throw new Error(${JSON.stringify(text)} + ' cannot be pressed'); b.click(); })()`);
  }

  /// Fills a field, as a person does.
  set(id, value) {
    return this.js(`(() => { const e = document.getElementById(${JSON.stringify(id)}); if (e.type === 'checkbox') e.checked = ${JSON.stringify(value)}; else e.value = ${JSON.stringify(value)}; for (const t of ['input', 'change']) e.dispatchEvent(new Event(t, { bubbles: true })); })()`);
  }

  text(selector) {
    return this.js(`document.querySelector(${JSON.stringify(selector)})?.innerText ?? ''`);
  }

  async type(text) {
    for (const c of text) {
      if (c === '\n') {
        for (const type of ['keyDown', 'keyUp']) await this.send('Input.dispatchKeyEvent', { type, key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, ...(type === 'keyDown' ? { text: '\r' } : {}) });
      } else await this.send('Input.insertText', { text: c });
    }
  }

  async key(key, code, windowsVirtualKeyCode = 0) {
    for (const type of ['keyDown', 'keyUp']) await this.send('Input.dispatchKeyEvent', { type, key, code, windowsVirtualKeyCode });
  }

  async picture(file) {
    writeFileSync(file, Buffer.from((await this.send('Page.captureScreenshot')).data, 'base64'));
  }

  async close() {
    this.socket?.close();
    for (const p of [this.browser, this.server]) {
      if (!p || p.exitCode !== null) continue;
      if (process.platform === 'win32') spawnSync('taskkill', ['/pid', String(p.pid), '/t', '/f'], { stdio: 'ignore' });
      else p.kill('SIGKILL');
    }
    await sleep(300);
    try {
      rmSync(this.profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    } catch {
      // The browser may hold a file a little longer: a temporary folder.
    }
  }
}

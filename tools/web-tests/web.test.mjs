// The web page in a real browser, showing the demo (see README.md). The
// tests go in order, on one demo, each leaving it as the next expects.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHmac } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, afterEach, before, test as nodeTest } from 'node:test';
import { Demo, freePort, paritas, sleep } from './browser.mjs';

const test = (name, run) => nodeTest(name, { timeout: 120000 }, run);

let d;
before(async () => {
  d = await Demo.open();
});
after(() => d?.close());
afterEach(async (t) => {
  // No script went wrong, whatever else the test looked at.
  const errors = d.errors.splice(0);
  if ((!t.passed || errors.length) && process.env.SHOTS) await d.picture(`${process.env.SHOTS}/${t.name.replace(/\W+/g, '-')}.png`).catch(() => {});
  assert.deepEqual(errors, []);
});

test('scripts insert text only, never HTML', () => {
  const assets = new URL('../../crates/paritas-web/assets/', import.meta.url);
  for (const f of readdirSync(assets).filter((f) => f.endsWith('.js'))) {
    const code = readFileSync(new URL(f, assets), 'utf8')
      .replace(/^\s*\/\/.*$/gm, '')
      // Two draw the page's own icons, from its own code.
      .replace(/\.innerHTML = (t\.icon|ICONS\[kind\] \|\| ICONS\.file);/g, '');
    assert.doesNotMatch(code, /innerHTML|outerHTML|insertAdjacentHTML|document\.write|\beval\(/, f);
  }
});

// First, as its login takes the place of the demo's: a cookie is the host's,
// whatever the port.
// What an authenticator app shows for a secret, some steps from now.
function appCode(secret, steps) {
  const bits = [...secret.replaceAll(' ', '')].map((c) => 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'.indexOf(c).toString(2).padStart(5, '0')).join('');
  const key = Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2)));
  const time = Buffer.alloc(8);
  time.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30000) + steps));
  const tag = createHmac('sha1', key).update(time).digest();
  const at = tag[19] & 15;
  return String((tag.readUInt32BE(at) & 0x7fffffff) % 1000000).padStart(6, '0');
}

test('a new server takes the code from its screen, then a password', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'paritas-setup-'));
  const port = await freePort();
  const server = spawn(paritas(), ['web', '--listen', `127.0.0.1:${port}`, '--password-file', join(dir, 'web-password')], { stdio: 'ignore' });
  const demo = d.url;
  try {
    d.url = `http://127.0.0.1:${port}/`;
    await d.until(async () => (await fetch(d.url).catch(() => null))?.ok, 'the server answers');
    const file = join(dir, 'web-password.code');
    const code = readFileSync(file, 'utf8').trim();
    assert.match(code, /^[2-9A-Z]{4}-[2-9A-Z]{4}$/);
    await d.load();
    await d.until('!document.getElementById("setup-form").hidden');
    assert.equal(await d.js('document.activeElement.id'), 'setup-code');
    // Handed on by the page of a new server's own Wi-Fi network, and gone from the address.
    await d.js('location.hash = "#setup=AB2D-XY7Z"; location.reload()');
    await d.until('!document.getElementById("setup-form").hidden && document.getElementById("setup-code").value === "AB2D-XY7Z"');
    assert.doesNotMatch(await d.js('location.href'), /AB2D/);
    const send = async (typed) => {
      await d.set('setup-code', typed);
      await d.set('setup-password', 'long enough');
      await d.set('setup-again', 'long enough');
      await d.js('document.getElementById("setup-form").requestSubmit()');
    };
    await send('WRNG-CDEF');
    await d.until('/not the code/i.test(document.getElementById("setup-error").innerText)');
    await send(code.toLowerCase());
    await d.until('!document.body.classList.contains("gated")', 'logged in');
    assert.equal(existsSync(file), false);

    // Two-step login, with an app of the test's own.
    await d.js('document.getElementById("two-step-open").click()');
    await d.until('document.getElementById("two-step-dialog").open && document.querySelector("#two-step-qr path")');
    const secret = await d.js('document.getElementById("two-step-secret").textContent');
    assert.match(secret, /^([A-Z2-7]{4} ){7}[A-Z2-7]{4}$/);
    const turnOn = async (typed) => {
      await d.set('two-step-code', typed);
      await d.set('two-step-password', 'long enough');
      await d.js('document.getElementById("two-step-form").requestSubmit()');
    };
    await turnOn('12345');
    await d.until('/code is not right/.test(document.getElementById("two-step-error").textContent)');
    const first = appCode(secret, 0);
    await turnOn(first);
    await d.until('document.getElementById("two-step-codes-dialog").open');
    const recovery = (await d.js('document.getElementById("two-step-codes").textContent')).split('\n');
    assert.equal(recovery.length, 8);
    await d.click('#two-step-codes-dialog button[type=submit]');
    assert.match(await d.js('document.getElementById("two-step-open").textContent'), /off/);
    const logIn = async (typed) => {
      await d.set(typed === null ? 'login-password' : 'login-code', typed ?? 'long enough');
      await d.js('document.getElementById("login-form").requestSubmit()');
    };
    await d.js('fetch("/api/logout", { method: "POST", headers: { "Content-Type": "application/json", "X-Paritas-CSRF": session.csrf } })');
    // The page notices by itself, and asks for the login again.
    await d.until('document.body.classList.contains("gated") && !document.getElementById("login-form").hidden');
    assert.equal(await d.js('document.getElementById("login-code-row").hidden'), true);
    await logIn(null);
    await d.until('!document.getElementById("login-code-row").hidden && document.activeElement.id === "login-code"');
    await logIn(first);
    await d.until('/used already/.test(document.getElementById("login-error").textContent)');
    await logIn(recovery[3]);
    await d.until('!document.body.classList.contains("gated")', 'logged in with a recovery code');
    const off = spawnSync(paritas(), ['web-password', '--password-file', join(dir, 'web-password'), '--two-step-off'], { encoding: 'utf8' });
    assert.match(off.stdout, /two-step login is off/);
    await d.until('fetch("/api/session").then((r) => r.json()).then((s) => s.two_step === false)');
  } finally {
    d.url = demo;
    server.kill();
    await sleep(300);
    rmSync(dir, { recursive: true, force: true });
    await d.load();
  }
});

test('nothing is shown before logging in, and a wrong password is said', async () => {
  await d.load();
  assert.equal(await d.js('document.body.classList.contains("gated")'), true);
  await d.set('login-password', 'wrong');
  await d.js('document.getElementById("login-form").requestSubmit()');
  await d.until('/wrong password/i.test(document.getElementById("gate").innerText)');
  await d.login();
});

nodeTest('every page of the menu, its tabs and the guides open, fit, and have their title', { timeout: 240000 }, async () => {
  const routes = await d.js('[...new Set([...document.querySelectorAll("#menu a[data-route], .page-tabs a")].map((a) => a.getAttribute("href").slice(2)).concat(paritasActions.names().map(([to]) => to)))]');
  assert.ok(routes.length > 40, `${routes.length} pages`);
  for (const [width, height] of [[1440, 950], [390, 844]]) {
    await d.size(width, height);
    for (const route of routes) {
      await d.go(route);
      await d.until(`[...document.querySelectorAll('.page')].filter((p) => !p.hidden).length === 1`, `${route} shows one page`);
      await sleep(250);
      const page = await d.js(`(() => { const p = [...document.querySelectorAll('.page')].find((p) => !p.hidden); return { route: p.dataset.page, title: p.querySelector('h1')?.innerText || '', width: document.documentElement.scrollWidth, name: document.title }; })()`);
      assert.equal(page.route, route.replace(/^(storage\/actions)\/.*/, '$1'));
      if (route !== 'dashboard') assert.notEqual(page.title, '', route);
      assert.match(page.name, /Paritas/);
      assert.ok(page.width <= width, `${route} is ${page.width} wide in a window of ${width}`);
    }
  }
  await d.size(1440, 950);
});

test('the tools are together, and open at their old addresses', async () => {
  assert.equal(await d.js('[...document.querySelectorAll("#menu-tools a")].map((a) => a.textContent.trim()).join()'), 'File Explorer,File Transfer,Mirror Backup,Open Files,Deleted Files,Console,Packages,Hardware');
  await d.load('files');
  await d.until('/File Explorer/.test(document.title)');
  assert.equal(await d.js('document.querySelector("[data-group=tools]").classList.contains("current")'), true);
  assert.equal(await d.js('document.querySelector("[data-group=tools] .group-button").getAttribute("aria-expanded")'), 'true');
});

test('the menu says in a word how the array is', async () => {
  assert.equal(await d.js('document.querySelector("#menu a[data-route=storage] .mark").textContent'), 'Degraded');
  // Whole again, but with a disk that has pending sectors.
  await d.js('markArray({ running: true, status: { ...lastStatus.status, summary: { tone: "warn", title: "Protected: can survive 2 more disk failures", detail: "" } } })');
  assert.equal(await d.js('document.querySelector("#menu a[data-route=storage] .mark").textContent'), 'Attention');
});

test('each disk of the array shows its connection and serial number', async () => {
  await d.go('storage');
  await d.until('/DEMO\\d{4}/.test(document.querySelector(\'[data-page="storage"]\').innerText)');
  const page = await d.text('[data-page="storage"]');
  assert.match(page, /SATA/);
  assert.match(page, /Disk 4 is on a USB 2 link/);
  await d.go('disk/disk4');
  await d.until('/USB 2 \\(480 Mbit/.test(document.getElementById("disk-health").innerText)');
});

test('a reload shows its page, however late its scripts come', async () => {
  await d.delay('.js', 400);
  const shown = { console: '.term', vms: '#vm-rows', 'docker/containers': '[data-page="docker/containers"] tbody', 'settings/network': '#netmap', 'storage/cache': '[data-page="storage/cache"]', packages: '#packages-list' };
  for (const [route, selector] of Object.entries(shown)) {
    await d.load(route);
    await d.until(`document.querySelector('${selector}').innerText.trim().length > 20`, `${route} is drawn`, 8000);
  }
  await d.delay('', 0);
});

test('a dark theme and a light one', async () => {
  const shade = 'getComputedStyle(document.body).backgroundColor';
  await d.js('paritasTheme.set("light")');
  const light = await d.js(shade);
  await d.js('paritasTheme.set("dark")');
  assert.notEqual(await d.js(shade), light);
  await d.js('paritasTheme.set("light")');
});

test('the Dashboard shows what the server was doing', async () => {
  await d.go('dashboard');
  await d.until('!document.getElementById("dash-history").hidden && document.querySelectorAll("#dash-history path.series").length === 6');
  assert.match(await d.text('#history-cpu figcaption'), /^Processor\s*[\d.]+%$/);
  assert.match(await d.text('#history-memory figcaption'), /^Memory\s*[\d.]+ GiB of 15\.3 GiB$/);
  assert.match(await d.text('#history-network .chart-legend'), /^In\s+[\d.]+ \w+\/s\s+Out\s+[\d.]+ \w+\/s$/);
  // Two lines are told apart without their colours too.
  const dashes = await d.js('[1, 2].map((n) => getComputedStyle(document.querySelector(`#history-disks path.series-${n}`)).strokeDasharray)');
  assert.equal(dashes[0], 'none');
  assert.notEqual(dashes[1], 'none');

  // The values under the pointer, which stay as it is drawn again.
  const at = await d.js('(() => { const p = document.querySelector("#history-disks .chart-plot"); p.scrollIntoView({ block: "center" }); const b = p.getBoundingClientRect(); return { x: b.left + b.width / 2, y: b.top + 60 }; })()');
  await d.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...at });
  await d.until('/Read[^]*Written[^]*\\d:\\d\\d/.test(document.querySelector("#history-disks .chart-tip").innerText)');
  await d.js('paritasHistory.show()');
  await sleep(500);
  assert.equal(await d.js('document.querySelector("#history-disks .chart-tip").hidden'), false);
  await d.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 2, y: 2 });
  await d.until('document.querySelector("#history-disks .chart-tip").hidden');

  // And with the keyboard.
  await d.js('document.querySelector("[data-history=day]").focus()');
  await d.key('Tab', 'Tab', 9);
  const plot = 'document.querySelector("#history-cpu svg[role=slider]")';
  assert.equal(await d.js(`document.activeElement === ${plot}`), true);
  const spoken = () => d.js(`[${plot}.getAttribute("aria-valuenow"), ${plot}.getAttribute("aria-valuetext")]`);
  const [last, words] = await spoken();
  assert.equal(last, '359');
  assert.match(words, /^[\d.]+%, .*\d:\d\d/);
  await d.key('ArrowLeft', 'ArrowLeft', 37);
  assert.equal((await spoken())[0], '358');
  await d.key('Home', 'Home', 36);
  assert.equal((await spoken())[0], '0');
  assert.equal(await d.js('document.querySelector("#history-cpu .chart-tip").hidden'), false);
  await d.key('Escape', 'Escape', 27);
  assert.equal(await d.js('document.querySelector("#history-cpu .chart-tip").hidden'), true);

  // A day, which is kept; and in numbers.
  await d.click('[data-history=day]');
  await d.load('dashboard');
  await d.until('document.querySelector("[data-history=day]").getAttribute("aria-pressed") === "true" && document.querySelector("#history-cpu path.series")');
  await d.click('#history-table summary');
  await d.until('document.querySelectorAll("#history-rows tr").length === 24');
  assert.match(await d.text('#history-rows tr'), /%\s+[\d.]+ GiB\s+[\d.]+ \w+\/s/);
  await d.click('[data-history=hour]');
  await d.until('document.querySelectorAll("#history-rows tr").length === 12');
  await d.click('#history-table summary');
});

test('a chart breaks off where nothing is known, and says when it has nothing', async () => {
  const drawn = (values) => d.js(`(() => {
    const figure = document.createElement('figure');
    figure.className = 'chart';
    document.querySelector('[data-page=dashboard]').append(figure);
    paritasCharts.draw(figure, { title: 'Test', times: [10, 20, 30, 40, 50], series: [{ values: ${JSON.stringify(values)} }], format: String, label: String, when: String, lo: 0, hi: 10, ticks: [0, 10], empty: 'Nothing yet.' });
    const said = [figure.querySelector('path.series')?.getAttribute('d').match(/M/g).length || 0, figure.innerText];
    figure.remove();
    return said;
  })()`);
  assert.equal((await drawn([1, 2, null, 4, 5]))[0], 2);
  const [lines, words] = await drawn([null, null, null, null, 5]);
  assert.equal(lines, 0);
  assert.match(words, /Nothing yet\./);
});

test('what containers and machines take is shown, and a dash for one that is stopped', async () => {
  const uses = (row) => d.js(`[...${row}.querySelectorAll('.usage')].map((u) => u.textContent)`);
  const row = (body, name) => `[...document.querySelectorAll('${body} tr')].find((r) => r.innerText.includes('${name}'))`;
  await d.go('docker/containers');
  const runs = row('#docker-containers', 'media-jellyfin-1');
  await d.until(`/%/.test(${runs}?.querySelector('.usage').textContent)`);
  const [cpu, memory] = await uses(runs);
  assert.match(cpu, /^\d+\.\d%$/);
  assert.match(memory, /^[\d.]+ MiB$/);
  assert.deepEqual(await uses(row('#docker-containers', 'hello-world')), ['–', '–']);
  // It goes on, in the same row.
  await d.js(`(${runs}).kept = true`);
  await d.until(`(${runs}).innerText.includes('MiB') && (${runs}).querySelectorAll('.usage')[1].textContent !== ${JSON.stringify(memory)}`);
  assert.equal(await d.js(`(${runs}).kept`), true);
  await d.go('docker/containers/media-jellyfin-1');
  await d.until('/Processor\\s+[\\d.]+%\\s+Memory\\s+[\\d.]+ MiB/.test(document.getElementById("docker-container").innerText)');
  await d.go('vms');
  await d.until(`/%/.test(${row('#vm-rows', 'homeassistant')}?.querySelector('.usage').textContent)`);
  assert.deepEqual(await uses(row('#vm-rows', 'windows')), ['–', '–']);
  await d.go('vms/machines/homeassistant');
  await d.until('/2; [\\d.]+% of all the server’s in use/.test(document.getElementById("vm-facts").innerText)');
});

test('the self-tests are scheduled, and that is kept', async () => {
  await d.go('storage/settings');
  await d.until('!document.getElementById("self-tests-panel").hidden && document.getElementById("self-tests-every").value === "90"');
  await d.set('self-tests-every', '30');
  await d.until('/every 30 days/i.test(document.body.innerText)');
  await d.load('storage/settings');
  await d.until('document.getElementById("self-tests-every").value === "30"', 'after a reload');
});

test('a disk is emptied: the plan, then the progress, then stopped', async () => {
  await d.go('disk/disk3');
  await d.until('!document.getElementById("empty-panel").hidden && document.getElementById("empty-plan")');
  // A choice made in the form outlives the page's own refreshing.
  await d.js('document.querySelector("#empty-to input").click()');
  await sleep(4500);
  assert.equal(await d.js('document.querySelector("#empty-to input").checked'), false);
  await d.click('#empty-plan');
  await d.until('document.getElementById("empty-start")');
  const plan = await d.js('document.getElementById("empty-body").innerText');
  assert.match(plan, /media/);
  assert.match(plan, /Disk 2 \(/);
  assert.doesNotMatch(plan, /Disk 1 \(/);
  await d.click('#empty-start');
  await d.until('document.querySelector("#empty-body progress")');
  await d.go('storage');
  await d.until('/emptying/.test(document.querySelector(\'[data-page="storage"]\').innerText)', 'told on the Array page');
  await d.go('disk/disk3');
  await d.until('document.querySelector("#empty-body progress")');
  await d.js('[...document.querySelectorAll("#empty-body button")].find((b) => b.innerText === "Stop").click()');
  await d.until('document.getElementById("empty-plan")');
});

test('unused images are cleaned up', async () => {
  await d.go('docker/images');
  await d.until('document.querySelectorAll("#docker-images tr").length > 3');
  // One in use cannot be chosen.
  const used = '[...document.querySelectorAll("#docker-images tr")].filter((r) => !/Unused/.test(r.innerText))';
  assert.equal(await d.js(`${used}.every((r) => r.querySelector("input").disabled)`), true);
  const old = '/Replaced by an update/.test(document.getElementById("docker-images").innerText)';
  assert.equal(await d.js(old), true);
  await d.click('#docker-images-clean');
  assert.equal(await d.js('document.getElementById("docker-clean-old").checked'), true, 'the safe choice first');
  await d.click('#docker-clean-submit');
  await d.until(`!document.getElementById("docker-clean-dialog").open && !(${old})`);
  await d.js('document.getElementById("docker-images-unused").click()');
  await d.until('document.querySelectorAll("#docker-images tr").length > 0');
  await d.js('document.querySelector("#docker-images input").click()');
  await d.click('#docker-images-remove');
  await d.until('document.getElementById("docker-remove-dialog").open');
  await d.js('document.getElementById("docker-remove-form").requestSubmit()');
  await d.until('!document.getElementById("docker-remove-dialog").open');
});

test('a container has a console of its own', async () => {
  await d.go('docker/containers/media-jellyfin-1');
  await d.until('document.getElementById("docker-container-console")');
  await d.click('#docker-container-console');
  const shown = 'document.getElementById("console-screen").innerText';
  await d.until(`/app@[0-9a-f]+:/.test(${shown})`, 'its prompt');
  await d.js('document.getElementById("console-input").focus()');
  await d.type('echo inside');
  await d.key('Enter', 'Enter', 13);
  await d.until(`/\\ninside/.test(${shown})`);
  // As root is another session; the server's own shell is apart from both.
  await d.click('#console-root');
  await d.until(`/root@[0-9a-f]+:/.test(${shown}) && !/inside/.test(${shown})`, 'as root');
  await d.go('console');
  await d.until(`/root@paritas/.test(${shown}) && !/root@[0-9a-f]{8}/.test(${shown})`, 'the server');
  await d.go('console/media-jellyfin-1');
  await d.until(`/root@[0-9a-f]+:/.test(${shown})`, 'still there');
});

test('a machine is given a USB device', async () => {
  await d.go('vms/machines/homeassistant');
  await d.until('/CP2102N/.test(document.getElementById("vm-facts").innerText)');
  await d.go('vms/machines/windows');
  await d.until('document.getElementById("vm-title").innerText === "windows" && !document.getElementById("vm-panels").hidden');
  assert.equal(await d.js('/USB devices/.test(document.getElementById("vm-facts").innerText)'), false);
  await d.js('[...document.querySelectorAll("#vm-actions button")].find((b) => b.innerText === "Edit…").click()');
  await d.until('document.getElementById("vm-edit-dialog").open');
  const list = await d.js('document.getElementById("vm-edit-usb").innerText');
  assert.match(list, /CP2102N.*homeassistant is given it too/s);
  assert.doesNotMatch(list, /hub|storage|SATA/i, 'no disks or hubs');
  await d.js('[...document.querySelectorAll("#vm-edit-usb label")].find((l) => /CP2102N/.test(l.innerText)).click()');
  await d.js('document.getElementById("vm-edit-form").requestSubmit()');
  await d.until('!document.getElementById("vm-edit-dialog").open');
  await d.until('/CP2102N/.test(document.getElementById("vm-facts").innerText)');
});

test('guest tools: the command, typed; the disc for Windows', async () => {
  await d.go('vms/machines/homeassistant');
  await d.until('/Installed: Home Assistant OS/.test(document.getElementById("vm-facts").textContent)');
  await d.go('vms/machines/debian-test');
  await d.until('/Not found/.test(document.getElementById("vm-facts").textContent) && document.getElementById("vm-screen-message").hidden', 'the screen is live');
  const open = () => d.js('[...document.querySelectorAll("#vm-facts button")].find((b) => /Install Guest Tools/.test(b.textContent)).click()');
  await open();
  await d.until('document.getElementById("vm-tools-dialog").open');
  const line = () => d.js('document.getElementById("vm-tools-line").textContent');
  // Known by its image's name, and shown as it is to be typed.
  assert.equal(await line(), 'sudo apt-get update && sudo apt-get install -y qemu-guest-agent && sudo systemctl start qemu-guest-agent');
  await d.set('vm-tools-system', '4');
  assert.match(await line(), /^sudo apk add/);
  await d.click('#vm-tools-root');
  assert.doesNotMatch(await line(), /sudo/);
  const before = await d.js('document.getElementById("vm-canvas").toDataURL().length + document.getElementById("vm-canvas").toDataURL()');
  await d.click('#vm-tools-type');
  await d.until(`(document.getElementById("vm-canvas").toDataURL().length + document.getElementById("vm-canvas").toDataURL()) !== ${JSON.stringify(before)}`, 'typed');

  await d.go('vms/machines/windows');
  await d.until('/^windows/i.test(document.getElementById("vm-title").textContent) && !document.getElementById("vm-panels").hidden');
  await d.js('[...document.querySelectorAll("#vm-actions button")].find((b) => b.textContent === "Start").click()');
  await d.until('/Not found/.test(document.getElementById("vm-facts").textContent)');
  await open();
  await d.until('document.getElementById("vm-tools-dialog").open && !document.getElementById("vm-tools-windows").hidden && document.getElementById("vm-tools-type").hidden');
  await d.click('#vm-tools-disc');
  await d.until('/The guest tools’ disc/.test(document.getElementById("vm-facts").textContent)');
  await d.js('[...document.querySelectorAll("#vm-facts button")].find((b) => /Take the Disc Out/.test(b.textContent)).click()');
  await d.until('/Empty/.test(document.getElementById("vm-facts").textContent)');
});

test('temperatures in Fahrenheit, everywhere', async () => {
  const text = 'document.querySelector(".page:not([hidden])").innerText';
  const pages = ['dashboard', 'storage', 'disk/disk1', 'hardware'];
  const read = async (unit) => {
    for (const page of pages) {
      await d.go(page);
      await d.until(`/\\d °${unit}/.test(${text})`, `${page} in °${unit}`);
      assert.doesNotMatch(await d.js(text), unit === 'F' ? /\d °C/ : /\d °F/, page);
    }
  };
  await read('C');
  await d.go('settings/system');
  await d.until('!document.getElementById("web-login-panel").hidden && document.getElementById("web-temperatures").value === "c"');
  await d.set('web-temperatures', 'f');
  await d.until('document.getElementById("web-temperatures")?.value === "f" && document.readyState === "complete"', 'kept');
  await sleep(1500);
  // From the first thing drawn, also when a page is opened by its address.
  await d.load('disk/disk1');
  await d.until(`/93 °F/.test(${text})`, '34 °C');
  await read('F');
  await d.go('settings/system');
  await d.until('!document.getElementById("web-login-panel").hidden && document.getElementById("web-temperatures").value === "f"');
  await d.set('web-temperatures', 'c');
  await sleep(1500);
  await read('C');
});

test('a network change waits to be kept', async () => {
  await d.go('settings/network');
  await d.until('document.querySelectorAll("#netmap [data-node]").length > 4', 'the diagram is drawn');
  const names = await d.text('#netmap');
  for (const name of ['media-jellyfin-1', 'homeassistant', 'enp2s0', '192.168.1.0/24']) assert.ok(names.includes(name), name);
  await d.set('system-network', 'static');
  await d.set('system-address', '192.168.1.50/24');
  await d.press('#network-actions', 'Apply');
  await d.until('!document.getElementById("net-pending").hidden');
  await d.click('#net-revert');
  await d.until('document.getElementById("net-pending").hidden && document.getElementById("system-network").value === "dhcp"');
});

test('VLANs: added, waiting to be kept, and used by Docker', async () => {
  await d.go('settings/network');
  await d.until('!document.getElementById("network-page").hidden');
  await d.click('#vlan-add');
  const set = (label, value) => d.js(`(() => { const r = document.querySelector('.vlan-row:last-child'); const l = [...r.querySelectorAll('label')].find((x) => x.textContent === ${JSON.stringify(label)}); const e = document.getElementById(l.htmlFor); e.value = ${JSON.stringify(value)}; e.dispatchEvent(new Event('input', { bubbles: true })); e.dispatchEvent(new Event('change', { bubbles: true })); })()`);
  await set('VLAN ID', '5000');
  await d.press('#network-actions', 'Apply');
  await d.until('/1 to 4094/.test(document.getElementById("network-error").textContent)');
  await set('VLAN ID', '30');
  await set('The server’s address', 'static');
  await set('Address', '10.0.30.5/24');
  await d.press('#network-actions', 'Apply');
  await d.until('!document.getElementById("net-pending").hidden && /VLAN 30 on enp2s0/.test(document.getElementById("net-pending").innerText)');
  await d.until('/VLAN 30/.test(document.getElementById("netmap").innerText) && /10\\.0\\.30\\.0\\/24/.test(document.getElementById("netmap").innerText)', 'it is in the diagram');
  await d.click('#net-keep');
  await d.until('document.getElementById("net-pending").hidden');
  await d.go('docker/networks');
  await d.until('!document.getElementById("docker-network-add").disabled');
  await d.click('#docker-network-add');
  await d.set('docker-network-driver', 'macvlan');
  await d.until('document.getElementById("docker-network-parent").options.length === 3');
  await d.set('docker-network-name', 'lab');
  await d.set('docker-network-vlan', '20');
  await d.set('docker-network-subnet', '10.0.20.0/24');
  await d.js('document.getElementById("docker-network-form").requestSubmit()');
  await d.until('!document.getElementById("docker-network-dialog").open && /lab/.test(document.getElementById("docker-networks").innerText)');
  // Taken away again.
  await d.go('settings/network');
  await d.until('document.querySelectorAll(".vlan-row").length === 1');
  await d.js('document.querySelector(".vlan-row button").click()');
  await d.press('#network-actions', 'Apply');
  await d.until('!document.getElementById("net-pending").hidden');
  await d.click('#net-keep');
  await d.until('document.getElementById("net-pending").hidden && !document.querySelector(".vlan-row")');
});

test('file transfer: connected, trusted, looked through and copied', async () => {
  await d.go('transfer');
  await d.until('!document.getElementById("tf-page").hidden && document.getElementById("tf-place").options.length > 0');
  await d.set('tf-host', 'old-nas.lan');
  await d.js('document.getElementById("tf-form").requestSubmit()');
  await d.until('/user/i.test(document.getElementById("tf-error").textContent)');
  await d.set('tf-user', 'me');
  await d.set('tf-password', 'secret');
  await d.js('document.getElementById("tf-form").requestSubmit()');
  await d.until('document.getElementById("tf-host-dialog").open && /SHA256:/.test(document.getElementById("tf-prints").textContent)');
  await d.click('#tf-host-dialog button[value=trust]');
  await d.until('!document.getElementById("tf-panes").hidden && /photos/.test(document.getElementById("tf-there-rows").innerText)');
  assert.equal(await d.js('document.getElementById("tf-get").disabled'), true);
  await d.js('[...document.querySelectorAll("#tf-there-rows .tf-folder")].find((b) => b.textContent === "photos/").click()');
  await d.until('/cover\\.jpg/.test(document.getElementById("tf-there-rows").innerText)');
  await d.js('document.querySelectorAll("#tf-there-rows input").forEach((b) => b.click())');
  await d.until('/Copy 3 to This Server/.test(document.getElementById("tf-get").textContent) && !document.getElementById("tf-get").disabled');
  await d.click('#tf-get');
  await d.until('/of 480/.test(document.getElementById("tf-jobs").innerText)', 'its progress');
  await d.until('/12 files copied/.test(document.getElementById("tf-jobs").innerText)', 'it ends');
  // Kept, without the password, and with the key that was trusted.
  await d.set('tf-name', 'Old NAS');
  await d.click('#tf-save');
  await d.until('document.getElementById("tf-saved").value === "Old NAS"');
  const kept = await d.js('fetch("/api/transfers").then((r) => r.text())');
  assert.match(kept, /ssh-ed25519/);
  assert.doesNotMatch(kept, /secret/);
  await d.set('tf-protocol', 'scp');
  await d.js('document.getElementById("tf-form").requestSubmit()');
  await d.until('!document.getElementById("tf-there-scp").hidden && !document.getElementById("tf-panes").hidden');
  await d.set('tf-scp-path', '/data/films');
  await d.until('!document.getElementById("tf-get").disabled && document.getElementById("tf-existing").value === "replace"');
});
test('a transfer is done on a schedule, and so are the settings', async () => {
  await d.go('transfer');
  await d.load('transfer');
  await d.until('/Photos to the old NAS/.test(document.getElementById("tf-plans").innerText)');
  const first = await d.js('document.getElementById("tf-plans").innerText');
  assert.match(first, /Every day at 02:30; next tomorrow/);
  assert.match(first, /38 files copied/);
  await d.js('document.querySelector("#tf-plans details").open = true');
  await d.until('/Failed yesterday: it does not answer/.test(document.getElementById("tf-plans").innerText)');
  // A new one, of everything in the folder open here.
  await d.set('tf-protocol', 'smb');
  await d.set('tf-host', 'old-nas.lan');
  await d.set('tf-user', 'me');
  await d.set('tf-password', 'hush hush');
  await d.js('document.getElementById("tf-form").requestSubmit()');
  await d.until('!document.getElementById("tf-panes").hidden && /media/.test(document.getElementById("tf-there-rows").innerText)');
  await d.click('#tf-plan-open');
  await d.until('/Open a share/.test(document.getElementById("tf-start-error").textContent)');
  await d.js('[...document.querySelectorAll("#tf-there-rows .tf-folder")].find((b) => b.textContent === "media/").click()');
  await d.until('/films/.test(document.getElementById("tf-there-rows").innerText)');
  await d.click('#tf-plan-open');
  await d.until('document.getElementById("tf-plan-dialog").open');
  assert.match(await d.js('document.getElementById("tf-plan-words").textContent'), /^Everything in .* → old-nas\.lan: media$/);
  assert.equal(await d.js('document.getElementById("tf-plan-password").hidden'), false);
  await d.set('tf-plan-name', 'Media');
  await d.js('document.querySelectorAll("#tf-plan-days input").forEach((b, i) => { if (b.checked !== (i === 0 || i === 4)) b.click(); })');
  await d.js('document.getElementById("tf-plan-form").requestSubmit()');
  await d.until('/Every Monday and Friday at 02:30/.test(document.getElementById("tf-plans").innerText)');
  assert.doesNotMatch(await d.js('fetch("/api/transfers").then((r) => r.text())'), /hush/);
  // This server's settings, the same way.
  await d.click('#tf-plan-open');
  await d.until('document.getElementById("tf-plan-dialog").open');
  await d.js('(() => { const s = document.getElementById("tf-plan-what"); s.value = [...s.options].find((o) => /settings/.test(o.textContent)).value; s.dispatchEvent(new Event("change")); })()');
  assert.equal(await d.js('document.getElementById("tf-plan-settings").hidden'), false);
  await d.set('tf-plan-name', 'Media');
  await d.js('document.getElementById("tf-plan-form").requestSubmit()');
  await d.until('/by that name already/.test(document.getElementById("tf-plan-error").textContent)');
  await d.set('tf-plan-name', 'Settings');
  await d.js('document.getElementById("tf-plan-form").requestSubmit()');
  await d.until('/This server’s settings → old-nas\.lan: media/.test(document.getElementById("tf-plans").innerText)');
  // Paused, and done now.
  const act = (name, words) => `[...document.querySelectorAll("#tf-plans > li")].find((l) => l.querySelector("strong").textContent === "${name}").querySelectorAll("button").forEach((b) => { if (b.textContent === "${words}") b.click(); })`;
  await d.js(act('Media', 'Pause'));
  await d.until('/Media\\s*Paused/.test(document.getElementById("tf-plans").innerText)');
  await d.js(act('Media', 'Run Now'));
  await d.until('/of 480/.test(document.getElementById("tf-jobs").innerText)', 'its progress');
});
test('the server is turned off and restarted, asked first', async () => {
  await d.go('settings/system');
  await d.until('!document.getElementById("system-power").hidden');
  await d.js('window.asked = []; window.confirm = (q) => { asked.push(q); return false; }; document.getElementById("system-off").click()');
  assert.match(await d.js('asked[0]'), /Turn the server off now\?/);
  assert.doesNotMatch(await d.js('document.body.innerText'), /The system is turning off/);
  await d.js('window.confirm = () => true; document.getElementById("system-off").click()');
  await d.until('/The system is turning off/.test(document.body.innerText)');
  await d.js('document.getElementById("system-restart").click()');
  await d.until('/The system is restarting/.test(document.body.innerText)');
});
test('kernel options are kept, and words are hidden from the report', async () => {
  await d.go('settings/system');
  await d.until('!document.getElementById("system-panel").hidden && document.getElementById("system-kernel").value === ""');
  await d.set('system-kernel', 'init=/bin/sh');
  await d.js('document.getElementById("system-panel").requestSubmit()');
  await d.until('/Paritas starts by it/.test(document.getElementById("system-error").textContent)');
  await d.set('system-kernel', ' nomodeset   usb-storage.quirks=152d:0578:u');
  await d.js('document.getElementById("system-panel").requestSubmit()');
  await d.until('/next restart/.test(document.getElementById("system-kernel-state").textContent) && document.getElementById("system-kernel").value === "nomodeset usb-storage.quirks=152d:0578:u"');
  await d.go('settings/diagnostics');
  await d.until('!document.getElementById("diag-page").hidden');
  await d.click('#diag-show');
  await d.until('/Alder Lake/.test(document.getElementById("diag-text").textContent)');
  await d.set('diag-hide', 'alder, Samsung');
  await d.click('#diag-show');
  await d.until('/\\[hidden\\] Lake/.test(document.getElementById("diag-text").textContent)');
  assert.doesNotMatch(await d.js('document.getElementById("diag-text").textContent'), /samsung/i);
});

test('remote access: on, logged in, and a network shared', async () => {
  await d.go('settings/remote');
  await d.until('!document.getElementById("ts-on").disabled && !document.getElementById("remote-page").hidden');
  await d.click('#ts-on');
  await d.until('!document.getElementById("ts-login-link").hidden && /^https:/.test(document.getElementById("ts-login-link").href)');
  await d.set('ts-key', 'tskey-auth-x');
  await d.js('document.getElementById("ts-key-form").requestSubmit()');
  await d.until('/paritas\\.example\\.ts\\.net/.test(document.getElementById("ts-facts").innerText)');
  assert.match(await d.text('#ts-peers'), /laptop[\s\S]*direct[\s\S]*phone[\s\S]*relayed[\s\S]*cabin[\s\S]*Away/);
  await d.click('#ts-here input');
  await d.set('ts-routes', 'nowhere');
  await d.press('#ts-actions', 'Apply');
  await d.until('/not a network/.test(document.getElementById("ts-form-error").textContent)');
  await d.set('ts-routes', '');
  await d.press('#ts-actions', 'Apply');
  await d.until('/192\\.168\\.1\\.0/.test(document.getElementById("ts-waiting").textContent) && document.getElementById("ts-state").textContent === "No changes"');
  await d.click('#ts-logout');
  await d.until('!document.getElementById("ts-login").hidden');
  await d.click('#ts-off');
  await d.until('!document.getElementById("ts-on").hidden');
});

test('disks spin up in turn, under a limit', async () => {
  await d.go('storage/settings');
  await d.until('!document.getElementById("up-form").hidden && document.getElementById("up-base").value === "40"');
  assert.match(await d.text('#up-now'), /Now 64 W, reckoned/);
  await d.set('up-at-once', '2');
  await d.set('up-limit', '60');
  assert.match(await d.text('#up-limit-note'), /more than this at times/);
  await d.js('{ document.getElementById("up-details").open = true; }');
  await d.set('up-starting', '4');
  await d.press('#up-form', 'Apply');
  await d.until('/while it comes up/.test(document.getElementById("up-error").textContent)');
  await d.set('up-starting', '24');
  await d.js('document.getElementById("up-ups").click()');
  await d.press('#up-form', 'Apply');
  await d.until('document.getElementById("up-submit").disabled && /Now 113 W$/.test(document.getElementById("up-now").textContent)');
  await d.load('storage/settings');
  await d.until('document.getElementById("up-limit").value === "60" && document.getElementById("up-at-once").value === "2"');
});

test('allowlists: who may reach the server, and off again', async () => {
  await d.go('settings/remote');
  await d.until('!document.getElementById("allow-form").hidden && /2001:db8/.test(document.getElementById("allow-here").textContent)');
  assert.equal(await d.text('#allow-badge'), 'On');
  assert.deepEqual(await d.js('[...document.querySelectorAll("#allow-open input:checked")].map((b) => b.value)'), ['containers']);
  assert.equal(await d.js('document.getElementById("allow-submit").disabled'), true);
  await d.set('allow-networks', 'everywhere');
  await d.press('#allow-actions', 'Apply');
  await d.until('/no network/.test(document.getElementById("allow-form-error").textContent)');
  await d.set('allow-networks', '203.0.113.7, 2001:db8:5::1/48');
  await d.js('document.querySelector("#allow-open input[value=ssh]").click()');
  await d.press('#allow-actions', 'Apply');
  await d.until('document.getElementById("allow-state").textContent === "No changes" && /203.0.113.7.32\\n2001:db8:5::.48/.test(document.getElementById("allow-networks").value)');
  await d.js('window.confirm = () => true; document.getElementById("allow-on").click()');
  assert.equal(await d.js('document.getElementById("allow-off-note").hidden'), false);
  await d.press('#allow-actions', 'Apply');
  await d.until('document.getElementById("allow-badge").textContent === "Off"');
});

test('mirror backup: a share is sent, a server invited, files got back', async () => {
  await d.go('mirror');
  await d.until('document.querySelectorAll("#mirror-copies > li").length === 2');
  assert.match(await d.text('#mirror-copies'), /backup[^]*Sent[^]*To cabin[^]*media[^]*Failed[^]*There is no copy of it there yet/);
  // The key: shown, and typed back. A wrong one is told.
  await d.click('#mirror-key');
  await d.until('/^[0-9A-Z]{4}(-[0-9A-Z]{4}){6}$/.test(document.getElementById("mirror-key-text").textContent)');
  const key = await d.js('document.getElementById("mirror-key-text").textContent');
  await d.click('#mirror-key-next');
  await d.until('!document.getElementById("mirror-key-enter").hidden');
  await d.set('mirror-key-typed', key.slice(0, -1));
  await d.js('document.getElementById("mirror-key-form").requestSubmit()');
  await d.until('/28 letters/.test(document.getElementById("mirror-key-error").textContent)');
  await d.set('mirror-key-typed', key.toLowerCase());
  await d.js('document.getElementById("mirror-key-form").requestSubmit()');
  await d.until('!document.getElementById("mirror-key-dialog").open');
  assert.equal(await d.js('document.getElementById("mirror-key-text").textContent'), '', 'it does not stay on the page');
  // One is sent no more, and then again, on weekdays: those sent already are not offered.
  await d.js('window.confirm = () => true');
  await d.js('[...document.querySelectorAll("#mirror-copies > li")].find((l) => /media/.test(l.innerText)).querySelector(".danger-outline").click()');
  await d.until('document.querySelectorAll("#mirror-copies > li").length === 1');
  await d.click('#mirror-send');
  const offered = await d.js('[...document.getElementById("mirror-copy-share").options].map((o) => o.value)');
  assert.ok(offered.includes('media') && !offered.includes('backup'), String(offered));
  await d.js('{ document.getElementById("mirror-copy-share").value = "media"; for (const b of document.querySelectorAll("#mirror-copy-days input[value=\'5\'], #mirror-copy-days input[value=\'6\']")) b.click(); }');
  await d.js('document.getElementById("mirror-copy-form").requestSubmit()');
  await d.until('/media[^]*Mon, Tue, Wed, Thu, Fri at 02:00/.test(document.getElementById("mirror-copies").innerText)');
  // Half an invitation.
  await d.click('#mirror-accept');
  await d.set('mirror-accept-text', 'paritas-mirror-1.abc');
  await d.js('document.getElementById("mirror-accept-form").requestSubmit()');
  await d.until('/not a whole invitation/.test(document.getElementById("mirror-accept-error").textContent)');
  await d.js('document.getElementById("mirror-accept-dialog").close()');
  // Files got back.
  await d.click('#mirror-restore');
  await d.until('/backup, .*files/.test(document.getElementById("mirror-restore-version").textContent)');
  await d.js('document.getElementById("mirror-restore-form").requestSubmit()');
  await d.until('!document.getElementById("mirror-restore-dialog").open && /Restored/.test(document.getElementById("notice").innerText)');
  // Which old copies stay, here and of another server.
  await d.press('#mirror-copies', 'Change…');
  assert.equal(await d.js('document.getElementById("mirror-copy-keep").value'), 'year');
  await d.js('{ document.getElementById("mirror-copy-keep").value = "all"; document.getElementById("mirror-copy-form").requestSubmit(); }');
  await d.until('!document.getElementById("mirror-copy-dialog").open');
  await d.press('#mirror-copies', 'Change…');
  assert.equal(await d.js('document.getElementById("mirror-copy-keep").value'), 'all');
  await d.js('document.getElementById("mirror-copy-dialog").close()');
  await d.press('#mirror-in-list', 'Keep All Its Copies');
  await d.until('/All its copies stay/.test(document.getElementById("mirror-in-list").innerText)');
  await d.press('#mirror-in-list', 'Let It Remove Old Copies');
  await d.until('/may remove its old copies, once a month/.test(document.getElementById("mirror-in-list").innerText)');
  // Another server is invited, and one takes the place of one that was lost.
  assert.match(await d.text('#mirror-in-list'), /Ann’s server[^]*Sends here/);
  await d.click('#mirror-invite');
  await d.set('mirror-invite-name', 'Bob');
  await d.js('document.getElementById("mirror-invite-form").requestSubmit()');
  await d.until('/^paritas-mirror-1\\./.test(document.getElementById("mirror-invite-text").value)');
  await d.js('document.getElementById("mirror-invite-dialog").close()');
  await d.until('/Bob[^]*Invited/.test(document.getElementById("mirror-in-list").innerText)');
  await d.press('#mirror-in-list', 'New Invitation…');
  assert.match(await d.text('#mirror-invite-dialog'), /takes its place/);
  await d.js('document.getElementById("mirror-invite-dialog").close()');
});

test('a disk is changed for another, protected meanwhile', async () => {
  await d.go('storage/assign');
  await d.until('document.querySelector("[data-assign-change]")');
  await d.click('[data-assign-change]');
  await d.until('document.getElementById("assign-change-disk")');
  const pick = await d.js('[...document.getElementById("assign-change-disk").options].map((o) => o.value).filter(Boolean)');
  assert.ok(pick.length > 0);
  // The largest, so that it is large enough.
  await d.js(`{ const s = document.getElementById("assign-change-disk"); const o = [...s.options].find((x) => /TiB/.test(x.textContent)) || s.options[1]; s.value = o.value; s.dispatchEvent(new Event("change", { bubbles: true })); }`);
  await d.until('/copied to|Too small/.test(document.getElementById("assign-panel").innerText)');
  await d.click('[data-assign-keep]');
  await d.until('!document.getElementById("assign-change-disk")');
});

test('silent damage: files a parity check names, and checksums', async () => {
  await d.go('storage/settings');
  await d.until('/Damaged:[\\s\\S]*lake\\.jpg[\\s\\S]*may be damaged[\\s\\S]*harbour/.test(document.getElementById("check-history").innerText)');
  await d.until('!document.getElementById("sums-panel").hidden && /lake\\.jpg/.test(document.getElementById("sums-files").innerText)');
  await d.press('#sums-files', 'Repair from Parity');
  await d.until('/Being repaired from parity/.test(document.getElementById("sums-files").innerText)');
  await d.until('document.getElementById("sums-damaged").hidden');
  await d.press('#sums-actions', 'Compare Now');
  await d.until('/Reading disk 1/.test(document.getElementById("sums-progress").innerText)');
  await d.press('#sums-actions', 'Cancel');
  await d.until('document.getElementById("sums-progress").hidden');
});

test('a SAS card: its files are taken, and the array has to be stopped', async () => {
  await d.go('hardware/sas');
  await d.until('/SAS9211-8i[\\s\\S]*19\\.00\\.00\\.00/.test(document.getElementById("sas-cards").innerText)');
  assert.equal(await d.js('document.getElementById("sas-form").hidden'), true);
  await d.set('sas-folder', '/etc');
  await d.click('#sas-take');
  await d.until('/folder in a share/.test(document.getElementById("sas-take-error").textContent)');
  await d.set('sas-folder', '/mnt/user/media/sas');
  await d.click('#sas-take');
  await d.until('/IT firmware 20/.test(document.getElementById("sas-files").innerText)');
  await d.until('document.getElementById("sas-submit").disabled && !document.getElementById("sas-stop-first").hidden');
});

test('a UPS: on another computer, then by USB, and when to shut down', async () => {
  await d.go('settings/ups');
  await d.until('!document.getElementById("ups-page").hidden && document.getElementById("ups-submit").textContent === "Turn On"');
  await d.js('{ const s = document.getElementById("ups-source"); s.value = "network"; s.dispatchEvent(new Event("change", { bubbles: true })); }');
  await d.until('!document.getElementById("ups-host").hidden');
  await d.set('ups-host', 'nowhere.lan');
  await d.press('#ups-actions', 'Turn On');
  await d.until('/no computer named/.test(document.getElementById("ups-form-error").textContent)');
  await d.js('{ const s = document.getElementById("ups-source"); s.value = "usb"; s.dispatchEvent(new Event("change", { bubbles: true })); }');
  await d.until('document.getElementById("ups-host").hidden');
  await d.set('ups-below', '50');
  await d.press('#ups-actions', 'Turn On');
  await d.until('/Power is on/.test(document.getElementById("ups-badge").innerText)');
  assert.match(await d.text('#ups-facts'), /Back-UPS 900[\s\S]*100%[\s\S]*27 minutes[\s\S]*113 W/);
  await d.until('document.getElementById("ups-submit").disabled && document.getElementById("ups-below").value === "50"');
  await d.click('#ups-off');
  await d.until('/Off/.test(document.getElementById("ups-badge").innerText)');
});

test('the console: a shell, a full-screen program, and a reload', async () => {
  await d.go('console');
  await d.until('/type help/i.test(document.querySelector(".term").innerText)');
  await d.type('echo grüße 日本\n');
  await d.until('/\\ngrüße 日本\\n/.test(document.querySelector(".term-screen").innerText)');
  await d.type('top\n');
  await d.until('/press q to leave/.test(document.querySelector(".term-screen").innerText)');
  assert.doesNotMatch(await d.text('.term-screen'), /grüße/, 'the other screen');
  await d.type('q');
  await d.until('/grüße/.test(document.querySelector(".term-screen").innerText)');
  await d.load('console');
  await d.until('/grüße/.test(document.querySelector(".term").innerText)', 'the session goes on after a reload');
  await d.type('exit\n');
  await d.until('/session has ended/i.test(document.getElementById("console-message").innerText)');
});

test('the terminal: colours, regions, wide characters', async () => {
  // Through the page's own terminal, with what a program could write.
  await d.press('#console-message', 'Start a new one');
  await d.until('/type help/i.test(document.querySelector(".term").innerText)');
  await d.type('colors\n');
  await d.until('[...document.querySelectorAll(".term-screen span")].some((s) => s.style.backgroundColor)');
  assert.equal(await d.js('[...document.querySelectorAll(".term-screen .t-bold")].some((s) => s.textContent === "bold")'), true);
});

test('a stack from a template, and its containers', async () => {
  await d.go('docker/templates');
  await d.until('document.querySelectorAll(".docker-template, #docker-templates > *").length > 10');
  await d.js('[...document.querySelectorAll(\'[data-page="docker/templates"] button\')].filter((b) => !b.disabled && b.offsetParent).at(-1).click()');
  await d.until('document.getElementById("docker-template-dialog").open');
  await d.set('docker-template-name', 'from-test');
  await d.js('document.getElementById("docker-template-form").requestSubmit()');
  await d.until('!document.getElementById("docker-template-dialog").open', 'it is deployed');
  await d.go('docker/stacks');
  await d.until('/from-test/.test(document.querySelector(\'[data-page="docker/stacks"]\').innerText)');
});

test('a template keeps its password beside the Compose file, not in it', async () => {
  await d.go('docker/templates');
  await d.until('document.querySelectorAll("#docker-templates > *").length > 10');
  await d.js('[...document.querySelectorAll("#docker-templates button")].find((b) => /Nextcloud/.test(b.textContent)).click()');
  await d.until('document.getElementById("docker-template-dialog").open');
  const secret = await d.js('document.getElementById("docker-template-field-DB_PASSWORD").value');
  const compose = await d.js('document.getElementById("docker-template-compose").value');
  assert.ok(secret.length === 24 && !compose.includes(secret));
  assert.match(compose, /MYSQL_PASSWORD: "\$\{DB_PASSWORD\}"/);
  await d.set('docker-template-name', 'cloud-test');
  await d.js('document.getElementById("docker-template-form").requestSubmit()');
  await d.until('!document.getElementById("docker-template-dialog").open', 'it is deployed');
  const env = await d.js('fetch("/api/docker/env?name=cloud-test").then((r) => r.text())');
  assert.ok(env.includes(secret), env);
});

test('a stack is not started without the shares it names, and makes them', async () => {
  const stack = () => 'document.getElementById("docker-stack").innerText';
  const shares = 'fetch("/api/shares").then((r) => r.json()).then((s) => s.shares.map((x) => x.config.name))';
  // From a template: said beforehand, and made with it.
  await d.go('docker/templates');
  await d.until('document.querySelectorAll("#docker-templates > *").length > 10');
  await d.js('[...document.querySelectorAll("#docker-templates button")].find((b) => /code-server/.test(b.textContent)).click()');
  await d.until('document.getElementById("docker-template-dialog").open');
  assert.match(await d.js('document.getElementById("docker-template-fields").innerText'), /no share projects yet: it is made too/);
  await d.set('docker-template-field-PROJECTS', '/mnt/user/media/code');
  assert.doesNotMatch(await d.js('document.getElementById("docker-template-fields").innerText'), /no share/);
  await d.set('docker-template-field-PROJECTS', '/mnt/user/projects');
  await d.js('document.getElementById("docker-template-form").requestSubmit()');
  await d.until(`/appdata.code-server[^]*Running/.test(${stack()})`, 'it runs');
  assert.ok((await d.js(shares)).includes('projects'));
  // It listens on 8443 without HTTPS.
  assert.match(await d.js('[...document.querySelectorAll("#docker-stack a")].find((a) => a.textContent === "8443").href'), /^http:/);
  // By hand: not started, said why, and the share made at once.
  const compose = 'services:\\n  a:\\n    image: nginx\\n    volumes:\\n      - /mnt/user/www:/www\\n';
  await d.js(`fetch("/api/docker/project", { method: "POST", headers: { "Content-Type": "application/json", "X-Paritas-CSRF": session.csrf }, body: JSON.stringify({ name: "by-hand", compose: "${compose}", autostart: true }) })`);
  await d.go('docker/stacks/by-hand');
  await d.until(`/Not started: there is no share www/.test(${stack()})`);
  await d.js('[...document.querySelectorAll("#docker-stack button")].find((b) => b.textContent === "Make www and Start").click()');
  await d.until(`/Running/.test(${stack()}) && !/Not started/.test(${stack()})`, 'it runs');
  assert.ok((await d.js(shares)).includes('www'));
});

test('the page is served with a certificate of your own', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'paritas-cert-'));
  const names = 'subjectAltName=DNS:nas.example.com,DNS:*.lan.example';
  const made = spawnSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '90', '-subj', '/CN=nas.example.com', '-addext', names, '-keyout', join(dir, 'key'), '-out', join(dir, 'cert')], { env: { ...process.env, MSYS_NO_PATHCONV: '1' } });
  const [cert, key] = made.status === 0 ? ['cert', 'key'].map((f) => readFileSync(join(dir, f), 'utf8')) : [];
  rmSync(dir, { recursive: true, force: true });
  if (!cert) return t.skip('no openssl to make one with');
  await d.go('settings/system');
  await d.until('/Made by Paritas/.test(document.getElementById("cert-facts").innerText)');
  await d.click('#cert-open');
  await d.set('cert-text', 'nonsense');
  await d.js('document.getElementById("cert-form").requestSubmit()');
  await d.until('/No certificate in it/.test(document.getElementById("cert-error").innerText)');
  await d.set('cert-text', cert);
  await d.js('document.getElementById("cert-form").requestSubmit()');
  await d.until('/No key in it/.test(document.getElementById("cert-error").innerText)');
  await d.set('cert-key', key);
  await d.js('document.getElementById("cert-form").requestSubmit()');
  await d.until('/Your own/.test(document.getElementById("cert-facts").innerText)');
  const facts = await d.text('#cert-facts');
  assert.match(facts, /nas\.example\.com, \*\.lan\.example/);
  assert.match(facts, /Signed by\s+Itself/);
  assert.match(await d.text('#cert-warning'), /signed by itself/);
  // The key is gone from the page.
  assert.equal(await d.js('document.getElementById("cert-key").value'), '');
  await d.click('#cert-remove');
  await d.until('/Made by Paritas/.test(document.getElementById("cert-facts").innerText)');
});

test('a certificate is gotten from Let’s Encrypt, and the access is not shown again', async () => {
  await d.go('settings/system');
  await d.until('!document.getElementById("cert-panel").hidden && !document.getElementById("acme-open").hidden');
  await d.click('#acme-open');
  await d.until('document.getElementById("acme-dialog").open');
  await d.set('acme-domain', 'nas.local');
  await d.set('acme-access-CLOUDFLARE_DNS_API_TOKEN', 'very secret');
  await d.js('document.getElementById("acme-form").requestSubmit()');
  await d.until('/a domain that you own/.test(document.getElementById("acme-error").textContent)');
  await d.set('acme-domain', 'nas.example.com');
  await d.js('document.getElementById("acme-form").requestSubmit()');
  await d.until('/is being gotten/.test(document.getElementById("acme-state").textContent)');
  assert.doesNotMatch(await d.js('fetch("/api/acme").then((r) => r.text())'), /very secret/);
  await d.until('/renews the certificate for nas.example.com/.test(document.getElementById("acme-state").textContent)');
  await d.click('#acme-open');
  await d.until('!document.getElementById("acme-forget").hidden');
  await d.click('#acme-forget');
  await d.until('document.getElementById("acme-state").hidden');
});
test('the Console is turned off, and on again with the password', async () => {
  await d.go('settings/system');
  await d.until('/off/.test(document.getElementById("console-switch").textContent)');
  await d.js('window.confirm = () => true; document.getElementById("console-switch").click()');
  await d.until('/on…/.test(document.getElementById("console-switch").textContent)');
  assert.equal(await d.js('document.querySelector("#menu a[data-route=console]").closest("li").hidden'), true);
  const refused = await d.js('post("/api/console/open", { cols: 80, rows: 24 }).then(([ok, body]) => `${ok} ${body.error}`)');
  assert.match(refused, /^false the Console is turned off/);
  // Not by the other preferences either.
  await d.js('fetch("/api/prefs").then((r) => r.json()).then(({ prefs }) => post("/api/prefs", { ...prefs, console_off: false }))');
  assert.equal(await d.js('fetch("/api/prefs").then((r) => r.json()).then(({ prefs }) => prefs.console_off)'), true);
  await d.click('#console-switch');
  await d.set('console-switch-password', 'wrong');
  await d.js('document.getElementById("console-switch-form").requestSubmit()');
  await d.until('/password is wrong/.test(document.getElementById("console-switch-error").textContent)');
  await d.set('console-switch-password', 'demo');
  await d.js('document.getElementById("console-switch-form").requestSubmit()');
  await d.until('!document.querySelector("#menu a[data-route=console]").closest("li").hidden');
});
test('newer images are told of, and got by an update', async () => {
  await d.go('docker/stacks');
  await d.until('/Update available/.test(document.getElementById("docker-stacks").innerText)');
  await d.go('docker/stacks/media');
  await d.until('/Newer images are there for\\s+jellyfin/.test(document.getElementById("docker-stack").innerText)');
  await d.js('[...document.querySelectorAll("#docker-stack button")].find((b) => b.textContent === "Update").click()');
  await d.until('!/Newer images/.test(document.getElementById("docker-stack").innerText)');
  await d.go('docker/settings');
  await d.until('/no newer ones/.test(document.getElementById("docker-updates-now").innerText)');
  await d.click('#docker-updates-look');
  await d.until('/No newer images/.test(document.body.innerText)');
});

test('a stack has its variables beside its Compose file', async () => {
  const edit = async () => {
    await d.go('docker/stacks/media');
    await d.until('document.getElementById("docker-stack-title").textContent === "media"');
    await d.js('[...document.querySelectorAll("#docker-stack button")].find((b) => b.textContent === "Edit…").click()');
    await d.until('/jellyfin/.test(document.getElementById("docker-edit-compose").value)');
  };
  await edit();
  await d.js('document.getElementById("docker-edit-env-part").open = true');
  await d.until('!document.getElementById("docker-edit-env").disabled');
  await sleep(200);
  await d.set('docker-edit-env', 'DB_PASSWORD=not shown\nTZ=UTC');
  await d.js('document.getElementById("docker-edit-form").requestSubmit()');
  await d.until('/Variables: DB_PASSWORD, TZ/.test(document.getElementById("docker-stack").innerText)');
  assert.doesNotMatch(await d.text('#docker-stack'), /not shown/);
  // Saved again without looking at them, they stay.
  await edit();
  assert.equal(await d.js('document.getElementById("docker-edit-env").value'), '');
  await d.js('document.getElementById("docker-edit-form").requestSubmit()');
  await d.until('!document.getElementById("docker-edit-dialog").open');
  await edit();
  await d.js('document.getElementById("docker-edit-env-part").open = true');
  await d.until('/^DB_PASSWORD=not shown/.test(document.getElementById("docker-edit-env").value)');
  await d.js('document.getElementById("docker-edit-dialog").close()');
});

test('a virtual machine is made, started and typed into', async () => {
  await d.go('vms');
  await d.until('!document.getElementById("vm-add").hidden');
  await d.click('#vm-add');
  await d.js('document.getElementById("vm-edit-form").requestSubmit()');
  assert.match(await d.text('#vm-edit-error'), /name/i);
  await d.set('vm-edit-name', 'made');
  // A graphics card; those that stay with the server cannot be chosen.
  assert.equal(await d.js('document.querySelectorAll("#vm-edit-pci input").length'), 2);
  assert.match(await d.js('document.getElementById("vm-edit-pci-refused").textContent'), /disks are behind it/);
  await d.click('#vm-edit-pci input');
  // Three network cards: on a VLAN, a trunk, and the private network.
  const field = (row, label, value) => d.js(`(() => { const r = document.querySelectorAll('.vm-nic')[${row}]; const l = [...r.querySelectorAll('label')].find((x) => x.textContent === ${JSON.stringify(label)}); const e = document.getElementById(l.htmlFor); e.value = ${JSON.stringify(value)}; e.dispatchEvent(new Event('change', { bubbles: true })); return e.offsetParent !== null; })()`);
  await d.click('#vm-edit-nic-add');
  await d.click('#vm-edit-nic-add');
  assert.equal(await field(0, 'VLANs', 'one'), true);
  await field(0, 'VLAN ID', '20');
  await field(1, 'VLANs', 'trunk');
  await field(2, 'Network', 'private');
  assert.equal(await d.js('[...document.querySelectorAll(".vm-nic")[2].querySelectorAll("label")].some((l) => l.offsetParent && l.textContent === "VLANs")'), false);
  await d.js('document.getElementById("vm-edit-form").requestSubmit()');
  await d.until('location.hash === "#/vms/machines/made" && document.querySelector("#vm-actions button")');
  assert.match(await d.text('#vm-facts'), /Quadro P1000/);
  const cards = await d.text('#vm-facts');
  for (const words of [/Local network, VLAN 20/, /Local network, trunk/, /Private network/]) assert.match(cards, words);
  await d.press('#vm-actions', 'Start');
  await d.until('/running/i.test(document.getElementById("vm-badge").innerText)');
  const square = `(() => { const c = document.getElementById('vm-canvas'); const p = c.getContext('2d').getImageData(0, 195, c.width, 1).data; for (let x = 0; x < c.width; x++) if (p[x * 4] === 250) return x; return -1; })()`;
  await d.until(`${square} >= 0`, 'its screen is drawn');
  const at = await d.js(square);
  await d.js('document.getElementById("vm-canvas").focus()');
  await d.key('a', 'KeyA');
  await d.until(`${square} !== ${at}`, 'typing reaches it');
  await d.press('#vm-actions', 'Force Off');
  assert.match(d.asked, /made/);
  await d.until('/stopped/i.test(document.getElementById("vm-badge").innerText)');
});

test('a package is installed and removed', async () => {
  await d.go('packages');
  await d.until('document.querySelector(".package button")');
  await d.press('.package', 'Install');
  await d.until('/installed/i.test(document.querySelector(".package .badge")?.innerText || "")');
  await d.press('.package', 'Remove');
  await d.until('document.querySelector(".package button").textContent === "Install"');
});

test('the array view shows the cache too, beside the array', async () => {
  await d.go('dashboard');
  await d.click('[data-view="array"]');
  await d.until('document.querySelector("#disk-view .block.cache")');
  assert.equal(await d.js('document.querySelector("#disk-view .block.cache").getAttribute("href")'), '#/storage/cache');
  assert.equal(await d.js('document.querySelector(".array-outline .block.cache")'), null);
  assert.match(await d.text('#disk-legend'), /Cache/);
  // And the list below it, with how full it is.
  const row = await d.js('[...document.querySelectorAll("#dash-disks li")].map((li) => li.innerText).find((t) => /^Cache/.test(t)) || ""');
  assert.match(row, /%/);
  assert.equal(await d.js('[...document.querySelectorAll("#dash-disks a")].at(-1).getAttribute("href")'), '#/storage/cache');
});

test('a cache is made on two disks, and says how far its mirror is', async () => {
  await d.go('storage/cache');
  await d.until('!document.getElementById("cache-panel").hidden');
  // The demo's has files that are kept on it: taken away all the same.
  await d.js('document.querySelector("#cache-actions button").click()');
  await d.until('document.getElementById("cache-remove-dialog").open');
  await d.js('document.getElementById("cache-remove-form").requestSubmit()');
  await d.until('!document.getElementById("cache-force-label").hidden || !document.getElementById("cache-remove-dialog").open');
  await d.js('if (document.getElementById("cache-remove-dialog").open) { document.getElementById("cache-force").click(); document.getElementById("cache-remove-form").requestSubmit(); }');
  await d.until('!document.getElementById("cache-none").hidden');
  await d.click('#cache-make');
  await d.until('document.getElementById("cache-pick").options.length > 1 && document.getElementById("cache-mirror").options.length > 1');
  await d.js('(() => { const s = document.getElementById("cache-mirror"); s.value = s.options[1].value; s.dispatchEvent(new Event("change")); })()');
  assert.equal(await d.js('document.getElementById("cache-fs").value + document.getElementById("cache-fs").disabled'), 'btrfstrue');
  await d.js('if (!document.getElementById("cache-erase-label").hidden) document.getElementById("cache-erase").click()');
  await d.js('document.getElementById("cache-form").requestSubmit()');
  await d.until('/Being filled[^]*Copying to/.test(document.getElementById("cache-halves").innerText)', 'it is being mirrored');
  await d.until('(document.getElementById("cache-halves").innerText.match(/Has everything/g) || []).length === 2', 'both have everything');
  await d.until('[...document.querySelectorAll("#cache-actions button")].some((b) => b.textContent === "Replace a disk…")');
});
test('the drives in the chassis stand upright, and that is kept', async () => {
  await d.go('dashboard');
  await d.click('[data-view="chassis"]');
  const first = () => d.js('(() => { const r = document.querySelector(".bays .bay:not(.empty)").getBoundingClientRect(); return r.height > r.width; })()');
  await d.until('document.querySelectorAll(".bays .bay").length > 3');
  assert.equal(await first(), false);
  const save = async (upright) => {
    await d.click('#chassis-edit');
    await d.set('chassis-upright', upright);
    await d.js('document.getElementById("chassis-form").requestSubmit()');
    await d.until(`Boolean(document.querySelector(".chassis.upright")) === ${Boolean(upright)}`);
  };
  await save('upright');
  assert.equal(await first(), true);
  await d.load('dashboard');
  await d.until('document.querySelector(".chassis.upright")', 'after a reload');
  await save('');
  // What was read before a save, and comes after it, does not undo it.
  await d.delay('/api/stick', 1200);
  await d.js('void refreshDashboard(true)');
  await save('upright');
  await sleep(1500);
  assert.equal(await first(), true);
  await d.delay('', 0);
  await save('');
});

test('a machine is made from a template', async () => {
  await d.go('vms/templates');
  await d.until('/Home Assistant/.test(document.getElementById("vm-templates").innerText)');
  await d.js('document.querySelector("#vm-templates button").click()');
  await d.until('document.getElementById("vm-template-dialog").open');
  // The demo has one of that name already.
  assert.equal(await d.js('document.getElementById("vm-template-name").value'), 'homeassistant-2');
  assert.ok(Number(await d.js('document.getElementById("vm-template-disk").value')) >= 32);
  await d.js('document.getElementById("vm-template-form").requestSubmit()');
  await d.until('location.hash === "#/vms/machines/homeassistant-2" && !document.getElementById("vm-template-note").hidden');
  assert.match(await d.js('document.getElementById("vm-template-note").innerText'), /Home Assistant is/);
});

test('a template has a choice for graphics, and leaves out what is not chosen', async () => {
  await d.go('docker/templates');
  await d.until('document.querySelectorAll("#docker-templates > *").length > 28');
  const open = async (title) => {
    await d.js(`[...document.querySelectorAll("#docker-templates button")].find((b) => b.querySelector(".card-title").textContent === ${JSON.stringify(title)}).click()`);
    await d.until('document.getElementById("docker-template-dialog").open');
  };
  const compose = () => d.js('document.getElementById("docker-template-compose").value');
  await open('Jellyfin');
  assert.doesNotMatch(await compose(), /devices|\{\{|\n\s*\n/);
  await d.set('docker-template-field-GPU', '1');
  assert.match(await compose(), /\n    devices:\n      - \/dev\/dri:\/dev\/dri\n    restart/);
  await d.js('document.getElementById("docker-template-dialog").close()');
  await open('n8n');
  assert.match(await compose(), /\n      TZ: Europe\/Amsterdam\n/);
  await d.js('document.getElementById("docker-template-dialog").close()');
  await open('Ollama with Open WebUI');
  assert.match(await compose(), /  ollama:\n    image: ollama\/ollama:latest\n    volumes/);
  // The demo's server has graphics, but none of AMD's that compute.
  assert.equal(await d.js('document.getElementById("docker-template-field-GPU").options[2].disabled'), true);
  await d.js('document.getElementById("docker-template-dialog").close()');
});

test('a disk is put outside the chassis, and that is kept', async () => {
  await d.go('dashboard');
  await d.click('[data-view="chassis"]');
  await d.until('document.querySelectorAll(".bays .bay").length > 3');
  await d.click('#chassis-arrange');
  await d.until('document.querySelector(".external-drives")');
  await d.click('.bays .bay');
  await d.click('.external-here');
  await d.until('document.querySelectorAll(".external-list .bay").length === 1');
  await d.click('#chassis-arrange-done');
  await d.until('!document.querySelector(".external-here")');
  await d.load('dashboard');
  await d.until('document.querySelectorAll(".external-list .bay").length === 1', 'after a reload');
});

const guide = () => 'document.getElementById("actions-body").innerText.replace(/\\s+/g, " ")';
const step = () => 'document.querySelector(".guide > li.now h2")?.textContent';
const there = (words) => `[...document.querySelectorAll("#actions-body button")].find((x) => x.textContent === ${JSON.stringify(words)} && !x.disabled)`;
const press = async (words) => {
  await own.until(`Boolean(${there(words)})`, `${words} can be pressed`);
  await own.js(`${there(words)}.click()`);
};
const choose = async (path) => {
  await own.until(`[...document.querySelectorAll("#guide-disk option")].some((o) => o.value === "${path}")`, `${path} is offered`);
  await own.set('guide-disk', path);
};

test('the storage pages: tabs, one page of settings, and the old addresses', async () => {
  await d.go('storage/cache');
  assert.equal(await d.js('[...document.querySelectorAll(\'[data-page="storage/cache"] .page-tabs a\')].map((a) => a.firstChild.textContent).join()'), 'Status,Assignment,Cache');
  assert.equal(await d.js('document.querySelector("#menu [aria-current]").dataset.route'), 'storage');
  await d.js('location.hash = "#/storage/spindown"');
  await d.until('location.hash === "#/storage/settings" && !document.querySelector(\'[data-page="storage/settings"]\').hidden');
  // Its panels come one by one.
  await d.until('/File Checksums[^]*Disk Self-Tests/.test(document.querySelector(\'[data-page="storage/settings"]\').innerText)');
  assert.match(await d.js('document.querySelector(\'[data-page="storage/settings"]\').innerText'), /Parity Check[^]*File Checksums[^]*Disk Self-Tests[^]*Spin Down/);
  assert.equal(await d.js('document.querySelectorAll("#menu-storage li").length'), 6);
  assert.equal(await d.js('[...document.querySelectorAll("#menu > li")].map((l) => l.querySelector(".side-text").textContent).join()'), 'Dashboard,Storage,Shares,Users,Docker,VMs,Notifications,Tools,Settings');
  await d.js('location.hash = "#/hardware/usb"');
  await d.until('document.querySelector("#menu [aria-current]")?.dataset.route === "hardware"');
  assert.equal(await d.js('[...document.querySelectorAll(\'[data-page="hardware/usb"] .page-tabs a\')].map((a) => a.textContent).join()'), 'Overview,PCI Devices,USB Devices,SAS Cards,Kernel Log');
});

test('a closed group of the menu shows the badge of what is in it', async () => {
  await d.go('dashboard');
  const shown = 'getComputedStyle(document.getElementById("mark-storage-dot")).display !== "none"';
  const storage = 'document.querySelector("[data-group=storage] .group-button")';
  if (await d.js(`${storage}.getAttribute("aria-expanded") === "false"`)) await d.js(`${storage}.click()`);
  assert.equal(await d.js(shown), false);
  await d.js(`${storage}.click()`);
  assert.equal(await d.js(shown), true);
  assert.equal(await d.js('document.getElementById("mark-storage-dot").textContent'), await d.js('document.getElementById("mark-array").textContent'));
  await d.js(`${storage}.click()`);
});

test('a registry of images is added, changed and removed', async () => {
  const rows = 'document.getElementById("docker-registries").innerText.replace(/\\s+/g, " ")';
  await d.go('docker/settings');
  await d.until(`/registry.example.com nas HTTPS/.test(${rows})`);
  await d.click('#docker-registry-add');
  await d.until('document.getElementById("docker-registry-dialog").open');
  const send = async (fields) => {
    for (const [id, v] of Object.entries(fields)) await d.set(`docker-registry-${id}`, v);
    await d.js('document.getElementById("docker-registry-form").requestSubmit()');
  };
  await send({ address: 'example.com/app' });
  await d.until('/not a registry/.test(document.getElementById("docker-registry-error").textContent)');
  await send({ address: 'https://nas.lan:5000/', user: 'me', password: 'wrong' });
  await d.until('/does not take that user/.test(document.getElementById("docker-registry-error").textContent)');
  await send({ password: 'right', insecure: true });
  await d.until('!document.getElementById("docker-registry-dialog").open', 'it is saved');
  await d.until(`/nas.lan:5000 me Without a check/.test(${rows})`);
  // Its password does not come back.
  assert.doesNotMatch(await d.js('fetch("/api/docker").then((r) => r.json()).then((b) => JSON.stringify(b.docker.registries))'), /password|right/i);
  await d.js('window.confirm = () => true');
  await d.js('[...document.querySelectorAll("#docker-registries tr")].find((r) => /nas.lan/.test(r.innerText)).querySelectorAll("button")[1].click()');
  await d.until(`!/nas.lan/.test(${rows})`);
});

test('the array\'s identity is on its own page only', async () => {
  const line = /Array [0-9a-f-]{36} · generation \d+ · \d+ dirty region/;
  await d.go('dashboard');
  assert.doesNotMatch(await d.js('document.body.innerText'), line);
  await d.go('storage');
  await d.until('!document.getElementById("meta").hidden');
  assert.match(await d.js('document.querySelector(\'[data-page="storage"]\').innerText'), line);
  // Parity in doubt is a danger to files: said on the Dashboard too.
  assert.equal(await d.js('document.getElementById("dash-doubt").hidden'), true);
  const said = await d.js('renderDoubt({ parity_in_doubt: 128 * 1048576 }); document.getElementById("dash-doubt").textContent');
  assert.match(said, /in doubt in 128/);
  assert.equal(await d.js('document.getElementById("storage-doubt").hidden'), false);
  await d.js('renderDoubt(null)');
  assert.equal(await d.js('document.getElementById("dash-doubt").hidden'), true);
});

test('release notes open in a dialog, as Markdown', async () => {
  await d.go('settings/update');
  await d.until('document.querySelectorAll("#update-releases li").length > 0');
  await d.js('[...document.querySelectorAll("#update-releases button")].find((b) => b.textContent === "Release Notes").click()');
  await d.until('document.getElementById("release-dialog").open');
  assert.ok(await d.js('document.querySelectorAll("#release-text h3, #release-text li").length > 1'));
  await d.js('document.getElementById("release-dialog").close()');
  const made = (text) => d.js(`(() => { const x = document.createElement("div"); x.append(...paritasMarkdown(${JSON.stringify(text)})); return x.innerHTML; })()`);
  assert.equal(await made('## New\n- **A `b`** and *c*\n  goes on\n  - under\n- d\n\nWords\nmore'), '<h3>New</h3><ul><li><strong>A <code>b</code></strong> and <em>c</em> goes on<ul><li>under</li></ul></li><li>d</li></ul><p>Words more</p>');
  assert.equal(await made('1. one\n2. two\n\n> q\n\n```\n<b>\n```\n---'), '<ol><li>one</li><li>two</li></ol><blockquote><p>q</p></blockquote><pre><code>&lt;b&gt;</code></pre><hr>');
  // Links to web pages only, and no HTML.
  assert.match(await made('[a](https://example.com/x) https://example.com/y.'), /^<p><a href="https:\/\/example.com\/x"[^>]*>a<\/a> <a href="https:\/\/example.com\/y"[^>]*>https:\/\/example.com\/y<\/a>\.<\/p>$/);
  assert.equal(await made('[a](javascript:alert(1)) <img src=x onerror=alert(1)>').then((h) => /<a |<img/.test(h)), false);
  assert.equal(await made('5 * 3 * 2 and snake_case_name'), '<p>5 * 3 * 2 and snake_case_name</p>');
  // Nonsense made of its signs: always an end, soon, and never more than words, lists and links.
  const worst = await d.js(`(() => {
    const bits = ['*', '**', '_', '\`', '\`\`\`', '[', ']', '(', ')', '#', '>', '- ', '1. ', '\\n', '\\n\\n', '  ', ' ', 'a', 'https://x.y', 'javascript:x', '<script>', '&', '|', '<!--', '-->', '!'];
    let seed = 7, slowest = 0; const odd = new Set();
    for (let i = 0; i < 4000; i++) {
      let s = '';
      for (let k = 0; k < 60; k++) s += bits[(seed = (seed * 48271) % 2147483647) % bits.length];
      const began = performance.now(); const x = document.createElement('div'); x.append(...paritasMarkdown(s)); slowest = Math.max(slowest, performance.now() - began);
      for (const n of x.querySelectorAll('*')) if (!/^(P|UL|OL|LI|H3|H4|HR|PRE|CODE|STRONG|EM|A|SPAN|BLOCKQUOTE)$/.test(n.tagName) || (n.href && !/^https?:/.test(n.href))) odd.add(n.outerHTML.slice(0, 80));
    }
    return { slowest, odd: [...odd] };
  })()`, 60000);
  assert.deepEqual(worst.odd, []);
  assert.ok(worst.slowest < 500, `${worst.slowest} ms`);
});

test('development versions are listed only when asked for, and that is kept', async () => {
  const listed = `[...document.querySelectorAll('#update-releases .release-head')].map((h) => h.innerText).join()`;
  await d.go('settings/update');
  await d.until('document.querySelectorAll("#update-releases li").length > 0');
  assert.doesNotMatch(await d.js(listed), /-rc/);
  assert.equal(await d.js('document.getElementById("update-announce").checked'), true);
  assert.equal(await d.text('#mark-update'), 'New');
  // Where a beta runs and nothing finished is newer, the next beta is offered.
  assert.deepEqual(await d.js(`(() => {
    const kept = releases, r = (version, prerelease, newer) => ({ version, prerelease, newer, zip_url: 'x' });
    const shown = () => [...document.querySelectorAll('#update-releases strong')].map((x) => x.textContent).join();
    const out = [];
    releases = [r('0.9.11', true, true), r('0.9.10', true, true), r('0.9.9', true, false)];
    runsBeta = true; drawReleases(); out.push(shown());
    runsBeta = false; drawReleases(); out.push(shown());
    releases = [r('1.1.0-rc.1', true, true), r('1.0.0', false, true)];
    runsBeta = true; drawReleases(); out.push(shown());
    releases = kept; drawReleases();
    return out;
  })()`), ['0.9.11', '', '1.0.0']);
  await d.set('update-development', true);
  assert.match(await d.js(listed), /-rc/);
  await sleep(400);
  await d.load('settings/update');
  await d.until(`/-rc/.test(${listed})`, 'after a reload');
  assert.equal(await d.js('document.getElementById("update-development").checked'), true);
});

test('how the array starts is chosen, and that is kept', async () => {
  await d.go('storage');
  await d.until('!document.getElementById("startup-panel").hidden');
  assert.equal(await d.js('document.getElementById("startup-wait").value'), '120');
  assert.match(await d.text('#startup-missing-note'), /Nothing is served/);
  await d.set('startup-missing', 'start');
  await d.until('/made from parity/.test(document.getElementById("startup-missing-note").innerText)');
  await d.set('startup-wait', '300');
  await sleep(400);
  await d.load('storage');
  await d.until('document.getElementById("startup-wait").value === "300"', 'after a reload');
  assert.equal(await d.js('document.getElementById("startup-missing").value'), 'start');
});

test('quiet hours and the daily summary are kept', async () => {
  await d.go('settings/notifications');
  await d.until('!document.getElementById("notify-form").hidden');
  assert.equal(await d.js('document.getElementById("quiet-times").hidden'), true);
  await d.set('quiet-on', true);
  await d.set('quiet-to', '06:30');
  await d.set('digest-on', true);
  assert.equal(await d.js('document.getElementById("digest-times").hidden'), false);
  await d.click('#notify-apply');
  await d.until('document.getElementById("notify-apply").disabled');
  await sleep(400);
  await d.load('settings/notifications');
  await d.until('document.getElementById("quiet-on").checked', 'after a reload');
  assert.equal(await d.js('document.getElementById("quiet-to").value'), '06:30');
  assert.equal(await d.js('document.getElementById("digest-at").value'), '08:00');
  await d.set('quiet-to', '22:00');
  await d.click('#notify-apply');
  await d.until('/same time/.test(document.getElementById("notify-error").innerText)');
  await d.click('#notify-reset');
});

test('a share keeps what is deleted, and gives it back', async () => {
  await d.go('shares');
  await d.until('/recycle bin, 30 days/.test(document.getElementById("shares").innerText)');
  await d.js('[...document.querySelectorAll("#shares a")].find((a) => /recycle bin/.test(a.innerText)).click()');
  await d.until('/lake|photos/.test(document.getElementById("fb-list").innerText) && !document.getElementById("fb-empty-bin").hidden');
  await d.js('[...document.querySelectorAll("#fb-list input[type=checkbox]")].at(-1).click()');
  await d.until('!document.querySelector("[data-fb-act=putback]").hidden');
  await d.click('[data-fb-act="putback"]');
  await d.until('/put back/.test(document.body.innerText)');
  await d.click('#fb-empty-bin');
  await d.until('!/notes|photos/.test(document.getElementById("fb-list").innerText)', 'the bin is empty');
  assert.match(d.asked, /for good/);
});

test('a share is renamed', async () => {
  await d.go('shares');
  await d.click('[data-share-edit="backup"]');
  await d.set('share-name', 'copies');
  await d.click('#share-submit');
  await d.until('/copies/.test(document.getElementById("shares").innerText) && !document.getElementById("share-dialog").open');
  assert.match(d.asked, /Rename the share backup to copies/);
  await d.click('[data-share-edit="copies"]');
  await d.set('share-name', 'backup');
  await d.click('#share-submit');
  await d.until('/backup/.test(document.getElementById("shares").innerText)');
});

test('a share uses the disks of its array, by their own numbers', async () => {
  // Disk 2 was taken out: the second in the list is disk 3.
  const asked = await d.js(`(async () => {
    const keep = lastStatus;
    const send = post;
    const sent = [];
    const disks = (...n) => n.map((i) => ({ name: 'disk ' + i }));
    const shown = () => [...document.querySelectorAll('#share-disks label')].map((l) => l.innerText.trim() + '=' + l.querySelector('input').value).join(' ');
    const pick = (n) => {
      document.getElementById('share-all').checked = false;
      syncDiskPicks();
      for (const box of document.querySelectorAll('#share-disks input')) box.checked = Number(box.value) === n;
    };
    const save = async (name) => {
      document.getElementById('share-name').value = name;
      await submitShare(new Event('submit'));
    };
    const out = {};
    try {
      post = async (url, body) => { sent.push(body); return [false, { error: 'only a test' }]; };
      const status = { ...keep.status, devices: disks(1, 3, 4) };
      lastStatus = { ...keep, status };
      openShare();
      out.one = [document.getElementById('share-array-field').hidden, shown()];
      pick(4);
      await save('films');
      document.getElementById('share-dialog').close();
      lastStatus = { ...keep, status: { ...status, name: 'Main', beside: [{ array_uuid: 'b-2', name: 'Fast', devices: disks(6, 7) }] } };
      openShare();
      out.two = [document.getElementById('share-array-field').hidden, shown()];
      document.getElementById('share-array').value = 'b-2';
      document.getElementById('share-array').dispatchEvent(new Event('change'));
      out.fast = shown();
      pick(7);
      await save('vms');
      out.words = [shareDisks({ disks: null }), shareDisks({ disks: [7], array: 'b-2' }), shareDisks({ disks: null, array: 'gone' })];
      document.getElementById('share-dialog').close();
      out.sent = sent.map((c) => [c.name, c.disks, c.array]);
    } finally {
      lastStatus = keep;
      post = send;
    }
    return JSON.stringify(out);
  })()`);
  assert.deepEqual(JSON.parse(asked), {
    one: [false, 'Disk 1=1 Disk 3=3 Disk 4=4'],
    two: [false, 'Disk 1=1 Disk 3=3 Disk 4=4'],
    fast: 'Disk 6=6 Disk 7=7',
    words: ['All disks of Main', 'disk 7 (Fast)', 'All disks of an array that is not in use now'],
    sent: [['films', [4], null], ['vms', [7], 'b-2']],
  });
});

test('a share with files in another array has them moved, once that is agreed to', async () => {
  await d.go('shares');
  const out = JSON.parse(await d.js(`(async () => {
    const keep = [lastStatus, post, refresh, refreshShares, window.confirm];
    const sent = [];
    const asked = [];
    const disk = (n) => ({ name: 'disk ' + n });
    const share = (name, array, on) => ({ config: { ...keepShare.config, name, array }, configured: true, on_disks: on, mount_point: '/x', space: null, error: null });
    const keepShare = lastShares[0];
    const status = (emptying) => ({ running: true, status: { ...keep[0].status, array_uuid: 'a-1', name: 'Main', devices: [disk(1), disk(2)], emptying: null, beside: [{ ...keep[0].status, array_uuid: 'b-2', name: 'Fast', beside: undefined, devices: [disk(6)], emptying }] } });
    const plan = { files: 3, bytes: 3072, shares: [], problems: [], stays: [] };
    const res = {};
    try {
      lastStatus = status(null);
      refresh = async () => {};
      refreshShares = () => {};
      window.confirm = (t) => { asked.push(t); return true; };
      post = async (url, body) => {
        sent.push(body.action + (body.share ? ' ' + body.share : ''));
        if (body.action === 'plan') lastStatus = status({ share: 'films', disk: 'share films', phase: 'planned', plan, files: 0, bytes: 0, left_count: 0 });
        return [true, { done: body.action === 'start' ? 'the files of films are being moved into its array' : 'ok' }];
      };
      lastSharesKey = '';
      renderShares({ running: true, shares: [share('films', 'b-2', ['disk 1', 'disk 6']), share('papers', null, ['disk 1', 'disk 2'])] });
      res.rows = [...document.querySelectorAll('#shares tr')].map((r) => /Also has files on ([^,]*),/.exec(r.innerText)?.[1] || '');
      await gather(document.querySelector('[data-gather="plan"]'));
      lastStatus = status({ share: 'films', disk: 'share films', phase: 'moving', plan, files: 1, bytes: 1024, left_count: 0 });
      lastSharesKey = '';
      renderShares({ running: true, shares: [share('films', 'b-2', ['disk 1', 'disk 6'])] });
      res.moving = document.getElementById('shares').innerText.match(/Moving its files here: [^S]*/)[0].trim();
    } finally {
      [lastStatus, post, refresh, refreshShares, window.confirm] = keep;
      lastSharesKey = '';
    }
    return JSON.stringify({ ...res, sent, asked: asked.map((a) => a.split('\\n')[0]) });
  })()`));
  assert.deepEqual(out, {
    rows: ['disk 1', ''],
    moving: 'Moving its files here: 1.0 KiB of 3.0 KiB',
    sent: ['plan films', 'start'],
    asked: ['Move 3 files (3.0 KiB) of films to where it belongs?'],
  });
  await d.go('storage');
});

test('several arrays: one is chosen, and each is acted on by itself', async () => {
  await d.go('storage');
  const asked = await d.js(`(async () => {
    const keep = lastStatus;
    const send = post;
    const sent = [];
    const out = {};
    const page = () => document.querySelector('.page:not([hidden])');
    const choices = () => [...page().querySelectorAll('[data-array-choice] button')].map((b) => b.firstChild.textContent + (b.getAttribute('aria-pressed') === 'true' ? '*' : ''));
    const visible = () => !page().querySelector('[data-array-choice]').hidden;
    try {
      render(keep);
      out.alone = visible();
      post = async (url, body) => { sent.push([url, body]); return [false, { error: 'only a test' }]; };
      const s = { ...keep.status, changing: null };
      const from = s.members.find((m) => m.name === 'disk 1');
      const p = s.members.find((m) => m.name === 'parity P');
      const fast = {
        ...s, name: 'Fast', array_uuid: 'b-2', cache: null, spare_redundancy: 1, rebuilding: [], summary: null, parity_check: {},
        members: [{ ...p, name: 'parity P of Fast', state: 'active' }, { ...from, name: 'disk 6' }, { ...from, name: 'disk 7' }],
        devices: [6, 7].map((n) => ({ ...s.devices[0], name: 'disk ' + n })),
      };
      render({ ...keep, status: { ...s, name: 'Main', beside: [fast] } });
      out.two = [visible(), choices()];
      page().querySelector('[data-array="b-2"]').click();
      out.fast = [choices(), document.getElementById('t-disks').textContent, [...document.querySelectorAll('#parity th, #data th')].map((c) => c.innerText.trim())];
      await submitCheck(new Event('submit'));
      const uuid = keep.status.array_uuid;
      page().querySelector('[data-array="' + uuid + '"]').click();
      await submitCheck(new Event('submit'));
      out.sent = sent.map(([url, body]) => [url, body.array === uuid ? 'first' : body.array]);
      out.outlines = [...arrayView(disksNow(), new Map()).querySelectorAll('.array-outline-label')].map((l) => l.textContent.split(' · ')[0]);
      out.disks = disksNow().members.length - keep.status.members.length;
      out.names = [cliName('parity P of Fast'), cliName('disk 6')];
    } finally {
      post = send;
      arrayChosen = '';
      store('array', '');
      lastRendered = '';
      render(keep);
    }
    return JSON.stringify(out);
  })()`);
  assert.deepEqual(JSON.parse(asked), {
    alone: false,
    two: [true, ['Main*', 'Fast']],
    fast: [['Main', 'Fast*'], '2 + 1', ['Parity P of Fast', 'Disk 6', 'Disk 7']],
    sent: [['/api/check', 'b-2'], ['/api/check', 'first']],
    outlines: ['Main', 'Fast'],
    disks: 3,
    names: ['"parity P of Fast"', 'disk6'],
  });
});

test('a share of another computer is mounted to read only, and forgotten', async () => {
  await d.go('shares/remote');
  await d.until('document.querySelectorAll("#remotes-list tr").length === 2');
  assert.match(await d.text('#remotes-list'), /office-pc does not answer/);
  await d.js('document.getElementById("remote-new").click()');
  await d.js(`(() => {
    const set = (id, value) => { document.getElementById(id).value = value; document.getElementById(id).dispatchEvent(new Event('input', { bubbles: true })); };
    set('rs-name', 'Music'); set('rs-host', 'nas'); set('rs-share', 'music'); set('rs-user', 'nobody');
    set('rs-password', 'pw'); set('rs-mode', 'read');
  })()`);
  // Refused: said in the form, which goes on with what is saved by now.
  await d.js('document.getElementById("rs-submit").click()');
  await d.until('/refused the user/.test(document.getElementById("rs-error").innerText)');
  await d.js('document.getElementById("rs-user").value = "anna"; document.getElementById("rs-submit").click()');
  await d.until('!document.getElementById("remote-dialog").open');
  const row = '[...document.querySelectorAll("#remotes-list tr")].find((r) => /^Music/.test(r.innerText))';
  await d.until(`/Read only/.test(${row}?.innerText || "") && /Connected/.test(${row}.innerText)`);
  await d.js(`${row}.querySelector('[data-remote-action="forget"]').click()`);
  await d.until('document.querySelectorAll("#remotes-list tr").length === 2');
  assert.match(d.asked, /files on nas stay/);
  // To read only: no button that would change anything there.
  await d.js('document.querySelector("#remotes-list th a").click()');
  await d.until('/Classics/.test(document.getElementById("fb-list").innerText)');
  assert.equal(await d.js('document.getElementById("fb-upload").hidden && document.getElementById("fb-new-folder").hidden'), true);
});

test('the arrays are listed, each started and stopped by itself, and a further one is made', async () => {
  await d.go('storage');
  await d.until('!document.getElementById("arrays-panel").hidden');
  assert.match(await d.text('#arrays-list'), /Main[^]*Started, the first one/);
  // Two more, as a server with several has them: one stopped, one not known.
  const sent = JSON.parse(await d.js(`(async () => {
    const keep = [window.fetch, post];
    const sent = [];
    const more = [
      { uuid: 'a-1', name: 'Main', disks: [1, 2], connected: 3, members: 3, served: true },
      { uuid: 'b-2', name: 'Fast', disks: [6, 7], connected: 3, members: 3, served: true },
      { uuid: 'c-3', name: 'Old', disks: [9], connected: 2, members: 2, served: false },
      { uuid: 'd-4', name: null, disks: [1], connected: 1, members: 2, served: false },
    ];
    const buttons = () => [...document.querySelectorAll('#arrays-list tr')].map((r) => [...r.querySelectorAll('button')].map((b) => b.innerText).join(' '));
    const out = {};
    try {
      window.fetch = (u, i) => (u === '/api/arrays' ? Promise.resolve(new Response(JSON.stringify({ arrays: more }))) : keep[0](u, i));
      post = async (url, body) => { sent.push([url, body]); return [true, { done: 'done' }]; };
      paritasArrays.show();
      await new Promise((r) => setTimeout(r, 300));
      out.buttons = buttons();
      document.querySelector('[data-uuid="b-2"][data-array-act="stop"]').click();
      await new Promise((r) => setTimeout(r, 300));
      document.querySelector('[data-uuid="c-3"][data-array-act="start"]').click();
      await new Promise((r) => setTimeout(r, 300));
    } finally {
      [window.fetch, post] = keep;
      paritasArrays.show();
    }
    out.sent = sent;
    return JSON.stringify(out);
  })()`));
  assert.deepEqual(sent, {
    buttons: ['Rename…', 'Stop Rename… Forget…', 'Start Rename… Forget…', 'Use It Here…'],
    sent: [['/api/arrays/act', { action: 'stop', array: 'b-2' }], ['/api/arrays/act', { action: 'start', array: 'c-3' }]],
  });
  assert.match(d.asked, /Stop Fast\?/);
  await d.js('document.getElementById("array-new").click()');
  await d.until('!document.getElementById("assign-intro-another").hidden');
  assert.match(await d.text('#assign-slots'), /Parity P[^]*Data disk 1/);
  assert.equal(await d.js('document.getElementById("assign-apply").innerText'), 'Create array');
  await d.js('document.getElementById("assign-back").click()');
  await d.until('!document.getElementById("assign-intro-array").hidden');
});

test('a new array is begun on the Actions page', async () => {
  await d.go('storage/actions');
  await d.until('/Create a New Array/.test(document.querySelector("#actions-body").innerText)');
  await d.js('document.querySelector(\'#actions-body a[href="#/storage/actions/array"]\').click()');
  await d.until('!document.getElementById("assign-intro-another").hidden');
  assert.match(await d.text('#assign-slots'), /Parity P[^]*Data disk 1/);
  await d.js('document.getElementById("assign-back").click()');
  // By its address, as the menu's search opens it.
  await d.go('storage/actions/array');
  await d.until('!document.getElementById("assign-intro-another").hidden');
  await d.js('document.getElementById("assign-back").click()');
  await d.until('!document.getElementById("assign-intro-array").hidden');
});

test('quick actions stop and start arrays and the server, from every page', async () => {
  await d.go('files');
  const words = () => d.js('[...document.querySelectorAll("#quick-list button strong")].map((b) => b.innerText).join("|")');
  const open = async () => {
    await d.js('document.getElementById("quick").click()');
    await d.until('document.querySelector("#quick-list button")');
  };
  await open();
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/quick.png`);
  assert.equal(await words(), 'Stop Array…|Reboot…|Shut Down…');
  assert.equal(await d.js('document.activeElement.innerText.split("\\n")[0]'), 'Stop Array…');
  await d.js('document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))');
  assert.equal(await d.js('document.getElementById("quick-menu").hidden'), true);
  // On a phone too it is wholly on the screen.
  await d.send('Emulation.setDeviceMetricsOverride', { width: 390, height: 800, deviceScaleFactor: 1, mobile: true });
  await open();
  const at = JSON.parse(await d.js('JSON.stringify(document.getElementById("quick-menu").getBoundingClientRect())'));
  await d.js('document.getElementById("quick").click()');
  await d.size(1440, 950);
  assert.ok(at.left >= 0 && at.right <= 390 && at.top >= 40, JSON.stringify(at));
  // What each asks the server for, with several arrays too.
  const sent = JSON.parse(await d.js(`(async () => {
    const keep = [window.fetch, post];
    const sent = [];
    const more = [
      { uuid: 'a-1', name: 'Main', disks: [1], connected: 2, members: 2, served: true },
      { uuid: 'b-2', name: 'Fast', disks: [6], connected: 2, members: 2, served: true },
      { uuid: 'c-3', name: 'Old', disks: [9], connected: 2, members: 2, served: false },
      { uuid: 'd-4', name: null, disks: [1], connected: 1, members: 2, served: false },
    ];
    const wait = () => new Promise((r) => setTimeout(r, 300));
    const press = async (words) => {
      document.getElementById('quick').click();
      await wait();
      const all = [...document.querySelectorAll('#quick-list button')];
      sent.push(all.map((b) => b.querySelector('strong').innerText).join('|'));
      all.find((b) => b.innerText.startsWith(words)).click();
      await wait();
    };
    try {
      window.fetch = (u, i) => (u === '/api/arrays' ? Promise.resolve(new Response(JSON.stringify({ arrays: more }))) : keep[0](u, i));
      post = async (url, body) => { sent.push([url, body]); return [true, { done: 'done' }]; };
      await press('Stop Fast');
      await press('Start Old');
      await press('Reboot');
      await press('Shut Down');
    } finally {
      [window.fetch, post] = keep;
    }
    return JSON.stringify(sent);
  })()`));
  const all = 'Stop All Arrays…|Stop Fast…|Start Old|Reboot…|Shut Down…';
  assert.deepEqual(sent, [
    all, ['/api/arrays/act', { action: 'stop', array: 'b-2' }],
    all, ['/api/arrays/act', { action: 'start', array: 'c-3' }],
    all, ['/api/system/restart', {}],
    all, ['/api/system/off', {}],
  ]);
  assert.match(d.asked, /Shut the server down now\?/);
  await open();
  await d.js('document.querySelector("#quick-list button").click()');
  assert.equal(await d.js('document.getElementById("stop-dialog").open'), true);
  await d.js('document.getElementById("stop-form").requestSubmit()');
  await d.until('lastStatus && !lastStatus.running');
  await open();
  assert.match(await words(), /^Start Array\|/);
  await d.js('document.querySelector("#quick-list button").click()');
  await d.until('lastStatus && lastStatus.running');
});

test('a Wi-Fi network is joined, and left', async () => {
  await d.go('settings/network');
  await d.until('!document.getElementById("wifi-panel").hidden');
  assert.match(await d.text('#wifi-now'), /wlan0: in no network/);
  const pick = (name) => d.js(`document.querySelector('#wifi-networks input[value="${name}"]').click()`);
  const join = () => d.js('document.getElementById("wifi-form").requestSubmit()');
  await d.js('document.getElementById("wifi-choose").click()');
  await d.until('document.querySelectorAll("#wifi-networks input").length === 5');
  assert.equal(await d.js('document.querySelector(\'#wifi-networks input[value="Office"]\').disabled'), true);
  await d.js('(() => { const c = document.getElementById("wifi-country"); c.value = "DE"; c.dispatchEvent(new Event("change", { bubbles: true })); })()');
  await pick('Guests');
  assert.equal(await d.js('document.getElementById("wifi-password-field").hidden'), true);
  await pick('Home');
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/wifi.png`);
  await d.set('wifi-password', 'wrong password');
  await join();
  await d.until('/password is not right/.test(document.getElementById("wifi-error").textContent)');
  await d.set('wifi-password', 'the right one');
  await join();
  await d.until('!document.getElementById("wifi-dialog").open && /in Home \\(signal 86%/.test(document.getElementById("wifi-now").textContent)');
  assert.equal(await d.js('document.getElementById("wifi-password").value'), '');
  await d.js('(() => { const real = window.confirm; window.confirm = () => true; document.getElementById("wifi-forget").click(); window.confirm = real; })()');
  await d.until('/in no network/.test(document.getElementById("wifi-now").textContent)');
});

test('a passphrase is chosen with a recovery key, and the disks are unlocked', async () => {
  await d.go('storage/encryption');
  await d.until('!document.getElementById("crypt-none").hidden');
  const error = (id) => d.js(`document.getElementById("${id}").textContent`);
  const next = () => d.js('document.getElementById("crypt-setup-form").requestSubmit()');
  await d.js('document.getElementById("crypt-setup-open").click()');
  await d.js('document.querySelector("[data-crypt-suggest=crypt-suggested]").click()');
  await d.until('/^([a-z]+ ){5}[a-z]+$/.test(document.getElementById("crypt-suggested").textContent)');
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/encryption-words.png`);
  await d.set('crypt-new', 'correct horse');
  await next();
  assert.match(await error('crypt-setup-error'), /not the same/);
  await d.set('crypt-new', '123456789012345');
  await d.set('crypt-again', '123456789012345');
  await next();
  await d.until('/in a row/.test(document.getElementById("crypt-setup-error").textContent)');
  await d.set('crypt-new', 'correct horse battery staple');
  await d.set('crypt-again', 'correct horse battery staple');
  await next();
  await d.until('!document.getElementById("crypt-step-2").hidden');
  const key = await d.text('#crypt-key');
  assert.match(key, /^([0-9A-Z]{4}-){6}[0-9A-Z]{4}$/);
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/encryption-key.png`);
  await next();
  await d.set('crypt-key-typed', '0000-0000-0000-0000-0000-0000-0000');
  await next();
  await d.until('/is not right: compare/.test(document.getElementById("crypt-setup-error").textContent)');
  await d.set('crypt-key-typed', key.toLowerCase());
  await next();
  await d.until('!document.getElementById("crypt-setup").open && !document.getElementById("crypt-state").hidden');
  // Nothing of it is left in the page.
  assert.equal(await d.js('["crypt-new", "crypt-again", "crypt-key-typed"].map((i) => document.getElementById(i).value).join("") + document.getElementById("crypt-key").textContent'), '');

  // The array has files: that is offered, and the demo does not do it.
  await d.until('!document.getElementById("crypt-convert").hidden');
  await d.js('document.querySelector("#crypt-convert-actions button").click()');
  assert.match(await d.text('#crypt-convert-ask'), /emptied onto the others[^]*earlier versions/i);
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/encryption-convert-ask.png`);
  await d.js('document.getElementById("crypt-convert-form").requestSubmit()');
  await d.until('/demo encrypts nothing/i.test(document.getElementById("crypt-convert-error").textContent)');
  await d.js('document.querySelector("#crypt-convert-ask [data-close]").click()');

  // Another passphrase, and another key.
  const open = async (button, secret) => {
    await d.js(`document.getElementById("${button}").click()`);
    await d.set('crypt-ask-secret', secret);
  };
  const submit = () => d.js('document.getElementById("crypt-ask-form").requestSubmit()');
  await open('crypt-change', 'correct horse battery staple');
  await d.set('crypt-ask-new', 'five other words for it');
  await submit();
  assert.match(await error('crypt-ask-error'), /new ones are not the same/);
  await d.set('crypt-ask-again', 'five other words for it');
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/encryption-change.png`);
  await submit();
  await d.until('!document.getElementById("crypt-ask").open');
  await open('crypt-alone', 'five other words for it');
  assert.match(await d.text('#crypt-ask-intro'), /stolen with the disks, they can be read/);
  await submit();
  await d.until('/^Ask for the Passphrase/.test(document.getElementById("crypt-alone").textContent)');
  await open('crypt-alone', 'five other words for it');
  await submit();
  await d.until('document.getElementById("crypt-alone").textContent === "Start by Itself…"');
  await open('crypt-renew', 'correct horse battery staple');
  await submit();
  await d.until('/not the passphrase/.test(document.getElementById("crypt-ask-error").textContent)');
  await d.set('crypt-ask-secret', 'five other words for it');
  await submit();
  await d.until('document.getElementById("crypt-setup").open && !document.getElementById("crypt-step-2").hidden');
  const other = await d.text('#crypt-key');
  assert.notEqual(other, key);
  await next();
  await d.set('crypt-key-typed', other);
  await next();
  await d.until('!document.getElementById("crypt-setup").open');

  // A server that waits, as the demo's never does: what it answers is made up.
  await d.js(`(() => {
    window.realFetch = window.fetch;
    window.sent = [];
    const info = { set_up: true, waiting: true, unlocked: false, disks: [
      { name: 'disk 1', open: false, header_kept: true },
      { name: 'disk 2', open: false, header_kept: true, problem: 'it does not open: damaged' },
    ] };
    window.fetch = async (url, options) => {
      if (url !== '/api/encryption') return window.realFetch(url, options);
      const say = (status, body) => new Response(JSON.stringify(body), { status });
      if (!options || options.method !== 'POST') return say(200, { encryption: info });
      const act = JSON.parse(options.body).act;
      window.sent.push(act);
      if (act.restore_header) return say(200, { done: 'the header of disk 2 is back, and it is open' });
      if (act === 'go_on') return say(200, { done: 'it goes on' });
      if (act.unlock.secret !== 'right') return say(400, { error: 'this is neither the passphrase nor the recovery key' });
      info.waiting = false; info.unlocked = true; info.disks[0].open = true;
      info.converting = { disk: 'disk 3', doing: 'moving its files to the other disks', percent: 42, problem: '1 file(s) could not be moved', done: ['disk 1'], left: ['disk 4'] };
      return say(200, { done: 'unlocked, but for disk 2: see Storage › Array' });
    };
  })()`);
  await d.until('!document.getElementById("crypt-waits").hidden');
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/encryption-waits.png`);
  await d.set('crypt-secret', 'wrong');
  await d.js('document.getElementById("crypt-unlock-form").requestSubmit()');
  await d.until('/neither the passphrase/.test(document.getElementById("crypt-open-error").textContent)');
  await d.set('crypt-secret', 'right');
  await d.js('document.getElementById("crypt-unlock-form").requestSubmit()');
  await d.until('document.getElementById("crypt-waits").hidden');
  assert.equal(await d.js('document.getElementById("crypt-secret").value'), '');
  assert.match(await d.text('#crypt-disks'), /Disk 1[^]*Open[^]*Disk 2[^]*Locked[^]*It does not open: damaged\./);
  assert.match(await d.text('#crypt-convert'), /Disk 3: moving its files[^]*42%[^]*Still to come: disk 4[^]*does not go on: 1 file[^]*Go On[^]*End It/);
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/encryption.png`);
  await d.js('document.querySelector("#crypt-convert-actions button").click()');
  await d.until('window.sent.at(-1) === "go_on"');
  await d.js('document.querySelector("#crypt-disks button").click()');
  await d.set('crypt-ask-secret', 'right');
  await d.js('document.getElementById("crypt-ask-form").requestSubmit()');
  await d.until('!document.getElementById("crypt-ask").open');
  assert.deepEqual(await d.js('window.sent.at(-1)'), { restore_header: { disk: 'disk 2', secret: 'right' } });
  await d.js('window.fetch = window.realFetch');
});

test('a pool is made, checked, given a disk, used by a share and deleted', async () => {
  await d.go('storage/pools');
  await d.until('document.querySelectorAll("#pools-list .panel").length === 1');
  const page = () => d.js('document.getElementById("pools-list").innerText');
  assert.match(await page(), /Fast[^]*Protected[^]*Everything is on 2 disks\. Any one disk may fail without loss\.[^]*Disk 1[^]*nvme2n1[^]*No share is in it yet: choose it for one\. Last checked[^]*in order/);
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/pools.png`);
  const press = (pool, act, n = 0) => d.js(`document.querySelectorAll('[data-pool="${pool}"] [data-act="${act}"]')[${n}].click()`);
  const pick = (path) => d.js(`document.querySelector('#pool-disks input[value="${path}"]').click()`);
  const off = () => d.js('document.getElementById("pool-submit").disabled');

  await d.js('document.getElementById("pool-new").click()');
  await d.until('document.querySelectorAll("#pool-disks input").length > 3');
  await d.js('(() => { const n = document.getElementById("pool-name"); n.value = "Tank"; n.dispatchEvent(new Event("input", { bubbles: true })); })()');
  await pick('/dev/sdh');
  assert.equal(await off(), true);
  await pick('/dev/sdl');
  assert.match(await d.text('#pool-room'), /^Room for 1\.8 TiB\. Any one disk may fail\.$/);
  assert.equal(await off(), false);
  // One that is not blank is erased only if that is agreed to.
  await pick('/dev/sdi');
  assert.match(await d.text('#pool-erase-text'), /^Erase \/dev\/sdi: everything on it is lost\.$/);
  assert.equal(await off(), true);
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/pool-new.png`);
  await pick('/dev/sdi');
  await d.js('document.getElementById("pool-form").requestSubmit()');
  await d.until('document.querySelector("[data-pool=Tank]")');
  assert.equal(await d.js('document.getElementById("pool-dialog").open'), false);

  await press('Tank', 'add');
  await d.until('document.querySelectorAll("#pool-disks input").length');
  assert.equal(await d.js('document.querySelector(\'#pool-disks input[value="/dev/sdh"]\')'), null);
  await pick('/dev/sdn');
  await d.js('document.getElementById("pool-form").requestSubmit()');
  await d.until('/Spreading the files over its disks: \\d+%/.test(document.querySelector("[data-pool=Tank]").innerText)');
  assert.equal(await d.js('document.querySelector("[data-pool=Tank] [data-act=delete]")'), null);
  await d.until('document.querySelector("[data-pool=Tank] [data-act=delete]")');
  // A disk that is too small for the place cannot be chosen.
  await press('Tank', 'replace', 2);
  await d.until('document.querySelectorAll("#pool-disks input").length');
  assert.equal(await d.js('document.querySelector(\'#pool-disks input[value="/dev/sdi"]\').disabled'), true);
  await d.js('document.querySelector("#pool-dialog [data-close]").click()');

  // A share in it.
  await d.go('shares');
  await d.until('document.querySelector("[data-share-edit=backup]")');
  await d.until('paritasPools.known().length === 2');
  await d.js('document.querySelector("[data-share-edit=backup]").click()');
  await d.js('(() => { const s = document.getElementById("share-array"); s.value = "pool:demo-tank"; s.dispatchEvent(new Event("change", { bubbles: true })); })()');
  assert.equal(await d.js('document.querySelector("#share-dialog .array-only").hidden'), true);
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/pool-share.png`);
  await d.js('document.getElementById("share-form").requestSubmit()');
  await d.until('/The pool Tank/.test(document.getElementById("shares").innerText)');
  await d.go('storage/pools');
  await d.until('/Shares in it: backup/.test(document.getElementById("pools-list").innerText)');
  // Not deleted while a share is in it, and with its name only.
  const answers = (text) => d.js(`window.prompt = () => ${JSON.stringify(text)}`);
  await answers('Tank');
  await press('Tank', 'delete');
  await d.until('/Shares are in it: backup/.test(document.getElementById("notice-text").textContent)');
  await d.go('shares');
  await d.until('document.querySelector("[data-share-edit=backup]")');
  await d.js('document.querySelector("[data-share-edit=backup]").click()');
  await d.js('(() => { const s = document.getElementById("share-array"); s.value = ""; s.dispatchEvent(new Event("change", { bubbles: true })); })()');
  assert.equal(await d.js('document.querySelector("#share-dialog .array-only").hidden'), false);
  await d.js('document.getElementById("share-form").requestSubmit()');
  await d.until('!/The pool Tank/.test(document.getElementById("shares").innerText)');
  await d.go('storage/pools');
  await d.until('/No share is in it yet/.test(document.querySelector("[data-pool=Tank]")?.innerText)');
  await answers('tonk');
  await press('Tank', 'delete');
  await d.until('/Give its name/.test(document.getElementById("notice-text").textContent)');
  await answers('Tank');
  await press('Tank', 'delete');
  await d.until('!document.querySelector("[data-pool=Tank]")');
});

test('Docker and the machines can keep their disks in a pool', async () => {
  const choose = (id, to) => d.js(`(() => { const s = document.getElementById('${id}'); s.value = '${to}'; s.dispatchEvent(new Event('change', { bubbles: true })); return s.value; })()`);
  await d.go('docker/settings');
  await d.until('document.querySelector(\'#docker-disk option[value="pool:Fast"]\')');
  assert.equal(await choose('docker-disk', 'pool:Fast'), 'pool:Fast');
  assert.match(await d.text('#docker-location-note'), /^Docker’s data goes in this pool/);
  await d.js('document.getElementById("docker-save").click()');
  await d.until('/\\/mnt\\/pools\\/Fast/.test(document.getElementById("docker-now").textContent)');
  await choose('docker-disk', 'auto');
  await d.js('document.getElementById("docker-save").click()');
  await d.until('!/pools/.test(document.getElementById("docker-now").textContent)');
  await d.go('vms/settings');
  await d.until('document.querySelector(\'#vm-disk option[value="pool:Fast"]\')');
});

test('notifications go to a syslog server', async () => {
  await d.go('settings/notifications');
  await d.until('!document.getElementById("notify-form").hidden');
  assert.equal(await d.js('document.getElementById("syslog-fields").hidden'), true);
  await d.js(`(() => {
    const on = document.getElementById('syslog-on');
    on.click();
    const set = (id, v) => { const f = document.getElementById(id); f.value = v; f.dispatchEvent(new Event('change', { bubbles: true })); };
    set('syslog-server', 'logs.home.arpa');
    set('syslog-transport', 'tcp');
    set('syslog-port', '1514');
    set('syslog-facility', 'local3');
  })()`);
  if (process.env.SHOTS) await d.picture(`${process.env.SHOTS}/syslog.png`, '#syslog-fields');
  await d.js('document.getElementById("notify-apply").click()');
  await d.until('document.getElementById("notify-apply").disabled && notifyInfo.settings.syslog');
  const kept = JSON.parse(await d.js('(async () => JSON.stringify((await (await fetch("/api/notify")).json()).notify.settings.syslog))()'));
  assert.deepEqual(kept, { server: 'logs.home.arpa', port: 1514, transport: 'tcp', facility: 'local3', level: 'info' });
  await d.js('document.getElementById("syslog-on").click(); document.getElementById("notify-apply").click()');
  await d.until('!notifyInfo.settings.syslog');
});

test('deleted files are looked for, chosen and brought back', async () => {
  await d.go('undelete');
  await d.until('document.querySelectorAll("#un-rows tr").length === 4');
  const text = (id) => d.js(`document.getElementById("${id}").textContent`);
  assert.match(await text('un-summary'), /^4 deleted files on disk 1, .*; 3 of them whole\.$/);
  assert.match(await d.js('document.querySelectorAll("#un-rows tr")[2].innerText'), /340\.0 MiB Written Over/);
  await d.js('document.getElementById("un-disk").value = "disk 2"; document.getElementById("un-find").click()');
  await d.until('/on disk 2,/.test(document.getElementById("un-summary").textContent)');
  await d.js('(() => { const f = document.getElementById("un-filter"); f.value = "kids"; f.dispatchEvent(new Event("input")); })()');
  await d.until('document.querySelectorAll("#un-rows tr").length === 2');
  assert.equal(await text('un-restore'), 'Bring Back All That Match…');
  await d.js('document.querySelector("#un-rows input").click()');
  assert.equal(await text('un-restore'), 'Bring Back 1 File…');
  const asked = await d.js('(async () => { const k = window.confirm; let t = ""; window.confirm = (x) => { t = x; return true; }; document.getElementById("un-share").value = "media"; document.getElementById("un-restore").click(); await new Promise((r) => setTimeout(r, 300)); window.confirm = k; return t; })()');
  assert.match(asked, /^Bring 1 file back to the share media\?/);
  await d.until('/^1 file brought back, to media\\/Recovered Files\\.$/.test(document.getElementById("un-done").textContent)');
});

test('the files in use are listed with who uses them, folders only when asked', async () => {
  await d.go('open-files');
  await d.until('document.querySelectorAll("#of-rows tr").length === 3');
  const rows = () => d.js('JSON.stringify([...document.querySelectorAll("#of-rows tr")].map((r) => [...r.cells].map((c) => c.innerText.replace(/\\s+/g, " ").trim())))').then(JSON.parse);
  assert.deepEqual((await rows())[1], ['media/kids/birthday.mp4', 'Disk 1', '1.8 GiB', 'alice over SMB from 192.168.1.42']);
  assert.match((await rows())[0][0], /Open to Write$/);
  await d.js('document.getElementById("of-folders").click()');
  assert.equal((await rows()).length, 4);
  await d.js('(() => { const f = document.getElementById("of-filter"); f.value = "jellyfin disk"; f.dispatchEvent(new Event("input")); })()');
  assert.deepEqual((await rows()).map((r) => r[3]), ['Container media-jellyfin-1']);
  assert.equal(await d.js('document.getElementById("of-count").textContent'), '1 of 4 files');
  await d.js('(() => { const f = document.getElementById("of-filter"); f.value = "nothing such"; f.dispatchEvent(new Event("input")); })()');
  assert.equal(await d.js('document.getElementById("of-none").textContent'), 'No file in use matches.');
  await d.js('(() => { const f = document.getElementById("of-filter"); f.value = ""; f.dispatchEvent(new Event("input")); document.getElementById("of-folders").click(); })()');
});

test('what the disks are attached to is drawn, one shelf behind the other', async () => {
  await d.go('storage');
  await d.until('document.querySelectorAll("#drivemap .dt-drive").length > 5');
  const seen = JSON.parse(await d.js(`(() => {
    const card = (name) => [...document.querySelectorAll('#drivemap .dt-part')].find((n) => n.querySelector('.nm-name').textContent === name);
    const [sas, front, rear] = ['SAS9211-8i', 'Front Shelf 12-Bay', 'Rear Shelf 12-Bay'].map(card);
    const behind = (a, b) => a.parentElement.querySelector('.dt-behind').contains(b);
    const lit = () => [...document.querySelectorAll('#drivemap .dt-drive.on')].length;
    const over = (n) => n.dispatchEvent(new PointerEvent('pointerover', { bubbles: true }));
    const out = {
      chain: [behind(sas, front), behind(front, rear), behind(rear, front)],
      lines: [...document.querySelectorAll('#drivemap .dt-line')].every((l) => /^M/.test(l.getAttribute('d'))),
      last: document.getElementById('drives-panel').nextElementSibling === null,
      legend: document.getElementById('drives-legend').innerText.split('\\n').map((w) => w.trim()).filter(Boolean),
    };
    over(front);
    out.front = lit() === front.parentElement.querySelectorAll('.dt-drive').length;
    const disk = rear.parentElement.querySelector('.dt-drive');
    over(disk);
    out.one = [lit(), rear.classList.contains('on'), front.classList.contains('on'), sas.classList.contains('on')];
    document.getElementById('drivemap').dispatchEvent(new PointerEvent('pointerleave'));
    out.wide = document.documentElement.scrollWidth <= document.documentElement.clientWidth;
    out.inside = [...document.querySelectorAll('#drivemap .dt-drives')].every((box) => {
      const b = box.getBoundingClientRect();
      return [...box.children].every((c) => c.getBoundingClientRect().right <= b.right + 1);
    });
    return JSON.stringify(out);
  })()`));
  assert.deepEqual(seen, {
    chain: [true, true, false],
    lines: true,
    last: true,
    legend: ['Data', 'Parity', 'Cache', 'Boot stick', 'Unassigned'],
    front: true,
    one: [1, true, true, true],
    wide: true,
    inside: true,
  });
});

test('a card and a shelf with no disks yet are drawn too', async () => {
  await d.go('storage');
  await d.js(`(() => {
    window.keptFetch = window.fetch;
    const part = (id, parent, kind, name) => ({ id, parent, kind, name });
    const parts = [part('c', undefined, 'controller', 'Card'), part('e', 'c', 'expander', 'Shelf'), part('s', undefined, 'controller', 'Ports')];
    window.fetch = (url, init) => (url === '/api/drives' ? Promise.resolve(new Response(JSON.stringify({ drives: { parts, drives: [] } }))) : window.keptFetch(url, init));
    paritasDrives.show();
  })()`);
  await d.until('document.querySelectorAll("#drivemap .dt-none").length === 2');
  assert.match(await d.text('#drivemap'), /0 disks[^]*Card[^]*Shelf[^]*No disks yet[^]*Ports[^]*No disks yet/);
  if (process.env.SHOT) await d.picture(process.env.SHOT);
  await d.js('window.fetch = window.keptFetch; paritasDrives.show()');
  await d.until('document.querySelectorAll("#drivemap .dt-drive").length > 5');
});

test('a filesystem is checked, and says how it is', async () => {
  await d.go('disk/disk1');
  await d.until('!document.getElementById("fscheck-panel").hidden');
  assert.doesNotMatch(await d.text('#fscheck-body'), /Repair/);
  await d.js('[...document.querySelectorAll("#fscheck-body button")].find((b) => b.innerText === "Check").click()');
  await d.until('/Being checked/.test(document.getElementById("fscheck-body").innerText)');
  await d.until('/is in order/.test(document.getElementById("fscheck-body").innerText)', 'checked', 15000);
  assert.match(d.asked, /Nothing is changed/);
});

test('a disk that parity had held back is made larger', async () => {
  // Nothing about it where all of a disk is used.
  await d.go('disk/disk1');
  await d.until('!document.getElementById("fscheck-panel").hidden');
  assert.equal(await d.js('document.getElementById("grow-panel").hidden'), true);
  await d.go('storage/actions/larger');
  await d.until('/Disk 4: 3.6 TiB are used, and 5.5 TiB can be/.test(document.getElementById("actions-body").innerText)', 'the guide names it');
  await d.go('disk/disk4');
  await d.until('/It can use 5.5 TiB now/.test(document.getElementById("grow-body").innerText)');
  const press = (words) => d.js(`[...document.querySelectorAll("#grow-body button")].find((b) => b.innerText === ${JSON.stringify(words)}).click()`);
  await press('Grow');
  await d.until('/Being made ready/i.test(document.getElementById("grow-body").innerText) && document.querySelector("#grow-body progress")');
  await press('Stop');
  await d.until('/It can use 5.5 TiB now/.test(document.getElementById("grow-body").innerText)', 'stopped');
  assert.match(d.asked, /stays as large as it is/);
  await press('Grow');
  await d.until('/has 5.5 TiB instead of 3.6 TiB once the array was stopped and started/.test(document.getElementById("grow-body").innerText)', 'ready', 20000);
  await press('Keep It As It Is');
  await d.until('/It can use 5.5 TiB now/.test(document.getElementById("grow-body").innerText)', 'left as it is');
});

test('files on two disks are looked for, and the second ones removed', async () => {
  await d.go('shares');
  await d.until('document.getElementById("doubles-find").checkVisibility()');
  assert.equal(await d.js('document.getElementById("doubles-clean").checkVisibility()'), false);
  await d.click('#doubles-find');
  await d.until('document.getElementById("doubles-bar").checkVisibility()');
  await d.until('document.querySelectorAll("#doubles-files li").length === 2');
  assert.match(await d.text('#doubles-said'), /^1 file looks the same.*1 file differs/);
  await d.click('#doubles-clean');
  assert.match(d.asked, /same to the last byte/);
  await d.until('/^1 file removed, 1\\.3 GiB free again\\. 1 file differs/.test(document.getElementById("doubles-said").textContent)');
  assert.equal(await d.js('document.getElementById("doubles-clean").checkVisibility()'), false);
  assert.match(await d.text('#doubles-files'), /list\.m3u.*different/);
});

test('a check says which way of making parity agree is right when', async () => {
  await d.go('storage/settings');
  await d.js('checkAction("start")');
  await d.until('document.getElementById("check-dialog").open');
  assert.equal(await d.js('document.querySelector("input[name=check-policy]:checked").value'), 'report');
  assert.equal(await d.text('#check-means'), '');
  await d.click('input[name="check-policy"][value="repair"]');
  assert.match(await d.text('#check-means'), /Not after a power cut/);
  await d.click('input[name="check-policy"][value="rewrite"]');
  assert.match(await d.text('#check-means'), /out of date/);
  // What the server is asked for.
  await d.js('window.realPost = post; post = async (url, body) => { window.asked = [url, body.action, body.policy]; return [true, { done: "started" }]; }');
  await d.click('#check-submit');
  await d.until('!document.getElementById("check-dialog").open');
  assert.deepEqual(await d.js('window.asked'), ['/api/check', 'start', 'rewrite']);
  await d.js('post = window.realPost');
});

test('scheduled parity checks keep to quiet hours', async () => {
  await d.go('storage/settings');
  await d.until('document.getElementById("check-every")');
  await d.click('#check-every');
  await d.until('document.getElementById("schedule-dialog").open');
  const asked = () => d.js('document.getElementById("schedule-from").offsetParent !== null');
  assert.equal(await asked(), false, 'at any time, at first');
  await d.set('schedule-when', 'hours');
  assert.equal(await asked(), true);
  assert.match(await d.text('#schedule-dialog'), /goes on the\s+next night/);
  await d.set('schedule-days', '0');
  assert.equal(await asked(), false, 'no hours without checks');
  await d.set('schedule-days', '60');
  await d.set('schedule-from', '02:00');
  await d.set('schedule-to', '02:00');
  await d.js('document.getElementById("schedule-form").requestSubmit()');
  await d.until('/cannot begin and end at the same time/.test(document.getElementById("schedule-error").innerText)');
  await d.set('schedule-to', '05:30');
  await d.js('document.getElementById("schedule-form").requestSubmit()');
  await d.until('/every 60 days, from 02:00 to 05:30 only/.test(document.getElementById("check-schedule").innerText)', 'it is kept');
  await d.click('#check-every');
  await d.until('document.getElementById("schedule-dialog").open');
  assert.equal(await d.js('document.getElementById("schedule-from").value'), '02:00');
  await d.set('schedule-when', 'any');
  await d.set('schedule-days', '30');
  await d.js('document.getElementById("schedule-form").requestSubmit()');
  await d.until('/every 30 days;/.test(document.getElementById("check-schedule").innerText)', 'any time again');
  // One that waits for them says so, and can go on at once.
  await d.js(`renderCheck({ every_days: 30, history: [], waiting: true, out_of_hours: true, waiting_for: 'for its hours, 01:00 to 06:00', hours: { from: '01:00', to: '06:00' }, seconds_left: 100000, running: { started: 1797000000, scheduled: true, policy: 'report', position: 5, total: 10, millis: 1000, found: { mismatched: 0 } } })`);
  assert.match(await d.text('#check-summary'), /^Waiting for its hours, 01:00 to 06:00/);
  assert.match(await d.text('#check-progress'), /left, done around/);
  assert.match(await d.text('#check-actions'), /Go On Now/);
  await d.js('renderCheck(lastStatus.status.parity_check)');
});

test('a disk is erased, once its name is typed', async () => {
  await d.go('storage/unassigned');
  const row = (path) => `[...document.querySelectorAll("#unassigned tr")].find((r) => r.innerText.includes("${path}"))`;
  const button = (path) => `[...${row(path)}.querySelectorAll("button")].find((b) => b.innerText === "Erase…")`;
  await d.until(`document.querySelectorAll("#unassigned tr").length > 3 && Boolean(${button('/dev/sdj')})`);
  // One that is blank, in use or cannot be read has no button.
  for (const path of ['/dev/sdh', '/dev/nvme0n1', '/dev/sde']) assert.equal(await d.js(`Boolean(${button(path)})`), false, path);
  await d.js(`${button('/dev/sdj')}.click()`);
  await d.until('document.getElementById("erase-dialog").open');
  assert.match(await d.text('#erase-dialog'), /Everything on Demo HDD 4TB, DEMOSDJ4 is lost.*of another array.*cannot be undone/s);
  await d.set('erase-word', '/dev/sdi');
  await d.click('#erase-submit');
  await d.until('/Type \\/dev\\/sdj to confirm/.test(document.getElementById("erase-error").innerText)');
  await d.js('{ const f = window.fetch; window.fetch = (u, o) => { if (/disk.erase/.test(u)) window.erased = JSON.parse(o.body); return f(u, o); }; }');
  await d.set('erase-word', '/dev/sdj');
  await d.click('#erase-submit');
  await d.until(`!document.getElementById("erase-dialog").open && /Blank/.test(${row('/dev/sdj')}.innerText)`, 'it is blank');
  // The disk that was shown, not whichever has that name by then.
  assert.deepEqual(await d.js('erased'), { disk: '/dev/sdj', confirm: '/dev/sdj', serial: 'DEMOSDJ4' });
  assert.equal(await d.js(`Boolean(${button('/dev/sdj')})`), false);
});

test('a data disk is erased, and formatted anew', async () => {
  await d.go('disk/disk2');
  const erase = '[...document.querySelectorAll("#fscheck-body button")].find((b) => b.innerText === "Erase…")';
  await d.until(`Boolean(${erase})`);
  await d.js(`${erase}.click()`);
  await d.until('document.getElementById("erase-dialog").open');
  assert.match(await d.text('#erase-dialog'), /All files on disk 2 are lost, 2\.\d TiB.*Empty This Disk/s);
  await d.set('erase-word', 'disk2');
  await d.click('#erase-submit');
  await d.until(`!document.getElementById("erase-dialog").open && !${erase}`, 'erased');
  await d.js('openFormat("disk 2")');
  await d.set('format-fs', 'btrfs');
  await d.set('format-word', 'disk2');
  await d.click('#format-submit');
  await d.until(`!document.getElementById("format-dialog").open && Boolean(${erase})`, 'formatted anew');
});

test('only some of a backup is restored', async () => {
  await d.go('settings/boot');
  await d.until('[...document.querySelectorAll("li button")].some((b) => b.innerText === "Restore")');
  await d.js('[...document.querySelectorAll("li button")].find((b) => b.innerText === "Restore").click()');
  await d.until('document.getElementById("restore-dialog").open');
  assert.match(await d.text('#restore-warning'), /Every setting/);
  await d.click('[name="restore-what"][value="some"]');
  assert.equal(await d.js('document.getElementById("restore-submit").disabled'), true);
  await d.click('#restore-parts [value="shares"]');
  assert.match(await d.text('#restore-warning'), /used at once.*need those users/s);
  await d.js('document.getElementById("restore-form").requestSubmit()');
  await d.until('!document.getElementById("restore-dialog").open');
  assert.equal(await d.js('document.getElementById("stick-restored").hidden'), true);
});

test('what each share holds is counted when asked', async () => {
  await d.go('shares');
  await d.until('document.querySelectorAll("#shares tr").length > 1');
  assert.match(await d.text('#shares'), /Not counted/);
  await d.click('#share-count');
  await d.until('/Counting/.test(document.getElementById("shares").innerText)');
  await d.until('/disk 1: .*B/.test(document.getElementById("shares").innerText)', 'counted', 15000);
  assert.doesNotMatch(await d.text('#shares'), /Not counted|Counting/);
});

test('the password dialog checks what is typed', async () => {
  await d.go('settings/system');
  await d.until('!document.getElementById("web-login-panel").hidden');
  await d.click('#web-password-open');
  const send = async (current, next, again) => {
    await d.set('web-password-current', current);
    await d.set('web-password-new', next);
    await d.set('web-password-again', again);
    await d.js('document.getElementById("web-password-form").requestSubmit()');
  };
  await send('demo', 'short', 'short');
  assert.match(await d.text('#web-password-error'), /8 characters/);
  await send('demo', 'long enough', 'long enoug');
  assert.match(await d.text('#web-password-error'), /differ/);
  await send('demo', 'long enough', 'long enough');
  await d.until('/demo/.test(document.getElementById("web-password-error").innerText)', 'the demo keeps its password');
  await d.click('#web-password-dialog [data-close]');
});

test('logging out everywhere ends this login too', async () => {
  await d.click('#web-logout-all');
  await d.until('document.body.classList.contains("gated") && !document.getElementById("login-form").hidden');
  assert.match(d.asked, /every browser/);
  assert.equal(await d.js('fetch("/api/status").then((r) => r.status)'), 401);
});

// Last: the demo's array has a disk fewer from here on.
test('an emptied disk is taken out of the array', async () => {
  await d.load();
  await d.login();
  await d.go('disk/disk3');
  await d.until('document.getElementById("empty-plan")');
  await d.click('#empty-plan');
  await d.until('document.getElementById("empty-start")');
  await d.click('#empty-start');
  await d.until('document.getElementById("take-out")', 'emptied', 40000);
  await d.click('#take-out');
  await d.until('document.getElementById("take-out-dialog").open');
  assert.match(await d.text('#take-out-dialog'), /Disk 3 is missing/);
  await d.click('#take-out-submit');
  await d.until('!document.getElementById("take-out-dialog").open && location.hash === "#/storage"');
  const page = 'document.querySelector(\'[data-page="storage"]\').innerText';
  await d.until(`/being taken out/i.test(${page})`, 'told on the Array page');
  await d.until(`!/Disk 3\\b/.test(${page})`, 'it is gone', 40000);
  await d.until(`/Protected/.test(${page})`, 'whole again');
});

// The guides change the array for good: in a demo of their own, one after the other.
let own;
after(() => own?.close());
nodeTest('a guide replaces the missing disk', { timeout: 300000 }, async () => {
  own = await Demo.open();
  await own.load();
  await own.login();
  await own.load('storage/actions');
  await own.until('document.querySelectorAll("#actions-body .card").length === 7');
  await own.go('storage/actions/replace');
  await own.until(`${step()} === "Which Disk?"`);
  await own.js('document.querySelector("#actions-body input[value=\\"disk 3\\"]").click()');
  await own.until(`${step()} === "Put the New Disk In"`);
  assert.equal(await own.js(`Boolean(${there('Rebuild onto It')})`), false, 'no disk is chosen');
  await choose('/dev/sdg');
  await press('Rebuild onto It');
  await own.until(`${step()} === "It Is Rebuilt"`, 'it is being rebuilt');
  // Kept over a reload.
  await own.load('storage/actions/replace');
  await own.until(`["It Is Rebuilt", "Take the Old Disk Out"].includes(${step()})`, 'it goes on');
  await own.until(`${step()} === "Take the Old Disk Out"`, 'it is rebuilt', 120000);
  await press('Finish');
  await own.until('location.hash === "#/storage"');
});

test('a guide moves parity to a larger disk', async () => {
  await own.go('storage/actions/larger');
  await own.until(`${step()} === "Which Disk?"`);
  await own.js('document.querySelector("#actions-body input[value=\\"parity P\\"]").click()');
  await choose('/dev/sdn');
  await press('Copy to It');
  await own.until(`${step()} === "It Is Copied"`, 'it is being copied');
  await own.js('window.confirm = () => true');
  await press('Cancel');
  await own.until(`${step()} === "Put the Larger Disk In"`, 'it is stopped');
  await press('Back');
});

nodeTest('a guide adds a disk, stopping and starting the array by itself', { timeout: 300000 }, async () => {
  await own.go('storage/actions/add');
  await own.until(`${step()} === "Put the New Disk In"`);
  const free = await own.js('fetch("/api/disks").then((r) => r.json()).then((b) => b.disks.filter((x) => x.contents.kind === "blank").map((x) => x.path))');
  assert.ok(free.length, 'a blank disk is left');
  await choose(free[0]);
  await press('Add It');
  await own.until(`["Format It", "It Is Protected"].includes(${step()})`, 'it is added', 60000);
  assert.equal(await own.js('lastStatus.running'), true);
  await press('Format…');
  await own.until('document.getElementById("format-dialog").open');
  await own.set('format-word', await own.js('formatWord()'));
  await own.js('document.getElementById("format-form").requestSubmit()');
  await own.until(`${step()} === "All Done"`, 'it is protected', 120000);
  await press('Finish');
});

nodeTest('a guide takes a disk out', { timeout: 300000 }, async () => {
  await own.go('storage/actions/shrink');
  await own.until(`${step()} === "Which Disk?"`);
  await own.js('document.querySelector("#actions-body input[value=\\"disk 5\\"]").click()');
  await own.until(`${step()} === "Move Its Files Away"`);
  await press('See the Plan');
  await own.until(`/go to|nothing to move|cannot be emptied/.test(${guide()})`, 'there is a plan');
  // The disk just added: it holds nothing.
  await press('Go On');
  await own.until(`${step()} === "Take It Out of the Array"`, 'it is empty', 120000);
  await press('Take It Out');
  await own.until(`${step()} === "Pull It Out"`, 'it is out', 240000);
  await press('Finish');
  assert.deepEqual(own.errors, []);
});

test('without parity, no file is said to be made from it', async () => {
  await d.load('dashboard');
  await d.js(`(() => { const f = window.fetch; const say = (x) => new Response(JSON.stringify(x), { headers: { 'Content-Type': 'application/json' } });
    const member = (n, state) => ({ name: 'disk ' + n, state, disk: state === 'active' ? '/dev/sdb' : null, bytes: 1e12, read_errors: 0, write_errors: 0 });
    window.stopped = false;
    window.fetch = async (u, o) => {
      if (/\\/api\\/checksums/.test(u)) {
        const now = await (await f(u, o)).json();
        now.checksums.damaged = [{ path: '/mnt/disk1/photos/a.jpg', wrong: 'changed', found: 1790000000 }];
        return say(now);
      }
      if (!/\\/api\\/status/.test(u)) return f(u, o);
      if (window.stopped) return say({ running: false, stopped: { array_uuid: 'a', spare_redundancy: null, clean: false, members: [member(1, 'active'), member(2, 'missing')], not_found: [], returning: [], problem: 'disk 2 not there' } });
      const now = await (await f(u, o)).json();
      now.status.members = [member(1, 'active'), member(2, 'missing')];
      now.status.spare_redundancy = null;
      now.status.devices = now.status.devices.slice(0, 2).map((v, i) => ({ ...v, name: 'disk ' + (i + 1), emulated: i === 1 }));
      return say(now);
    }; })()`);
  await d.go('storage/array');
  await d.until('/no parity disk/.test(document.getElementById("t-protection-note").textContent)');
  assert.doesNotMatch(await d.js('document.getElementById("t-disks-note").textContent'), /emulated/);
  assert.equal(await d.text('#t-protection'), 'None');
  assert.match(await d.text('#parity'), /None yet: add one/);
  await d.js('openReplace("disk 2")');
  assert.match(await d.js('document.getElementById("replace-intro").textContent'), /There is no parity disk .* the new disk is empty/);
  await d.js('document.getElementById("replace-dialog").close()');
  await d.go('dashboard');
  await d.until('/no parity disk/.test(document.getElementById("d-protection-note").textContent)');
  // The guide says what a new disk in its place is, and what is to be done.
  await d.go('storage/actions');
  await d.until('/A new one takes its place, with its files if it still works/.test(document.querySelector(".page[data-page=\'storage/actions\']").innerText)');
  await d.go('storage/actions/replace');
  await d.until('document.querySelector("input[name=guide-replace][value=\'disk 2\']")');
  assert.match(await d.text('ol.guide'), /its files are away with it/);
  await d.click('input[name=guide-replace][value="disk 2"]');
  await d.until('/the new disk begins empty/.test(document.querySelector("ol.guide").innerText)');
  assert.match(await d.text('ol.guide'), /Put It in Its Place/);
  assert.doesNotMatch(await d.text('ol.guide'), /Rebuil/);
  await d.press('ol.guide', 'Back');
  // It can be taken out as it is, there and on its own page: there is nothing to move.
  await d.go('storage/actions/shrink');
  await d.until('document.querySelector("input[name=guide-shrink][value=\'disk 2\']")');
  await d.click('input[name=guide-shrink][value="disk 2"]');
  await d.until('/its files are away with it[^]*another Linux computer can read them/.test(document.querySelector("ol.guide").innerText)');
  assert.match(await d.text('ol.guide li.now'), /Take It Out/);
  await d.js('localStorage.removeItem("paritas.guide.shrink")');
  await d.go('disk/disk2');
  await d.until('/its files are away with it/.test(document.getElementById("empty-body").innerText)');
  await d.click('#take-out');
  assert.match(await d.text('#take-out-text'), /which stay on the disk/);
  assert.equal(await d.js('document.getElementById("take-out-note").hidden'), true);
  await d.js('document.getElementById("take-out-dialog").close()');
  // Nor is there anything to check, or to repair a damaged file from.
  await d.go('storage/settings');
  await d.until('/no parity disk, so there is nothing to check/.test(document.getElementById("check-summary").textContent) && document.querySelector("#sums-files li")');
  assert.equal(await d.js('document.querySelectorAll("#check-actions button").length'), 0);
  assert.match(await d.js('document.getElementById("check-schedule").textContent'), /once there is a parity disk/);
  assert.match(await d.text('#sums-damaged'), /Put them back from a backup: there is no parity disk/);
  assert.doesNotMatch(await d.text('#sums-files'), /Repair from Parity/);
  await d.go('storage/array');
  // Stopped, it can be started without the disk, and what that means is said.
  await d.js('window.stopped = true; window.asked = []; window.confirm = (t) => { asked.push(t); return false; }; undefined');
  await d.until('document.getElementById("start-array").textContent === "Start without them…"');
  await d.js('document.getElementById("start-array").click()');
  await d.until('asked.length === 1');
  assert.match(await d.js('asked[0]'), /^Start without disk 2\? There is no parity disk: the other disks and their files are served/);
  await d.load('dashboard');
});

test('an array without parity is made only when that is agreed to', async () => {
  await d.load('dashboard');
  await d.js(`(() => { const f = window.fetch; window.sent = []; const say = (x) => new Response(JSON.stringify(x), { headers: { 'Content-Type': 'application/json' } });
    window.fetch = async (u, o) => {
      if (/\\/api\\/status/.test(u)) return say({ running: false, stopped: { array_uuid: null, members: [], not_found: [], problem: null } });
      if (/\\/api\\/create/.test(u)) { sent.push(o.body); return say({ done: 'made' }); }
      return f(u, o);
    }; })()`);
  await d.go('storage/assign');
  await d.until('!document.getElementById("assign-intro-create").hidden && [...(document.querySelector("[data-assign-slot=data0]") || { options: [] }).options].some((o) => o.value)');
  await d.js('(() => { const s = document.querySelector("[data-assign-slot=data0]"); s.value = [...s.options].find((o) => o.value && !o.disabled).value; s.dispatchEvent(new Event("change", { bubbles: true })); })()');
  // Up to six parity disks: each appears once the one before it is chosen, and
  // goes with it.
  const pick = (slot, any) => d.js(`(() => { const s = document.querySelector("[data-assign-slot=${slot}]"); s.value = ${any ? '[...s.options].find((o) => o.value && !o.disabled).value' : '""'}; s.dispatchEvent(new Event("change", { bubbles: true })); })()`);
  const slots = () => d.js('[...document.querySelectorAll("[data-assign-slot^=parity]")].map((s) => s.dataset.assignSlot).join(" ")');
  await pick('parity0', true);
  assert.equal(await slots(), 'parity0 parity1');
  await pick('parity1', true);
  await pick('parity2', true);
  assert.equal(await slots(), 'parity0 parity1 parity2 parity3');
  assert.match(await d.text('#assign-slots'), /Parity 3.*Parity 4/s);
  assert.match(await d.text('#assign-summary'), /surviving any three disks failing/);
  await pick('parity0', false);
  assert.equal(await slots(), 'parity0');
  await d.until('/nothing protects/.test(document.getElementById("assign-summary").textContent)');
  assert.equal(await d.js('document.getElementById("assign-alone-label").hidden'), false);
  assert.equal(await d.js('document.getElementById("assign-apply").disabled'), true);
  await d.click('#assign-alone');
  await d.until('!document.getElementById("assign-apply").disabled');
  await d.click('#assign-apply');
  await d.until('sent.length === 1');
  const asked = JSON.parse(await d.js('sent[0]'));
  assert.deepEqual([asked.parity, asked.data.length, asked.unprotected], [[], 1, true]);
  await d.load('dashboard');
});

test('snapshots of a share: chosen, taken, opened and removed', async () => {
  await d.go('shares');
  const row = '[...document.querySelectorAll("#shares tr")].find((r) => r.querySelector("th") && /^media/.test(r.querySelector("th").textContent))';
  await d.until(`${row} && /snapshots: 24 hourly, 7 daily, 4 weekly/.test(${row}.innerText)`);
  // Saving something else keeps them.
  await d.js(`${row}.querySelector("[data-share-edit]").click()`);
  await d.until('document.getElementById("share-dialog").open');
  assert.equal(await d.js('document.getElementById("share-snapshots").value'), 'month');
  await d.set('share-snapshots', 'year');
  await d.js('document.getElementById("share-form").requestSubmit()');
  await d.until(`!document.getElementById("share-dialog").open && /4 weekly, 12 monthly/.test(${row}.innerText)`);
  await d.js(`${row}.querySelector("[data-share-snapshots]").click()`);
  const rows = () => d.js('document.querySelectorAll("#snapshots-rows tr").length');
  await d.until('document.querySelectorAll("#snapshots-rows tr").length === 9');
  assert.match(await d.js('document.getElementById("snapshots-rows").innerText'), /Before sorting the photos/);
  await d.set('snapshots-label', 'Before the move');
  await d.js('document.getElementById("snapshots-form").requestSubmit()');
  await d.until('/Before the move/.test(document.querySelector("#snapshots-rows tr").innerText)');
  await d.js('window.confirm = () => true; [...document.querySelectorAll("#snapshots-rows tr")][0].querySelector("button").click()');
  await d.until('document.querySelectorAll("#snapshots-rows tr").length === 9');
  assert.equal(await rows(), 9);
  // In the File Explorer, where what was deleted since still is.
  await d.js('document.querySelector("#snapshots-rows a").click()');
  await d.until('!document.getElementById("snapshots-dialog").open && location.hash.startsWith("#/files/snapshots%2Fmedia/")');
  await d.until('/photos/.test(document.querySelector(".page:not([hidden])").innerText)');
  const at = decodeURIComponent(await d.js('location.hash')).split('/').pop();
  await d.go(`files/snapshots%2Fmedia/${encodeURIComponent(at)}/photos/2024`);
  await d.until('/before-the-storm\\.jpg/.test(document.querySelector(".page:not([hidden])").innerText)');
  // Nothing can be changed there, and what is chosen goes back where it was.
  const shown = (sel) => d.js(`(() => { const e = document.querySelector('${sel}'); return !!e && e.offsetParent !== null; })()`);
  await d.js('[...document.querySelectorAll("#fb-list [data-index]")].find((r) => /before-the-storm/.test(r.innerText)).click()');
  await d.until('!document.getElementById("fb-selbar").hidden');
  for (const [act, there] of [['putback', true], ['copy', true], ['delete', false], ['move', false], ['rename', false]]) {
    assert.equal(await shown(`[data-fb-act="${act}"]`), there, act);
  }
  assert.equal(await shown('#fb-upload'), false);
  assert.match(await d.js('document.getElementById("fb-path").innerText'), /media: Snapshots[^@]*photos/);
  await d.js('document.querySelector("[data-fb-act=putback]").click()');
  await d.until('/photos\\/2024/.test(document.getElementById("fb-queue").innerText)');
  await d.go('files/share%2Fmedia/photos/2024');
  await d.until('/before-the-storm\\.jpg/.test(document.getElementById("fb-list").innerText)');
});

test('a disk is added while the array is used', async () => {
  // Not while one is missing, which the demo begins with.
  const other = await Demo.open();
  try {
    await other.login();
    await other.go('storage/assign');
    await other.until('/Replace disk 3 first/.test(document.getElementById("assign-summary").textContent)');
    assert.equal(await other.js('[...document.querySelectorAll("#assign-slots select[data-assign-new=data]")].every((s) => s.disabled)'), true);
    await other.js('post("/api/replace", { member: "disk3", disk: "/dev/sdg" }).then(() => 1)');
    await other.until('lastStatus.status.members.every((m) => m.state === "active")', 'the demo is whole', 150000);
    await other.go('storage/unassigned');
    await other.until('document.querySelector("#unassigned [data-add-disk]")');
    await other.go('storage/assign');
    const slot = 'document.querySelector("#assign-slots select[data-assign-new=data]:not([disabled])")';
    await other.until(slot);
    await other.js(`(() => { const s = ${slot}; s.value = [...s.options].find((o) => /10TB/.test(o.textContent)).value; s.dispatchEvent(new Event('change', { bubbles: true })); })()`);
    await other.until('!document.getElementById("assign-apply").hidden');
    assert.doesNotMatch(await other.text('#assign-plan-text'), /the array starts/);
    await other.click('#assign-apply');
    await other.until('/Folding in/.test(document.getElementById("assign-slots").innerText)');
    assert.equal(await other.js('lastStatus.running'), true);
    assert.deepEqual(other.errors, []);
  } finally {
    await other.close();
  }
});

test('people log in with a name, and the page has what they may use', async () => {
  const other = await Demo.open();
  const visible = (selector) => other.js(`[...document.querySelectorAll(${JSON.stringify(selector)})].filter((e) => e.checkVisibility()).map((e) => e.innerText.trim())`);
  const enter = async (name, password) => {
    await other.set('login-name', name);
    await other.set('login-password', password);
    await other.js('document.getElementById("login-form").requestSubmit()');
  };
  const loginAs = async (name, password) => {
    await other.click('#logout');
    await other.until('!session.logged_in && !document.getElementById("login-form").hidden && !document.getElementById("login-name-row").hidden');
    await enter(name, password);
    await other.until('session.logged_in && !document.body.classList.contains("gated")');
  };
  try {
    // The name is asked for once somebody has one.
    await other.load();
    await other.until('!document.getElementById("login-form").hidden');
    assert.equal(await other.js('document.getElementById("login-name-row").hidden'), true);
    await other.login();
    await other.js('post("/api/user/shares", { share: "media" }).then(() => 1)');
    await other.go('users');
    for (const [name, role] of [['alice', 'viewer'], ['bob', 'user']]) {
      await other.until(`[...document.querySelectorAll("#users tr")].some((r) => r.innerText.startsWith("${name}"))`);
      await other.js(`[...document.querySelectorAll("#users tr")].find((r) => r.innerText.startsWith("${name}")).querySelector("button").click()`);
      await other.until('document.getElementById("person-dialog").open');
      await other.set('person-role', role);
      await other.set('person-password', `${name} is here`);
      await other.set('person-again', 'something else');
      await other.click('#person-save');
      assert.match(await other.text('#person-error'), /differ/);
      await other.set('person-again', `${name} is here`);
      await other.click('#person-save');
      await other.until('!document.getElementById("person-dialog").open');
      await other.until(`new RegExp("${name}[^]*${role}", "i").test(document.getElementById("users").innerText)`);
    }

    // A viewer sees everything's state, and nothing to change it with.
    await loginAs('alice', 'alice is here');
    assert.deepEqual(await visible('#role-note'), ['You are logged in as a viewer: you see how the server is, and cannot change anything.']);
    const menu = await other.js('[...document.querySelectorAll("#menu li:not(.not-theirs) > a")].map((a) => a.dataset.route)');
    assert.ok(menu.includes('storage') && menu.includes('shares'), menu.join());
    for (const page of ['users', 'files', 'console', 'settings/system', 'settings/logs']) assert.ok(!menu.includes(page), page);
    for (const page of ['storage', 'storage/settings', 'storage/unassigned', 'shares', 'docker/containers', 'docker/images', 'vms', 'notifications', 'settings/update', 'disk/disk1']) {
      await other.go(page);
      await other.until(`location.hash === "#/${page}" && document.querySelector(".page:not([hidden])").innerText.length > 100`);
      await sleep(600);
      const buttons = await visible('.page button.button');
      assert.deepEqual(buttons.filter((b) => !/^(Release Notes|Show all \d+)$/.test(b)), [], page);
      assert.equal(await other.js('[...document.querySelectorAll(".page:not([hidden]) :is(input, select, textarea)")].filter((e) => e.checkVisibility() && !e.disabled && e.type !== "search" && !/unused$/.test(e.id)).length'), 0, page);
    }
    // Not by its address either, nor by asking the server past the page.
    await other.go('users');
    await other.until('location.hash === "#/dashboard"');
    assert.equal(await other.js('nativeFetch("/api/stop", { method: "POST", headers: { "Content-Type": "application/json", "X-Paritas-CSRF": session.csrf }, body: "{}" }).then((r) => r.status)'), 403);
    assert.equal(await other.js('nativeFetch("/api/users").then((r) => r.status)'), 403);

    // Someone with files only: theirs, and the shares.
    await loginAs('bob', 'bob is here');
    await other.until('location.hash.startsWith("#/files") && document.querySelectorAll("#fb-places a").length === 2');
    assert.deepEqual(await visible('#fb-places a'), ['bob', 'media']);
    assert.deepEqual(await visible('#status-pill, #bell'), []);
    await other.go('files/share%2Fmedia');
    await other.until('/readme\\.txt/.test(document.getElementById("fb-list").innerText)');
    await other.click('#fb-upload');
    assert.doesNotMatch((await visible('[role="menu"], .fb-menu')).join(), /URL/);
    // They change their own password, and it is the one that counts.
    await other.go('my-login');
    await other.until('document.getElementById("my-password").checkVisibility()');
    assert.match(await other.text('#my-login-role'), /^User\. /);
    assert.equal(await other.js('post("/api/password", { current: "bob is here", new: "bob is still here" }).then(([ok]) => ok)'), true);
    await loginAs('bob', 'bob is still here');
    await other.click('#logout');
    await other.until('!session.logged_in && !document.getElementById("login-name-row").hidden');
    await enter('bob', 'bob is here');
    await other.until('document.getElementById("login-error").textContent !== ""');
    assert.deepEqual(other.errors, []);
  } finally {
    await other.close();
  }
});

test('another drive becomes a copy of the boot drive', async () => {
  await d.go('settings/boot');
  await d.until('document.querySelectorAll("#stick-copy-disk option").length > 1');
  assert.equal(await d.js('document.getElementById("stick-copy-start").disabled'), true);
  await d.js(`(() => { const s = document.getElementById('stick-copy-disk'); s.value = s.options[1].value; s.dispatchEvent(new Event('change', { bubbles: true })); })()`);
  const disk = await d.js('document.getElementById("stick-copy-disk").value');
  await d.click('#stick-copy-start');
  await d.until('document.getElementById("erase-dialog").open');
  assert.match(await d.text('#erase-lost'), /is lost.*passwords too/s);
  // Its name has to be typed.
  await d.set('erase-word', 'yes');
  await d.js('document.getElementById("erase-form").requestSubmit()');
  await d.until('/to confirm/.test(document.getElementById("erase-error").textContent)');
  await d.set('erase-word', disk);
  await d.js('document.getElementById("erase-form").requestSubmit()');
  await d.until('!document.getElementById("erase-dialog").open && document.querySelector("#stick-copy progress")');
  await d.until('/is ready/.test(document.getElementById("stick-copy").innerText)', 'the copy is ready', 40000);
  assert.match(await d.text('#stick-copy'), /take the old one out/);
});

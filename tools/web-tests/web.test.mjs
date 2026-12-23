// The web page in a real browser, showing the demo (see README.md). The
// tests go in order, on one demo, each leaving it as the next expects.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { after, afterEach, before, test as nodeTest } from 'node:test';
import { Demo, sleep } from './browser.mjs';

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

test('nothing is shown before logging in, and a wrong password is said', async () => {
  await d.load();
  assert.equal(await d.js('document.body.classList.contains("gated")'), true);
  await d.set('login-password', 'wrong');
  await d.js('document.getElementById("login-form").requestSubmit()');
  await d.until('/wrong password/i.test(document.getElementById("gate").innerText)');
  await d.login();
});

test('every page of the menu opens, fits, and has its title', async () => {
  const routes = await d.js('[...document.querySelectorAll("#menu a[data-route]")].map((a) => a.dataset.route)');
  assert.ok(routes.length > 25, `${routes.length} pages`);
  for (const [width, height] of [[1440, 950], [390, 844]]) {
    await d.size(width, height);
    for (const route of routes) {
      await d.go(route);
      await d.until(`[...document.querySelectorAll('.page')].filter((p) => !p.hidden).length === 1`, `${route} shows one page`);
      await sleep(250);
      const page = await d.js(`(() => { const p = [...document.querySelectorAll('.page')].find((p) => !p.hidden); return { route: p.dataset.page, title: p.querySelector('h1')?.innerText || '', width: document.documentElement.scrollWidth, name: document.title }; })()`);
      assert.equal(page.route, route);
      if (route !== 'dashboard' && route !== 'storage') assert.notEqual(page.title, '', route);
      assert.match(page.name, /Paritas/);
      assert.ok(page.width <= width, `${route} is ${page.width} wide in a window of ${width}`);
    }
  }
  await d.size(1440, 950);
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

test('the self-tests are scheduled, and that is kept', async () => {
  await d.go('storage/check');
  await d.until('!document.getElementById("self-tests-panel").hidden && document.getElementById("self-tests-every").value === "90"');
  await d.set('self-tests-every', '30');
  await d.until('/every 30 days/i.test(document.body.innerText)');
  await d.load('storage/check');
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

test('a virtual machine is made, started and typed into', async () => {
  await d.go('vms');
  await d.until('!document.getElementById("vm-add").hidden');
  await d.click('#vm-add');
  await d.js('document.getElementById("vm-edit-form").requestSubmit()');
  assert.match(await d.text('#vm-edit-error'), /name/i);
  await d.set('vm-edit-name', 'made');
  await d.set('vm-edit-network', 'both');
  await d.js('document.getElementById("vm-edit-form").requestSubmit()');
  await d.until('location.hash === "#/vms/machines/made" && document.querySelector("#vm-actions button")');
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

test('development versions are listed only when asked for, and that is kept', async () => {
  const listed = `[...document.querySelectorAll('#update-releases .release-head')].map((h) => h.innerText).join()`;
  await d.go('settings/update');
  await d.until('document.querySelectorAll("#update-releases li").length > 0');
  assert.doesNotMatch(await d.js(listed), /-rc/);
  assert.equal(await d.js('document.getElementById("update-announce").checked'), true);
  assert.equal(await d.text('#mark-update'), 'New');
  await d.set('update-development', true);
  assert.match(await d.js(listed), /-rc/);
  await sleep(400);
  await d.load('settings/update');
  await d.until(`/-rc/.test(${listed})`, 'after a reload');
  assert.equal(await d.js('document.getElementById("update-development").checked'), true);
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

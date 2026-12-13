// The Paritas web interface: polls /api/status and renders it, and, once
// logged in, replaces missing disks and stops the array. Everything from the
// server is inserted as text, never as HTML.
'use strict';

const POLL_MS = 2000;

const STATES = {
  active: { label: 'Active', tone: 'ok' },
  missing: { label: 'Missing', tone: 'crit' },
  rebuilding: { label: 'Rebuilding', tone: 'busy' },
  foldingin: { label: 'Folding in', tone: 'busy' },
  foldingout: { label: 'Folding out', tone: 'busy' },
  missingfoldingin: { label: 'Missing (folding in)', tone: 'crit' },
  missingfoldingout: { label: 'Missing (folding out)', tone: 'crit' },
};

const $ = (id) => document.getElementById(id);

function human(bytes) {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  let v = bytes;
  let u = 0;
  while (v >= 1024 && u < units.length - 1) {
    v /= 1024;
    u += 1;
  }
  return u === 0 ? `${bytes} B` : `${v.toFixed(1)} ${units[u]}`;
}

function capitalise(s) {
  return s.charAt(0).toUpperCase() + s.slice(1);
}

// A member's name as the paritas command takes it: disk2, P, Q, parity3.
function cliName(name) {
  if (name === 'parity P') return 'P';
  if (name === 'parity Q') return 'Q';
  return name.replace(' ', '');
}

function plural(n, one, many) {
  return `${n} ${n === 1 ? one : many}`;
}

// el('td', {className: 'num'}, 'text', childNode, ...)
function el(tag, props, ...children) {
  const node = document.createElement(tag);
  Object.assign(node, props || {});
  for (const child of children) {
    if (child === null || child === undefined) continue;
    node.append(child instanceof Node ? child : String(child));
  }
  return node;
}

function badge(state) {
  const s = STATES[state] || { label: capitalise(state), tone: 'busy' };
  return el('span', { className: `badge ${s.tone}` }, s.label);
}

function stateCell(m) {
  const cell = el('td', {}, badge(m.state));
  if (session.logged_in && m.state === 'missing') {
    const button = el('button', { type: 'button', className: 'button small' }, 'Replace…');
    button.dataset.member = m.name;
    cell.append(' ', button);
  }
  return cell;
}

function progressCell(m) {
  if (m.checkpoint === null || m.checkpoint === undefined || !m.bytes) {
    return el('td', { className: 'muted' }, '—');
  }
  const pct = Math.min(100, (100 * m.checkpoint) / m.bytes);
  const bar = el('progress', { max: 100, value: pct });
  bar.setAttribute('aria-label', `${capitalise(m.name)} progress`);
  return el('td', {}, el('div', { className: 'bar' }, bar, el('span', {}, `${pct.toFixed(1)}%`)));
}

// A data disk's filesystem: type, mount point and space, or a way to make one.
function fsCell(device) {
  if (!device) return el('td', { className: 'muted' }, '—');
  const cell = el('td', { className: 'fs' });
  if (device.space && device.mount_point) {
    const { bytes, used, free } = device.space;
    const pct = bytes ? Math.min(100, (100 * used) / bytes) : 0;
    const bar = el('progress', { max: 100, value: pct, className: pct >= 90 ? 'usage full' : 'usage' });
    bar.setAttribute('aria-label', `${capitalise(device.name)} space used`);
    cell.append(
      el('div', {}, el('span', { className: 'mono' }, device.mount_point), ` · ${device.filesystem || ''}`),
      el('div', { className: 'bar' }, bar, el('span', {}, `${human(free)} free of ${human(bytes)}`)),
    );
    return cell;
  }
  if (device.filesystem) {
    cell.append(el('span', {}, device.filesystem), el('span', { className: 'muted' }, ', not mounted'));
  } else {
    cell.append(el('span', { className: 'muted' }, 'No filesystem'));
    if (session.logged_in) {
      const button = el('button', { type: 'button', className: 'button small' }, 'Format…');
      button.dataset.format = device.name;
      cell.append(' ', button);
    } else {
      cell.append(el('div', { className: 'muted small-text' }, `paritas format ${cliName(device.name)}`));
    }
  }
  if (device.mount_error) cell.append(el('div', { className: 'crit-text' }, device.mount_error));
  return cell;
}

const HEALTH = {
  ok: { label: 'OK', tone: 'ok' },
  warning: { label: 'Warning', tone: 'warn' },
  failing: { label: 'Failing', tone: 'crit' },
  standby: { label: 'Spun down', tone: 'off' },
  unavailable: { label: 'No SMART', tone: 'off' },
};

function healthCell(m) {
  const h = m.health;
  const errors = m.read_errors
    ? el('div', { className: 'problem warn-text' }, `${plural(m.read_errors, 'read error', 'read errors')} corrected from parity`)
    : null;
  if (!h) return el('td', { className: errors ? 'health' : 'health muted' }, errors || '—');
  const info = HEALTH[h.state] || { label: capitalise(h.state), tone: 'off' };
  const cell = el('td', { className: 'health' }, el('span', { className: `badge ${info.tone}` }, info.label));
  if (h.temperature !== null && h.temperature !== undefined && h.state !== 'unavailable') {
    cell.append(' ', el('span', { className: h.state === 'standby' ? 'muted' : '' }, `${h.temperature} °C`));
  }
  for (const p of h.problems || []) {
    cell.append(el('div', { className: `problem ${info.tone === 'crit' ? 'crit-text' : 'warn-text'}` }, p));
  }
  if (errors) cell.append(errors);
  const details = [];
  if (h.model) details.push(h.serial ? `${h.model}, serial ${h.serial}` : h.model);
  if (h.power_on_hours != null) details.push(`${h.power_on_hours.toLocaleString()} hours powered on`);
  if (h.note) details.push(h.note);
  if (h.checked_at) details.push(`read ${new Date(h.checked_at * 1000).toLocaleString()}`);
  cell.title = details.join('\n');
  return cell;
}

function diskCell(m) {
  return m.disk
    ? el('td', { className: 'mono' }, m.disk)
    : el('td', { className: 'muted' }, 'not present');
}

function memberRow(m, device) {
  const cells = [el('th', { scope: 'row' }, capitalise(m.name)), diskCell(m)];
  if (device !== undefined) {
    cells.push(
      device
        ? el(
            'td',
            { className: 'mono' },
            device.path,
            device.emulated ? el('span', { className: 'tag' }, 'emulated') : null,
          )
        : el('td', { className: 'muted' }, '—'),
    );
  }
  cells.push(
    el('td', { className: 'num' }, human(m.bytes)),
    stateCell(m),
    progressCell(m),
    healthCell(m),
  );
  if (device !== undefined) cells.push(fsCell(device));
  return el('tr', { className: STATES[m.state]?.tone === 'crit' ? 'row-crit' : '' }, ...cells);
}

// The array while paritas serve runs with it stopped (`stopped`), or no
// server at all (`null`).
function renderStopped(stopped) {
  $('start-array').hidden = true;
  $('stopped-problems').replaceChildren();
  if (!stopped) {
    $('meta').textContent = '';
    setBanner('off', 'Not running', 'paritas serve is not running.');
    $('stopped-title').textContent = 'The array is not running';
    $('stopped-text').replaceChildren(
      'Start it with ',
      el('code', {}, 'systemctl start paritas'),
      ', or ',
      el('code', {}, 'paritas serve'),
      ' from a shell. This page will show it as soon as it is up.',
    );
    $('stopped-table').hidden = true;
    return;
  }
  $('meta').textContent = stopped.array_uuid
    ? `Array ${stopped.array_uuid} · generation ${stopped.generation}`
    : '';
  setBanner(
    stopped.problem ? 'crit' : 'off',
    'Stopped',
    stopped.problem ? 'The array cannot be started.' : 'The array is stopped: its disks, shares and network sharing are offline.',
  );
  $('stopped-title').textContent = 'The array is stopped';
  const notes = [];
  if (stopped.problem) notes.push(['crit', stopped.problem]);
  if (stopped.last_error) notes.push(['crit', `The last start failed, or the array stopped with an error: ${stopped.last_error}`]);
  if (stopped.not_found.length) {
    notes.push([
      'warn',
      `${stopped.not_found.join(' and ')} not found. Put ${stopped.not_found.length === 1 ? 'it' : 'them'} back ` +
        'before starting; starting without marks it missing, emulated from parity until rebuilt.',
    ]);
  }
  $('stopped-problems').replaceChildren(
    ...notes.map(([tone, text]) => el('p', { className: tone === 'crit' ? 'crit-text' : 'warn-text' }, text)),
  );
  if (stopped.problem) {
    $('stopped-text').textContent = '';
  } else if (session.logged_in) {
    $('stopped-text').textContent = stopped.clean
      ? 'It was stopped cleanly.'
      : 'It was not stopped cleanly: parity is checked over the regions being written when it starts.';
    $('start-array').hidden = false;
  } else {
    $('stopped-text').replaceChildren('Log in to start it, or run ', el('code', {}, 'paritas start'), '.');
  }
  $('stopped-table').hidden = !stopped.members.length;
  $('stopped-members').replaceChildren(
    ...stopped.members.map((m) => {
      const found = stopped.not_found.includes(m.name);
      return el(
        'tr',
        { className: found || STATES[m.state]?.tone === 'crit' ? 'row-crit' : '' },
        el('th', { scope: 'row' }, capitalise(m.name)),
        m.disk ? el('td', { className: 'mono' }, m.disk) : el('td', { className: 'muted' }, 'not found'),
        el('td', { className: 'num' }, human(m.bytes)),
        el('td', {}, found ? badge('missing') : badge(m.state)),
        healthCell(m),
      );
    }),
  );
}

async function startArray() {
  const stopped = lastStatus && lastStatus.stopped;
  if (!stopped) return;
  let force = false;
  if (stopped.not_found.length) {
    const which = stopped.not_found.join(' and ');
    if (!window.confirm(`Start without ${which}? It is marked missing and emulated from parity, and must be rebuilt.`)) {
      return;
    }
    force = true;
  }
  $('start-array').disabled = true;
  $('start-array').textContent = 'Starting…';
  const [ok, body] = await post('/api/start', { force });
  $('start-array').disabled = false;
  $('start-array').textContent = 'Start array';
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'The array could not be started.'));
  refresh();
}

function setBanner(tone, title, detail) {
  $('banner').className = `banner ${tone}`;
  $('banner-title').textContent = title;
  $('banner-detail').textContent = detail || '';
  $('status-pill').className = `status-pill ${tone}`;
  $('status-pill-text').textContent = title;
  $('status-pill').title = detail ? `${title}: ${detail}` : title;
}

// --- Pages ---
// Each menu entry is a page at #/<route>; sub-pages nest under their menu
// entry (#/settings/system), the way the Settings menu groups its pages.

const PAGES = {
  main: { title: 'Main' },
  shares: { title: 'Shares' },
  users: { title: 'Users' },
  settings: { title: 'Settings' },
  'settings/system': { title: 'Settings › System' },
};

let route = 'main';

function showRoute() {
  const wanted = location.hash.replace(/^#\/?/, '').replace(/\/+$/, '');
  route = PAGES[wanted] ? wanted : 'main';
  for (const page of document.querySelectorAll('.page')) page.hidden = page.dataset.page !== route;
  const top = route.split('/')[0];
  for (const link of document.querySelectorAll('#menu a')) {
    if (link.dataset.route === top) link.setAttribute('aria-current', 'page');
    else link.removeAttribute('aria-current');
  }
  document.title = route === 'main' ? 'Paritas' : `${PAGES[route].title} · Paritas`;
  renderLocks();
  if (route === 'settings/system') refreshSystem(true);
}

// Pages that need a login say so until one exists.
function renderLocks() {
  for (const lock of document.querySelectorAll('[data-locked]')) lock.hidden = session.logged_in;
}

window.addEventListener('hashchange', () => {
  showRoute();
  window.scrollTo(0, 0);
});

function health(s) {
  const rebuilding = s.members.filter((m) => s.rebuilding.includes(m.name));
  const until = rebuilding.length
    ? `Full protection returns when ${rebuilding
        .map((m) => {
          const pct = m.checkpoint != null && m.bytes ? (100 * m.checkpoint) / m.bytes : 0;
          return `${m.name} finishes rebuilding (${pct.toFixed(1)}%)`;
        })
        .join(' and ')}.`
    : '';
  const r = s.spare_redundancy;
  if (r === null || r === undefined) {
    return ['crit', 'Data lost', 'More disks are unavailable than parity can cover.'];
  }
  if (r === 0) {
    return ['warn', 'Unprotected', `Another disk failure loses data. ${until}`.trim()];
  }
  const failures = plural(r, 'more disk failure', 'more disk failures');
  const missing = s.members.filter((m) => STATES[m.state]?.tone === 'crit');
  if (missing.length) {
    const names = missing.map((m) => capitalise(m.name)).join(' and ');
    const verb = missing.length === 1 ? 'is' : 'are';
    const first = cliName(missing[0].name);
    return [
      'warn',
      `Degraded: can survive ${failures}`,
      `${names} ${verb} missing; data disks are emulated from parity. ` +
        (session.logged_in
          ? 'Replace it below.'
          : `Replace with: paritas replace ${first} <new disk>`),
    ];
  }
  if (rebuilding.length) return ['busy', `Rebuilding: can survive ${failures}`, until];
  return ['ok', `Protected: can survive ${failures}`, ''];
}

// Adds disks whose health needs attention to the banner.
function withDiskHealth([tone, title, detail], members) {
  const sick = members.filter((m) => m.health && ['warning', 'failing'].includes(m.health.state));
  if (!sick.length) return [tone, title, detail];
  const failing = sick.some((m) => m.health.state === 'failing');
  const rank = { ok: 0, busy: 1, warn: 2, crit: 3 };
  const wanted = failing ? 'crit' : 'warn';
  const note = sick
    .map((m) => `${capitalise(m.name)} ${m.health.state === 'failing' ? 'is failing' : 'needs attention'}: ${m.health.problems[0]}.`)
    .join(' ');
  return [(rank[tone] ?? 0) >= rank[wanted] ? tone : wanted, title, `${detail} ${note}`.trim()];
}

let lastStatus = null;
let lastRendered = '';

function render(body) {
  document.body.classList.remove('stale');
  lastStatus = body;
  // Re-render only on change, so that buttons are not replaced under the
  // pointer.
  const key = JSON.stringify([body, session.logged_in]);
  if (key === lastRendered) return;
  lastRendered = key;
  renderAccount();
  if (!body.running) {
    $('array').hidden = true;
    $('stopped').hidden = false;
    renderStopped(body.stopped || null);
    return;
  }
  const s = body.status;
  $('stopped').hidden = true;
  $('array').hidden = false;
  $('meta').textContent =
    `Array ${s.array_uuid} · generation ${s.generation} · ` +
    `${plural(s.dirty_regions, 'dirty region', 'dirty regions')}`;
  setBanner(...withDiskHealth(health(s), s.members));

  const parity = s.members.filter((m) => m.name.startsWith('parity'));
  const data = s.members.filter((m) => !m.name.startsWith('parity'));
  const devices = new Map(s.devices.map((d) => [d.name, d]));
  $('parity').replaceChildren(...parity.map((m) => memberRow(m)));
  $('data').replaceChildren(...data.map((m) => memberRow(m, devices.get(m.name) || null)));

  const capacity = s.devices.reduce((sum, d) => sum + d.bytes, 0);
  const emulated = s.devices.filter((d) => d.emulated).length;
  const mounted = s.devices.filter((d) => d.space);
  const free = mounted.reduce((sum, d) => sum + d.space.free, 0);
  $('t-capacity').textContent = human(capacity);
  $('t-capacity-note').textContent = mounted.length
    ? `${human(free)} free on ${plural(mounted.length, 'mounted disk', 'mounted disks')}`
    : `across ${plural(s.devices.length, 'array device', 'array devices')}`;

  const r = s.spare_redundancy;
  $('t-protection').textContent = r === null || r === undefined ? 'Lost' : plural(r, 'disk', 'disks');
  $('t-protection-note').textContent =
    r === null || r === undefined ? 'data is unrecoverable' : 'can fail without data loss';

  const missing = s.members.filter((m) => STATES[m.state]?.tone === 'crit').length;
  $('t-disks').textContent = `${data.length} + ${parity.length}`;
  $('t-disks-note').textContent = missing
    ? `data + parity · ${missing} missing${emulated ? `, ${emulated} emulated` : ''}`
    : 'data + parity';

  const errors = s.members.reduce((sum, m) => sum + m.read_errors, 0);
  const affected = s.members.filter((m) => m.read_errors > 0);
  $('t-errors').textContent = String(errors);
  $('t-errors-note').textContent = affected.length
    ? `on ${affected.map((m) => m.name).join(', ')}: check SMART`
    : 'since the array started';
}

// --- Session and actions ---

let session = { logged_in: false, csrf: null, password_set: false, login_allowed: false, demo: false };

async function loadSession() {
  try {
    const response = await fetch('/api/session', { cache: 'no-store' });
    if (response.ok) session = await response.json();
  } catch {
    // The status poll reports a lost connection.
  }
  lastRendered = '';
  renderLocks();
  if (lastStatus) render(lastStatus);
  else renderAccount();
  refreshSystem(true);
}

function renderAccount() {
  renderAccountItems();
  if (session.tls) $('mode').textContent = `HTTPS · ${$('mode').textContent}`;
}

function renderAccountItems() {
  const account = $('account');
  const running = lastStatus && lastStatus.running;
  $('operations').hidden = !(session.logged_in && running);
  if (session.logged_in) {
    account.replaceChildren(el('button', { type: 'button', className: 'button secondary', id: 'logout' }, 'Log out'));
    $('mode').textContent = 'Logged in · updates every 2 seconds';
  } else if (!session.login_allowed) {
    account.replaceChildren(el('span', { className: 'muted' }, 'Read-only'));
    $('mode').textContent =
      'Read-only: logging in from the network needs HTTPS (paritas web --tls on), or an SSH tunnel · ' +
      'updates every 2 seconds';
  } else if (!session.password_set) {
    account.replaceChildren(el('span', { className: 'muted' }, 'Read-only'));
    $('mode').textContent =
      'Read-only: set a password with paritas web-password to log in · updates every 2 seconds';
  } else {
    account.replaceChildren(el('button', { type: 'button', className: 'button primary', id: 'login-open' }, 'Log in'));
    $('mode').textContent = 'Read-only until you log in · updates every 2 seconds';
  }
}

// POSTs JSON; returns [ok, body]. A lost session opens the login dialog.
async function post(path, payload) {
  let response;
  try {
    response = await fetch(path, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Paritas-CSRF': session.csrf || '' },
      body: JSON.stringify(payload || {}),
    });
  } catch {
    return [false, { error: 'Lost contact with the web server.' }];
  }
  let body = {};
  try {
    body = await response.json();
  } catch {
    body = { error: `The web server answered ${response.status}.` };
  }
  if (response.status === 401 && path !== '/api/login') {
    session.logged_in = false;
    session.csrf = null;
    lastRendered = '';
    if (lastStatus) render(lastStatus);
    openLogin('Your session has ended; log in again.');
  }
  return [response.ok, body];
}

function showNotice(tone, text) {
  $('notice').className = `notice ${tone}`;
  $('notice-text').textContent = text;
  $('notice').hidden = false;
}

function openLogin(message) {
  $('login-error').textContent = message || '';
  $('login-demo').hidden = !session.demo;
  $('login-password').value = '';
  $('login-dialog').showModal();
}

async function submitLogin(event) {
  event.preventDefault();
  const [ok, body] = await post('/api/login', { password: $('login-password').value });
  $('login-password').value = '';
  if (!ok) {
    $('login-error').textContent = body.error || 'Could not log in.';
    $('login-password').focus();
    return;
  }
  $('login-dialog').close();
  await loadSession();
}

async function logout() {
  await post('/api/logout');
  await loadSession();
}

let replacing = null;

function diskChoice(disk, member) {
  const c = disk.contents;
  let why = null;
  let what;
  if (c.kind === 'blank') {
    what = 'blank';
    if (disk.bytes < member.bytes) why = `too small: ${member.name} needs ${human(member.bytes)}`;
  } else if (c.kind === 'this_array') {
    what = `${c.member} of this array`;
    if (c.member !== member.name) why = `it is ${c.member}, not ${member.name}`;
  } else if (c.kind === 'other_array') {
    what = `${c.member} of another array`;
    why = 'it belongs to another array';
  } else if (c.kind === 'data') {
    what = 'has data';
    why = 'it has data on it';
  } else if (c.kind === 'in_use') {
    what = 'in use';
    why = c.why || 'it is in use';
  } else {
    what = 'unreadable';
    why = c.why || 'it cannot be read';
  }
  const input = el('input', { type: 'radio', name: 'disk', value: disk.path, disabled: why !== null, required: true });
  const label = el(
    'label',
    { className: why ? 'disk disabled' : 'disk' },
    input,
    el(
      'span',
      { className: 'disk-text' },
      el('span', { className: 'disk-path mono' }, disk.path),
      el('span', { className: 'muted' }, [disk.model, human(disk.bytes), what].filter(Boolean).join(' · ')),
      why ? el('span', { className: 'disk-why' }, `Cannot be used: ${why}`) : null,
    ),
  );
  return label;
}

// The disks the replace dialog last listed, and those detached from it.
let replaceDisks = [];
let detachedHere = [];

// Disks that may be the old disk of `member`: its own (stale) disk, or one
// too damaged to read.
function oldDiskCandidates(member) {
  return replaceDisks.filter(
    (d) =>
      (d.contents.kind === 'this_array' && d.contents.member === member.name) ||
      d.contents.kind === 'unreadable',
  );
}

function renderOldDisks(member) {
  const candidates = oldDiskCandidates(member);
  if (!candidates.length && detachedHere.length) {
    $('hotswap-old').replaceChildren();
    return;
  }
  if (!candidates.length) {
    $('hotswap-old').replaceChildren(
      el(
        'p',
        { className: 'muted' },
        `${capitalise(member.name)}’s old disk was not found among the attached disks: it may ` +
          'already be out, or be too damaged to identify. Check which bay it is in before pulling anything.',
      ),
    );
    return;
  }
  $('hotswap-old').replaceChildren(
    ...candidates.map((d) => {
      const what =
        d.contents.kind === 'unreadable' ? `unreadable (${d.contents.why})` : `${d.contents.member} of this array`;
      const button = el('button', { type: 'button', className: 'button secondary' }, 'Spin down and detach');
      button.dataset.detach = d.path;
      return el(
        'div',
        { className: 'disk' },
        el(
          'span',
          { className: 'disk-text' },
          el('span', { className: 'disk-path mono' }, d.path),
          el('span', { className: 'muted' }, [d.model, human(d.bytes), what].filter(Boolean).join(' · ')),
        ),
        button,
      );
    }),
  );
}

function renderNewDisks(member) {
  const choices = replaceDisks.map((d) => diskChoice(d, member));
  const usable = choices.filter((c) => !c.classList.contains('disabled'));
  const unusable = choices.filter((c) => c.classList.contains('disabled'));
  const parts = usable.length
    ? usable
    : [el('p', { className: 'muted' }, 'No disk can be used. Attach a blank disk at least as large, and look again.')];
  if (unusable.length) {
    parts.push(
      el(
        'details',
        { className: 'other-disks' },
        el('summary', {}, `${plural(unusable.length, 'other disk', 'other disks')} cannot be used`),
        ...unusable,
      ),
    );
  }
  $('replace-disks').replaceChildren(...parts);
}

// Lists the disks again; returns false (saying why) if it could not.
async function loadReplaceDisks(member) {
  let response;
  try {
    response = await fetch('/api/disks', { cache: 'no-store' });
  } catch {
    $('replace-disks').replaceChildren(el('p', { className: 'form-error' }, 'Lost contact with the web server.'));
    return false;
  }
  const body = await response.json().catch(() => ({}));
  if (!response.ok) {
    $('replace-disks').replaceChildren(el('p', { className: 'form-error' }, body.error || 'Cannot list the disks.'));
    return false;
  }
  replaceDisks = body.disks;
  renderOldDisks(member);
  renderNewDisks(member);
  return true;
}

async function openReplace(name) {
  const member = lastStatus?.status?.members.find((m) => m.name === name);
  if (!member) return;
  replacing = member;
  replaceDisks = [];
  detachedHere = [];
  $('replace-title').textContent = `Replace ${member.name}`;
  $('replace-intro').textContent =
    `${capitalise(member.name)} (${human(member.bytes)}) is rebuilt onto the new disk from parity, ` +
    'in the background. The array stays in use meanwhile.';
  $('replace-error').textContent = '';
  $('replace-confirm').checked = false;
  $('replace-submit').disabled = false;
  $('hotswap').checked = false;
  $('hotswap-panel').hidden = true;
  $('hotswap-result').textContent = '';
  $('rescan-result').textContent = '';
  $('hotswap-old').replaceChildren();
  $('replace-disks').replaceChildren(el('p', { className: 'muted' }, 'Looking for disks…'));
  $('replace-dialog').showModal();
  await loadReplaceDisks(member);
}

function setStepResult(id, tone, text) {
  $(id).className = `step-result ${tone}`;
  $(id).textContent = text;
}

async function detachDisk(button) {
  const path = button.dataset.detach;
  button.disabled = true;
  button.textContent = 'Spinning down…';
  const [ok, body] = await post('/api/detach', { disk: path });
  if (!ok) {
    button.disabled = false;
    button.textContent = 'Spin down and detach';
    setStepResult('hotswap-result', 'crit', body.error || `${path} could not be detached.`);
    return;
  }
  detachedHere.push(path);
  setStepResult('hotswap-result', 'ok', `${capitalise(body.done)}.`);
  await loadReplaceDisks(replacing);
}

async function rescanDisks(button) {
  const before = new Set(replaceDisks.map((d) => d.path));
  button.disabled = true;
  button.textContent = 'Looking…';
  const [ok, body] = await post('/api/rescan');
  button.disabled = false;
  button.textContent = 'Look for new disks';
  if (!ok) {
    setStepResult('rescan-result', 'crit', body.error || 'Could not look for new disks.');
    return;
  }
  if (!(await loadReplaceDisks(replacing))) return;
  const found = replaceDisks.filter((d) => !before.has(d.path)).map((d) => d.path);
  setStepResult(
    'rescan-result',
    found.length ? 'ok' : 'off',
    found.length
      ? `Found ${found.join(', ')}. Choose it below.`
      : 'No new disk found yet. Some controllers take a few seconds after a disk goes in: look again.',
  );
}

async function submitReplace(event) {
  event.preventDefault();
  const chosen = $('replace-form').querySelector('input[name="disk"]:checked');
  if (!replacing || !chosen) {
    $('replace-error').textContent = 'Choose a disk.';
    return;
  }
  $('replace-submit').disabled = true;
  $('replace-submit').textContent = 'Replacing…';
  const [ok, body] = await post('/api/replace', { member: cliName(replacing.name), disk: chosen.value });
  $('replace-submit').textContent = 'Replace and rebuild';
  $('replace-submit').disabled = false;
  if (!ok) {
    $('replace-error').textContent = body.error || 'The disk could not be replaced.';
    return;
  }
  $('replace-dialog').close();
  showNotice('ok', capitalise(body.done));
  refresh();
}

// --- Shares ---

const ALLOCATIONS = {
  'most-free': 'Most free space',
  'fill-up': 'Fill up in order',
  'least-used': 'Fill evenly',
};

// A share's settings, with the network parts an older server may leave out.
function c0(s) {
  const c = s.config;
  c.smb = c.smb || { security: 'off', hidden: false, read: [], write: [] };
  c.nfs = c.nfs || { hosts: '', read_only: false };
  return c;
}

let lastShares = [];
let lastSharesKey = '';

function renderShares(body) {
  const key = JSON.stringify([body, session.logged_in]);
  if (key === lastSharesKey) return;
  lastSharesKey = key;
  lastShares = body.shares || [];
  $('share-new').hidden = !(session.logged_in && body.running);
  if (!lastShares.length) {
    const hint = body.running === false
      ? 'The array is not running: start it from Main to see its shares.'
      : session.logged_in
      ? 'No shares yet: create one with New share.'
      : 'No shares yet: create one with paritas share set <name>.';
    $('shares').replaceChildren(el('tr', {}, el('td', { colSpan: 7, className: 'muted' }, hint)));
    return;
  }
  $('shares').replaceChildren(
    ...lastShares.map((s) => {
      const c = c0(s);
      const net = [];
      if (c.smb.security !== 'off') net.push(`SMB ${c.smb.security}${c.smb.hidden ? ', hidden' : ''}`);
      if (c.nfs.hosts.trim()) net.push(`NFS ${c.nfs.hosts}${c.nfs.read_only ? ' (read-only)' : ''}`);
      const network = el('td', { className: net.length ? 'wrap' : 'wrap muted' }, net.join('; ') || 'Not shared');
      for (const w of s.warnings || []) network.append(el('div', { className: 'crit-text small-text' }, w));
      let place;
      if (s.space) {
        const pct = s.space.bytes ? Math.min(100, (100 * s.space.used) / s.space.bytes) : 0;
        const bar = el('progress', { max: 100, value: pct, className: pct >= 90 ? 'usage full' : 'usage' });
        bar.setAttribute('aria-label', `${c.name} space used`);
        place = el(
          'td',
          { className: 'wrap share-space' },
          el('div', { className: 'bar' }, bar, el('span', {}, `${human(s.space.free)} free of ${human(s.space.bytes)}`)),
        );
      } else {
        place = el('td', { className: 'crit-text' }, s.error ? `Not mounted: ${s.error}` : 'Not mounted');
      }
      const rules = [ALLOCATIONS[c.allocation] || c.allocation];
      if (c.keep_together) rules.push('folders kept together');
      if (c.min_free) rules.push(`leave ${human(c.min_free)} free`);
      const actions = el('td', { className: 'actions' });
      if (session.logged_in) {
        const edit = el('button', { type: 'button', className: 'button small' }, 'Edit…');
        edit.dataset.shareEdit = c.name;
        const remove = el('button', { type: 'button', className: 'button small' }, 'Remove');
        remove.dataset.shareRemove = c.name;
        actions.append(edit, remove);
      }
      return el(
        'tr',
        {},
        el(
          'th',
          { scope: 'row' },
          c.name,
          el('div', { className: 'muted small-text' }, s.mount_point || `/mnt/user/${c.name}`),
          s.configured ? null : el('span', { className: 'tag' }, 'found on disk'),
        ),
        place,
        el('td', { className: 'wrap' }, rules.join(', ')),
        el('td', { className: 'wrap' }, c.disks ? c.disks.map((n) => `disk ${n}`).join(', ') : 'All disks'),
        el('td', { className: s.on_disks.length ? 'wrap' : 'wrap muted' }, s.on_disks.join(', ') || 'No disk yet'),
        network,
        actions,
      );
    }),
  );
}

async function refreshShares() {
  try {
    const response = await fetch('/api/shares', { cache: 'no-store' });
    if (response.ok) renderShares(await response.json());
  } catch {
    // The status poll reports a lost connection.
  }
}

let editingShare = null;

function openShare(name) {
  const share = lastShares.find((s) => s.config.name === name);
  const c = share
    ? c0(share)
    : {
        name: '',
        allocation: 'most-free',
        keep_together: false,
        min_free: 0,
        disks: null,
        smb: { security: 'off', hidden: false, read: [], write: [] },
        nfs: { hosts: '', read_only: false },
      };
  $('share-smb').value = c.smb.security;
  $('share-hidden').checked = c.smb.hidden;
  $('share-nfs').value = c.nfs.hosts;
  $('share-nfs-ro').checked = c.nfs.read_only;
  $('share-access').replaceChildren(
    ...lastUsers.map((u) => {
      const pick = el('select', {});
      pick.dataset.user = u;
      pick.setAttribute('aria-label', `Access for ${u}`);
      for (const [value, label] of [
        ['none', 'None'],
        ['read', 'Read'],
        ['write', 'Read and write'],
      ]) {
        pick.append(el('option', { value }, label));
      }
      pick.value = c.smb.write.includes(u) ? 'write' : c.smb.read.includes(u) ? 'read' : 'none';
      return el('tr', {}, el('td', {}, u), el('td', {}, pick));
    }),
  );
  syncSmb();
  editingShare = share ? name : null;
  $('share-title').textContent = share ? `Share ${name}` : 'New share';
  $('share-submit').textContent = share ? 'Save' : 'Create';
  $('share-name').value = c.name;
  $('share-name').disabled = Boolean(share);
  $('share-allocation').value = c.allocation;
  $('share-together').checked = c.keep_together;
  $('share-minfree').value = String(Math.round((c.min_free / 2 ** 30) * 100) / 100);
  $('share-all').checked = !c.disks;
  const devices = lastStatus?.status?.devices || [];
  $('share-disks').replaceChildren(
    ...devices.map((d, i) => {
      const box = el('input', { type: 'checkbox', value: String(i + 1) });
      box.checked = !c.disks || c.disks.includes(i + 1);
      return el('label', { className: 'confirm' }, box, el('span', {}, capitalise(d.name)));
    }),
  );
  syncDiskPicks();
  $('share-error').textContent = '';
  $('share-dialog').showModal();
  if (!share) $('share-name').focus();
}

function syncSmb() {
  const security = $('share-smb').value;
  $('share-smb-more').hidden = security === 'off' || security === 'public';
  $('share-access-table').hidden = !lastUsers.length;
  $('share-nousers').hidden = Boolean(lastUsers.length);
  // A secure share's readers are everyone: only writing is chosen.
  for (const pick of $('share-access').querySelectorAll('select')) {
    pick.querySelector('option[value="read"]').disabled = security === 'secure';
    if (security === 'secure' && pick.value === 'read') pick.value = 'none';
  }
}

function syncDiskPicks() {
  const all = $('share-all').checked;
  $('share-disks').setAttribute('aria-disabled', String(all));
  for (const box of $('share-disks').querySelectorAll('input')) box.disabled = all;
}

async function submitShare(event) {
  event.preventDefault();
  const name = editingShare || $('share-name').value.trim();
  const gib = Number($('share-minfree').value || 0);
  if (!(gib >= 0)) {
    $('share-error').textContent = 'Give the space to leave free in GiB, such as 10.';
    return;
  }
  const disks = $('share-all').checked
    ? null
    : [...$('share-disks').querySelectorAll('input:checked')].map((b) => Number(b.value));
  if (disks && !disks.length) {
    $('share-error').textContent = 'Choose at least one disk.';
    return;
  }
  const access = [...$('share-access').querySelectorAll('select')];
  const config = {
    name,
    allocation: $('share-allocation').value,
    keep_together: $('share-together').checked,
    min_free: Math.round(gib * 2 ** 30),
    disks,
    smb: {
      security: $('share-smb').value,
      hidden: $('share-hidden').checked,
      read: access.filter((p) => p.value === 'read').map((p) => p.dataset.user),
      write: access.filter((p) => p.value === 'write').map((p) => p.dataset.user),
    },
    nfs: { hosts: $('share-nfs').value.trim(), read_only: $('share-nfs-ro').checked },
  };
  $('share-submit').disabled = true;
  const [ok, body] = await post('/api/share', config);
  $('share-submit').disabled = false;
  if (!ok) {
    $('share-error').textContent = body.error || 'The share could not be saved.';
    return;
  }
  $('share-dialog').close();
  showNotice('ok', capitalise(body.done));
  lastSharesKey = '';
  refreshShares();
}

async function removeShare(name) {
  if (!window.confirm(`Remove share ${name}? Only an empty share can be removed.`)) return;
  const [ok, body] = await post('/api/share/remove', { name });
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'The share could not be removed.'));
  lastSharesKey = '';
  refreshShares();
}

// --- Users ---

let lastUsers = [];
let lastUsersKey = '';

async function refreshUsers() {
  $('user-new').hidden = !session.logged_in;
  if (!session.logged_in) {
    $('users-panel').hidden = true;
    lastUsers = [];
    lastUsersKey = '';
    return;
  }
  try {
    const response = await fetch('/api/users', { cache: 'no-store' });
    if (!response.ok) {
      $('users-panel').hidden = true;
      return;
    }
    renderUsers((await response.json()).users || []);
  } catch {
    // The status poll reports a lost connection.
  }
}

function renderUsers(users) {
  if (!session.logged_in) return;
  const key = JSON.stringify([users, lastShares.map((s) => c0(s).smb)]);
  $('users-panel').hidden = false;
  lastUsers = users;
  if (key === lastUsersKey) return;
  lastUsersKey = key;
  if (!users.length) {
    $('users').replaceChildren(
      el('tr', {}, el('td', { colSpan: 3, className: 'muted' }, 'No users yet: add one to sign in to SMB shares.')),
    );
    return;
  }
  $('users').replaceChildren(
    ...users.map((u) => {
      const access = lastShares
        .map((s) => c0(s))
        .filter((c) => c.smb.security !== 'off')
        .map((c) => {
          if (c.smb.write.includes(u) || c.smb.security === 'public') return `${c.name} (write)`;
          if (c.smb.read.includes(u) || c.smb.security === 'secure') return `${c.name} (read)`;
          return null;
        })
        .filter(Boolean);
      const password = el('button', { type: 'button', className: 'button small' }, 'Password…');
      password.dataset.userPassword = u;
      const remove = el('button', { type: 'button', className: 'button small' }, 'Remove');
      remove.dataset.userRemove = u;
      return el(
        'tr',
        {},
        el('th', { scope: 'row' }, u),
        el('td', { className: access.length ? 'wrap' : 'wrap muted' }, access.join(', ') || 'None'),
        el('td', { className: 'actions' }, password, remove),
      );
    }),
  );
}

let userMode = null;

function openUser(name) {
  userMode = name ? { password: name } : { add: true };
  $('user-title').textContent = name ? `Password for ${name}` : 'Add user';
  $('user-submit').textContent = name ? 'Change' : 'Add';
  $('user-name').value = name || '';
  $('user-name').disabled = Boolean(name);
  $('user-name-note').hidden = Boolean(name);
  $('user-password').value = '';
  $('user-again').value = '';
  $('user-error').textContent = '';
  $('user-dialog').showModal();
  (name ? $('user-password') : $('user-name')).focus();
}

async function submitUser(event) {
  event.preventDefault();
  if ($('user-password').value !== $('user-again').value) {
    $('user-error').textContent = 'The passwords differ.';
    return;
  }
  const name = userMode.password || $('user-name').value.trim();
  $('user-submit').disabled = true;
  const [ok, body] = await post(userMode.password ? '/api/user/password' : '/api/user/add', {
    name,
    password: $('user-password').value,
  });
  $('user-submit').disabled = false;
  if (!ok) {
    $('user-error').textContent = body.error || 'That did not work.';
    return;
  }
  $('user-dialog').close();
  showNotice('ok', capitalise(body.done));
  lastUsersKey = '';
  refreshUsers();
}

async function removeUser(name) {
  if (!window.confirm(`Remove user ${name}? Their files stay; they are taken off every share.`)) return;
  const [ok, body] = await post('/api/user/remove', { name });
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'The user could not be removed.'));
  lastUsersKey = '';
  lastSharesKey = '';
  await refreshShares();
  refreshUsers();
}

// --- System ---

let lastSystem = null;
let lastSystemKey = '';
let systemReadAt = 0;
const SYSTEM_EVERY_MS = 30000;

async function refreshSystem(force) {
  if (!session.logged_in) {
    $('system-panel').hidden = true;
    lastSystem = null;
    lastSystemKey = '';
    return;
  }
  if (route !== 'settings/system') return;
  if (!force && lastSystem && Date.now() - systemReadAt < SYSTEM_EVERY_MS) return;
  try {
    const response = await fetch('/api/system', { cache: 'no-store' });
    if (!response.ok) {
      $('system-panel').hidden = true;
      return;
    }
    systemReadAt = Date.now();
    renderSystem((await response.json()).system);
  } catch {
    // The status poll reports a lost connection.
  }
}

function renderSystem(info) {
  // A read that was under way when the session ended shows nothing.
  if (!session.logged_in) return;
  lastSystem = info;
  $('system-panel').hidden = false;
  const key = JSON.stringify(info);
  if (key === lastSystemKey) return;
  lastSystemKey = key;
  const s = info.settings;
  for (const button of document.querySelectorAll('[data-system-edit]')) button.hidden = !info.managed;
  $('root-open').hidden = !info.managed;
  $('system-unmanaged').hidden = info.managed;
  $('system-root-warning').hidden = !info.managed || info.root_password_set;
  $('system-note').hidden = !info.managed;
  const row = (label, ...value) => el('tr', {}, el('th', { scope: 'row' }, label), el('td', { className: 'wrap' }, ...value));
  const none = (text) => el('span', { className: 'muted' }, text);
  $('system-general').replaceChildren(
    ...(info.version ? [row('Paritas OS', info.version)] : []),
    row('Host name', s.hostname, el('span', { className: 'muted' }, ` · also ${s.hostname}.local`)),
    row('Time zone', s.timezone.replaceAll('_', ' ')),
  );
  const net = s.network;
  $('system-network-summary').replaceChildren(
    row('Addresses', net.mode === 'static' ? `Fixed, on ${net.interface}` : 'DHCP on every wired interface'),
    ...(net.mode === 'static'
      ? [
          row('Address', el('code', {}, net.address)),
          row('Gateway', net.gateway ? el('code', {}, net.gateway) : none('None')),
          row('DNS servers', net.dns.length ? net.dns.join(', ') : none('None')),
        ]
      : []),
  );
  const keys = s.ssh_keys.map((k) => {
    const parts = k.split(/\s+/);
    return el('div', {}, el('code', {}, parts[0]), parts.length > 2 ? ` ${parts.slice(2).join(' ')}` : '');
  });
  $('system-root').replaceChildren(
    row(
      'Root password',
      info.root_password_set ? el('span', { className: 'badge ok' }, 'Set') : el('span', { className: 'badge warn' }, 'Not set'),
      el('span', { className: 'muted' }, ' · for the console only'),
    ),
    row('SSH keys', ...(keys.length ? keys : [none('None: SSH logins are not possible')])),
  );
  $('system-interfaces').replaceChildren(
    ...(info.interfaces.length
      ? info.interfaces.map((i) =>
          el(
            'tr',
            {},
            el('th', { scope: 'row' }, i.name),
            el('td', {}, el('code', {}, i.mac)),
            el('td', {}, el('span', { className: i.up ? 'badge ok' : 'badge off' }, i.up ? 'Up' : 'No link')),
            el('td', { className: i.addresses.length ? 'wrap' : 'wrap muted' }, i.addresses.join(', ') || 'None'),
          ),
        )
      : [el('tr', {}, el('td', { colSpan: 4, className: 'muted' }, 'No wired interfaces found.'))]),
  );
}

function syncNetwork() {
  $('system-static').hidden = $('system-network').value !== 'static';
}

function openSystem(focus) {
  const info = lastSystem;
  if (!info) return;
  const s = info.settings;
  $('system-hostname').value = s.hostname;
  const zones = info.timezones.includes(s.timezone) ? info.timezones : [s.timezone, ...info.timezones];
  $('system-timezone').replaceChildren(...zones.map((z) => el('option', { value: z }, z.replaceAll('_', ' '))));
  $('system-timezone').value = s.timezone;
  $('system-network').value = s.network.mode;
  const names = info.interfaces.map((i) => i.name);
  if (s.network.mode === 'static' && !names.includes(s.network.interface)) names.unshift(s.network.interface);
  $('system-interface').replaceChildren(
    ...names.map((n) => {
      const found = info.interfaces.find((i) => i.name === n);
      const label = found ? `${n} (${found.up ? 'link up' : 'no link'}${found.addresses.length ? `, now ${found.addresses[0]}` : ''})` : `${n} (not found)`;
      return el('option', { value: n }, label);
    }),
  );
  const up = info.interfaces.find((i) => i.up);
  const net = s.network.mode === 'static' ? s.network : null;
  $('system-interface').value = net ? net.interface : (up || info.interfaces[0] || {}).name || '';
  $('system-address').value = net ? net.address : (up && up.addresses.find((a) => a.includes('.'))) || '';
  $('system-gateway').value = net ? net.gateway || '' : '';
  $('system-dns').value = net ? net.dns.join(', ') : '';
  $('system-keys').value = s.ssh_keys.join('\n');
  $('system-error').textContent = '';
  syncNetwork();
  $('system-dialog').showModal();
  $(focus || 'system-hostname').focus();
}

async function submitSystem(event) {
  event.preventDefault();
  const network =
    $('system-network').value === 'static'
      ? {
          mode: 'static',
          interface: $('system-interface').value,
          address: $('system-address').value.trim(),
          gateway: $('system-gateway').value.trim() || null,
          dns: $('system-dns').value.split(',').map((d) => d.trim()).filter(Boolean),
        }
      : { mode: 'dhcp' };
  const settings = {
    hostname: $('system-hostname').value.trim(),
    timezone: $('system-timezone').value,
    network,
    ssh_keys: $('system-keys').value.split('\n').map((k) => k.trim()).filter((k) => k && !k.startsWith('#')),
  };
  $('system-submit').disabled = true;
  const [ok, body] = await post('/api/system', settings);
  $('system-submit').disabled = false;
  if (!ok) {
    $('system-error').textContent = body.error || 'That did not work.';
    return;
  }
  $('system-dialog').close();
  showNotice('ok', capitalise(body.done));
  refreshSystem(true);
}

function openRoot() {
  $('root-password').value = '';
  $('root-again').value = '';
  $('root-error').textContent = '';
  $('root-dialog').showModal();
  $('root-password').focus();
}

async function submitRoot(event) {
  event.preventDefault();
  if ($('root-password').value !== $('root-again').value) {
    $('root-error').textContent = 'The passwords differ.';
    return;
  }
  $('root-submit').disabled = true;
  const [ok, body] = await post('/api/system/root-password', { password: $('root-password').value });
  $('root-submit').disabled = false;
  if (!ok) {
    $('root-error').textContent = body.error || 'That did not work.';
    return;
  }
  $('root-dialog').close();
  showNotice('ok', capitalise(body.done));
  refreshSystem(true);
}

let formatting = null;

function openFormat(name) {
  const device = lastStatus?.status?.devices.find((d) => d.name === name);
  if (!device) return;
  formatting = name;
  const word = cliName(name);
  $('format-title').textContent = `Format ${name}`;
  $('format-intro').textContent =
    `No filesystem was found on ${name} (${device.path}, ${human(device.bytes)}). ` +
    `Formatting makes one and mounts it on /mnt/${word}. Anything else on the disk is erased.`;
  $('format-word-label').textContent = `Type ${word} to confirm`;
  $('format-word').value = '';
  $('format-fs').value = 'xfs';
  $('format-error').textContent = '';
  $('format-dialog').showModal();
  $('format-word').focus();
}

async function submitFormat(event) {
  event.preventDefault();
  if ($('format-word').value.trim() !== cliName(formatting)) {
    $('format-error').textContent = `Type ${cliName(formatting)} to confirm.`;
    return;
  }
  $('format-submit').disabled = true;
  $('format-submit').textContent = 'Formatting…';
  const [ok, body] = await post('/api/format', { member: cliName(formatting), filesystem: $('format-fs').value });
  $('format-submit').textContent = 'Format';
  $('format-submit').disabled = false;
  if (!ok) {
    $('format-error').textContent = body.error || 'The disk could not be formatted.';
    return;
  }
  $('format-dialog').close();
  showNotice('ok', capitalise(body.done));
  refresh();
}

async function submitStop(event) {
  event.preventDefault();
  $('stop-submit').disabled = true;
  $('stop-submit').textContent = 'Stopping…';
  const [ok, body] = await post('/api/stop');
  $('stop-submit').textContent = 'Stop the array';
  $('stop-submit').disabled = false;
  if (!ok) {
    $('stop-error').textContent = body.error || 'The array could not be stopped.';
    return;
  }
  $('stop-dialog').close();
  showNotice('ok', capitalise(body.done));
  refresh();
}

document.addEventListener('click', (event) => {
  const target = event.target.closest('button');
  if (!target) return;
  if (target.dataset.close !== undefined) target.closest('dialog').close();
  else if (target.dataset.member) openReplace(target.dataset.member);
  else if (target.dataset.format) openFormat(target.dataset.format);
  else if (target.dataset.shareEdit) openShare(target.dataset.shareEdit);
  else if (target.dataset.shareRemove) removeShare(target.dataset.shareRemove);
  else if (target.id === 'share-new') openShare(null);
  else if (target.dataset.userPassword) openUser(target.dataset.userPassword);
  else if (target.dataset.userRemove) removeUser(target.dataset.userRemove);
  else if (target.id === 'user-new') openUser(null);
  else if (target.dataset.systemEdit) openSystem(target.dataset.systemEdit);
  else if (target.id === 'root-open') openRoot();
  else if (target.dataset.detach) detachDisk(target);
  else if (target.id === 'rescan') rescanDisks(target);
  else if (target.id === 'login-open') openLogin();
  else if (target.id === 'logout') logout();
  else if (target.id === 'notice-close') $('notice').hidden = true;
  else if (target.id === 'start-array') startArray();
  else if (target.id === 'stop-open') {
    $('stop-error').textContent = '';
    $('stop-dialog').showModal();
  }
});
$('hotswap').addEventListener('change', () => {
  $('hotswap-panel').hidden = !$('hotswap').checked;
});
$('login-form').addEventListener('submit', submitLogin);
$('replace-form').addEventListener('submit', submitReplace);
$('stop-form').addEventListener('submit', submitStop);
$('format-form').addEventListener('submit', submitFormat);
$('share-form').addEventListener('submit', submitShare);
$('share-all').addEventListener('change', syncDiskPicks);
$('share-smb').addEventListener('change', syncSmb);
$('user-form').addEventListener('submit', submitUser);
$('system-form').addEventListener('submit', submitSystem);
$('root-form').addEventListener('submit', submitRoot);
$('system-network').addEventListener('change', syncNetwork);

function renderError(title, detail) {
  document.body.classList.add('stale');
  lastRendered = '';
  setBanner('crit', title, detail);
}

let timer = null;

async function refresh() {
  clearTimeout(timer);
  try {
    const response = await fetch('/api/status', { cache: 'no-store' });
    let body = null;
    try {
      body = await response.json();
    } catch {
      body = null;
    }
    if (!response.ok) {
      renderError(
        'Cannot read the array’s state',
        (body && body.error) || `The web server answered ${response.status}.`,
      );
    } else {
      render(body);
      await refreshShares();
      await refreshUsers();
      await refreshSystem(false);
      $('updated').textContent = `Updated ${new Date().toLocaleTimeString()}`;
    }
  } catch {
    renderError('Lost contact with the web server', 'Is paritas web still running?');
  }
  if (!document.hidden) timer = setTimeout(refresh, POLL_MS);
}

document.addEventListener('visibilitychange', () => {
  if (!document.hidden) refresh();
});
showRoute();
loadSession().then(refresh);

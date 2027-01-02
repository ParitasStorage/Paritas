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
  foldingout: { label: 'Being taken out', tone: 'busy' },
  // Found again: nothing to replace.
  missingback: { label: 'Coming Back', tone: 'busy' },
  missingfoldingin: { label: 'Missing (folding in)', tone: 'crit' },
  missingfoldingout: { label: 'Missing, being taken out', tone: 'busy' },
};

const $ = (id) => document.getElementById(id);

// Requests made while nobody uses the page (no click, key or touch for a
// minute) say so, and do not keep the login alive: the time set under
// Settings › System › Log out counts from the last thing a person did.
let lastUse = Date.now();
for (const kind of ['pointerdown', 'pointermove', 'keydown', 'wheel', 'touchstart']) {
  window.addEventListener(kind, () => (lastUse = Date.now()), { capture: true, passive: true });
}
const pageFetch = window.fetch.bind(window);
window.fetch = (input, init = {}) => {
  if (Date.now() - lastUse > 60_000) {
    const headers = new Headers(init.headers || {});
    headers.set('X-Paritas-Background', '1');
    init = { ...init, headers };
  }
  return pageFetch(input, init);
};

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
  if (name.includes(' of ')) return `"${name}"`;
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
  return el(
    'td',
    {},
    el('div', { className: 'bar' }, bar, el('span', {}, `${pct.toFixed(1)}%`)),
    opTime(m) ? el('div', { className: 'muted op-eta' }, opTime(m)) : null,
    m.set_aside ? el('div', { className: 'problem crit-text' }, `Set aside: ${m.set_aside}`) : null,
  );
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
      el('div', {}, el('span', { className: 'mono' }, device.mount_point), ` · ${device.filesystem || ''}${device.encrypted ? ', encrypted' : ''}`),
      el('div', { className: 'bar' }, bar, el('span', {}, `${human(free)} free of ${human(bytes)}`)),
    );
    return cell;
  }
  if (device.pending) {
    cell.append(el('span', { className: 'muted' }, 'Being looked at…'));
  } else if (device.locked) {
    cell.append(el('span', { className: 'warn-text' }, 'Encrypted, locked'), ' ');
    if (session.logged_in) cell.append(el('a', { className: 'button small', href: '#/storage/encryption' }, 'Unlock…'));
  } else if (device.filesystem) {
    cell.append(el('span', {}, device.filesystem), el('span', { className: 'muted' }, ', not mounted'));
  } else {
    cell.append(
      device.unknown_data
        ? el('span', { className: 'warn-text' }, 'Data that is not known')
        : el('span', { className: 'muted' }, 'No filesystem'),
    );
    if (session.logged_in) {
      const button = el('button', { type: 'button', className: 'button small' }, 'Format…');
      button.dataset.format = device.name;
      cell.append(' ', button);
    } else {
      cell.append(el('div', { className: 'muted small-text' }, `paritas format ${cliName(device.name)}${device.unknown_data ? ' --erase' : ''}`));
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
  const lines = [];
  if (m.read_errors) lines.push(`${plural(m.read_errors, 'read error', 'read errors')} corrected from parity`);
  if (m.write_errors) lines.push(`${plural(m.write_errors, 'failed write', 'failed writes')} tried again`);
  if (m.slow_io && m.slow_io.count) {
    lines.push(`${plural(m.slow_io.count, 'slow request', 'slow requests')} (up to ${Math.round(m.slow_io.worst_ms / 1000)} s)`);
  }
  const lost = (m.lost || []).reduce((sum, [a, b]) => sum + (b - a), 0);
  const lostLine = lost
    ? el('div', { className: 'problem crit-text' }, `${human(lost)} could not be rebuilt and ${lost === 1 ? 'is' : 'are'} lost: files there read with an error until rewritten (paritas lost lists them)`)
    : null;
  const suspect = (m.suspect || []).reduce((sum, [a, b]) => sum + (b - a), 0);
  const suspectLine = suspect
    ? el('div', { className: 'problem warn-text' }, `${human(suspect)} rebuilt from parity a crash left in doubt, and may be wrong: check the files there against a backup (paritas lost lists them)`)
    : null;
  const failedLine = m.failed
    ? el('div', { className: 'problem crit-text' }, `Taken out of the array: ${m.failed}`)
    : null;
  const errors = lines.length || lostLine || suspectLine || failedLine
    ? el('div', {}, ...(failedLine ? [failedLine] : []), ...(lines.length ? [el('div', { className: 'problem warn-text' }, lines.join('; '))] : []), ...(lostLine ? [lostLine] : []), ...(suspectLine ? [suspectLine] : []))
    : null;
  if (!h) return el('td', { className: errors ? 'health' : 'health muted' }, errors || '—');
  const info = HEALTH[h.state] || { label: capitalise(h.state), tone: 'off' };
  const cell = el('td', { className: 'health' }, el('span', { className: `badge ${info.tone}` }, info.label));
  if (h.temperature !== null && h.temperature !== undefined && h.state !== 'unavailable') {
    cell.append(' ', el('span', { className: h.state === 'standby' ? 'muted' : '' }, temp(h.temperature)));
  }
  for (const p of h.problems || []) {
    cell.append(el('div', { className: `problem ${info.tone === 'crit' ? 'crit-text' : 'warn-text'}` }, p));
  }
  for (const p of h.acknowledged || []) {
    cell.append(el('div', { className: 'problem muted' }, `${p} (acknowledged)`));
  }
  if (errors) cell.append(errors);
  const details = [];
  const serial = serialOf(m);
  if (h.model) details.push(serial ? `${h.model}, serial ${serial}` : h.model);
  if (h.power_on_hours != null) details.push(`${h.power_on_hours.toLocaleString()} hours powered on`);
  if (h.note) details.push(h.note);
  if (h.checked_at) details.push(`read ${new Date(h.checked_at * 1000).toLocaleString()}`);
  cell.title = details.join('\n');
  return cell;
}

// A member's serial number: from its health, or from the disk itself when
// that cannot be read.
function serialOf(m) {
  return (m.health && m.health.serial) || (m.about && m.about.serial) || '';
}

// Its device, with what tells it from the others: its connection, and its
// serial number to find it by.
function diskCell(m) {
  if (!m.disk) return el('td', { className: 'muted' }, 'not present');
  const [link, slow] = m.about ? connection(m.about) : ['', null];
  const facts = el('div', { className: 'disk-about' });
  if (link && link !== '—') facts.append(slow ? el('span', { className: 'badge warn', title: slow }, link) : el('span', {}, link));
  const serial = serialOf(m);
  if (serial) facts.append(el('span', { className: 'mono', title: 'Serial number' }, serial));
  return el('td', {}, el('span', { className: 'mono' }, m.disk), facts.childNodes.length ? facts : null);
}

// Storage › Settings: how often the disks test themselves.
function renderSelfTests(s) {
  $('self-tests-panel').hidden = !s || !session.logged_in;
  const select = $('self-tests-every');
  if (!s || document.activeElement === select) return;
  const days = String(s.self_test_days ?? 0);
  if (![...select.options].some((o) => o.value === days)) select.append(el('option', { value: days }, `Every ${days} days`));
  select.value = days;
}

$('self-tests-every').addEventListener('change', async () => {
  const [ok, body] = await post('/api/self-tests', { every_days: Number($('self-tests-every').value) });
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'The change was not kept.'));
  $('self-tests-every').blur();
});

// The array's disks on a USB 2 link or slower: said on the Dashboard and
// on Storage, as they slow down every check and rebuild.
function renderSlowLinks(s) {
  const slow = s ? s.members.filter((m) => m.disk && m.about && connection(m.about)[1]) : [];
  for (const id of ['dash-slow', 'storage-slow']) {
    $(id).hidden = !slow.length;
    if (!slow.length) continue;
    const names = slow.map((m) => capitalise(m.name)).join(', ');
    $(id).textContent = `${names} ${slow.length > 1 ? 'are' : 'is'} on a USB 2 link: parity checks and rebuilds run at the speed of the slowest disk, about 35 MB/s at most there. Plug ${slow.length > 1 ? 'them (or their hub)' : 'it (or its hub)'} into a USB 3 port.`;
  }
}

// The disk page's address for a member: #/disk/disk2, #/disk/parityP.
function diskHref(name) {
  return `#/disk/${encodeURIComponent(name.replaceAll(' ', ''))}`;
}

function memberRow(m, device) {
  const link = el('a', { href: diskHref(m.name), className: 'disk-link' }, capitalise(m.name));
  link.title = `${capitalise(m.name)}: SMART values, self-tests and health history`;
  const cells = [el('th', { scope: 'row' }, link, window.paritasEmpty ? window.paritasEmpty.tag(m.name) : null), diskCell(m)];
  if (device !== undefined) {
    cells.push(
      device
        ? el(
            'td',
            { className: 'mono' },
            device.path,
            device.emulated
              ? el('span', { className: 'tag' }, shownArray()?.spare_redundancy == null ? 'unreadable' : 'emulated')
              : null,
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

// The array's identity, on its own page only.
function setMeta(text) {
  $('meta').textContent = text;
  $('meta').hidden = !text;
}

// Parity a crash left in doubt: said on the Dashboard and on the Array
// page, as a file made from it may be wrong.
function renderDoubt(s) {
  const bytes = s ? s.parity_in_doubt : 0;
  for (const id of ['dash-doubt', 'storage-doubt']) {
    $(id).hidden = !bytes;
    $(id).textContent = bytes
      ? `Parity is in doubt in ${human(bytes)}: the server crashed while a disk was missing. What is made from it there may be wrong. It is worked out again when every data disk is back.`
      : '';
  }
}

// The array while paritas serve runs with it stopped (`stopped`), or no
// server at all (`null`).
function renderStopped(stopped) {
  $('start-array').hidden = true;
  $('create-open').hidden = true;
  $('trust-open').hidden = true;
  $('stopped-problems').replaceChildren();
  if (!stopped) {
    setMeta('');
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
  setMeta(stopped.array_uuid ? `Array ${stopped.array_uuid} · generation ${stopped.generation}` : '');
  if (!stopped.array_uuid && !stopped.members.length) {
    // A new system: no array has been made yet, which is no fault.
    setBanner('off', 'No array yet', 'No array disks were found: create the array from the disks (see Getting started on the Dashboard).');
    $('stopped-title').textContent = 'No array yet';
    $('create-open').hidden = !session.logged_in;
    $('stopped-text').replaceChildren(
      session.logged_in
        ? 'Choose which disks hold your files and which protect them with parity: Create array…. '
        : 'Log in to create it from the disks below. ',
      'From a shell, ',
      el('code', {}, 'paritas create --parity <disk> --data <disk> …'),
      ' does the same.',
    );
    $('stopped-table').hidden = true;
    return;
  }
  if (stopped.starting) {
    setBanner('busy', 'Starting', 'The array is starting: its disks and shares come online in a moment.');
    $('stopped-title').textContent = 'The array is starting';
    $('stopped-problems').replaceChildren();
    $('stopped-text').textContent = '';
    $('start-array').hidden = true;
    $('trust-open').hidden = true;
    return;
  }
  setBanner(
    stopped.problem ? 'crit' : 'off',
    'Stopped',
    stopped.problem ? 'The array cannot be started.' : 'The array is stopped: its disks, shares and network sharing are offline.',
  );
  $('stopped-title').textContent = 'The array is stopped';
  const notes = [];
  if (stopped.problem) notes.push(['crit', stopped.problem]);
  if (stopped.last_error) notes.push(['crit', `The last start failed, or the array stopped with an error: ${stopped.last_error}`]);
  if (stopped.held) notes.push(['warn', `Not started at boot: ${stopped.held}`]);
  if (stopped.not_found.length && !stopped.held) {
    notes.push([
      'warn',
      `${stopped.not_found.join(' and ')} not found. Put ${stopped.not_found.length === 1 ? 'it' : 'them'} back ` +
        'before starting; starting without marks it missing, emulated from parity until it is back.',
    ]);
  }
  $('stopped-problems').replaceChildren(
    ...notes.map(([tone, text]) => el('p', { className: tone === 'crit' ? 'crit-text' : 'warn-text' }, text)),
  );
  const parity = stopped.members.some((m) => m.name.startsWith('parity'));
  // More disks unavailable than parity covers: it can still be started,
  // serving the other disks.
  const lost = stopped.problem && stopped.array_uuid && stopped.spare_redundancy == null;
  $('start-array').textContent = lost ? 'Start without them…' : 'Start array';
  if (stopped.problem) {
    $('stopped-text').textContent = '';
    $('start-array').hidden = !(lost && session.logged_in);
  } else if (session.logged_in) {
    $('stopped-text').textContent = stopped.clean
      ? 'It was stopped cleanly.'
      : !parity
      ? 'It was not stopped cleanly: what was being written then may not be whole.'
      : 'It was not stopped cleanly: parity is checked over the regions being written when it starts.';
    $('start-array').hidden = false;
  } else {
    $('stopped-text').replaceChildren('Log in to start it, or run ', el('code', {}, 'paritas start'), '.');
  }
  // Out of date: marked missing, but its disk was found.
  trusting = stopped.members.filter(
    (m) => m.name.startsWith('disk') && m.state === 'missing' && m.disk && !(stopped.returning || []).includes(m.name),
  );
  $('trust-open').hidden = !(session.logged_in && stopped.problem && trusting.length);
  $('stopped-table').hidden = !stopped.members.length;
  $('stopped-members').replaceChildren(
    ...stopped.members.map((m) => {
      const found = stopped.not_found.includes(m.name);
      const back = (stopped.returning || []).includes(m.name);
      const outOfDate = m.state === 'missing' && m.disk;
      const note = back ? ' (back: brought up to date at start)' : outOfDate ? ' (out of date)' : null;
      return el(
        'tr',
        { className: found || STATES[m.state]?.tone === 'crit' ? 'row-crit' : '' },
        el('th', { scope: 'row' }, capitalise(m.name)),
        m.disk
          ? el('td', { className: 'mono' }, m.disk, note ? el('span', { className: 'muted' }, note) : null)
          : el('td', { className: 'muted' }, 'not found'),
        el('td', { className: 'num' }, human(m.bytes)),
        el('td', {}, found ? badge('missing') : badge(m.state)),
        healthCell(m),
      );
    }),
  );
}

let trusting = [];

function openTrust() {
  if (!trusting.length) return;
  const names = trusting.map((m) => capitalise(m.name)).join(' and ');
  const one = trusting.length === 1;
  $('trust-intro').textContent =
    `${names} ${one ? 'is' : 'are'} back, but out of date: ${one ? 'it' : 'they'} dropped out while ` +
    'parity could not cover it, so the array cannot start or rebuild them.';
  $('trust-consent').checked = false;
  $('trust-consent-text').textContent =
    `Accept ${names} as ${one ? 'it is' : 'they are'}, losing what was written to ${one ? 'it' : 'them'} while missing.`;
  $('trust-error').textContent = '';
  $('trust-submit').disabled = true;
  $('trust-dialog').showModal();
}

async function submitTrust(event) {
  event.preventDefault();
  $('trust-error').textContent = '';
  $('trust-submit').disabled = true;
  $('trust-submit').textContent = 'Accepting…';
  const [ok, body] = await post('/api/trust', { members: trusting.map((m) => m.name) });
  $('trust-submit').textContent = 'Accept and start';
  if (!ok) {
    $('trust-error').textContent = body.error || 'The disks could not be accepted.';
    $('trust-submit').disabled = !$('trust-consent').checked;
    return;
  }
  $('trust-dialog').close();
  showNotice('ok', `${capitalise(body.done)}.`);
}

async function startArray() {
  const stopped = lastStatus && lastStatus.stopped;
  if (!stopped) return;
  let force = false;
  const lost = stopped.problem && stopped.spare_redundancy == null;
  if (lost) {
    const gone = stopped.members
      .filter((m) => m.name.startsWith('disk') && m.state === 'missing' && !(stopped.returning || []).includes(m.name))
      .map((m) => m.name);
    const which = gone.length ? gone.join(' and ') : 'the lost disks';
    if (
      !window.confirm(
        `Start without ${which}? ` +
          (stopped.members.some((m) => m.name.startsWith('parity'))
            ? 'More disks are unavailable than parity covers: the other disks and '
            : 'There is no parity disk: the other disks and ') +
          `their files are served, but the files on ${which} cannot be read until ` +
          `${gone.length === 1 ? 'it is' : 'they are'} back. Putting ${gone.length === 1 ? 'it' : 'them'} ` +
          'back and starting again brings them up to date.',
      )
    ) {
      return;
    }
    force = true;
  } else if (stopped.not_found.length) {
    const which = stopped.not_found.join(' and ');
    if (!window.confirm(`Start without ${which}? It is marked missing and emulated from parity until it is back.`)) {
      return;
    }
    force = true;
  }
  $('start-array').disabled = true;
  $('start-array').textContent = 'Starting…';
  const [ok, body] = await post('/api/start', { force });
  $('start-array').disabled = false;
  $('start-array').textContent = lost ? 'Start without them…' : 'Start array';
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
  dashboard: { title: 'Dashboard' },
  'my-login': { title: 'My Login' },
  // The tabs of a page (see TABS) are pages of their own, under one entry
  // of the menu.
  storage: { title: 'Storage › Array' },
  'storage/assign': { title: 'Storage › Array › Assignment', menu: 'storage' },
  'storage/cache': { title: 'Storage › Array › Cache', menu: 'storage' },
  // #/storage/actions/<guide>
  'storage/actions': { title: 'Storage › Actions' },
  'storage/settings': { title: 'Storage › Settings' },
  'storage/pools': { title: 'Storage › Pools' },
  'storage/encryption': { title: 'Storage › Encryption' },
  'storage/unassigned': { title: 'Storage › Unassigned Disks' },
  shares: { title: 'Shares' },
  'shares/remote': { title: 'Shares › Remote Shares', menu: 'shares' },
  // #/files/<place>/<folder>
  files: { title: 'Tools › File Explorer' },
  transfer: { title: 'Tools › File Transfer' },
  users: { title: 'Users' },
  docker: { title: 'Docker › Overview' },
  'docker/templates': { title: 'Docker › Templates' },
  'docker/stacks': { title: 'Docker › Stacks' },
  // #/docker/stacks/<name>
  'docker/stack': { title: 'Docker › Stack', menu: 'docker/stacks' },
  'docker/containers': { title: 'Docker › Containers' },
  // #/docker/containers/<name>
  'docker/container': { title: 'Docker › Container', menu: 'docker/containers' },
  'docker/images': { title: 'Docker › Images' },
  'docker/networks': { title: 'Docker › Networks' },
  'docker/volumes': { title: 'Docker › Volumes' },
  'docker/settings': { title: 'Docker › Docker Settings' },
  vms: { title: 'VMs › Virtual Machines' },
  // #/vms/machines/<name>
  'vms/machine': { title: 'VMs › Virtual Machine', menu: 'vms' },
  'vms/templates': { title: 'VMs › Templates' },
  'vms/settings': { title: 'VMs › VM Settings' },
  'open-files': { title: 'Tools › Open Files' },
  undelete: { title: 'Tools › Deleted Files' },
  packages: { title: 'Tools › Packages' },
  mirror: { title: 'Tools › Mirror Backup' },
  console: { title: 'Tools › Console' },
  settings: { title: 'Settings' },
  'settings/system': { title: 'Settings › System' },
  'settings/network': { title: 'Settings › Network' },
  'settings/remote': { title: 'Settings › Remote Access' },
  'settings/ups': { title: 'Settings › UPS' },
  'settings/boot': { title: 'Settings › Boot Disk' },
  'settings/notifications': { title: 'Settings › Notification Delivery' },
  'settings/update': { title: 'Settings › Update' },
  'settings/logs': { title: 'Settings › Logs' },
  'settings/diagnostics': { title: 'Settings › Diagnostics' },
  hardware: { title: 'Tools › Hardware' },
  'hardware/pci': { title: 'Tools › Hardware › PCI Devices', menu: 'hardware' },
  'hardware/usb': { title: 'Tools › Hardware › USB Devices', menu: 'hardware' },
  'hardware/sas': { title: 'Tools › Hardware › SAS Cards', menu: 'hardware' },
  'hardware/kernel': { title: 'Tools › Hardware › Kernel Log', menu: 'hardware' },
  notifications: { title: 'Notifications' },
  // A member's disk, under Storage: #/disk/<member>.
  disk: { title: 'Disk', menu: 'storage' },
};

// Pages that share an entry of the menu, as tabs at their top: each its
// address, its name, and the mark beside it if it has one.
const TABS = {
  array: [
    ['storage', 'Status', 'array'],
    ['storage/assign', 'Assignment'],
    ['storage/cache', 'Cache', 'cache'],
  ],
  shares: [
    ['shares', 'On This Server'],
    ['shares/remote', 'Remote Shares'],
  ],
  hardware: [
    ['hardware', 'Overview'],
    ['hardware/pci', 'PCI Devices'],
    ['hardware/usb', 'USB Devices'],
    ['hardware/sas', 'SAS Cards'],
    ['hardware/kernel', 'Kernel Log'],
  ],
};

for (const strip of document.querySelectorAll('.page-tabs')) {
  const here = strip.closest('.page').dataset.page;
  strip.replaceChildren(
    ...TABS[strip.dataset.tabs].map(([to, name, mark]) => {
      const badge = mark ? el('span', { className: 'mark', hidden: true }) : null;
      if (badge) badge.dataset.mark = mark;
      const link = el('a', { href: `#/${to}` }, name, badge);
      if (to === here) link.setAttribute('aria-current', 'page');
      return link;
    }),
  );
}

// ----- Side menu -----

const NARROW = window.matchMedia('(max-width: 760px)');

function stored(key, fallback) {
  try {
    const v = JSON.parse(localStorage.getItem(`paritas.${key}`));
    return v ?? fallback;
  } catch {
    return fallback;
  }
}

function store(key, value) {
  try {
    localStorage.setItem(`paritas.${key}`, JSON.stringify(value));
  } catch {
    // Private browsing: the menu forgets, which is fine.
  }
}

let sideCollapsed = stored('side.collapsed', false);
const openGroups = stored('side.groups', { storage: true });

function applySide() {
  const collapsed = sideCollapsed && !NARROW.matches;
  $('side').classList.toggle('collapsed', collapsed);
  $('side-toggle').setAttribute('aria-expanded', String(!collapsed));
  $('side-toggle').setAttribute('aria-label', collapsed ? 'Expand the menu' : 'Collapse the menu');
  $('side-toggle').title = collapsed ? 'Expand the menu' : 'Collapse the menu';
  for (const g of document.querySelectorAll('#menu .group')) {
    const open = Boolean(openGroups[g.dataset.group]) || $('side-search').value.trim() !== '';
    g.querySelector('.group-button').setAttribute('aria-expanded', String(open));
  }
}

function openSide() {
  $('side').classList.add('open');
  $('side-backdrop').hidden = false;
  $('side-open').setAttribute('aria-expanded', 'true');
  $('side').querySelector('#menu a, #menu button').focus();
}

function closeSide() {
  if (!$('side').classList.contains('open')) return;
  $('side').classList.remove('open');
  $('side-backdrop').hidden = true;
  $('side-open').setAttribute('aria-expanded', 'false');
}

// The menu entry of the page shown, and its group, are marked; the group
// opens.
function markMenu() {
  const active = (PAGES[route] && PAGES[route].menu) || route;
  for (const link of document.querySelectorAll('#menu a')) {
    if (link.dataset.route === active) link.setAttribute('aria-current', 'page');
    else link.removeAttribute('aria-current');
  }
  for (const g of document.querySelectorAll('#menu .group')) {
    const here = active === g.dataset.group || active.startsWith(`${g.dataset.group}/`) || g.querySelector('[aria-current]') !== null;
    g.classList.toggle('current', here);
    if (here && !openGroups[g.dataset.group]) {
      openGroups[g.dataset.group] = true;
      store('side.groups', openGroups);
    }
  }
  applySide();
}

// A number or word beside a menu entry ("42%", "3"); empty hides it.
function setMark(id, text, tone) {
  const mark = $(`mark-${id}`);
  mark.textContent = text;
  mark.className = `mark ${tone || ''}`.trim();
  mark.hidden = !text;
  for (const tab of document.querySelectorAll(`.page-tabs [data-mark="${id}"]`)) {
    tab.textContent = text;
    tab.className = mark.className;
    tab.hidden = !text;
  }
  for (const g of document.querySelectorAll('#menu .group')) {
    // The gravest of its entries' marks, for while the group is closed.
    const marks = [...g.querySelectorAll('.sub-menu .mark')].filter((m) => !m.hidden);
    const loud = ['crit', 'warn', 'busy'].map((t) => marks.find((m) => m.classList.contains(t))).find(Boolean);
    const dot = g.querySelector('.mark.dot');
    dot.hidden = !loud;
    dot.textContent = loud ? loud.textContent : '';
    dot.className = `mark dot ${loud ? loud.className.replace(/\bmark\b/, '').trim() : ''}`.trim();
  }
}

// What is being done with the array's disks, in a word.
function busyWord(s) {
  const is = (state) => s.members.some((m) => m.state === state);
  if (is('rebuilding')) return 'Rebuilding';
  if (is('foldingin')) return 'Adding';
  if (is('foldingout') || is('missingfoldingout')) return 'Removing';
  return 'Working';
}

function markArray(body) {
  if (!body.running) {
    const exists = body.stopped && body.stopped.array_uuid;
    setMark('array', exists ? 'Stopped' : '', 'warn');
    setMark('check', '', '');
    return;
  }
  // The page's own verdict, in a word.
  const [worst, [tone, title]] = arraysOf(body.status)
    .map((a) => [a, health(a)])
    .reduce((w, one) => ((TONE_RANK[one[1][0]] ?? 0) > (TONE_RANK[w[1][0]] ?? 0) ? one : w));
  // Protected, but a disk needs looking at: not degraded.
  const warned = /^Protected/.test(title) ? 'Attention' : title.split(':')[0];
  const word = { crit: 'At risk', warn: warned, busy: busyWord(worst) }[tone] || '';
  setMark('array', word, tone);
  const checks = arraysOf(body.status).map((a) => a.parity_check || {});
  const check = checks.find((c) => c.running) || checks[0];
  const run = check.running;
  if (!run) setMark('check', '', '');
  else if (run.paused) setMark('check', 'Paused', 'warn');
  else setMark('check', `${Math.floor(run.total ? (100 * run.position) / run.total : 100)}%`, 'busy');
  $('mark-check').title = run ? checkTime(check) : '';
}

// "2 h 10 min", "45 min", "under a minute".
function span(secs) {
  if (secs >= 86400) {
    const hours = Math.round(secs / 3600);
    return `${Math.floor(hours / 24)} d ${hours % 24} h`;
  }
  if (secs >= 3600) {
    const minutes = Math.round(secs / 60);
    return `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
  }
  if (secs >= 60) return `${Math.round(secs / 60)} min`;
  return 'under a minute';
}

// "about 2 h 10 min left, done around 23:40".
function timeLeft(secs) {
  const end = new Date(Date.now() + secs * 1000);
  const sameDay = end.toDateString() === new Date().toDateString();
  const at = end.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  const day = sameDay ? '' : `${end.toLocaleDateString([], { weekday: 'short' })} `;
  return `About ${span(secs)} left, done around ${day}${at}`;
}

// When a check in progress will be done, or why that cannot be told.
function checkTime(c) {
  const run = c.running;
  if (!run) return '';
  if (run.paused) return 'Paused: no estimate until it goes on';
  if (c.waiting && c.seconds_left == null) return 'Waiting: no estimate until it goes on';
  if (c.seconds_left == null) return 'Estimating the time left…';
  return timeLeft(c.seconds_left);
}

// How fast a member's rebuild or fold goes and how long it has left, in
// words, or ''.
function opTime(m) {
  if (m.checkpoint == null || !m.bytes || m.set_aside) return '';
  if (m.seconds_left == null) return 'Estimating the time left…';
  return `${human(m.per_second)}/s · ${timeLeft(m.seconds_left)}`;
}

// Finding a page: entries whose name or keywords match stay; Enter opens
// the first.
function filterMenu() {
  const words = $('side-search').value.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const matches = (a) => {
    const text = `${a.textContent} ${a.dataset.keywords || ''}`.toLowerCase();
    return words.every((w) => text.includes(w));
  };
  for (const li of document.querySelectorAll('#menu > li')) {
    if (li.classList.contains('group')) {
      const groupName = li.querySelector('.group-button').textContent.toLowerCase();
      let any = false;
      for (const sub of li.querySelectorAll('.sub-menu li')) {
        const hit = !words.length || matches(sub.querySelector('a')) || words.every((w) => groupName.includes(w));
        sub.classList.toggle('filtered-out', !hit);
        any ||= hit;
      }
      li.classList.toggle('filtered-out', !any);
    } else {
      li.classList.toggle('filtered-out', words.length > 0 && !matches(li.querySelector('a')));
    }
  }
  applySide();
  findSettings(words);
}

// Pages whose settings are searched, and the settings on them: each
// field's label and each panel's heading, read from the page itself.
const SEARCHED_PAGES = ['storage', 'storage/assign', 'storage/cache', 'storage/settings', 'storage/unassigned', 'shares', 'users', 'settings/notifications', 'settings/system', 'settings/network', 'settings/remote', 'settings/ups', 'settings/boot'];

function settingsIndex() {
  const found = [];
  // The tabs themselves, and the guides.
  for (const [to, name] of Object.values(TABS).flat()) {
    const page = document.querySelector(`.page[data-page="${to}"]`);
    found.push({ name, where: PAGES[to].menu ? PAGES[to].title.split(' › ').slice(0, -1).join(' › ') : PAGES[to].title, route: to, node: page, target: page });
  }
  for (const [to, name] of window.paritasActions?.names() || []) found.push({ name, where: 'Storage › Actions', route: to, node: document.body, target: null });
  for (const route of SEARCHED_PAGES) {
    const page = document.querySelector(`.page[data-page="${route}"]`);
    if (!page) continue;
    // Named as the menu names it: "Settings › System".
    const link = document.querySelector(`#menu a[data-route="${route}"]`);
    const group = link && link.closest('.group');
    const title = link ? link.querySelector('.side-text').textContent.trim() : route;
    const where = !link || PAGES[route].menu ? PAGES[route].title : group ? `${group.querySelector('.group-button .side-text').textContent.trim()} › ${title}` : title;
    for (const node of page.querySelectorAll('label[for], .field-label, section.panel h2, h3.subhead')) {
      const name = node.textContent.replace(/\s+/g, ' ').trim();
      if (!name || name.length > 60) continue;
      const target = node.htmlFor ? $(node.htmlFor) : node.closest('section') || node;
      found.push({ name, where, route, node, target });
    }
  }
  return found;
}

function findSettings(words) {
  const list = $('side-results');
  if (!words.length) {
    list.hidden = true;
    list.replaceChildren();
    return;
  }
  const seen = new Set();
  const hits = settingsIndex()
    .filter((s) => {
      const text = `${s.name} ${s.where}`.toLowerCase();
      return words.every((w) => text.includes(w)) && words.some((w) => s.name.toLowerCase().includes(w));
    })
    .filter((s) => {
      const key = `${s.route} ${s.name}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    })
    .slice(0, 6);
  list.hidden = !hits.length;
  list.replaceChildren(
    ...hits.map((hit) => {
      const button = el('button', { type: 'button' }, el('span', {}, hit.name), el('small', {}, hit.where));
      button.addEventListener('click', () => openSetting(hit));
      return el('li', {}, button);
    }),
  );
  lastSettingHits = hits;
}

let lastSettingHits = [];

// Opens the page a setting is on, then shows it.
function openSetting(hit) {
  $('side-search').value = '';
  filterMenu();
  location.hash = `#/${hit.route}`;
  setTimeout(() => {
    const target = hit.target;
    if (!target || !target.isConnected) return;
    target.scrollIntoView({ block: 'center', behavior: 'smooth' });
    const shown = target.closest('.field-grid > div') || target;
    shown.classList.remove('found');
    void shown.offsetWidth;
    shown.classList.add('found');
    if (target.matches('input, select, textarea') && !target.disabled) target.focus({ preventScroll: true });
  }, 80);
  if (NARROW.matches) closeSide();
}

$('side-toggle').addEventListener('click', () => {
  sideCollapsed = !sideCollapsed;
  store('side.collapsed', sideCollapsed);
  applySide();
});
$('side-open').addEventListener('click', openSide);
$('side-backdrop').addEventListener('click', closeSide);
NARROW.addEventListener('change', () => {
  closeSide();
  applySide();
});
for (const button of document.querySelectorAll('#menu .group-button')) {
  button.addEventListener('click', () => {
    const id = button.closest('.group').dataset.group;
    if ($('side').classList.contains('collapsed')) {
      // In the rail, a group opens the menu at it.
      sideCollapsed = false;
      store('side.collapsed', false);
      openGroups[id] = true;
    } else {
      openGroups[id] = !openGroups[id];
    }
    store('side.groups', openGroups);
    applySide();
  });
}
$('side-search').addEventListener('input', filterMenu);
$('side-search').addEventListener('keydown', (event) => {
  if (event.key === 'Enter') {
    const first = [...document.querySelectorAll('#menu a')].find((a) => !a.closest('.filtered-out'));
    if (!first && lastSettingHits.length) {
      event.preventDefault();
      openSetting(lastSettingHits[0]);
    } else if (first) {
      event.preventDefault();
      $('side-search').value = '';
      filterMenu();
      location.hash = first.getAttribute('href');
    }
  } else if (event.key === 'Escape') {
    $('side-search').value = '';
    filterMenu();
  }
});

// Addresses of earlier versions, still followed.
const OLD_ROUTES = { main: 'storage', 'storage/check': 'storage/settings', 'storage/spindown': 'storage/settings' };

let route = 'dashboard';
let routeArg = null;
// The part of the address after the page's own: a stack's or container's
// name on their pages.
let pageArg = null;

// The page an address such as #/disk/disk1 is of, and what follows it.
function routeOf(hash) {
  const wanted = hash.replace(/^#\/?/, '').replace(/\/+$/, '');
  let page = wanted;
  let arg = null;
  if (wanted.startsWith('disk/')) {
    page = 'disk';
    arg = decodeURIComponent(wanted.slice(5));
  }
  if (wanted.startsWith('files/')) {
    page = 'files';
    arg = wanted.slice(6);
  }
  for (const [prefix, detail] of [['storage/actions/', 'storage/actions'], ['docker/stacks/', 'docker/stack'], ['docker/containers/', 'docker/container'], ['vms/machines/', 'vms/machine'], ['console/', 'console']]) {
    if (wanted.startsWith(prefix)) {
      page = detail;
      arg = decodeURIComponent(wanted.slice(prefix.length));
    }
  }
  return [page, arg];
}

function showRoute() {
  const [page, arg] = routeOf(location.hash);
  if (OLD_ROUTES[page]) {
    location.replace(`#/${OLD_ROUTES[page]}`);
    return;
  }
  route = PAGES[page] ? page : 'dashboard';
  if (window.paritasPeople && !window.paritasPeople.mayOpen(route)) {
    location.replace(`#/${window.paritasPeople.home()}`);
    return;
  }
  closeBell();
  closeSide();
  const changedDisk = route === 'disk' && arg !== routeArg;
  routeArg = route === 'disk' ? arg : null;
  pageArg = arg;
  for (const p of document.querySelectorAll('.page')) p.hidden = p.dataset.page !== route;
  markMenu();
  if (route === 'notifications') $('bell').setAttribute('aria-current', 'page');
  else $('bell').removeAttribute('aria-current');
  document.title = route === 'dashboard' ? 'Paritas' : `${PAGES[route].title} · Paritas`;
  if (route === 'dashboard' || route === 'settings') {
    renderDashboard();
    refreshDashboard(true);
  }
  renderLocks();
  if (route === 'settings/system') refreshSystem(true);
  if (route === 'storage') refreshStartup();
  if (route === 'settings/boot') refreshStick();
  if (route === 'settings/update') refreshUpdate(true);
  if (route === 'settings/logs') refreshLogs();
  if (route === 'storage/settings') renderSpin(true);
  refreshUnassigned(route === 'storage/unassigned');
  if (route === 'settings/notifications') loadNotify(false);
  if (route === 'notifications') refreshNotes(true);
  if (route === 'files' && window.paritasFiles) window.paritasFiles.show(arg);
  if (isDockerPage() && window.paritasDocker) window.paritasDocker.show();
  if (window.paritasCache) window.paritasCache.render(route === 'storage/cache');
  if (window.paritasEmpty) window.paritasEmpty.render(route === 'disk');
  if (window.paritasFsCheck) window.paritasFsCheck.render(route === 'disk');
  if (window.paritasGrow) window.paritasGrow.render(route === 'disk');
  if (window.paritasHardware) window.paritasHardware.show(route);
  if (window.paritasAssign) window.paritasAssign.show(route);
  if (window.paritasActions) window.paritasActions.show();
  if (window.paritasVms) window.paritasVms.show();
  if (window.paritasPackages) window.paritasPackages.show();
  if (window.paritasNetwork) window.paritasNetwork.show();
  if (window.paritasDrives) window.paritasDrives.show();
  if (window.paritasOpenFiles) window.paritasOpenFiles.show();
  if (window.paritasDoubles) window.paritasDoubles.show();
  if (window.paritasUndelete) window.paritasUndelete.show();
  if (window.paritasArrays) window.paritasArrays.show();
  if (window.paritasRemotes) window.paritasRemotes.show();
  if (window.paritasPools) window.paritasPools.show();
  if (window.paritasEncryption) window.paritasEncryption.show();
  if (window.paritasWifi) window.paritasWifi.show();
  if (window.paritasRemote) window.paritasRemote.show();
  if (window.paritasMirror) window.paritasMirror.show();
  if (window.paritasUps) window.paritasUps.show();
  if (window.paritasCertificate) window.paritasCertificate.show();
  if (window.paritasSas) window.paritasSas.show();
  if (window.paritasSums) window.paritasSums.show();
  if (window.paritasHistory) window.paritasHistory.show();
  if (window.paritasTransfer) window.paritasTransfer.show();
  if (window.paritasConsole) window.paritasConsole.show();
  if (route === 'disk') {
    if (changedDisk) {
      lastDisk = null;
      lastDiskKey = '';
      $('disk-panel').hidden = true;
      $('disk-error').hidden = true;
      $('disk-title').textContent = capitalise(arg.replace(/^disk(\d)/i, 'disk $1').replace(/^parity/i, 'parity '));
    }
    refreshDisk(true);
  }
}

function isDockerPage() {
  return route === 'docker' || route.startsWith('docker/');
}

// Pages that need a login say so until one exists.
function renderLocks() {
  for (const lock of document.querySelectorAll('[data-locked]')) lock.hidden = session.logged_in;
  if (window.paritasHardware) window.paritasHardware.show(route);
  if (window.paritasAssign) window.paritasAssign.show(route);
  if (!session.logged_in) {
    $('notify-form').hidden = true;
    $('update-page').hidden = true;
    $('logs-page').hidden = true;
    $('disk-panel').hidden = true;
    $('notes-panel').hidden = true;
    $('notes-actions').hidden = true;
    $('bell').hidden = true;
    closeBell();
    setMark('notes', '', '');
    setMark('unassigned', '', '');
    setMark('users', '', '');
    window.paritasFiles?.clear();
    window.paritasDocker?.clear();
    window.paritasVms?.clear();
    window.paritasPackages?.clear();
    window.paritasNetwork?.clear();
    window.paritasRemote?.clear();
    window.paritasMirror?.clear();
    window.paritasUps?.clear();
    window.paritasCertificate?.clear();
    window.paritasSas?.clear();
    window.paritasSums?.clear();
    window.paritasHistory?.clear();
    window.paritasTransfer?.clear();
    window.paritasConsole?.clear();
    $('dash-notes').replaceChildren();
    $('dash-notes-locked').hidden = false;
    $('dash-notes-all').hidden = true;
    $('dash-clock').hidden = true;
    $('dash-restore').hidden = true;
    dashNotify = null;
    dashSystem = null;
    dashStick = null;
  }
}

// The setup code, handed on by the page of the server's own Wi-Fi network
// (hotspot.html): it is taken out of the address at once.
const handedCode = /^#setup=([A-Za-z0-9-]{4,40})$/.exec(location.hash);
if (handedCode) {
  $('setup-code').value = handedCode[1];
  history.replaceState(null, '', location.pathname);
}

window.addEventListener('hashchange', () => {
  // A message about the last page's action does not belong on the next.
  $('notice').hidden = true;
  showRoute();
  window.scrollTo(0, 0);
});

// The array's health as [tone, title, detail]: the server's summary (the
// same words `paritas status` prints), with where to act on this page.
function health(s) {
  if (s.summary && s.summary.title) {
    let detail = s.summary.detail;
    const missing = s.members.find((m) => m.state.startsWith('missing'));
    if (missing) {
      const where = session.logged_in
        ? 'under Storage › Actions'
        : `from a shell: paritas replace ${cliName(missing.name)} <new disk>`;
      detail = detail.replace(/Replace (it|them), or put/, (_, it) => `Replace ${it} ${where}, or put`);
    }
    return [s.summary.tone, s.summary.title, detail];
  }
  return healthHere(s);
}

// For a server too old to send a summary.
function healthHere(s) {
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
          ? 'Replace it under Storage › Actions.'
          : `Replace with: paritas replace ${first} <new disk>`),
    ];
  }
  if (rebuilding.length) return ['busy', `Rebuilding: can survive ${failures}`, until];
  return ['ok', `Protected: can survive ${failures}`, ''];
}

// Adds disks whose health needs attention to the banner.
function withDiskHealth([tone, title, detail], members, summarised) {
  // The server's summary already names them.
  if (summarised) return [tone, title, detail];
  const sick = members.filter((m) => m.health && ['warning', 'failing'].includes(m.health.state));
  if (!sick.length) return [tone, title, detail];
  const failing = sick.some((m) => m.health.state === 'failing');
  const wanted = failing ? 'crit' : 'warn';
  const note = sick
    .map((m) => `${capitalise(m.name)} ${m.health.state === 'failing' ? 'is failing' : 'needs attention'}: ${m.health.problems[0]}.`)
    .join(' ');
  return [(TONE_RANK[tone] ?? 0) >= TONE_RANK[wanted] ? tone : wanted, title, `${detail} ${note}`.trim()];
}

// ----- Parity check -----

function when(t) {
  return new Date(t * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
}

function took(seconds) {
  if (seconds >= 3600) return `${Math.floor(seconds / 3600)} h ${Math.floor((seconds % 3600) / 60)} min`;
  if (seconds >= 60) return `${Math.floor(seconds / 60)} min`;
  return `${seconds} s`;
}

const CHECK_OUTCOME = { finished: 'Finished', cancelled: 'Cancelled', failed: 'Failed' };

function renderCheck(c, parity) {
  const run = c.running;
  const button = (label, action, cls = 'secondary') => {
    const b = el('button', { type: 'button', className: `button ${cls}` }, label);
    b.dataset.checkAction = action;
    return b;
  };
  const actions = [];
  if (session.logged_in) {
    if (run) {
      if (c.out_of_hours && !run.paused) actions.push(button('Go On Now', 'resume'));
      actions.push(run.paused ? button('Resume', 'resume', 'primary') : button('Pause', 'pause'));
      actions.push(button('Cancel', 'cancel', 'danger-outline'));
    } else if (parity) {
      actions.push(button('Check parity', 'start', 'primary'));
    }
  }
  $('check-actions').replaceChildren(...actions);

  if (run) {
    const pct = run.total ? (100 * run.position) / run.total : 100;
    const rate = run.millis ? `${human((run.position * 1000) / run.millis)}/s` : '';
    const bar = el('progress', { max: 100, value: pct });
    bar.setAttribute('aria-label', 'Parity check progress');
    const state = run.paused
      ? 'Paused'
      : c.waiting
        ? `Waiting${c.out_of_hours ? ' ' : ': '}${c.waiting_for || 'a rebuild is running'}`
        : c.slowed
          ? 'Checking, slowed while the shares are busy'
          : 'Checking';
    $('check-summary').textContent =
      `${state} · started ${when(run.started)}${run.scheduled ? ' by the schedule' : ''} · ` +
      (run.policy === 'report' ? 'reporting only' : run.policy === 'rewrite' ? 'rewriting parity' : 'repairing');
    $('check-progress').replaceChildren(
      el('div', { className: 'bar' }, bar, el('span', {}, `${pct.toFixed(1)}% of ${human(run.total)}${rate ? ` · ${rate}` : ''}`)),
      el('p', { className: 'check-eta' }, checkTime(c)),
      el(
        'p',
        { className: run.found.mismatched ? 'crit-text' : 'note' },
        run.found.mismatched
          ? `${run.found.mismatched} mismatched byte(s) so far.`
          : 'No mismatches so far. The shares stay available while it runs.',
      ),
    );
    $('check-progress').hidden = false;
  } else {
    $('check-progress').hidden = true;
    const last = (c.history || [])[0];
    $('check-summary').textContent = !parity
      ? 'There is no parity disk, so there is nothing to check.'
      : last
      ? `Last check: ${CHECK_OUTCOME[last.outcome].toLowerCase()} ${when(last.ended)}, ` +
        `${last.found.mismatched ? `${last.found.mismatched} mismatched byte(s)` : 'no errors'}.`
      : 'Parity has not been checked yet. A check reads every disk and compares parity with the data; ' +
        'the shares stay available meanwhile.';
  }

  const history = c.history || [];
  $('check-history-wrap').hidden = !history.length;
  $('check-history').replaceChildren(
    ...history.flatMap((r) => [
      el(
        'tr',
        { className: r.found.mismatched || r.outcome === 'failed' ? 'row-crit' : '' },
        el('td', {}, when(r.ended)),
        el('td', {}, r.scheduled ? 'Schedule' : 'Someone'),
        el('td', {}, CHECK_OUTCOME[r.outcome] + (r.error ? `: ${r.error}` : '')),
        el('td', { className: 'num' }, String(r.found.mismatched)),
        el('td', { className: 'num' }, took(r.seconds)),
      ),
      ...(r.found.mismatched ? [el('tr', { className: 'check-files' }, el('td', { colSpan: 5 }, filesAt(r)))] : []),
    ]),
  );

  const schedule = c.every_days
    ? `Parity is checked every ${c.every_days} days${c.hours ? `, from ${c.hours.from} to ${c.hours.to} only` : ''}${!parity ? ', once there is a parity disk' : c.next_due ? `; the next check starts around ${when(c.next_due)}` : ''}.`
    : 'No checks are scheduled.';
  const change = session.logged_in ? el('button', { type: 'button', className: 'button small', id: 'check-every' }, 'Change…') : null;
  $('check-schedule').replaceChildren(schedule, change || '');
}

// The files where a check found mismatches.
function filesAt(r) {
  const f = r.files;
  if (!f) return el('p', { className: 'muted' }, r.found.places ? 'Looking up the files there…' : 'Which files lie there was not kept.');
  const list = (sure, words) => {
    const of = f.files.filter((x) => x.sure === sure);
    return of.length ? [el('p', {}, words), el('ul', {}, ...of.map((x) => el('li', { className: 'mono' }, x.path)))] : [];
  };
  return el(
    'div',
    {},
    ...list(true, 'Damaged:'),
    ...list(false, 'One of these may be damaged, or parity alone is wrong:'),
    f.files.length ? el('p', { className: 'muted' }, `Compare them with a backup.${f.more ? ' There are more places than were kept.' : ''}`) : null,
    !f.files.length && !(f.unknown || []).length ? el('p', { className: 'muted' }, 'No file uses those places: free space, the filesystem’s own, or parity alone.') : null,
    ...(f.unknown || []).map((u) => el('p', { className: 'muted' }, `Not known on ${u}.`)),
  );
}

async function checkAction(action) {
  if (action === 'start') {
    $('check-error').textContent = '';
    $('check-form').querySelector('input[value="report"]').checked = true;
    showCheckMeans();
    $('check-dialog').showModal();
    return;
  }
  if (action === 'schedule') {
    const days = String(lastStatus?.status?.parity_check?.every_days ?? 30);
    const select = $('schedule-days');
    if (![...select.options].some((o) => o.value === days)) {
      select.append(el('option', { value: days }, `${days} days`));
    }
    select.value = days;
    const hours = lastStatus?.status?.parity_check?.hours;
    $('schedule-when').value = hours ? 'hours' : 'any';
    $('schedule-from').value = hours ? hours.from : '01:00';
    $('schedule-to').value = hours ? hours.to : '06:00';
    showScheduleHours();
    $('schedule-error').textContent = '';
    $('schedule-dialog').showModal();
    return;
  }
  if (action === 'cancel' && !window.confirm('Cancel the parity check? What it found so far is kept in the history.')) {
    return;
  }
  const [ok, reply] = await post('/api/check', { action, ...toArray() });
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? reply.done : reply.error || 'The parity check request failed.'));
  refresh();
}

// Which of the two ways to change something is right depends on what went wrong,
// which only the person knows.
const CHECK_MEANS = {
  report: '',
  repair: 'For a disk that gives wrong data. Not after a power cut or a crash: parity may then be what is out of date, and files just written would get their old contents back.',
  rewrite: 'For parity that is out of date, such as after a power cut or a crash. Not if a disk gives wrong data: parity would then agree with the damage, and could not repair it any more.',
};
function showCheckMeans() {
  $('check-means').textContent = CHECK_MEANS[$('check-form').querySelector('input[name="check-policy"]:checked').value];
}
for (const choice of document.querySelectorAll('input[name="check-policy"]')) choice.addEventListener('change', showCheckMeans);

async function submitCheck(event) {
  event.preventDefault();
  const policy = $('check-form').querySelector('input[name="check-policy"]:checked').value;
  $('check-submit').disabled = true;
  const [ok, reply] = await post('/api/check', { action: 'start', policy, ...toArray() });
  $('check-submit').disabled = false;
  if (!ok) {
    $('check-error').textContent = capitalise(reply.error || 'The check could not be started.');
    return;
  }
  $('check-dialog').close();
  showNotice('ok', `${capitalise(reply.done)}.`);
  refresh();
}

// The hours are asked for only where they count.
function showScheduleHours() {
  const never = $('schedule-days').value === '0';
  $('schedule-when').disabled = never;
  for (const node of document.querySelectorAll('[data-schedule-hours]')) node.hidden = never || $('schedule-when').value !== 'hours';
}

async function submitSchedule(event) {
  event.preventDefault();
  const every_days = Number.parseInt($('schedule-days').value, 10);
  const hours = $('schedule-when').value === 'hours' ? `${$('schedule-from').value}-${$('schedule-to').value}` : 'any';
  const [ok, reply] = await post('/api/check', { action: 'schedule', every_days, hours });
  if (!ok) {
    $('schedule-error').textContent = capitalise(reply.error || 'The schedule could not be saved.');
    return;
  }
  $('schedule-dialog').close();
  showNotice('ok', `${capitalise(reply.done)}.`);
  refresh();
}

let lastStatus = null;
let lastRendered = '';

// ----- Several arrays: the one shown, and all of them -----

// Which one the Storage pages show, by its UUID: the first, until another is
// chosen.
let arrayChosen = stored('array', '');

// Each array's own status, the first one first.
function arraysOf(s) {
  return s ? [s, ...(s.beside || [])] : [];
}

function shownArray() {
  const all = arraysOf(lastStatus && lastStatus.running ? lastStatus.status : null);
  return all.find((a) => a.array_uuid === arrayChosen) || all[0] || null;
}

// For a request about it: which array is meant, where there are several.
function toArray(a = shownArray()) {
  return lastStatus?.status?.beside?.length && a ? { array: a.array_uuid } : {};
}

// The disks of them all, as one: what is asked of a disk goes by its name,
// which no two have. What can fail is what can in the one that is worst off.
function everyArray(s) {
  if (!s || !s.beside || !s.beside.length) return s;
  const all = arraysOf(s);
  const joined = (key) => all.flatMap((a) => a[key] || []);
  const spare = all.map((a) => a.spare_redundancy);
  return {
    ...s,
    members: joined('members'),
    devices: joined('devices'),
    rebuilding: joined('rebuilding'),
    growing: joined('growing'),
    room: joined('room'),
    changing: all.map((a) => a.changing).find(Boolean) || null,
    emptying: all.map((a) => a.emptying).find(Boolean) || null,
    parity_in_doubt: all.reduce((sum, a) => sum + (a.parity_in_doubt || 0), 0),
    spare_redundancy: spare.some((r) => r === null || r === undefined) ? null : Math.min(...spare),
  };
}

// All the disks in use now; null while nothing runs.
function disksNow() {
  return lastStatus && lastStatus.running ? everyArray(lastStatus.status) : null;
}

const TONE_RANK = { ok: 0, busy: 1, warn: 2, crit: 3 };

// The choice between them, on each page about one array.
function drawArrayChoice() {
  const all = arraysOf(lastStatus && lastStatus.running ? lastStatus.status : null);
  const shown = shownArray();
  for (const place of document.querySelectorAll('[data-array-choice]')) {
    place.hidden = all.length < 2;
    place.replaceChildren(
      ...(all.length < 2
        ? []
        : all.map((a) => {
            const [tone, title] = health(a);
            const button = el('button', { type: 'button' }, a.name || 'Main');
            button.dataset.array = a.array_uuid;
            button.setAttribute('aria-pressed', String(a === shown));
            if (tone !== 'ok') button.append(' ', el('span', { className: `mark ${tone}` }, title.split(':')[0]));
            return button;
          })),
    );
  }
}

document.addEventListener('click', (event) => {
  const button = event.target.closest('[data-array-choice] [data-array]');
  if (!button) return;
  arrayChosen = button.dataset.array;
  store('array', arrayChosen);
  lastRendered = '';
  render(lastStatus);
  // The buttons are new: the one pressed has the focus again.
  document.querySelector(`.page:not([hidden]) [data-array="${CSS.escape(arrayChosen)}"]`)?.focus();
});

// How many disks can fail, in a word and a few.
function protection(spare, parity) {
  if (!parity) return ['None', 'there is no parity disk'];
  if (spare === null || spare === undefined) return ['Lost', 'data is unrecoverable'];
  return [plural(spare, 'disk', 'disks'), 'can fail without data loss'];
}

function render(body) {
  document.body.classList.remove('stale');
  lastStatus = body;
  // Its own check for a change: a choice on it is kept until one.
  if (window.paritasAssign) window.paritasAssign.show(route);
  if (window.paritasActions) window.paritasActions.show();
  if (window.paritasDrives) window.paritasDrives.render();
  if (window.paritasArrays) window.paritasArrays.render();
  // Re-render only on change, so that buttons are not replaced under the
  // pointer.
  const key = JSON.stringify([body, session.logged_in]);
  if (key === lastRendered) return;
  lastRendered = key;
  renderAccount();
  renderSpin(false);
  if (window.paritasCache) window.paritasCache.render(false);
  if (window.paritasEmpty) window.paritasEmpty.render(false);
  if (window.paritasFsCheck) window.paritasFsCheck.render(route === 'disk');
  if (window.paritasGrow) window.paritasGrow.render(route === 'disk');
  $('check-panel').hidden = !body.running;
  $('check-stopped').hidden = Boolean(body.running);
  markArray(body);
  drawArrayChoice();
  if (!body.running) {
    $('array').hidden = true;
    $('stopped').hidden = false;
    renderStopped(body.stopped || null);
    renderDashboard();
    return;
  }
  const s = shownArray();
  $('stopped').hidden = true;
  $('array').hidden = false;
  setMeta(
    `Array ${s.array_uuid} · generation ${s.generation} · ` +
      plural(s.dirty_regions, 'dirty region', 'dirty regions'),
  );
  setBanner(...withDiskHealth(health(s), s.members, Boolean(s.summary && s.summary.title)));

  const parity = s.members.filter((m) => m.name.startsWith('parity'));
  const data = s.members.filter((m) => !m.name.startsWith('parity'));
  const devices = new Map(s.devices.map((d) => [d.name, d]));
  $('parity').replaceChildren(
    ...(parity.length
      ? parity.map((m) => memberRow(m))
      : [el('tr', {}, el('td', { colSpan: 6, className: 'muted' }, 'None yet: add one under ', el('a', { href: '#/storage/actions/parity' }, 'Storage › Actions'), '.'))]),
  );
  $('data').replaceChildren(...data.map((m) => memberRow(m, devices.get(m.name) || null)));

  renderCheck(s.parity_check || {}, parity.length > 0);

  const capacity = s.devices.reduce((sum, d) => sum + d.bytes, 0);
  const emulated = s.devices.filter((d) => d.emulated).length;
  const mounted = s.devices.filter((d) => d.space);
  const free = mounted.reduce((sum, d) => sum + d.space.free, 0);
  $('t-capacity').textContent = human(capacity);
  $('t-capacity-note').textContent = mounted.length
    ? `${human(free)} free on ${plural(mounted.length, 'mounted disk', 'mounted disks')}`
    : `across ${plural(s.devices.length, 'array device', 'array devices')}`;

  const r = s.spare_redundancy;
  [$('t-protection').textContent, $('t-protection-note').textContent] = protection(r, parity.length > 0);

  const missing = s.members.filter((m) => STATES[m.state]?.tone === 'crit').length;
  $('t-disks').textContent = `${data.length} + ${parity.length}`;
  $('t-disks-note').textContent = missing
    ? `data + parity · ${missing} missing${emulated && r !== null && r !== undefined ? `, ${emulated} emulated` : ''}`
    : 'data + parity';

  const errors = s.members.reduce((sum, m) => sum + m.read_errors, 0);
  const affected = s.members.filter((m) => m.read_errors > 0);
  $('t-errors').textContent = String(errors);
  $('t-errors-note').textContent = affected.length
    ? `on ${affected.map((m) => m.name).join(', ')}: check SMART`
    : 'since the array started';
  renderDashboard();
}

// --- Session and actions ---

let session = { logged_in: false, csrf: null, password_set: false, login_allowed: false, demo: false };

// A session that ended on the server (it timed out, or the server
// restarted) shows the login page, whichever request found out: the
// status poll, a page's own read, or an action.
const nativeFetch = window.fetch.bind(window);
window.fetch = async (input, init) => {
  if (window.paritasPeople && !window.paritasPeople.mayAsk(typeof input === 'string' ? input : input.url, init?.method)) {
    // The server would say the same.
    return new Response(JSON.stringify({ error: 'your login may not do this' }), { status: 403, headers: { 'Content-Type': 'application/json' } });
  }
  const response = await nativeFetch(input, init);
  const url = typeof input === 'string' ? input : input.url;
  if (response.status === 401 && session.logged_in && !/\/api\/(login|session)$/.test(url)) endSession();
  return response;
};

async function loadSession() {
  try {
    const response = await fetch('/api/session', { cache: 'no-store' });
    if (!response.ok) throw new Error(String(response.status));
    session = await response.json();
  } catch {
    showGate('Cannot reach the web server. Trying again…');
    clearTimeout(timer);
    timer = setTimeout(() => loadSession().then(refresh), 5000);
    return;
  }
  if (!session.logged_in) {
    let ended = false;
    try {
      ended = sessionStorage.getItem('paritas.ended') === '1';
      sessionStorage.removeItem('paritas.ended');
    } catch {
      // No session storage: no message.
    }
    showGate(ended ? 'Your session has ended: log in again.' : '');
    return;
  }
  hideGate();
  window.paritasPeople?.apply();
  if (window.paritasPeople && !window.paritasPeople.mayOpen(route)) showRoute();
  lastRendered = '';
  renderLocks();
  if (lastStatus) render(lastStatus);
  else renderAccount();
  refreshSystem(true);
  if (route === 'storage') refreshStartup();
  refreshPendingNetwork(true);
  refreshNotes(true);
  if (route === 'settings/notifications') loadNotify(true);
  if (route === 'disk') refreshDisk(true);
  window.paritasVms?.show();
  window.paritasPackages?.show();
  window.paritasNetwork?.show();
  window.paritasRemote?.show();
  window.paritasMirror?.show();
  window.paritasUps?.show();
  window.paritasCertificate?.show();
  window.paritasSas?.show();
  window.paritasSums?.show();
  window.paritasHistory?.show();
  window.paritasTransfer?.show();
  window.paritasConsole?.show();
  if (isDockerPage()) window.paritasDocker?.show();
  else window.paritasDocker?.load();
}

function renderAccount() {
  renderAccountItems();
  if (session.tls) $('mode').textContent = `HTTPS · ${$('mode').textContent}`;
}

function renderAccountItems() {
  const account = $('account');
  const running = lastStatus && lastStatus.running;
  $('operations').hidden = !(session.logged_in && running);
  // The page is shown only once logged in (otherwise the sign-in screen).
  account.replaceChildren(
    ...(session.user ? [el('a', { href: '#/my-login', className: 'button secondary', title: 'My Login' }, session.user)] : []),
    el('button', { type: 'button', className: 'button secondary', id: 'logout' }, 'Log out'),
  );
  $('mode').textContent = 'Logged in · updates every 2 seconds';
  paritasQuick.show();
}

// POSTs JSON; returns [ok, body]. A lost session reloads to the sign-in screen.
// ----- Storage › Settings -----

const SPIN_CHOICES = [0, 15, 30, 45, 60, 120, 180, 240, 360, 480, 720, 1440];

function spinWords(minutes) {
  if (!minutes) return 'Never';
  if (minutes % 60 === 0) return `After ${plural(minutes / 60, 'hour', 'hours')} idle`;
  return `After ${minutes} min idle`;
}

function spinSelect(current, withDefault, defaultMinutes) {
  const choices = SPIN_CHOICES.includes(current) || current === null ? SPIN_CHOICES : [...SPIN_CHOICES, current].sort((a, b) => a - b);
  const select = el('select', { disabled: !session.logged_in });
  if (withDefault) select.append(el('option', { value: 'default', selected: current === null }, `As all disks (${spinWords(defaultMinutes).toLowerCase()})`));
  for (const m of choices) select.append(el('option', { value: String(m), selected: current === m }, spinWords(m)));
  return select;
}

async function setSpin(disks, value) {
  $('spin-error').hidden = true;
  const minutes = value === 'default' ? null : Number(value);
  const [ok, body] = await post('/api/spindown', { disks, minutes });
  if (!ok) {
    $('spin-error').textContent = body.error || 'Not saved.';
    $('spin-error').hidden = false;
  } else showNotice('ok', body.message || 'Saved.');
  lastSpinKey = '';
  refreshDashboard(true);
}

let lastSpinKey = '';

function renderSpin(force) {
  if (route !== 'storage/settings' && !force) return;
  const s = disksNow();
  $('spin-stopped').hidden = Boolean(s);
  $('spin-body').hidden = !s;
  if (!s) return;
  const members = s.members.filter((m) => m.spin);
  // Rebuilt only when something shown changes (idle time to the minute),
  // so that a list is not replaced while it is open.
  const key = JSON.stringify([s.spin_down_minutes, session.logged_in, members.map((m) => [m.name, m.spin.minutes, m.spin.own, m.spin.down_since, m.spin.refused, Math.floor(m.spin.idle_seconds / 60)])]);
  if (key === lastSpinKey && !force) return;
  lastSpinKey = key;
  const all = spinSelect(s.spin_down_minutes, false, 0);
  all.id = 'spin-default';
  all.addEventListener('change', () => setSpin([], all.value));
  $('spin-default').replaceWith(all);
  $('spin-disks').replaceChildren(
    ...members.map((m) => {
      const select = spinSelect(m.spin.own ? m.spin.minutes : null, true, s.spin_down_minutes);
      select.setAttribute('aria-label', `When ${m.name} spins down`);
      select.addEventListener('change', () => setSpin([m.name], select.value));
      const now = m.spin.refused
        ? el('span', { className: 'warn-text' }, `Cannot be spun down: ${m.spin.refused}`)
        : m.spin.down_since
          ? el('span', { className: 'badge off' }, 'Spun down')
          : el('span', {}, `Spinning, idle ${m.spin.idle_seconds < 60 ? 'under a minute' : duration(m.spin.idle_seconds)}`);
      const button = el('button', { type: 'button', className: 'button small secondary', hidden: !session.logged_in || Boolean(m.spin.down_since) || Boolean(m.spin.refused) }, 'Spin Down now');
      button.addEventListener('click', async () => {
        button.disabled = true;
        const [ok, res] = await post('/api/spindown/now', { disks: [m.name] });
        showNotice(ok ? 'ok' : 'crit', ok ? res.message : res.error || 'Not spun down.');
        lastSpinKey = '';
        refreshDashboard(true);
      });
      return el('tr', {}, el('td', {}, capitalise(m.name)), el('td', {}, select), el('td', {}, now), el('td', {}, button));
    }),
  );
}

// ----- Storage › Settings: disks spin up in turn -----

let upSaved = null;
let upBase = {};

function upForm() {
  const watts = (id) => ($(id).value.trim() === '' ? null : Number($(id).value));
  const s = { at_once: Number($('up-at-once').value), base: watts('up-base'), spinning: watts('up-spinning'), starting: watts('up-starting'), ups: $('up-ups').checked };
  if (watts('up-limit') !== null) s.limit = watts('up-limit');
  if (watts('up-warn') !== null) s.warn = watts('up-warn');
  return s;
}

function syncUp() {
  $('up-submit').disabled = JSON.stringify(upForm()) === upSaved;
  const { limit, base, spinning, starting } = upForm();
  const most = base + (upBase.disks - 1) * spinning + starting;
  $('up-limit-note').textContent = limit && upBase.disks > 0 && limit < most ? `With all ${upBase.disks} disks spinning, the server takes up to ${most} W: more than this at times.` : '';
}

async function refreshSpinUp() {
  if (!session.logged_in || route !== 'storage/settings') return;
  let info = null;
  try {
    const response = await fetch('/api/spinup', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
    if (response.ok) info = (await response.json()).spinup;
  } catch {
    // The status poll reports a lost connection.
  }
  $('up-form').hidden = !info;
  if (!info) return;
  const s = info.settings;
  const disks = (disksNow()?.members || []).filter((m) => m.disk).length;
  upBase = { disks };
  $('up-now').textContent = `Now ${info.watts} W${info.measured ? '' : ', reckoned'}${info.waiting ? ` · ${plural(info.waiting, 'disk waits', 'disks wait')}` : ''}`;
  if (upSaved === null || JSON.stringify(upForm()) === upSaved) {
    if (![...$('up-at-once').options].some((o) => o.value === String(s.at_once))) $('up-at-once').append(el('option', { value: String(s.at_once) }, `${s.at_once} disks`));
    $('up-at-once').value = String(s.at_once);
    $('up-limit').value = s.limit || '';
    $('up-warn').value = s.warn || '';
    $('up-base').value = s.base;
    $('up-spinning').value = s.spinning;
    $('up-starting').value = s.starting;
    $('up-ups').checked = s.ups;
    upSaved = JSON.stringify(upForm());
  }
  syncUp();
}

for (const event of ['input', 'change']) $('up-form').addEventListener(event, syncUp);
$('up-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  $('up-error').textContent = '';
  const form = upForm();
  if (![form.base, form.spinning, form.starting, form.limit ?? 0, form.warn ?? 0].every(Number.isInteger)) {
    $('up-error').textContent = 'Give whole numbers of watts.';
    return;
  }
  const [ok, body] = await post('/api/spinup', form);
  if (!ok) {
    $('up-error').textContent = capitalise(body.error || 'Not saved.');
    return;
  }
  upSaved = null;
  showNotice('ok', capitalise(body.done || 'Saved.'));
  refreshSpinUp();
});
setInterval(refreshSpinUp, 5000);
window.addEventListener('hashchange', () => setTimeout(refreshSpinUp));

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
  if (response.status === 401 && path !== '/api/login') endSession();
  return [response.ok, body];
}

function showNotice(tone, text) {
  $('notice').className = `notice ${tone}`;
  $('notice-text').textContent = text;
  $('notice').hidden = false;
}

// The session has ended (expired, or logged out elsewhere): the page is
// reloaded, so nothing it showed stays on screen, and asks for a login.
let ending = false;
function endSession() {
  if (ending) return;
  ending = true;
  clearTimeout(timer);
  try {
    sessionStorage.setItem('paritas.ended', '1');
  } catch {
    // No message then.
  }
  location.reload();
}

// Without a login the page shows nothing about the system: only a way in.
function showGate(message) {
  document.body.classList.add('gated');
  $('gate').hidden = false;
  clearTimeout(timer);
  $('gate-message').textContent = message || '';
  const canLogIn = session && session.login_allowed;
  $('login-form').hidden = !canLogIn || !session.password_set;
  $('setup-form').hidden = !canLogIn || session.password_set;
  $('login-demo').hidden = !session.demo;
  $('login-name-row').hidden = !session.names;
  if (session && session.login_allowed === false) {
    $('gate-message').textContent =
      'Logging in from the network needs HTTPS: open this page with https://, ' +
      'start the web interface with HTTPS (paritas web --tls on), or reach it through an SSH tunnel.';
  }
  const field = !$('login-form').hidden ? $(session.names ? 'login-name' : 'login-password') : !$('setup-form').hidden ? $('setup-code') : null;
  if (field) field.focus();
}

function hideGate() {
  document.body.classList.remove('gated');
  $('gate').hidden = true;
}

function openLogin(message) {
  showGate(message);
}

async function submitLogin(event) {
  event.preventDefault();
  const asked = !$('login-code-row').hidden;
  const [ok, body] = await post('/api/login', { ...($('login-name').value.trim() ? { name: $('login-name').value.trim() } : {}), password: $('login-password').value, ...(asked ? { code: $('login-code').value } : {}) });
  // The password stays while its code is typed.
  $('login-code').value = '';
  $('login-code-row').hidden = ok || !body.code_needed;
  if (ok || !body.code_needed) $('login-password').value = '';
  if (!ok) {
    $('login-error').textContent = body.code_needed && !asked ? '' : `${capitalise(body.error || 'could not log in')}.`;
    $(body.code_needed ? 'login-code' : 'login-password').focus();
    return;
  }
  $('login-error').textContent = '';
  await loadSession();
  refresh();
}

function openSetup() {
  showGate();
}

async function submitSetup(event) {
  event.preventDefault();
  if ($('setup-password').value !== $('setup-again').value) {
    $('setup-error').textContent = 'The two passwords differ.';
    $('setup-again').focus();
    return;
  }
  const [ok, body] = await post('/api/setup', { code: $('setup-code').value, password: $('setup-password').value });
  $('setup-password').value = '';
  $('setup-again').value = '';
  if (!ok) {
    $('setup-error').textContent = `${capitalise(body.error || 'that did not work')}.`;
    $(/\bcode\b/.test(body.error || '') ? 'setup-code' : 'setup-password').focus();
    return;
  }
  $('setup-code').value = '';
  await loadSession();
  showNotice('ok', 'Password set: you are logged in. Next, see Settings › System and Settings › Notification Delivery.');
  refresh();
}

async function logout() {
  await post('/api/logout');
  // A reload clears everything the page showed.
  location.reload();
}

// --- Dashboard ---

// What the Dashboard reads besides the status, when logged in: the
// notification settings (for "Getting started") and the system (its clock).
let dashNotify = null;
let dashSystem = null;
let dashStick = null;
// The page's preferences kept on the server: Getting started hidden,
// optional steps skipped.
let dashPrefs = null;

// Temperatures in the unit chosen in Settings › System. The server measures
// in Celsius; words with a temperature in them are changed as they arrive.
const temp = (c) => (dashPrefs && dashPrefs.fahrenheit ? `${Math.round((c * 9) / 5 + 32)} °F` : `${Math.round(c)} °C`);
function degrees(text) {
  const wanted = dashPrefs && dashPrefs.fahrenheit ? 'F' : 'C';
  return text.replace(/(-?\d+(?:\.\d+)?) °([CF])/g, (all, n, unit) => (unit === wanted ? all : wanted === 'F' ? temp(Number(n)) : `${Math.round(((Number(n) - 32) * 5) / 9)} °C`));
}
// The unit is known before anything with a temperature is drawn.
const unitKnown = async () => dashPrefs || !session.logged_in || (await readPrefs());
// A disk in words that tell it from another of its kind, as its label does.
const diskWords = (d) => [d.path, d.model || 'disk', d.serial, human(d.bytes)].filter(Boolean).join(' · ');
async function readJson(response) {
  await unitKnown();
  return JSON.parse(degrees(await response.text()));
}
let dashReadAt = 0;
const DASH_EVERY_MS = 60000;
// How often the preferences were saved from here.
let prefsSaved = 0;

async function refreshDashboard(force) {
  // Settings offers to bring Getting started back, so it reads the same.
  if ((route !== 'dashboard' && route !== 'settings') || !session.logged_in) return;
  if (!force && Date.now() - dashReadAt < DASH_EVERY_MS) return;
  dashReadAt = Date.now();
  const saves = prefsSaved;
  try {
    const [notify, system, prefs, stick] = await Promise.all([
      fetch('/api/notify', { cache: 'no-store' }),
      fetch('/api/system', { cache: 'no-store' }),
      fetch('/api/prefs', { cache: 'no-store' }),
      fetch('/api/stick', { cache: 'no-store' }),
    ]);
    if (!session.logged_in) return;
    dashStick = stick.ok ? (await stick.json()).stick : null;
    dashNotify = notify.ok ? (await notify.json()).notify : null;
    const read = prefs.ok ? (await prefs.json()).prefs : { getting_started_hidden: false, skipped_steps: [] };
    // Read before something was saved since, it would show the old again.
    if (saves === prefsSaved) dashPrefs = read;
    syncConsoleMenu();
    dashSystem = system.ok ? (await system.json()).system : null;
    if (dashSystem) $('side-host').textContent = dashSystem.hostname;
    if (dashSystem) dashSystem.readAt = Date.now();
  } catch {
    // The status poll reports a lost connection.
  }
  renderDashboard();
}

function renderDashboard() {
  const body = lastStatus;
  // The clock, when it is far off.
  const sys = dashSystem;
  const skew = sys && sys.time ? sys.time - Math.round(sys.readAt / 1000) : 0;
  const clockWrong = session.logged_in && sys && sys.managed && !sys.clock_synced && Math.abs(skew) > 120;
  $('dash-clock').hidden = !clockWrong;
  if (clockWrong) {
    $('dash-clock-text').textContent =
      `The server’s clock is ${duration(Math.abs(skew))} ${skew < 0 ? 'behind' : 'ahead of'} this computer’s.`;
  }

  // A new stick, with backups of the settings on the array.
  const offer = session.logged_in && dashStick && dashStick.unconfigured && (dashStick.backups || []).length
    ? dashStick.backups[0]
    : null;
  $('dash-restore').hidden = !offer;
  if (offer) {
    $('dash-restore-text').textContent =
      `This USB stick has no settings yet, and a backup of them was found on the array (made ${new Date(offer.time * 1000).toLocaleString()}).`;
  }

  const s = body && body.running ? everyArray(body.status) : null;
  $('dash-tiles').hidden = !s;
  $('dash-disks-panel').hidden = !s;
  if (s) {
    const mounted = s.devices.filter((d) => d.space);
    const total = mounted.reduce((sum, d) => sum + d.space.bytes, 0);
    const used = mounted.reduce((sum, d) => sum + d.space.used, 0);
    const pct = total ? (100 * used) / total : 0;
    $('d-space').textContent = total ? `${Math.round(pct)}%` : '—';
    $('d-space-bar').value = pct;
    $('d-space-bar').className = pct >= 90 ? 'usage full' : 'usage';
    $('d-space-note').textContent = total
      ? `${human(used)} of ${human(total)} · ${human(total - used)} free`
      : 'no data disk has a filesystem yet';

    const r = s.spare_redundancy;
    const hasParity = arraysOf(body.status).every((a) => a.members.some((m) => m.name.startsWith('parity')));
    [$('d-protection').textContent, $('d-protection-note').textContent] = protection(r, hasParity);
    if (s.beside?.length) $('d-protection-note').textContent += ', in each array';

    const attention = s.members.filter(
      (m) =>
        STATES[m.state]?.tone === 'crit' ||
        m.read_errors > 0 ||
        m.write_errors > 0 ||
        (m.slow_io && m.slow_io.count > 0) ||
        (m.lost && m.lost.length > 0) ||
        (m.health && ['warning', 'failing'].includes(m.health.state)),
    );
    $('d-attention').textContent = String(attention.length);
    $('d-attention-note').textContent = attention.length
      ? attention.map((m) => capitalise(m.name)).join(', ')
      : `all ${s.members.length} are healthy`;

    $('d-shares').textContent = String(lastShares.length);
    $('d-shares-note').textContent = lastShares.length
      ? lastShares.map((sh) => sh.config.name).slice(0, 4).join(', ') + (lastShares.length > 4 ? ', …' : '')
      : 'none yet';

    const devices = new Map(s.devices.map((d) => [d.name, d]));
    $('dash-disks').replaceChildren(
      ...bayDisks(s).map((m) => {
        const d = m.name === 'cache' ? { space: s.cache.space } : devices.get(m.name);
        const h = m.health;
        const info = h ? HEALTH[h.state] || { label: capitalise(h.state), tone: 'off' } : null;
        const parts = [el('a', { href: memberHref(m), className: 'disk-link' }, capitalise(m.name))];
        const tags = el('span', { className: 'dash-disk-tags' });
        if (STATES[m.state] && m.state !== 'active') tags.append(badge(m.state), ' ');
        if (info) tags.append(el('span', { className: `badge ${info.tone}` }, info.label));
        if (h && h.temperature != null && h.state !== 'unavailable') {
          tags.append(el('span', { className: 'muted' }, ` ${temp(h.temperature)}`));
        }
        parts.push(tags);
        if (d && d.space && d.space.bytes) {
          const used = (100 * d.space.used) / d.space.bytes;
          const bar = el('progress', { max: 100, value: used, className: used >= 90 ? 'usage full' : 'usage' });
          bar.setAttribute('aria-label', `${capitalise(m.name)} space used`);
          parts.push(el('span', { className: 'bar' }, bar, el('span', { className: 'muted' }, `${Math.round(used)}%`)));
        } else {
          parts.push(el('span', { className: 'muted' }, m.name.startsWith('parity') ? 'parity' : human(m.bytes)));
        }
        return el('li', { className: STATES[m.state]?.tone === 'crit' ? 'row-crit' : '' }, ...parts);
      }),
    );
  }
  renderSlowLinks(s);
  renderDoubt(s);
  renderSelfTests(s);
  renderDiskView(s, s ? new Map(s.devices.map((d) => [d.name, d])) : new Map());
  renderChecklist(body);
}

// ----- The array's disks, drawn: as blocks by role, or in a chassis -----

const ROLES = {
  data: { label: 'Data', plural: 'Data disks' },
  parity: { label: 'Parity', plural: 'Parity' },
  cache: { label: 'Cache', plural: 'Cache' },
};

function roleOf(m) {
  if (m.name.startsWith('parity')) return 'parity';
  if (m.name.startsWith('cache')) return 'cache';
  return 'data';
}

// The view chosen last (kept on the server), until the page knows it.
let diskViewChosen = null;
// The view this browser drew last, so that a reload draws it at once
// rather than the other one until the server's preferences arrive.
function storedDiskView() {
  try {
    return localStorage.getItem('paritas.dashboardView');
  } catch (e) {
    return null;
  }
}
// The view to draw; null while it is not known yet (nothing remembered in
// this browser, and the preferences not loaded).
function diskView() {
  const known = diskViewChosen || (dashPrefs && dashPrefs.dashboard_view);
  if (known) return known;
  const stored = storedDiskView();
  if (stored === 'array' || stored === 'chassis') return stored;
  return dashPrefs ? 'array' : null;
}

// What a disk's state says, in words, with a tone for its light.
function diskCondition(m) {
  const st = STATES[m.state];
  if (st && m.state !== 'active') return [st.label, st.tone];
  const h = m.health;
  if (h && h.state === 'failing') return ['Failing', 'crit'];
  if (h && h.state === 'warning') return ['Needs attention', 'warn'];
  if (h && h.state === 'standby') return ['Spun down', 'off'];
  if (m.spin && m.spin.down_since) return ['Spun down', 'off'];
  return ['OK', 'ok'];
}

function diskSummary(m, d) {
  const [cond] = diskCondition(m);
  const parts = [capitalise(m.name), ROLES[roleOf(m)].label.toLowerCase(), human(m.bytes)];
  if (d && d.space && d.space.bytes) parts.push(`${Math.round((100 * d.space.used) / d.space.bytes)}% used`);
  if (m.health && m.health.temperature != null && m.health.state !== 'unavailable') parts.push(temp(m.health.temperature));
  parts.push(cond);
  return parts.join(', ');
}

// The array's status last drawn, which arranging starts from.
let diskViewStatus = null;
function renderDiskView(s, devices) {
  diskViewStatus = s;
  const view = diskView();
  $('dash-view-panel').hidden = !s || !view;
  if (!s || !view) return;
  if (dashPrefs || diskViewChosen) {
    try {
      localStorage.setItem('paritas.dashboardView', view);
    } catch (e) {}
  }
  for (const b of document.querySelectorAll('.segmented [data-view]')) b.setAttribute('aria-pressed', String(b.dataset.view === view));
  $('dash-view-title').textContent = view === 'chassis' ? 'Chassis' : 'Array';
  $('chassis-edit').hidden = view !== 'chassis';
  $('chassis-arrange').hidden = view !== 'chassis';
  if (view !== 'chassis') {
    arranging = null;
    $('chassis-form').hidden = true;
    $('chassis-edit').setAttribute('aria-expanded', 'false');
  }
  const present = new Set(bayDisks(s).map(roleOf));
  $('disk-legend').replaceChildren(
    ...Object.entries(ROLES)
      .filter(([role]) => present.has(role))
      .map(([role, r]) => el('li', {}, el('span', { className: `swatch ${role}` }), r.label)),
  );
  $('disk-view').replaceChildren(view === 'chassis' ? chassisView(s, devices) : arrayView(s, devices));
}

// One block per disk, grouped by role: each array's inside a dashed outline,
// the cache's, which is no part of one, below.
function arrayView(s, devices) {
  const arrays = arraysOf(lastStatus?.running && s.beside?.length ? lastStatus.status : { ...s, beside: null });
  const group = (role, blocks) =>
    el('div', { className: `block-group ${role}` }, el('h3', {}, ROLES[role].plural), el('div', { className: 'blocks' }, ...blocks));
  const outlines = arrays.map((a) => {
    const total = a.members.reduce((n, m) => n + m.bytes, 0);
    const name = arrays.length > 1 ? `${a.name || 'Main'} · ` : '';
    const outline = el(
      'div',
      { className: 'array-outline' },
      el('span', { className: 'array-outline-label' }, `${name}${plural(a.members.length, 'disk', 'disks')} · ${human(total)}`),
    );
    for (const role of Object.keys(ROLES)) {
      const members = a.members.filter((m) => roleOf(m) === role);
      if (members.length) outline.append(group(role, members.map((m) => diskBlock(m, devices.get(m.name)))));
    }
    return outline;
  });
  const cache = cacheMember(s);
  if (!cache && outlines.length === 1) return outlines[0];
  return el('div', { className: 'array-and-cache' }, ...outlines, cache ? group('cache', [diskBlock(cache, { space: s.cache.space })]) : null);
}

function diskBlock(m, d) {
  const role = roleOf(m);
  const [cond, tone] = diskCondition(m);
  const missing = m.state.startsWith('missing');
  const block = el('a', {
    href: memberHref(m),
    className: `block ${role}${missing ? ' missing' : ''}`,
    title: diskSummary(m, d),
  });
  block.setAttribute('aria-label', diskSummary(m, d));
  block.append(
    el('span', { className: 'block-name' }, capitalise(m.name)),
    el('span', { className: 'block-size' }, m.bytes ? human(m.bytes) : ''),
  );
  if (d && d.space && d.space.bytes) {
    const used = Math.min(100, (100 * d.space.used) / d.space.bytes);
    const fill = el('span', { className: 'block-fill' }, el('span', {}));
    fill.firstChild.style.width = `${used}%`;
    block.append(fill, el('span', { className: 'block-used' }, `${Math.round(used)}% used`));
  } else if (m.checkpoint != null && m.bytes) {
    block.append(el('span', { className: 'block-used' }, `${cond} ${((100 * m.checkpoint) / m.bytes).toFixed(0)}%`));
  }
  if (tone !== 'ok') block.append(el('span', { className: `block-state badge ${tone}` }, cond));
  return block;
}

// The disks in their bays, in a drawing of the server: from the front, or
// from the top for drives dropped in from above. Each bay shows its disk's
// number (1, 2, … or P, Q for parity) and size; its serial number shows on
// hovering.
// While arranging: the bays' disks (member names, '' for an empty bay) and
// those outside the chassis; null when not arranging. And the place chosen
// to move a disk from: {area: 'bays' or 'external', i}.
let arranging = null;
let arrangeChosen = null;

// The cache's disk, as a member for the Dashboard's views: in the chassis it
// sits in a bay like the array's disks. Null without a cache.
function cacheMember(s) {
  const c = s && s.cache;
  if (!c || !c.config) return null;
  return {
    name: 'cache',
    state: c.device ? 'active' : 'missing',
    bytes: (c.space && c.space.bytes) || 0,
    health: c.health || null,
    checkpoint: null,
  };
}

// The page of a member, or of the cache's disk.
function memberHref(m) {
  return m.name === 'cache' ? '#/storage/cache' : diskHref(m.name);
}

// Every disk with a bay: the array's, and the cache's.
function bayDisks(s) {
  const cache = cacheMember(s);
  return cache ? [...s.members, cache] : s.members;
}

const BAY_RANK = { data: 0, parity: 1, cache: 2 };

// Which disk is in each bay: as arranged (kept by member name, so a disk
// replaced stays in its bay), then the others in order: data, parity, the
// cache.
function bayOrder(s, c) {
  const outside = externalDisks(s, c);
  const disks = [...bayDisks(s)]
    .filter((m) => !outside.includes(m.name)).sort((a, b) => BAY_RANK[roleOf(a)] - BAY_RANK[roleOf(b)]).map((m) => m.name);
  const kept = (c.order || []).map((n) => (disks.includes(n) ? n : ''));
  const rest = disks.filter((n) => !kept.includes(n));
  for (let i = 0; i < kept.length && rest.length; i++) if (!kept[i]) kept[i] = rest.shift();
  const order = kept.concat(rest);
  const bays = Math.max(c.bays || 0, disks.length);
  while (order.length < bays) order.push('');
  // Empty bays past the chassis' size are dropped.
  while (order.length > bays && order[order.length - 1] === '') order.pop();
  return order;
}

// The disks set as outside the chassis, of those there are.
function externalDisks(s, c) {
  const names = bayDisks(s).map((m) => m.name);
  return (c.external || []).filter((n) => names.includes(n));
}

function chassisView(s, devices) {
  const c = (dashPrefs && dashPrefs.chassis) || {};
  const layout = c.layout === 'top' ? 'top' : 'front';
  const upright = layout === 'front' && Boolean(c.upright);
  const order = arranging ? arranging.bays : bayOrder(s, c);
  const outside = arranging ? arranging.external : externalDisks(s, c);
  const byName = new Map(bayDisks(s).map((m) => [m.name, m]));
  const bays = order.length;
  const perRow = c.per_row || (layout === 'top' ? Math.min(bays, 15) : upright ? Math.min(bays, 8) : bays <= 5 ? 1 : bays <= 12 ? 3 : 4);
  const grid = el('div', { className: 'bays' });
  grid.style.gridTemplateColumns = `repeat(${Math.min(perRow, bays)}, ${upright ? 'minmax(3rem, 5.2rem)' : 'minmax(0, 1fr)'})`;
  // A bay, or a disk outside (`where` says which, for its description).
  const drawBay = (name, where) => {
    const m = byName.get(name);
    let bay;
    if (!m) {
      bay = el('div', { className: 'bay empty', title: `${where}: empty` }, el('span', { className: 'bay-no' }, ''));
      if (layout === 'front') bay.append(el('span', { className: 'bay-name' }, 'Empty'));
    } else {
      const d = m.name === 'cache' ? { space: s.cache.space } : devices.get(m.name);
      const [cond, tone] = diskCondition(m);
      const serial = serialOf(m);
      const summary = `${where}: ${diskSummary(m, d)}${serial ? `, serial ${serial}` : ''}`;
      bay = el('a', {
        href: memberHref(m),
        className: `bay ${roleOf(m)}${m.state.startsWith('missing') ? ' missing' : ''}`,
        title: serial ? `Serial number ${serial}\n${capitalise(m.name)}` : `${capitalise(m.name)} (serial number unknown)`,
      });
      bay.setAttribute('aria-label', summary);
      const label = el('span', { className: 'bay-label' }, el('span', { className: 'bay-name' }, human(m.bytes)));
      if (layout === 'front' && tone !== 'ok') label.append(el('span', { className: 'bay-state' }, cond));
      bay.append(el('span', { className: 'bay-no disk-no' }, shortName(m.name)), label, el('span', { className: `led ${tone}` }));
    }
    return bay;
  };
  order.forEach((name, i) => {
    const bay = drawBay(name, `Bay ${i + 1}`);
    if (arranging) arrangeable(bay, { area: 'bays', i });
    grid.append(bay);
  });
  const host = ($('side-host').textContent || 'Paritas').trim();
  const stage = el(
    'div',
    { className: `chassis-stage from-${layout}` },
    el('div', { className: `chassis from-${layout}${upright ? ' upright' : ''}${arranging ? ' arranging' : ''}` }, el('div', { className: 'chassis-face' }, el('span', { className: 'chassis-badge' }, host), grid)),
  );
  if (!outside.length && !arranging) return stage;
  const drives = outside.map((name, i) => {
    const drive = drawBay(name, 'Outside the chassis');
    if (arranging) arrangeable(drive, { area: 'external', i });
    return drive;
  });
  const box = el('div', { className: `external-drives${arranging ? ' arranging' : ''}` }, el('span', { className: 'array-outline-label' }, 'External'), el('div', { className: 'external-list' }, ...drives));
  if (arranging) externalDrop(box);
  return el('div', { className: 'chassis-and-external' }, stage, box);
}

const samePlace = (a, b) => Boolean(a && b && a.area === b.area && a.i === b.i);

// Moves the disk at `from` to `to` (a bay, or a disk outside), the disk
// there taking its place.
function swapPlaces(from, to) {
  if (!from || samePlace(from, to)) return;
  const [a, b] = [arranging[from.area][from.i], arranging[to.area][to.i]];
  arranging[from.area][from.i] = b;
  arranging[to.area][to.i] = a;
  // An empty bay leaves nothing outside.
  arranging.external = arranging.external.filter(Boolean);
  arrangeChosen = null;
  renderDashboard();
}

// Takes the disk at `from` out of the chassis, its bay left empty.
function moveOutside(from) {
  if (from && from.area === 'bays' && arranging.bays[from.i]) {
    arranging.external.push(arranging.bays[from.i]);
    arranging.bays[from.i] = '';
  }
  arrangeChosen = null;
  renderDashboard();
}

const BAY_DRAG = 'text/x-paritas-bay';
function draggedPlace(e) {
  const [area, i] = e.dataTransfer.getData(BAY_DRAG).split(' ');
  return area === 'bays' || area === 'external' ? { area, i: Number(i) } : null;
}

// Takes drops: `take` gets the place dragged from.
function dropTarget(node, take) {
  node.addEventListener('dragover', (e) => {
    if (!e.dataTransfer.types.includes(BAY_DRAG)) return;
    e.preventDefault();
    e.stopPropagation();
    node.classList.add('drop');
  });
  node.addEventListener('dragleave', (e) => {
    if (!node.contains(e.relatedTarget)) node.classList.remove('drop');
  });
  node.addEventListener('drop', (e) => {
    e.preventDefault();
    e.stopPropagation();
    node.classList.remove('drop');
    take(draggedPlace(e));
  });
}

// The External area while arranging: a disk dropped on it, or chosen and
// then its button pressed, is outside the chassis.
function externalDrop(box) {
  dropTarget(box, moveOutside);
  const chosen = arrangeChosen && arrangeChosen.area === 'bays' && arranging.bays[arrangeChosen.i];
  const here = el('button', { type: 'button', className: 'external-here', disabled: !chosen }, chosen ? `Put ${chosen === 'cache' ? 'the cache' : chosen} here` : 'Drag a disk here if it is not in the chassis');
  here.addEventListener('click', () => moveOutside(arrangeChosen));
  box.querySelector('.external-list').append(here);
}

// While arranging, a bay is dragged onto another, or chosen and then
// another chosen, to swap their disks (empty bays included).
function arrangeable(bay, place) {
  bay.removeAttribute('href');
  bay.setAttribute('role', 'button');
  bay.tabIndex = 0;
  const chosen = samePlace(arrangeChosen, place);
  if (chosen) bay.classList.add('chosen');
  bay.setAttribute('aria-pressed', String(chosen));
  const choose = () => {
    if (chosen || !arrangeChosen) {
      arrangeChosen = chosen ? null : place;
      renderDashboard();
    } else swapPlaces(arrangeChosen, place);
    const again = document.querySelectorAll(place.area === 'bays' ? '#disk-view .bays .bay' : '#disk-view .external-list .bay')[place.i];
    if (again) again.focus();
  };
  bay.addEventListener('click', (e) => {
    e.preventDefault();
    choose();
  });
  bay.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      choose();
    } else if (e.key === 'Escape' && arrangeChosen != null) {
      arrangeChosen = null;
      renderDashboard();
    }
  });
  bay.draggable = Boolean(arranging[place.area][place.i]);
  bay.addEventListener('dragstart', (e) => {
    e.dataTransfer.setData(BAY_DRAG, `${place.area} ${place.i}`);
    e.dataTransfer.effectAllowed = 'move';
    bay.classList.add('dragging');
  });
  bay.addEventListener('dragend', () => bay.classList.remove('dragging'));
  dropTarget(bay, (from) => swapPlaces(from, place));
}

function setArranging(on) {
  arrangeChosen = null;
  const c = (dashPrefs && dashPrefs.chassis) || {};
  arranging = on && diskViewStatus ? { bays: bayOrder(diskViewStatus, c), external: externalDisks(diskViewStatus, c) } : null;
  $('chassis-arrange').setAttribute('aria-pressed', String(Boolean(arranging)));
  $('chassis-arranging').hidden = !arranging;
  if (arranging) {
    $('chassis-form').hidden = true;
    $('chassis-edit').setAttribute('aria-expanded', 'false');
  }
  renderDashboard();
}

$('chassis-arrange').addEventListener('click', () => setArranging(!arranging));
$('chassis-arrange-reset').addEventListener('click', async () => {
  await savePrefs((p) => (p.chassis = { ...(p.chassis || {}), order: [], external: [] }));
  setArranging(false);
});
$('chassis-arrange-done').addEventListener('click', async () => {
  const { bays: order, external } = arranging;
  while (order.length && order[order.length - 1] === '') order.pop();
  await savePrefs((p) => (p.chassis = { ...(p.chassis || {}), order, external }));
  setArranging(false);
});

// "1", "P", "Q": a disk's number, or parity's letter, as on its bay.
function shortName(name) {
  if (name === 'cache') return 'C';
  if (name.startsWith('disk ')) return name.slice(5);
  if (name.startsWith('parity ')) return name.slice(7);
  return name;
}

async function chooseDiskView(view) {
  diskViewChosen = view;
  renderDashboard();
  await savePrefs((p) => (p.dashboard_view = view));
}

for (const b of document.querySelectorAll('.segmented [data-view]')) {
  b.addEventListener('click', () => chooseDiskView(b.dataset.view));
}
$('chassis-edit').addEventListener('click', () => {
  const open = $('chassis-form').hidden;
  const c = (dashPrefs && dashPrefs.chassis) || {};
  $('chassis-layout').value = c.layout || 'front';
  $('chassis-upright').value = c.upright ? 'upright' : '';
  $('chassis-upright-label').hidden = c.layout === 'top';
  $('chassis-bays').value = c.bays || '';
  $('chassis-per-row').value = c.per_row || '';
  $('chassis-form').hidden = !open;
  $('chassis-edit').setAttribute('aria-expanded', String(open));
});
$('chassis-layout').addEventListener('change', () => ($('chassis-upright-label').hidden = $('chassis-layout').value === 'top'));
$('chassis-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const n = (id) => Math.max(0, Math.min(60, parseInt($(id).value, 10) || 0));
  await savePrefs((p) => (p.chassis = { ...(p.chassis || {}), layout: $('chassis-layout').value, upright: $('chassis-upright').value === 'upright', bays: n('chassis-bays'), per_row: n('chassis-per-row') }));
  $('chassis-form').hidden = true;
  $('chassis-edit').setAttribute('aria-expanded', 'false');
});

// Settings › System › Web page: when logins end.
async function readPrefs() {
  try {
    const response = await fetch('/api/prefs', { cache: 'no-store' });
    if (!response.ok) return false;
    dashPrefs = (await response.json()).prefs;
    syncConsoleMenu();
    return true;
  } catch {
    return false;
  }
}

async function refreshWebLogin() {
  if (await readPrefs()) renderWebLogin();
}

$('web-password-open').addEventListener('click', () => {
  $('web-password-form').reset();
  $('web-password-error').textContent = '';
  $('web-password-dialog').showModal();
});

$('web-password-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const [current, next] = [$('web-password-current').value, $('web-password-new').value];
  const problem = next.length < 8 ? 'The new password must have at least 8 characters.' : next !== $('web-password-again').value ? 'The new passwords differ.' : '';
  $('web-password-error').textContent = problem;
  if (problem) return;
  $('web-password-submit').disabled = true;
  const [ok, body] = await post('/api/password', { current, new: next });
  $('web-password-submit').disabled = false;
  if (!ok) {
    $('web-password-error').textContent = capitalise(body.error || 'The password was not changed.');
    return;
  }
  $('web-password-dialog').close();
  $('web-password-form').reset();
  showNotice('ok', capitalise(body.done));
});

// ----- The Console, on or off -----

async function switchConsole(off, password) {
  const [ok, body] = await post('/api/console/switch', { off, ...(password ? { password } : {}) });
  if (ok) {
    if (dashPrefs) dashPrefs.console_off = off;
    renderWebLogin();
    syncConsoleMenu();
    showNotice('ok', capitalise(body.done));
  }
  return [ok, body];
}

// Its page is not in the menu while it is off.
function syncConsoleMenu() {
  const off = Boolean(dashPrefs && dashPrefs.console_off);
  for (const a of document.querySelectorAll('#menu a[data-route="console"]')) a.closest('li').hidden = off;
}

$('console-switch').addEventListener('click', async () => {
  if (dashPrefs && dashPrefs.console_off) {
    $('console-switch-form').reset();
    $('console-switch-error').textContent = '';
    $('console-switch-dialog').showModal();
    return;
  }
  if (!window.confirm('Turn the Console off? Those open are closed, here and in containers. Turning it on again takes your password.')) return;
  const [ok, body] = await switchConsole(true);
  if (!ok) showNotice('crit', capitalise(body.error || 'That did not work.'));
});

$('console-switch-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const [ok, body] = await switchConsole(false, $('console-switch-password').value);
  if (ok) $('console-switch-dialog').close();
  else $('console-switch-error').textContent = capitalise(body.error || 'That did not work.');
});

// ----- Two-step login -----

let twoStepSecret = '';

// A QR code's rows, drawn with the light border it needs.
function qrPicture(rows) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  const n = rows.length + 8;
  svg.setAttribute('viewBox', `0 0 ${n} ${n}`);
  svg.setAttribute('shape-rendering', 'crispEdges');
  svg.setAttribute('role', 'img');
  svg.setAttribute('aria-label', 'QR code for the authenticator app');
  const path = document.createElementNS(ns, 'path');
  const parts = [];
  rows.forEach((row, y) => [...row].forEach((c, x) => c === '1' && parts.push(`M${x + 4} ${y + 4}h1v1h-1z`)));
  path.setAttribute('d', parts.join(''));
  path.setAttribute('fill', '#000');
  svg.append(path);
  return svg;
}

$('two-step-open').addEventListener('click', async () => {
  const on = !session.two_step;
  $('two-step-form').reset();
  $('two-step-error').textContent = '';
  $('two-step-setup').hidden = !on;
  $('two-step-off-words').hidden = on;
  $('two-step-title').textContent = on ? 'Two-Step Login' : 'Turn Two-Step Login Off';
  $('two-step-submit').textContent = on ? 'Turn On' : 'Turn Off';
  if (on) {
    const [ok, body] = await post('/api/two-step/new', {});
    if (!ok) {
      showNotice('crit', capitalise(body.error || 'That did not work.'));
      return;
    }
    twoStepSecret = body.secret;
    $('two-step-qr').replaceChildren(qrPicture(body.qr));
    $('two-step-secret').textContent = body.secret.replace(/(.{4})(?=.)/g, '$1 ');
  }
  $('two-step-dialog').showModal();
});

$('two-step-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const on = !session.two_step;
  const password = $('two-step-password').value;
  const code = $('two-step-code').value.trim();
  const problem = on && !code ? 'Type the code that the app shows.' : !password ? 'Give your password.' : '';
  $('two-step-error').textContent = problem;
  if (problem) return;
  $('two-step-submit').disabled = true;
  const [ok, body] = await post(`/api/two-step/${on ? 'on' : 'off'}`, on ? { password, secret: twoStepSecret, code } : { password });
  $('two-step-submit').disabled = false;
  if (!ok) {
    $('two-step-error').textContent = capitalise(body.error || 'That did not work.');
    return;
  }
  twoStepSecret = '';
  $('two-step-qr').replaceChildren();
  $('two-step-secret').textContent = '';
  $('two-step-dialog').close();
  session.two_step = on;
  renderWebLogin();
  showNotice('ok', capitalise(body.done));
  if (on) {
    $('two-step-codes').textContent = body.codes.join('\n');
    $('two-step-codes-dialog').showModal();
  }
});

$('two-step-codes-dialog').addEventListener('close', () => {
  $('two-step-codes').textContent = '';
});

$('two-step-copy').addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText($('two-step-codes').textContent);
    showNotice('ok', 'Copied.');
  } catch {
    window.getSelection().selectAllChildren($('two-step-codes'));
  }
});

$('web-logout-all').addEventListener('click', async () => {
  if (!window.confirm('Log out every browser, this one too? Their Consoles end with them.')) return;
  await post('/api/logout/all');
  location.reload();
});

function renderWebLogin() {
  const minutes = String(dashPrefs ? dashPrefs.logout_after_minutes ?? 30 : 30);
  if (dashPrefs) $('web-temperatures').value = dashPrefs.fahrenheit ? 'f' : 'c';
  const select = $('web-logout-after');
  if (![...select.options].some((o) => o.value === minutes)) {
    select.append(el('option', { value: minutes }, `After ${minutes} minutes without use`));
  }
  select.value = minutes;
  const never = minutes === '0';
  $('web-logout-note').hidden = never;
  $('web-logout-never').hidden = !never;
  const off = Boolean(dashPrefs && dashPrefs.console_off);
  $('console-switch').textContent = off ? 'Turn the Console on…' : 'Turn the Console off';
  $('two-step-open').textContent = session.two_step ? 'Turn two-step login off…' : 'Turn two-step login on…';
  $('web-login-panel').hidden = false;
}

// How the array starts with the server: what was never chosen is as the
// Paritas OS has it.
function renderStartup() {
  $('startup-panel').hidden = !dashPrefs;
  if (!dashPrefs) return;
  const s = dashPrefs.startup || {};
  const wait = String(s.wait_seconds ?? 120);
  const select = $('startup-wait');
  if (![...select.options].some((o) => o.value === wait)) {
    select.append(el('option', { value: wait }, `Up to ${wait} seconds`));
  }
  select.value = wait;
  $('startup-automatic').value = s.automatic === false ? 'no' : 'yes';
  const hold = s.hold_if_missing !== false;
  $('startup-missing').value = hold ? 'hold' : 'start';
  $('startup-missing-note').textContent = hold
    ? 'Nothing is served until you have put the disk back, or start without it here.'
    : 'Its files are made from parity. The disk is taken back when it is found again, but until then another failure can lose data.';
}

async function refreshStartup() {
  if (session.logged_in) await readPrefs();
  else dashPrefs = null;
  renderStartup();
}

async function saveStartup(change, said) {
  await savePrefs((p) => (p.startup = { ...(p.startup || {}), ...change }));
  renderStartup();
  if (dashPrefs && Object.entries(change).every(([k, v]) => (dashPrefs.startup || {})[k] === v)) showNotice('ok', said);
}

$('startup-automatic').addEventListener('change', () => {
  const on = $('startup-automatic').value === 'yes';
  saveStartup({ automatic: on }, on ? 'The array starts with the server.' : 'The array stays stopped when the server starts.');
});
$('startup-wait').addEventListener('change', () => saveStartup({ wait_seconds: Number($('startup-wait').value) }, 'Used the next time the server starts.'));
$('startup-missing').addEventListener('change', () => saveStartup({ hold_if_missing: $('startup-missing').value === 'hold' }, 'Used the next time the server starts.'));

$('web-temperatures').addEventListener('change', async () => {
  const f = $('web-temperatures').value === 'f';
  await savePrefs((p) => (p.fahrenheit = f));
  // Everything shown so far is in the other unit.
  if (dashPrefs && dashPrefs.fahrenheit === f) location.reload();
});
$('web-logout-after').addEventListener('change', async () => {
  await savePrefs((p) => (p.logout_after_minutes = parseInt($('web-logout-after').value, 10)));
  renderWebLogin();
  showNotice('ok', $('web-logout-after').value === '0' ? 'Logins no longer end on their own.' : `Logins now end ${$('web-logout-after').selectedOptions[0].textContent.toLowerCase()}.`);
});

// The first steps on a new system, until all are done.
async function savePrefs(change) {
  // All of them are sent: they must have been read.
  if (!dashPrefs) await readPrefs();
  if (!dashPrefs) {
    showNotice('crit', 'The change was not kept: the page’s settings could not be read.');
    return;
  }
  const prefs = { getting_started_hidden: false, skipped_steps: [], ...(dashPrefs || {}) };
  change(prefs);
  const [ok, body] = await post('/api/prefs', prefs);
  if (!ok) {
    showNotice('crit', body.error || 'The change was not kept.');
    return;
  }
  prefsSaved += 1;
  dashPrefs = body.prefs;
  renderDashboard();
}

function renderChecklist(body) {
  const s = body && body.running ? body.status : null;
  const arrayExists = Boolean(s || (body && body.stopped && body.stopped.array_uuid));
  const formatted = Boolean(s && arraysOf(s).flatMap((a) => a.devices).some((d) => d.filesystem || d.pending));
  const n = dashNotify && dashNotify.settings;
  const skipped = new Set((dashPrefs && dashPrefs.skipped_steps) || []);
  const steps = [
    {
      done: arrayExists,
      text: 'Create the array from the disks',
      link: ['#/storage/assign', 'Storage › Array › Assignment'],
    },
    { done: formatted, text: 'Format a data disk', link: ['#/storage', 'Storage ›'] },
    {
      key: 'share',
      done: lastShares.length > 0,
      text: 'Create a share',
      note: 'Skip it if the disks are only used over SSH.',
      link: ['#/shares', 'Shares ›'],
    },
    {
      key: 'notifications',
      done: Boolean(n && (n.email || n.push.length)),
      text: 'Choose where notifications are sent',
      note: 'Skip it to see them only here, under Notifications.',
      link: ['#/settings/notifications', 'Notifications ›'],
    },
  ];
  for (const st of steps) st.skipped = !st.done && st.key && skipped.has(st.key);
  const left = steps.filter((st) => !st.done && !st.skipped).length;
  const hidden = Boolean(dashPrefs && dashPrefs.getting_started_hidden);
  // Shown on a new system only: once it all is done (or skipped), or it is
  // hidden, it goes; hidden, it can be brought back from the page's head.
  $('dash-start').hidden = left === 0 || hidden || !dashPrefs;
  $('dash-start-show').hidden = !(hidden && left > 0);
  // Settings brings it back too, skipped steps and all.
  $('settings-start').hidden = !(dashPrefs && dashNotify && (hidden || skipped.size) && steps.some((st) => !st.done));
  $('dash-start-count').textContent = `${steps.length - left} of ${steps.length} done`;
  $('dash-checklist').replaceChildren(
    ...steps.map((st) => {
      const finished = st.done || st.skipped;
      const item = el(
        'li',
        { className: st.done ? 'done' : st.skipped ? 'skipped' : '' },
        el('span', { className: 'check', ariaHidden: 'true' }, st.done ? '✓' : st.skipped ? '–' : ''),
        el(
          'span',
          { className: 'step' },
          st.text,
          st.done ? el('span', { className: 'visually-hidden' }, ' (done)') : null,
          st.skipped ? el('span', { className: 'muted step-skipped' }, ' · skipped') : null,
        ),
      );
      if (!finished && st.link) item.append(el('a', { href: st.link[0], className: 'button small' }, st.link[1]));
      if (!finished && st.key) {
        const skip = el('button', { type: 'button', className: 'button small ghost' }, 'Skip');
        skip.title = st.note;
        skip.addEventListener('click', () => savePrefs((p) => (p.skipped_steps = [...new Set([...p.skipped_steps, st.key])])));
        item.append(skip);
      }
      if (st.skipped) {
        const undo = el('button', { type: 'button', className: 'button small ghost' }, 'Undo');
        undo.addEventListener('click', () => savePrefs((p) => (p.skipped_steps = p.skipped_steps.filter((k) => k !== st.key))));
        item.append(undo);
      }
      return item;
    }),
  );
}

let replacing = null;

function diskChoice(disk, member) {
  const c = disk.contents;
  let why = null;
  let what;
  if (c.kind === 'blank') {
    what = 'blank';
    // The data region it would hold, which the server works out (the disk
    // also holds the partition table and metadata).
    const room = disk.data_bytes ?? disk.bytes;
    if (room < member.bytes) {
      why = `too small: ${member.name} needs ${human(member.bytes)} of data space, this disk gives ${human(room)}`;
    }
  } else if (c.kind === 'this_array') {
    what = `${c.member} of this array`;
    if (c.member !== member.name) why = `it is ${c.member}, not ${member.name}`;
  } else if (c.kind === 'replaced') {
    what = `was ${c.member}, until it was replaced`;
    why = 'it still has data on it';
  } else if (c.kind === 'filling') {
    what = `filled in part, to become ${c.member}`;
    why = 'the change of a disk was cut short on it';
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
          el('span', { className: 'muted' }, [d.model, d.serial, human(d.bytes), what].filter(Boolean).join(' · ')),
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
  const member = disksNow()?.members.find((m) => m.name === name);
  if (!member) return;
  replacing = member;
  replaceDisks = [];
  detachedHere = [];
  $('replace-title').textContent = `Replace ${member.name}`;
  $('replace-intro').textContent =
    lastStatus.status.members.some((m) => m.name.startsWith('parity'))
      ? `${capitalise(member.name)} (${human(member.bytes)}) is rebuilt onto the new disk from parity, ` +
        'in the background. The array stays in use meanwhile.'
      : `There is no parity disk to make the files of ${member.name} from: the new disk is empty, and is to be ` +
        'formatted. If the old disk still works, put it back instead: it is used again as it is.';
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

// A share's use of the cache, as its row says it.
const CACHE_MODES = {
  yes: 'written to the cache first',
  only: 'kept on the cache',
  prefer: 'prefers the cache',
};

let lastShares = [];
let lastSharesKey = '';

// The disks of other arrays that have files of a share: it was in another
// before. They are in the share all the same, and can be brought over.
function strayDisks(s) {
  const all = arraysOf(lastStatus && lastStatus.running ? lastStatus.status : null);
  const on = s.on_disks || [];
  if (s.config.pool) {
    const its = paritasPools.nameOf(s.config.pool);
    return its ? on.filter((d) => d !== its) : [];
  }
  const pooled = on.filter((d) => paritasPools.known().some((p) => p.pool.name === d));
  if (pooled.length) return pooled;
  if (all.length < 2) return [];
  const own = s.config.array ? all.find((a) => a.array_uuid === s.config.array) : all[0];
  if (!own) return [];
  const others = new Set(all.filter((a) => a !== own).flatMap((a) => a.devices.map((d) => d.name)));
  return (s.on_disks || []).filter((d) => others.has(d));
}

function strayFiles(s) {
  const e = disksNow()?.emptying;
  const name = s.config.name;
  const small = (...parts) => el('div', { className: 'small-text' }, ...parts);
  const button = (label, action) => {
    const b = el('button', { type: 'button', className: 'button small' }, label);
    b.dataset.gather = action;
    b.dataset.share = name;
    return b;
  };
  if (e && e.share === name && e.phase !== 'planning' && e.phase !== 'planned') {
    const total = Math.max(e.plan.bytes, e.bytes);
    const words = e.phase === 'moving' ? `Moving its files here: ${human(e.bytes)} of ${human(total)}${e.waiting ? ` (waiting: ${e.waiting})` : ''}` : `${e.left_count} of its files could not be moved here`;
    return small(words, ' ', ...(session.logged_in ? [e.phase === 'moving' ? null : button('Try Again', 'start'), button('Stop', 'stop')] : []));
  }
  const strays = strayDisks(s);
  if (!strays.length) return null;
  return small(`Also has files on ${strays.join(', ')}, where it does not belong. `, session.logged_in ? button('Move Them Here…', 'plan') : null);
}

async function gather(button) {
  const { share, gather: action } = button.dataset;
  button.disabled = true;
  let [ok, body] = await post('/api/empty', { action, ...(action === 'plan' ? { share } : {}) });
  if (ok && action === 'plan') {
    // The plan is made in the background; then it is asked for.
    let e = null;
    for (let i = 0; i < 600; i += 1) {
      await new Promise((r) => setTimeout(r, 500));
      await refresh();
      e = disksNow()?.emptying;
      if (!e || e.share !== share || e.phase !== 'planning') break;
    }
    if (!e || e.share !== share) [ok, body] = [false, { error: 'the plan was dropped' }];
    else if (e.plan.problems.length) [ok, body] = [false, { error: e.plan.problems.join('; ') }];
    else if (!e.plan.files) [ok, body] = [true, { done: `no file of ${share} is anywhere else` }];
    else if (window.confirm(`Move ${plural(e.plan.files, 'file', 'files')} (${human(e.plan.bytes)}) of ${share} to where it belongs?\n\nThe share can be used meanwhile. Each copy is read back and compared before the original is deleted.`)) [ok, body] = await post('/api/empty', { action: 'start' });
    else [ok, body] = [true, null];
    if (!(e && e.share === share && ok && body && /being moved/.test(body.done || ''))) await post('/api/empty', { action: 'stop' });
  }
  button.disabled = false;
  if (body) showNotice(ok ? 'ok' : 'crit', `${capitalise(ok ? body.done : body.error || 'That did not work')}.`);
  lastSharesKey = '';
  await refresh();
  refreshShares();
}

function renderShares(body) {
  const now = disksNow();
  const key = JSON.stringify([body, session.logged_in, paritasPools.known().map((p) => [p.pool.uuid, p.pool.name]), now && now.emptying && now.emptying.share ? now.emptying : null, arraysOf(lastStatus?.running ? lastStatus.status : null).map((a) => a.array_uuid)]);
  if (key === lastSharesKey) return;
  lastSharesKey = key;
  lastShares = body.shares || [];
  setMark('shares', lastShares.length ? String(lastShares.length) : '', '');
  $('share-new').hidden = !(session.logged_in && body.running);
  $('share-count').hidden = $('share-new').hidden || !lastShares.length;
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
      if (c.smb.recycle_days && c.smb.security !== 'off') {
        const bin = `recycle bin, ${c.smb.recycle_days} days`;
        network.append(el('div', { className: 'small-text' }, session.logged_in ? el('a', { href: `#/files/${encodeURIComponent(`share/${c.name}`)}/.recycle` }, bin) : bin));
      }
      if (c.smb.time_machine && c.smb.security !== 'off') network.append(el('div', { className: 'small-text' }, `Time Machine${c.smb.time_machine_gib ? `, up to ${c.smb.time_machine_gib} GiB` : ''}`));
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
      const rules = [c.pool ? 'every disk of the pool has a part' : ALLOCATIONS[c.allocation] || c.allocation];
      if (c.keep_together) rules.push('folders kept together');
      if (c.min_free) rules.push(`leave ${human(c.min_free)} free`);
      if (c.snapshots) rules.push(`snapshots: ${paritasSnapshots.words(c.snapshots)}`);
      if (c.cache && c.cache !== 'no') rules.push(CACHE_MODES[c.cache] || `cache ${c.cache}`);
      const actions = el('td', { className: 'actions' });
      if (session.logged_in) {
        const edit = el('button', { type: 'button', className: 'button small' }, 'Edit…');
        edit.dataset.shareEdit = c.name;
        const remove = el('button', { type: 'button', className: 'button small' }, 'Remove');
        remove.dataset.shareRemove = c.name;
        const snapshots = el('button', { type: 'button', className: 'button small' }, 'Snapshots…');
        snapshots.dataset.shareSnapshots = c.name;
        snapshots.setAttribute('aria-label', `Snapshots of ${c.name}`);
        actions.append(edit, snapshots, remove);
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
        holdsCell(s),
        place,
        el('td', { className: 'wrap' }, rules.join(', ')),
        el('td', { className: 'wrap' }, shareDisks(c), strayFiles(s)),
        network,
        actions,
      );
    }),
  );
}

// What a share held when last counted, in all and on each disk.
function holdsCell(s) {
  if (s.counting || !s.size) {
    return el(
      'td',
      { className: 'wrap muted' },
      s.counting ? 'Counting…' : 'Not counted',
      el('div', { className: 'small-text' }, s.on_disks.length ? `On ${s.on_disks.join(', ')}` : 'On no disk yet'),
    );
  }
  const files = (n) => `${n.toLocaleString()} ${n === 1 ? 'file' : 'files'}`;
  const all = s.size.held.reduce((sum, h) => ({ bytes: sum.bytes + h.bytes, files: sum.files + h.files }), { bytes: 0, files: 0 });
  const small = (...text) => el('div', { className: 'muted small-text' }, ...text);
  const when = new Date(s.size.at * 1000).toLocaleString([], { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
  return el(
    'td',
    { title: `Counted ${when}` },
    human(all.bytes),
    small(files(all.files)),
    ...s.size.held.map((h) => small(`${h.place}: ${human(h.bytes)}`)),
    s.size.unread ? el('div', { className: 'warn-text small-text' }, `${s.size.unread} folders could not be read`) : null,
    small(when),
  );
}

let sharesTimer = null;

async function refreshShares() {
  try {
    const response = await fetch('/api/shares', { cache: 'no-store' });
    if (response.ok) renderShares(await response.json());
  } catch {
    // The status poll reports a lost connection.
  }
  const counting = lastShares.some((s) => s.counting);
  $('share-count').disabled = counting;
  $('share-count').textContent = counting ? 'Counting…' : 'Count sizes';
  clearTimeout(sharesTimer);
  if (counting) sharesTimer = setTimeout(refreshShares, 2000);
}

$('share-count').addEventListener('click', async () => {
  const [ok, body] = await post('/api/shares/measure', {});
  if (!ok) showNotice('crit', capitalise(body.error || 'That did not work.'));
  refreshShares();
});

let editingShare = null;

// Which disks a share may use, with its array where there are several.
function shareDisks(c) {
  const status = lastStatus?.status;
  if (c.pool) return `The pool ${paritasPools.nameOf(c.pool) || 'it belongs to, which is not in use now'}`;
  const disks = c.disks ? c.disks.map((n) => `disk ${n}`).join(', ') : 'All disks';
  if (!c.array && !status?.beside?.length) return disks;
  const array = c.array ? arraysOf(status).find((a) => a.array_uuid === c.array) : status;
  const name = array ? array.name || 'Main' : 'an array that is not in use now';
  return c.disks ? `${disks} (${name})` : `All disks of ${name}`;
}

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
  const keep = String(c.smb.recycle_days || 0);
  if (![...$('share-recycle').options].some((o) => o.value === keep)) {
    $('share-recycle').append(el('option', { value: keep }, `Keep what is deleted for ${keep} days`));
  }
  $('share-recycle').value = keep;
  paritasSnapshots.fill(c.snapshots);
  $('share-smb').value = c.smb.security;
  $('share-hidden').checked = c.smb.hidden;
  $('share-tm').checked = Boolean(c.smb.time_machine);
  $('share-tm-gib').value = String(c.smb.time_machine_gib || 0);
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
  $('share-name').disabled = false;
  $('share-allocation').value = c.allocation;
  // Offered once there is a cache, or kept as set without one.
  $('share-cache').value = c.cache || 'no';
  $('share-cache-field').hidden = !lastStatus?.status?.cache && (c.cache || 'no') === 'no';
  $('share-together').checked = c.keep_together;
  $('share-minfree').value = String(Math.round((c.min_free / 2 ** 30) * 100) / 100);
  $('share-all').checked = !c.disks;
  // Asked only where there are several, or if its own is not in use now.
  const arrays = [lastStatus?.status, ...(lastStatus?.status?.beside || [])].filter(Boolean);
  const picks = arrays.map((a, i) => el('option', { value: i ? a.array_uuid : '' }, a.name || 'Main'));
  if (c.array && !arrays.some((a) => a.array_uuid === c.array)) {
    picks.push(el('option', { value: c.array }, 'An array that is not in use now'));
  }
  // Pools are places for a share as arrays are.
  for (const p of paritasPools.known()) picks.push(el('option', { value: `pool:${p.pool.uuid}` }, `${p.pool.name} (a pool)`));
  if (c.pool && !paritasPools.nameOf(c.pool)) picks.push(el('option', { value: `pool:${c.pool}` }, 'A pool that is not in use now'));
  $('share-array').replaceChildren(...picks);
  $('share-array').value = c.pool ? `pool:${c.pool}` : c.array && c.array !== lastStatus?.status?.array_uuid ? c.array : '';
  $('share-array-field').hidden = picks.length < 2;
  fillDiskPicks(c.disks);
  $('share-error').textContent = '';
  $('share-dialog').showModal();
  if (!share) $('share-name').focus();
}

function syncSmb() {
  const security = $('share-smb').value;
  $('share-smb-more').hidden = security === 'off' || security === 'public';
  $('share-smb-windows').hidden = security !== 'public' && security !== 'secure';
  const macs = security !== 'off' && security !== 'public' && $('share-tm').checked;
  $('share-tm-more').hidden = !macs;
  $('share-recycle-field').hidden = security === 'off' || macs;
  $('share-access-table').hidden = !lastUsers.length;
  $('share-nousers').hidden = Boolean(lastUsers.length);
  // A secure share's readers are everyone: only writing is chosen.
  for (const pick of $('share-access').querySelectorAll('select')) {
    pick.querySelector('option[value="read"]').disabled = security === 'secure';
    if (security === 'secure' && pick.value === 'read') pick.value = 'none';
  }
}

// The disks of the array that is chosen, by their own numbers: there may be
// gaps where one was taken out.
function fillDiskPicks(chosen) {
  const status = lastStatus?.status;
  const id = $('share-array').value;
  // None of this means anything in a pool.
  const pooled = id.startsWith('pool:');
  $('share-in-pool').hidden = !pooled;
  for (const part of document.querySelectorAll('#share-dialog .array-only')) part.hidden = pooled;
  if (pooled) {
    $('share-all').checked = true;
    $('share-cache').value = 'no';
    $('share-together').checked = false;
  }
  const array = id ? (status?.beside || []).find((a) => a.array_uuid === id) : status;
  $('share-disks').replaceChildren(
    ...(array?.devices || []).map((d) => {
      const number = Number(d.name.replace(/\D/g, ''));
      const box = el('input', { type: 'checkbox', value: String(number) });
      box.checked = !chosen || chosen.includes(number);
      return el('label', { className: 'confirm' }, box, el('span', {}, capitalise(d.name)));
    }),
  );
  syncDiskPicks();
}

function syncDiskPicks() {
  const all = $('share-all').checked;
  $('share-disks').setAttribute('aria-disabled', String(all));
  for (const box of $('share-disks').querySelectorAll('input')) box.disabled = all;
}

async function submitShare(event) {
  event.preventDefault();
  const name = $('share-name').value.trim();
  const renamed = editingShare && editingShare !== name;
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
    cache: $('share-cache').value,
    keep_together: $('share-together').checked,
    min_free: Math.round(gib * 2 ** 30),
    disks,
    array: $('share-array').value.startsWith('pool:') ? null : $('share-array').value || null,
    pool: $('share-array').value.startsWith('pool:') ? $('share-array').value.slice(5) : null,
    snapshots: paritasSnapshots.chosen(),
    smb: {
      security: $('share-smb').value,
      hidden: $('share-hidden').checked,
      read: access.filter((p) => p.value === 'read').map((p) => p.dataset.user),
      write: access.filter((p) => p.value === 'write').map((p) => p.dataset.user),
      ...($('share-tm-more').hidden
        ? { recycle_days: Number($('share-recycle').value) }
        : { recycle_days: 0, time_machine: true, time_machine_gib: Math.max(0, Math.round(Number($('share-tm-gib').value) || 0)) }),
    },
    nfs: { hosts: $('share-nfs').value.trim(), read_only: $('share-nfs-ro').checked },
  };
  if (renamed && !window.confirm(`Rename the share ${editingShare} to ${name}? Whoever uses it is cut off, and opens it by its new name. Docker projects and machines that name /mnt/user/${editingShare} have to be changed.`)) return;
  $('share-submit').disabled = true;
  if (renamed) {
    const [done, said] = await post('/api/share/rename', { name: editingShare, to: name });
    if (!done) {
      $('share-submit').disabled = false;
      $('share-error').textContent = capitalise(said.error || 'The share could not be renamed.');
      return;
    }
    editingShare = name;
  }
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
  const keeps = lastShares.find((s) => c0(s).name === name);
  if (!window.confirm(`Remove share ${name}?${keeps && c0(keeps).snapshots ? ' Its snapshots go with it.' : ''}`)) return;
  const [ok, body] = await post('/api/share/remove', { name });
  if (!ok && /not empty/.test(body.error || '')) {
    // It has files: say so, and ask for its name before deleting them.
    $('share-delete-intro').textContent = `${capitalise(body.error.replace(/: move or delete them first$/, ''))}.`;
    $('share-delete-label').textContent = `To delete share ${name} and everything in it, type its name`;
    $('share-delete-word').value = '';
    $('share-delete-error').textContent = '';
    $('share-delete-form').dataset.name = name;
    $('share-delete-dialog').showModal();
    $('share-delete-word').focus();
    return;
  }
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'The share could not be removed.'));
  lastSharesKey = '';
  refreshShares();
}

async function deleteShare(event) {
  event.preventDefault();
  const name = $('share-delete-form').dataset.name;
  if ($('share-delete-word').value.trim() !== name) {
    $('share-delete-error').textContent = `Type ${name} exactly to go on.`;
    return;
  }
  $('share-delete-submit').disabled = true;
  const [ok, body] = await post('/api/share/remove', { name, delete_files: true });
  $('share-delete-submit').disabled = false;
  if (!ok) {
    $('share-delete-error').textContent = body.error || 'The share could not be removed.';
    return;
  }
  $('share-delete-dialog').close();
  showNotice('ok', capitalise(body.done));
  lastSharesKey = '';
  refreshShares();
}
$('share-delete-form').addEventListener('submit', deleteShare);

// --- Users ---

let lastUsers = [];
let lastUsersKey = '';

async function refreshUsers() {
  $('user-new').hidden = !session.logged_in;
  if (!session.logged_in) {
    $('users-panel').hidden = true;
    $('user-shares-panel').hidden = true;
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
    const body = await response.json();
    renderUsers(body.users || [], body.web || []);
    renderUserShares(body.user_shares ?? null);
  } catch {
    // The status poll reports a lost connection.
  }
}

// Settings for each user's own share: whether they have one, and where.
let userSharesSaved;
function renderUserShares(share) {
  const names = lastShares.map((s) => c0(s).name);
  const select = $('user-shares-share');
  const changed = userSharesSaved !== share || select.options.length !== names.length;
  $('user-shares-panel').hidden = false;
  if (!changed) return;
  userSharesSaved = share;
  select.replaceChildren(...names.map((n) => el('option', { value: n }, n)));
  if (share && !names.includes(share)) select.append(el('option', { value: share }, `${share} (not mounted)`));
  $('user-shares-on').checked = Boolean(share);
  $('user-shares-on').disabled = !names.length && !share;
  if (share) select.value = share;
  syncUserShares();
}

function syncUserShares() {
  const on = $('user-shares-on').checked;
  $('user-shares-where').hidden = !on;
  const chosen = on ? $('user-shares-share').value || null : null;
  $('user-shares-save').disabled = chosen === userSharesSaved;
}

$('user-shares-on').addEventListener('change', syncUserShares);
$('user-shares-share').addEventListener('change', syncUserShares);
$('user-shares-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const share = $('user-shares-on').checked ? $('user-shares-share').value : null;
  $('user-shares-error').textContent = '';
  const [ok, body] = await post('/api/user/shares', { share });
  if (!ok) {
    $('user-shares-error').textContent = body.error || 'Not changed.';
    return;
  }
  showNotice('ok', `${capitalise(body.done)}.`);
  userSharesSaved = undefined;
  refreshUsers();
});

function renderUsers(users, logins) {
  if (!session.logged_in) return;
  const key = JSON.stringify([users, logins, lastShares.map((s) => c0(s).smb)]);
  $('users-panel').hidden = false;
  lastUsers = users;
  setMark('users', users.length ? String(users.length) : '', '');
  if (key === lastUsersKey) return;
  lastUsersKey = key;
  if (!users.length) {
    $('users').replaceChildren(
      el('tr', {}, el('td', { colSpan: 4, className: 'muted' }, 'No users yet: add one to sign in to SMB shares.')),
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
      const [login, change] = window.paritasPeople.cell(logins, u);
      return el(
        'tr',
        {},
        el('th', { scope: 'row' }, u),
        el('td', { className: access.length ? 'wrap' : 'wrap muted' }, access.join(', ') || 'None'),
        login,
        el('td', { className: 'actions' }, change, password, remove),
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

// Creating the array: a role for each unassigned disk.
// Storage › Unassigned Disks: the disks not in the array. The server reuses
// what it read from the disks until one changes, so asking is cheap.
const UNASSIGNED_EVERY_MS = 15000;
let unassignedReadAt = 0;
let lastUnassignedKey = '';
let unassignedDisks = [];

function connection(d) {
  const names = { sata: 'SATA', sas: 'SAS', nvme: 'NVMe', mmc: 'eMMC/SD', virtio: 'Virtual' };
  if (d.transport !== 'usb') return [names[d.transport] || '—', null];
  const mbps = d.link_mbps;
  if (!mbps) return ['USB', null];
  if (mbps >= 5000) return [`USB 3 (${mbps / 1000} Gbit/s)`, null];
  return [
    mbps >= 480 ? 'USB 2 (480 Mbit/s)' : `USB 1 (${mbps} Mbit/s)`,
    'Slow link: about 35 MB/s at most, shared with the other disks on the same hub. ' +
      'Plug it (or its hub) into a USB 3 port.',
  ];
}

function contentsText(c) {
  switch (c.kind) {
    case 'blank':
      return ['Blank', 'ok'];
    case 'this_array':
      return [`${capitalise(c.member)} of this array, not in use`, 'warn'];
    case 'replaced':
      return [`Was ${c.member} of this array, until it was replaced`, null];
    case 'filling':
      return [`Filled in part, to become ${c.member}`, null];
    case 'other_array':
      return [`${capitalise(c.member)} of another array`, 'warn'];
    case 'data':
      return ['Has data (partitions or a filesystem)', null];
    case 'in_use':
      return [capitalise(c.why || 'in use'), null];
    default:
      return [`Unreadable: ${c.why || 'it cannot be read'}`, 'crit'];
  }
}

// Whether a disk can be added now: there is an array, and every disk of it is
// in use, or it is stopped.
function canAddDisks() {
  if (!session.logged_in || !lastStatus) return false;
  const s = shownArray();
  return lastStatus.running ? !s.changing && s.members.every((m) => m.state === 'active') : Boolean(lastStatus.stopped?.array_uuid);
}

function renderUnassigned(disks) {
  setMark('unassigned', disks.length ? String(disks.length) : '', '');
  const canAdd = canAddDisks();
  const key = JSON.stringify([disks, canAdd, unassignedMounts]);
  if (key === lastUnassignedKey) return;
  lastUnassignedKey = key;
  if (!disks.length) {
    $('unassigned').replaceChildren(
      el('tr', {}, el('td', { colSpan: 8, className: 'muted' }, 'Every disk attached is in the array.')),
    );
    return;
  }
  $('unassigned').replaceChildren(
    ...disks.map((d) => {
      const [link, slow] = connection(d);
      const [what, tone] = contentsText(d.contents);
      const linkCell = el('td', {}, el('span', {}, link));
      // A disk in use by the system (the boot stick) is read only at boot.
      if (slow && d.contents.kind !== 'in_use') {
        linkCell.append(' ', el('span', { className: 'badge warn', title: slow }, 'Slow'));
        linkCell.title = slow;
      }
      return el(
        'tr',
        {},
        el('td', { className: 'mono' }, d.path),
        d.model ? el('td', {}, d.model) : el('td', { className: 'muted' }, '—'),
        d.serial ? el('td', { className: 'mono' }, d.serial) : el('td', { className: 'muted' }, '—'),
        el('td', { className: 'num' }, d.bytes ? human(d.bytes) : '—'),
        linkCell,
        healthCell({ health: d.health }),
        el('td', {}, tone ? el('span', { className: `badge ${tone}` }, what) : what, browseLine(d)),
        el('td', { className: 'actions' }, canAdd && usable(d) ? addButton(d) : null, erasable(d) ? eraseButton(d) : null),
      );
    }),
  );
}

// The places an unassigned disk is mounted at to browse it (Files).
let unassignedMounts = [];

// Under a disk's contents: where it is mounted to browse, or a button to.
function browseLine(d) {
  const mounted = unassignedMounts.filter((r) => r.disk === d.path);
  if (mounted.length) {
    const line = el('div', { className: 'browse-line' }, 'Mounted to browse: ');
    for (const r of mounted) {
      line.append(el('a', { href: window.paritasFiles.hashFor(r.place, '') }, r.label), ' ');
    }
    const off = el('button', { type: 'button', className: 'button small secondary' }, 'Unmount');
    off.dataset.diskUnmount = d.path;
    line.append(off);
    return line;
  }
  if (d.contents.kind !== 'data' || !window.paritasFiles) return null;
  const on = el('button', { type: 'button', className: 'button small secondary', title: 'Mount its filesystems to browse them in the File Explorer' }, 'Mount to browse');
  on.dataset.diskMount = d.path;
  return el('div', { className: 'browse-line' }, on);
}

async function mountDisk(button, on) {
  const disk = on ? button.dataset.diskMount : button.dataset.diskUnmount;
  button.disabled = true;
  const [ok, body] = await post(on ? '/api/disk/mount' : '/api/disk/unmount', { disk });
  button.disabled = false;
  setStepResult('unassigned-result', ok ? 'ok' : 'crit', ok ? `${capitalise(body.done)}.` : body.error || 'Not done.');
  lastUnassignedKey = '';
  refreshUnassigned(true);
}

function usable(d) {
  return d.contents.kind !== 'in_use' && d.contents.kind !== 'unreadable';
}

function addButton(d) {
  const button = el('button', { type: 'button', className: 'button secondary small' }, 'Add to array…');
  button.dataset.addDisk = d.path;
  return button;
}

// What the server erases: never a disk of this array, nor one in use.
const erasable = (d) => ['data', 'replaced', 'other_array', 'filling'].includes(d.contents.kind) && !unassignedMounts.some((r) => r.disk === d.path);

function eraseButton(d) {
  const button = el('button', { type: 'button', className: 'button danger-outline small' }, 'Erase…');
  button.addEventListener('click', () => window.paritasErase.disk(d));
  return button;
}

let adding = null;

// How much of a disk added as a data disk is used: no more than the
// smallest parity disk.
function addSizeNote(d) {
  const s = lastStatus?.running ? lastStatus.status : lastStatus?.stopped;
  const parity = (s?.members || []).filter((m) => m.name.startsWith('parity'));
  if (!parity.length) return 'It becomes a data disk.';
  const limit = Math.min(...parity.map((m) => m.bytes));
  const whole = d.data_bytes || d.bytes;
  return whole > limit
    ? `It becomes a data disk using ${human(limit)} of its ${human(whole)}: no more than the smallest ` +
        'parity disk (the rest is unused until parity is on larger disks). To add it as a parity disk, use Storage › Array › Assignment.'
    : 'It becomes a data disk. To add it as a parity disk instead, use Storage › Array › Assignment.';
}

function openAdd(path) {
  adding = unassignedDisks.find((d) => d.path === path);
  if (!adding) return;
  const d = adding;
  const several = Boolean(lastStatus?.status?.beside?.length);
  $('add-title').textContent = `Add ${d.path} to ${several ? shownArray().name || 'Main' : 'the array'}`;
  $('add-intro').textContent =
    `${[d.model, d.serial].filter(Boolean).join(' · ') || d.path}, ${human(d.bytes)}` +
    `${connection(d)[1] ? ', on a USB 2 link (folding it in will be slow)' : ''}. ` +
    addSizeNote(d);
  const dirty = d.contents.kind !== 'blank';
  $('add-erase').checked = false;
  $('add-erase-label').hidden = !dirty;
  $('add-erase-text').textContent = dirty
    ? `Erase ${d.path}: it is not blank (${contentsText(d.contents)[0].toLowerCase()}), and everything on it is lost.`
    : '';
  $('add-error').textContent = '';
  $('add-submit').disabled = dirty;
  $('add-submit').textContent = 'Add disk';
  $('add-dialog').showModal();
}

async function submitAdd(event) {
  event.preventDefault();
  if (!adding) return;
  $('add-error').textContent = '';
  $('add-submit').disabled = true;
  $('add-submit').textContent = 'Adding…';
  const [ok, body] = await post('/api/add', { disk: adding.path, erase: $('add-erase').checked, ...toArray() });
  $('add-submit').textContent = 'Add disk';
  if (!ok) {
    $('add-error').textContent = body.error || 'The disk could not be added.';
    $('add-submit').disabled = false;
    return;
  }
  $('add-dialog').close();
  showNotice('ok', `${capitalise(body.done)}.`);
  lastUnassignedKey = '';
  refreshUnassigned(true);
}

async function refreshUnassigned(force) {
  const show = session.logged_in && route === 'storage/unassigned';
  $('unassigned-panel').hidden = !session.logged_in || !lastUnassignedKey;
  $('unassigned-locked').hidden = session.logged_in;
  if (!session.logged_in) {
    lastUnassignedKey = '';
    $('unassigned').replaceChildren();
    return;
  }
  if (!show) return;
  if (!force && Date.now() - unassignedReadAt < UNASSIGNED_EVERY_MS) {
    // The array may have stopped or started since: that changes the
    // buttons, not the disks.
    if (lastUnassignedKey) renderUnassigned(unassignedDisks);
    return;
  }
  unassignedReadAt = Date.now();
  try {
    const response = await fetch('/api/disks', { cache: 'no-store' });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) {
      setStepResult('unassigned-result', 'crit', body.error || 'Cannot list the disks.');
      $('unassigned-panel').hidden = false;
      return;
    }
    unassignedDisks = body.disks;
    if (window.paritasFiles) {
      const roots = await window.paritasFiles.roots().catch(() => []);
      unassignedMounts = roots.filter((r) => r.place.startsWith('unassigned/'));
    }
    renderUnassigned(body.disks);
    $('unassigned-panel').hidden = false;
  } catch {
    // The status poll reports a lost connection.
  }
}

async function rescanUnassigned(button) {
  const before = new Set([...$('unassigned').querySelectorAll('td.mono:first-child')].map((td) => td.textContent));
  button.disabled = true;
  button.textContent = 'Looking…';
  const [ok, body] = await post('/api/rescan');
  if (ok) await new Promise((resolve) => setTimeout(resolve, 2000));
  await refreshUnassigned(true);
  button.disabled = false;
  button.textContent = 'Look for new disks';
  if (!ok) {
    setStepResult('unassigned-result', 'crit', body.error || 'Could not look for new disks.');
    return;
  }
  const found = [...$('unassigned').querySelectorAll('td.mono:first-child')]
    .map((td) => td.textContent)
    .filter((p) => !before.has(p));
  setStepResult(
    'unassigned-result',
    found.length ? 'ok' : 'off',
    found.length ? `Found ${found.join(', ')}.` : 'No new disk found. Some take a few seconds after going in: look again.',
  );
}

async function refreshSystem(force) {
  if (!session.logged_in) {
    $('system-panel').hidden = true;
    $('stick-panel').hidden = true;
    $('stick-none').hidden = true;
    $('web-login-panel').hidden = true;
    lastSystem = null;
    lastSystemKey = '';
    systemSaved = null;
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
    refreshWebLogin();
  } catch {
    // The status poll reports a lost connection.
  }
}

// ----- Updates: the version running, releases, installing one -----

// ----- Settings › Logs -----

async function refreshLogs() {
  if (!session.logged_in || route !== 'settings/logs') {
    $('logs-page').hidden = true;
    return;
  }
  $('logs-page').hidden = false;
  try {
    const response = await fetch('/api/logs', { cache: 'no-store' });
    const body = await response.json();
    if (!response.ok) {
      $('logs-note').hidden = false;
      $('logs-note').textContent = capitalise(body.error || 'Cannot read the logs kept.');
      $('logs-table').hidden = true;
      return;
    }
    renderLogs(body.logs);
  } catch {
    // The status poll reports a lost connection.
  }
}

function renderLogs(logs) {
  $('logs-note').hidden = logs.length > 0;
  $('logs-note').textContent = 'No logs are kept yet: the first is written when the system shuts down, or at its first warning.';
  $('logs-table').hidden = logs.length === 0;
  $('logs-body').replaceChildren(
    ...logs.map((l) =>
      el(
        'tr',
        null,
        el('td', null, l.boot),
        el('td', null, l.whole ? 'The whole log' : l.this_boot ? 'This boot’s warnings and errors so far' : 'Warnings and errors: it ended without a shutdown'),
        el('td', { className: 'num' }, human(l.bytes)),
        el('td', null, el('a', { href: `/api/logs/${encodeURIComponent(l.name)}`, download: '' }, 'Download')),
      ),
    ),
  );
}

let releasesRead = false;

// The mark in the menu, on every page: read now and then.
let updateMarkReadAt = 0;
const UPDATE_MARK_EVERY_MS = 10 * 60000;
let runsBeta = false;
function markUpdate(u) {
  updateMarkReadAt = Date.now();
  // Until 1.0.0 every version is a beta: whoever runs one is offered the next.
  runsBeta = /-/.test(u.running || '') || /^v?0\./.test(u.running || '');
  if (u.restart_needed) setMark('update', 'Restart', 'warn');
  else setMark('update', u.newer ? 'New' : '', 'busy');
}

async function refreshUpdate(entered) {
  if (!session.logged_in || route !== 'settings/update') {
    $('update-page').hidden = true;
    if (!session.logged_in || Date.now() - updateMarkReadAt < UPDATE_MARK_EVERY_MS) return;
    updateMarkReadAt = Date.now();
    try {
      const response = await fetch('/api/update', { cache: 'no-store' });
      if (response.ok) markUpdate((await response.json()).update);
    } catch {
      // The status poll reports a lost connection.
    }
    return;
  }
  if (entered) releasesRead = false;
  // Not only on entering: a reload enters before the login is known.
  if (!releasesRead) {
    if (await readPrefs()) {
      $('update-announce').checked = dashPrefs.announce_releases !== false;
      $('update-development').checked = Boolean(dashPrefs.development_releases);
    }
  }
  try {
    const response = await fetch('/api/update', { cache: 'no-store' });
    const body = await response.json();
    if (!response.ok) {
      $('update-page').hidden = false;
      $('update-unsupported').hidden = false;
      $('update-unsupported').textContent = capitalise(body.error || 'Cannot read where updates stand.');
      return;
    }
    renderUpdate(body.update);
  } catch {
    // The status poll reports a lost connection.
  }
  if (!releasesRead && !$('update-releases-panel').hidden) {
    releasesRead = true;
    loadReleases();
  }
}

function renderUpdate(u) {
  $('update-page').hidden = false;
  const unsupported = u.unsupported || '';
  $('update-unsupported').hidden = !unsupported;
  $('update-unsupported').textContent = capitalise(unsupported);
  $('update-releases-panel').hidden = !!unsupported;
  $('update-file-panel').hidden = !!unsupported;
  const job = u.job;
  const running = job && job.phase !== 'done' && job.phase !== 'failed';
  $('update-job').hidden = !running;
  if (running) {
    const pct = job.total ? (job.done * 100) / job.total : 0;
    const phase = { downloading: 'Downloading', unpacking: 'Putting it on the stick', checking: 'Checking its signature', installing: 'Installing' }[job.phase] || capitalise(job.phase);
    $('update-job-text').textContent = `${phase}: ${job.what}${job.total ? ` · ${pct.toFixed(0)}% of ${human(job.total)}` : ''}`;
    const bar = $('update-job-bar');
    if (job.total) bar.value = pct;
    else bar.removeAttribute('value');
  }
  const modified = [];
  if (u.running_unsigned) modified.push(`The system running (${u.running}) was installed from an unsigned file: it is a modified Paritas OS, not the project’s, and cannot be supported.`);
  if (u.restart_needed && u.installed_unsigned) modified.push(`The system that starts next (${u.installed}) is unsigned: a modified Paritas OS.`);
  $('update-modified').hidden = !modified.length;
  $('update-modified').textContent = modified.join(' ');
  $('update-failed').hidden = !(job && job.phase === 'failed');
  if (job && job.phase === 'failed') $('update-failed').textContent = `The update failed: ${job.message}`;
  $('update-restart').hidden = !u.restart_needed;
  if (u.restart_needed) {
    $('update-restart-text').textContent = `Paritas ${u.installed} is on the stick. Restart the system to start it.`;
  }
  $('update-rollback').hidden = !!unsupported || !u.previous || running;
  if (u.previous) $('update-rollback').title = `Make ${u.previous} the version that starts`;
  const facts = [['Running', u.running + (u.booted_from === 'paritas.previous' ? ' (the previous version, chosen at boot)' : '')]];
  if (u.installed && u.restart_needed) facts.push(['Next start', u.installed]);
  if (!unsupported) {
    facts.push(['Previous', u.previous ? `${u.previous}, kept to start instead` : 'None kept']);
    facts.push(['Stick', `${human(u.free)} free of ${human(u.bytes)}`]);
  }
  $('update-facts').replaceChildren(...facts.flatMap(([k, v]) => [el('span', { className: 'field-label' }, k), el('span', {}, v)]));
  markUpdate(u);
  for (const b of document.querySelectorAll('#update-releases [data-install]')) b.disabled = running;
  $('update-file-submit').disabled = running;
}

async function loadReleases() {
  $('update-releases-note').textContent = 'Reading the releases published…';
  $('update-releases').replaceChildren();
  let body;
  let ok = false;
  try {
    const response = await fetch('/api/update/releases', { cache: 'no-store' });
    ok = response.ok;
    body = await response.json();
  } catch {
    body = { error: 'Lost contact with the web server.' };
  }
  if (!ok) {
    $('update-releases-note').textContent = `${capitalise(body.error || 'Cannot read the releases.')} You can still install a release downloaded by hand, below.`;
    return;
  }
  releases = body.releases || [];
  drawReleases();
}

// The releases last read; development versions only when they are asked
// for.
let releases = [];

function drawReleases() {
  const finished = releases.filter((r) => r.newer && !r.prerelease);
  const newer = finished.length || !runsBeta ? finished : releases.filter((r) => r.newer).slice(0, 1);
  const list = releases.filter((r) => !r.prerelease || newer.includes(r) || $('update-development').checked);
  $('update-releases-note').textContent = !releases.length
    ? 'No release is published yet.'
    : !releases.some((r) => !r.prerelease)
      ? newer.length
        ? `${newer[0].version} is newer than the beta running. Tick “Show development versions” to see all of them.`
        : 'No finished release is published yet, only development versions.'
    : newer.length
      ? `${newer[0].version} is newer than the version running.`
      : 'The version running is the newest.';
  $('update-releases').replaceChildren(
    ...list.slice(0, 10).map((r) => {
      const head = el(
        'div',
        { className: 'release-head' },
        el('strong', {}, r.name || r.version),
        r.published ? el('span', { className: 'muted' }, new Date(r.published).toLocaleDateString()) : null,
        r.prerelease ? el('span', { className: 'badge warn' }, 'Development') : null,
        r.newer ? el('span', { className: 'badge ok' }, 'Newer') : null,
      );
      const actions = el('span', { className: 'release-actions' });
      if (r.notes) {
        const notes = el('button', { type: 'button', className: 'button small secondary reads' }, 'Release Notes');
        notes.addEventListener('click', () => openRelease(r));
        actions.append(notes);
      }
      if (r.zip_url) {
        const button = el('button', { type: 'button', className: `button small${r.newer ? '' : ' secondary'}` }, 'Install…');
        button.dataset.install = r.version;
        button.addEventListener('click', () => installRelease(r));
        actions.append(button);
      }
      head.append(actions);
      return el('li', {}, head);
    }),
  );
}

$('update-development').addEventListener('change', async () => {
  drawReleases();
  await savePrefs((p) => (p.development_releases = $('update-development').checked));
  updateMarkReadAt = 0;
});
$('update-announce').addEventListener('change', () => savePrefs((p) => (p.announce_releases = $('update-announce').checked)));

// What is new in a release, as its page on GitHub has it.
function openRelease(r) {
  $('release-title').textContent = r.name || `Paritas ${r.version}`;
  const words = [r.published ? `Published ${new Date(r.published).toLocaleDateString()}` : '', r.prerelease ? 'a development version' : ''];
  $('release-about').textContent = words.filter(Boolean).join(' · ');
  $('release-text').replaceChildren(...window.paritasMarkdown(r.notes));
  $('release-link').href = `https://github.com/ParitasStorage/ParitasOS/releases/tag/v${encodeURIComponent(r.version)}`;
  $('release-dialog').showModal();
  $('release-text').scrollTop = 0;
}

async function installRelease(r) {
  const what = r.newer ? `Install Paritas ${r.version}?` : `Install Paritas ${r.version}, which is not newer than the version running?`;
  if (!window.confirm(`${what} It is downloaded (${human(r.zip_size)}), checked and put on the stick; it starts at the next restart, and the version running is kept to start instead.`)) return;
  const [ok, body] = await post('/api/update/install', { version: r.version });
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'The update could not start.'));
  refreshUpdate(false);
}

$('update-unsigned').addEventListener('change', () => {
  const on = $('update-unsigned').checked;
  $('update-unsigned-warning').hidden = !on;
  $('update-file-submit').textContent = on ? 'Upload and install, unsigned if need be' : 'Upload and install';
  $('update-file-submit').classList.toggle('danger', on);
});

$('update-file-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const file = $('update-file').files[0];
  if (!file) return;
  $('update-file-error').textContent = '';
  $('update-file-submit').disabled = true;
  $('update-file-submit').textContent = 'Uploading…';
  let ok = false;
  let body = {};
  try {
    const response = await fetch($('update-unsigned').checked ? '/api/update/upload?unsigned=1' : '/api/update/upload', {
      method: 'POST',
      headers: { 'Content-Type': 'application/zip', 'X-Paritas-CSRF': session.csrf || '' },
      body: file,
    });
    ok = response.ok;
    try {
      body = await response.json();
    } catch {
      body = { error: `The web server answered ${response.status}.` };
    }
    if (response.status === 401) endSession();
  } catch {
    body = { error: 'Lost contact with the web server during the upload.' };
  }
  $('update-file-submit').disabled = false;
  $('update-file-submit').textContent = $('update-unsigned').checked ? 'Upload and install, unsigned if need be' : 'Upload and install';
  if (!ok) {
    $('update-file-error').textContent = capitalise(body.error || 'The release could not be installed.');
    return;
  }
  $('update-file').value = '';
  showNotice('ok', capitalise(body.done));
  refreshUpdate(false);
});

$('update-rollback').addEventListener('click', async () => {
  if (!window.confirm('Make the previous version, kept on the stick, the one that starts? The version running becomes the previous one. It takes effect at the next restart.')) return;
  const [ok, body] = await post('/api/update/rollback', {});
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'Could not change the version that starts.'));
  refreshUpdate(false);
});

$('update-restart-now').addEventListener('click', restartSystem);

// ----- The USB stick: its state, and backups of its settings -----

async function refreshStick() {
  if (!session.logged_in) {
    $('stick-panel').hidden = true;
    $('stick-none').hidden = true;
    return;
  }
  if (route !== 'settings/boot') return;
  try {
    const response = await fetch('/api/stick', { cache: 'no-store' });
    if (!response.ok) return;
    renderStick((await response.json()).stick);
  } catch {
    // The status poll reports a lost connection.
  }
}

function renderStick(s) {
  $('stick-panel').hidden = !s || !s.present;
  $('stick-none').hidden = Boolean(s && s.present);
  if (!s || !s.present) return;
  let alert = '';
  if (!s.device) alert = 'The stick is not mounted: settings cannot be saved. Check that it is plugged in.';
  else if (s.read_only) {
    alert = 'The stick is read-only: the system made it so after an error, and settings cannot be saved. ' +
      'It may be failing: download a backup, and replace it.';
  }
  $('stick-alert').hidden = !alert;
  $('stick-alert-text').textContent = alert;
  const facts = [];
  if (s.disk) {
    facts.push(['Disk', `${s.disk}${s.disk_bytes ? `, ${human(s.disk_bytes)}` : ''}`]);
    if (s.model) facts.push(['Model', s.model]);
    if (s.serial) facts.push(['Serial', s.serial]);
    const [link, slow] = connection(s);
    facts.push(['Connection', slow ? `${link}: enough for the boot disk` : link]);
  }
  if (s.device) {
    facts.push(['Partition', s.device]);
    facts.push(['Space', `${human(s.free)} free of ${human(s.bytes)}`]);
  }
  if (s.io_errors != null) facts.push(['I/O errors', s.io_errors ? `${s.io_errors} since the system started` : 'None since the system started']);
  if (s.written != null) facts.push(['Written', `${human(s.written)} since the system started`]);
  $('stick-facts').replaceChildren(...facts.flatMap(([k, v]) => [el('span', { className: 'field-label' }, k), el('span', {}, v)]));
  const list = s.backups || [];
  const offer = s.unconfigured && list.length ? list[0] : null;
  if (s && s.present) window.paritasStick.draw(s);
  $('stick-offer').hidden = !offer;
  if (offer) {
    $('stick-offer-text').textContent =
      `This stick has no settings yet. The newest backup on the array was made ${new Date(offer.time * 1000).toLocaleString()}: restore it to carry on as before.`;
    $('stick-offer-restore').onclick = () => askRestore(offer);
  }
  $('stick-backups').replaceChildren(
    ...(list.length
      ? list.map((b) => {
          const where = [b.path, ...(b.copies || [])].map((p) => (p.match(/\/disk(\d+)\//) || [])[1]).filter(Boolean);
          const button = el('button', { type: 'button', className: 'button small secondary' }, 'Restore');
          button.addEventListener('click', () => askRestore(b));
          return el(
            'li',
            { className: 'with-action' },
            el(
              'span',
              {},
              el('span', {}, new Date(b.time * 1000).toLocaleString()),
              ' ',
              el('span', { className: 'muted' }, `${human(b.bytes)} · on ${where.length > 1 ? 'disks' : 'disk'} ${where.join(', ') || '?'}`),
            ),
            button,
          );
        })
      : [el('li', { className: 'muted' }, 'None yet: the first is made 10 minutes after the array starts.')]),
  );
}

// What a restore replaces, as chosen.
function restoreParts() {
  if ($('restore-form').querySelector('[name="restore-what"]:checked').value === 'all') return [];
  return [...$('restore-parts').querySelectorAll('input:checked')].map((b) => b.value);
}

function syncRestore() {
  const some = $('restore-form').querySelector('[name="restore-what"]:checked').value === 'some';
  $('restore-parts').hidden = !some;
  const parts = restoreParts();
  const now = some && parts.length && parts.every((p) => ['shares', 'notifications'].includes(p));
  $('restore-submit').disabled = some && !parts.length;
  $('restore-warning').textContent = some
    ? `What you choose is replaced by the backup’s, the rest stays as it is. ${now ? 'It is used at once.' : 'The system uses it once it restarts.'}${parts.includes('shares') && !parts.includes('users') ? ' Shares for certain users need those users: restore them too, or add them again.' : ''}`
    : 'Every setting on the stick is replaced by the backup’s: shares, users and their passwords, the web password, network, notifications. Anything changed since it was made is lost. The system uses them once it restarts.';
}
$('restore-form').addEventListener('change', syncRestore);

// The file chosen to be sent, if it is not a backup on the array.
let restoreFile = null;

function askRestore(backup) {
  restoreFile = backup.file || null;
  $('restore-form').reset();
  syncRestore();
  $('restore-intro').textContent = restoreFile ? `The backup ${restoreFile.name}.` : `The backup made ${new Date(backup.time * 1000).toLocaleString()} (${backup.path}).`;
  $('restore-error').textContent = '';
  $('restore-form').dataset.path = backup.path || '';
  $('restore-dialog').showModal();
}

$('restore-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  $('restore-submit').disabled = true;
  const parts = restoreParts();
  const [ok, body] = restoreFile ? await sendBackup(restoreFile, parts) : await post('/api/stick/restore', { path: $('restore-form').dataset.path, parts });
  $('restore-submit').disabled = false;
  if (!ok) {
    $('restore-error').textContent = capitalise(body.error || 'The settings could not be restored.');
    return;
  }
  $('restore-dialog').close();
  if (/restart the system/.test(body.done)) $('stick-restored').hidden = false;
  showNotice('ok', capitalise(body.done));
  refreshStick();
  lastSharesKey = '';
  refreshShares();
});

// A backup downloaded before, sent back.
$('stick-upload').addEventListener('click', () => $('stick-file').click());
$('stick-file').addEventListener('change', () => {
  const file = $('stick-file').files[0];
  $('stick-file').value = '';
  if (file) askRestore({ file });
});

async function sendBackup(file, parts) {
  try {
    const response = await fetch(`/api/stick/upload?parts=${parts.join(',')}`, { method: 'POST', headers: { 'Content-Type': 'application/x-tar', 'X-Paritas-CSRF': session.csrf || '' }, body: file });
    return [response.ok, await response.json().catch(() => ({}))];
  } catch {
    return [false, { error: 'the upload did not get through' }];
  }
}

$('stick-restart').addEventListener('click', restartSystem);

$('stick-backup').addEventListener('click', async () => {
  $('stick-backup').disabled = true;
  const [ok, body] = await post('/api/stick/backup', {});
  $('stick-backup').disabled = false;
  showNotice(ok ? 'ok' : 'crit', ok ? capitalise(body.done) : body.error || 'The backup failed.');
  refreshStick();
});

// Asks first, then turns the server off or restarts it.
async function power(button, path, question, failed) {
  if (!window.confirm(question)) return;
  button.disabled = true;
  const [ok, body] = await post(path, {});
  button.disabled = false;
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || failed));
}

function restartSystem(event) {
  power(event.currentTarget, '/api/system/restart', 'Restart the system now? The array stops, and the shares and this page are away until it is back, in a few minutes.', 'The system could not be restarted.');
}

$('system-restart').addEventListener('click', restartSystem);
$('system-off').addEventListener('click', (event) => power(
  event.currentTarget, '/api/system/off',
  'Turn the server off now? The shares and this page are away until someone turns it on again, at its power button.',
  'The system could not be turned off.',
));

function renderSystem(info) {
  // A read that was under way when the session ended shows nothing.
  if (!session.logged_in) return;
  lastSystem = info;
  $('system-panel').hidden = false;
  const key = JSON.stringify(info);
  if (key === lastSystemKey) return;
  lastSystemKey = key;
  const s = info.settings;
  $('root-open').hidden = !info.managed;
  $('system-unmanaged').hidden = info.managed;
  $('system-root-warning').hidden = !info.managed || info.root_password_set;
  $('system-note').hidden = !info.managed;
  $('system-actions').hidden = !info.managed;
  $('system-power').hidden = !info.managed;
  for (const f of systemFields()) f.disabled = !info.managed;
  $('system-version-label').hidden = $('system-version').hidden = !info.version;
  $('system-version').textContent = info.version || '';
  $('system-clock-label').hidden = $('system-clock').hidden = !info.time;
  if (info.time) {
    $('system-clock').replaceChildren(
      new Date(info.time * 1000).toLocaleString(),
      el('span', { className: 'muted' }, info.clock_synced ? ' · kept right by NTP' : ' · not kept by NTP'),
    );
  }
  // How far the server's clock is from this computer's, as just read.
  const skew = info.time ? info.time - Math.round(Date.now() / 1000) : 0;
  const wrong = info.managed && !info.clock_synced && Math.abs(skew) > 120;
  $('system-clock-warning').hidden = !wrong;
  if (wrong) {
    $('system-clock-text').textContent =
      `The server’s clock is ${duration(Math.abs(skew))} ${skew < 0 ? 'behind' : 'ahead of'} this ` +
      'computer’s, so notifications and health readings get the wrong times. Without internet ' +
      'access it cannot set itself.';
  }
  const [kernel, tone] = {
    'in-use': ['In use.', 'ok-text'],
    'next-start': ['Used from the next restart on.', 'warn-text'],
    'left-out': ['Left out: the system did not come up with them. Change them to have them tried again.', 'crit-text'],
  }[info.kernel_options_state] || ['', ''];
  $('system-kernel-state').textContent = kernel;
  $('system-kernel-state').className = `field-note ${tone}`;
  $('system-kernel-state').hidden = !kernel;
  $('system-root-state').replaceChildren(
    info.root_password_set ? el('span', { className: 'badge ok' }, 'Set') : el('span', { className: 'badge warn' }, 'Not set'),
    el('span', { className: 'muted' }, ' · for the console only'),
  );
  $('side-host').textContent = s.hostname;
  // What is set, as the form would send it: edits in progress are kept
  // unless what is set changed under them.
  const was = systemSaved;
  systemSaved = JSON.stringify(systemSettingsOf(s));
  if (!systemChanged() || was !== systemSaved) fillSystem(info);
  syncSystemActions();
}

function systemFields() {
  return ['system-hostname', 'system-timezone', 'system-timeservers', 'system-kernel', 'system-keys'].map($);
}

// The settings as saved, in the form's terms.
function systemSettingsOf(s) {
  return {
    hostname: s.hostname,
    timezone: s.timezone,
    time_servers: s.time_servers || [],
    kernel_options: s.kernel_options || '',
    network: {
      ...(s.network.mode === 'static'
        ? { mode: 'static', interface: s.network.interface, address: s.network.address, gateway: s.network.gateway || null, dns: s.network.dns }
        : { mode: 'dhcp' }),
      vlans: (s.network.vlans || []).map((v) => ({
        interface: v.interface,
        id: v.id,
        ...(v.mode === 'static' ? { mode: 'static', address: v.address, gateway: v.gateway || null, dns: v.dns || [] } : { mode: v.mode }),
      })),
    },
    ssh_keys: s.ssh_keys,
  };
}

// The settings as the form has them.
function systemForm() {
  return {
    hostname: $('system-hostname').value.trim(),
    timezone: $('system-timezone').value,
    time_servers: $('system-timeservers').value.split(/[\s,]+/).filter(Boolean),
    kernel_options: $('system-kernel').value.split(/\s+/).filter(Boolean).join(' '),
    // Changed on Settings › Network.
    network: lastSystem ? systemSettingsOf(lastSystem.settings).network : { mode: 'dhcp', vlans: [] },
    ssh_keys: $('system-keys').value.split('\n').map((k) => k.trim()).filter((k) => k && !k.startsWith('#')),
  };
}

let systemSaved = null;

function systemChanged() {
  return systemSaved !== null && JSON.stringify(systemForm()) !== systemSaved;
}

function syncSystemActions() {
  const changed = systemChanged();
  $('system-submit').disabled = !changed;
  $('system-reset').disabled = !changed;
  $('system-state').textContent = changed ? 'Not applied yet' : 'No changes';
  $('system-state').className = `apply-state ${changed ? 'warn-text' : 'muted'}`;
  $('system-actions').classList.toggle('changed', changed);
  $('system-mdns').textContent = `${$('system-hostname').value.trim() || '<name>'}.local`;
}

// "about 8 months", "3 minutes": a rough length of time.
function duration(secs) {
  const units = [
    [365.25 * 86400, 'year', 'years'],
    [30.44 * 86400, 'month', 'months'],
    [86400, 'day', 'days'],
    [3600, 'hour', 'hours'],
    [60, 'minute', 'minutes'],
  ];
  for (const [size, one, many] of units) {
    if (secs >= size) return `about ${plural(Math.round(secs / size), one, many)}`;
  }
  return plural(Math.round(secs), 'second', 'seconds');
}

async function setClock(button) {
  button.disabled = true;
  const [ok, body] = await post('/api/system/clock', { time: Math.round(Date.now() / 1000) });
  button.disabled = false;
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'That did not work.'));
  refreshSystem(true);
}

function fillSystem(info) {
  const s = info.settings;
  $('system-hostname').value = s.hostname;
  const zones = info.timezones.includes(s.timezone) ? info.timezones : [s.timezone, ...info.timezones];
  $('system-timezone').replaceChildren(...zones.map((z) => el('option', { value: z }, z.replaceAll('_', ' '))));
  $('system-timezone').value = s.timezone;
  $('system-timeservers').value = (s.time_servers || []).join(' ');
  $('system-kernel').value = s.kernel_options || '';
  $('system-keys').value = s.ssh_keys.join('\n');
  $('system-error').textContent = '';
}

// ----- A network change waiting to be confirmed, shown on every page -----

// When it is undone, by this computer's clock; null when none waits.
let netDeadline = null;
let netPending = null;
let netHost = '';
let netReadAt = 0;
let netTimer = null;
const NET_EVERY_MS = 30000;

async function refreshPendingNetwork(force) {
  if (!session.logged_in) {
    showPendingNetwork(null);
    return;
  }
  // Read often while one waits, else now and then (another page, or the
  // shell, may have changed the network).
  if (!force && !netPending && Date.now() - netReadAt < NET_EVERY_MS) return;
  netReadAt = Date.now();
  try {
    const response = await fetch('/api/system', { cache: 'no-store' });
    if (!response.ok) return;
    const info = (await response.json()).system;
    netHost = info.settings.hostname;
    showPendingNetwork(info.pending_network || null, info.time);
  } catch {
    // Unreachable: perhaps the address changed. The countdown goes on.
  }
}

function showPendingNetwork(pending, serverTime) {
  netPending = pending;
  netDeadline = pending ? Date.now() + Math.max(0, pending.until - serverTime) * 1000 : null;
  clearInterval(netTimer);
  netTimer = pending ? setInterval(drawPendingNetwork, 1000) : null;
  drawPendingNetwork();
}

function networkWords(n) {
  const vlans = (n.vlans || []).map((v) => `VLAN ${v.id} on ${v.interface}`);
  return [n.mode === 'static' ? `${n.address} on ${n.interface}` : 'DHCP', ...vlans].join(', ');
}

function drawPendingNetwork() {
  const p = netPending;
  $('net-pending').hidden = !p;
  if (!p) return;
  const left = Math.max(0, Math.round((netDeadline - Date.now()) / 1000));
  $('net-pending-text').textContent = left
    ? `The network is now set to ${networkWords(p.new)}. Unless kept, it goes back to ${networkWords(p.old)} in ${left} s.`
    : `The time is up: the network goes back to ${networkWords(p.old)}.`;
  // Where to keep it from, when this page's address no longer works.
  const port = location.port ? `:${location.port}` : '';
  const at = p.new.mode === 'static' ? p.new.address.split('/')[0] : `${netHost}.local`;
  const url = `${location.protocol}//${at.includes(':') ? `[${at}]` : at}${port}/`;
  $('net-pending-where').replaceChildren(
    'If this page stops answering, open ',
    el('a', { href: url }, url),
    ', log in, and keep them there. Kept, they stay after a restart; otherwise a restart goes back too.',
  );
  if (!left) {
    clearInterval(netTimer);
    netTimer = null;
    setTimeout(() => refreshPendingNetwork(true), 3000);
  }
}

async function answerPendingNetwork(keep) {
  const [ok, body] = await post(keep ? '/api/system/network/confirm' : '/api/system/network/revert', {});
  if (!ok) showNotice('crit', capitalise(body.error || 'That did not work.'));
  else showNotice('ok', capitalise(body.done));
  await refreshPendingNetwork(true);
  refreshSystem(true);
  window.paritasNetwork?.refresh();
}

async function submitSystem(event) {
  event.preventDefault();
  if (!systemChanged()) return;
  const settings = systemForm();
  $('system-submit').disabled = true;
  $('system-error').textContent = '';
  const [ok, body] = await post('/api/system', settings);
  if (!ok) {
    $('system-error').textContent = body.error || 'That did not work.';
    syncSystemActions();
    return;
  }
  // Applied: what is set is now what the form has.
  systemSaved = JSON.stringify(settings);
  syncSystemActions();
  showNotice('ok', capitalise(body.done));
  refreshSystem(true);
  refreshPendingNetwork(true);
}

function resetSystem() {
  if (lastSystem) fillSystem(lastSystem);
  syncSystemActions();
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

// --- Notifications ---

const LEVELS = {
  info: { label: 'Info', tone: 'busy' },
  warning: { label: 'Warning', tone: 'warn' },
  alert: { label: 'Alert', tone: 'crit' },
};

// "5 minutes ago", "yesterday", or a date.
function ago(secs) {
  const d = Math.max(0, Date.now() / 1000 - secs);
  if (d < 60) return 'just now';
  if (d < 3600) return plural(Math.floor(d / 60), 'minute ago', 'minutes ago');
  if (d < 86400) return plural(Math.floor(d / 3600), 'hour ago', 'hours ago');
  if (d < 2 * 86400) return 'yesterday';
  if (d < 14 * 86400) return `${Math.floor(d / 86400)} days ago`;
  return new Date(secs * 1000).toLocaleDateString();
}

let notesKey = '';
let notesReadAt = 0;
const NOTES_EVERY_MS = 10000;

async function refreshNotes(force) {
  if (!session.logged_in) {
    notesKey = '';
    return;
  }
  if (!force && Date.now() - notesReadAt < NOTES_EVERY_MS) return;
  notesReadAt = Date.now();
  try {
    const response = await fetch('/api/notifications', { cache: 'no-store' });
    if (response.ok) renderNotes(await readJson(response));
  } catch {
    // The status poll reports a lost connection.
  }
}

function renderNotes(list) {
  if (!session.logged_in) return;
  const unread = list.notifications.filter((n) => !n.read);
  $('bell').hidden = false;
  $('bell-count').hidden = !list.unread;
  $('bell-count').textContent = list.unread > 99 ? '99+' : String(list.unread);
  setMark(
    'notes',
    list.unread ? $('bell-count').textContent : '',
    unread.some((n) => n.level === 'alert') ? 'crit' : unread.some((n) => n.level === 'warning') ? 'warn' : 'busy',
  );
  $('bell').title = list.unread ? plural(list.unread, 'unread notification', 'unread notifications') : 'Notifications';
  $('bell').dataset.level = unread.some((n) => n.level === 'alert')
    ? 'alert'
    : unread.some((n) => n.level === 'warning')
      ? 'warning'
      : '';
  $('notes-panel').hidden = false;
  $('notes-actions').hidden = false;
  $('notes-read').disabled = !list.unread;
  $('notes-clear').disabled = !list.notifications.length;
  // Times move on: redraw at least each minute.
  const key = JSON.stringify([list, Math.floor(Date.now() / 60000)]);
  if (key === notesKey) return;
  notesKey = key;
  renderLatestNotes(list);
  if (!list.notifications.length) {
    $('notes').replaceChildren(el('li', { className: 'muted empty' }, 'No notifications.'));
    return;
  }
  $('notes').replaceChildren(...list.notifications.map((n) => noteItem(n, true)));
}

// One notification, as listed; with a "Mark read" button if unread and
// `markable`.
function noteItem(n, markable) {
  const level = LEVELS[n.level] || LEVELS.info;
  const when = el('time', { className: 'muted' }, ago(n.time));
  when.dateTime = new Date(n.time * 1000).toISOString();
  when.title = new Date(n.time * 1000).toLocaleString();
  const head = el(
    'div',
    { className: 'note-head' },
    el('span', { className: `badge ${level.tone}` }, level.label),
    el('strong', { className: 'note-subject' }, n.subject),
    when,
  );
  if (!n.read && markable) {
    const read = el('button', { type: 'button', className: 'button small' }, 'Mark read');
    read.dataset.noteRead = n.id;
    head.append(read);
  }
  return el(
    'li',
    { className: n.read ? 'note-item' : 'note-item unread' },
    head,
    n.body ? el('p', { className: 'note-body' }, n.body) : null,
  );
}

// The latest few, in the bell's menu and on the Dashboard.
function renderLatestNotes(list) {
  const latest = list.notifications.slice(0, 5);
  const none = () => el('li', { className: 'muted empty' }, 'No notifications.');
  $('bell-list').replaceChildren(...(latest.length ? latest.map((n) => noteItem(n, false)) : [none()]));
  $('bell-read').disabled = !list.unread;
  $('dash-notes').replaceChildren(...(latest.length ? latest.map((n) => noteItem(n, false)) : [none()]));
  $('dash-notes-locked').hidden = true;
  $('dash-notes-all').hidden = false;
}

function openBell() {
  if ($('bell').hidden) return;
  refreshNotes(true);
  $('bell-menu').hidden = false;
  $('bell').setAttribute('aria-expanded', 'true');
}

function closeBell() {
  $('bell-menu').hidden = true;
  $('bell').setAttribute('aria-expanded', 'false');
}

async function markNotesRead(ids) {
  const [ok, body] = await post('/api/notifications/read', ids ? { ids } : {});
  if (!ok) showNotice('crit', capitalise(body.error || 'That did not work.'));
  refreshNotes(true);
}

async function clearNotes() {
  if (!window.confirm('Clear every notification? They cannot be brought back.')) return;
  const [ok, body] = await post('/api/notifications/clear', {});
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'That did not work.'));
  refreshNotes(true);
}

// --- Settings › Notification Delivery ---

let notifyInfo = null;
let notifyDirty = false;

const SERVICES = {
  ntfy: {
    label: 'ntfy',
    fields: [
      ['url', 'Topic address', 'text', 'https://ntfy.sh/my-secret-topic'],
      ['token', 'Access token', 'secret', 'none: an open topic'],
    ],
  },
  gotify: {
    label: 'Gotify',
    fields: [
      ['url', 'Server address', 'text', 'https://gotify.example.com'],
      ['token', 'Application token', 'secret', ''],
    ],
  },
  pushover: {
    label: 'Pushover',
    fields: [
      ['user', 'User key', 'secret', ''],
      ['token', 'Application token', 'secret', ''],
    ],
  },
  telegram: {
    label: 'Telegram',
    fields: [
      ['token', 'Bot token', 'secret', ''],
      ['chat', 'Chat id, or @channel', 'text', ''],
    ],
  },
  discord: { label: 'Discord', fields: [['url', 'Webhook address', 'secret', 'https://discord.com/api/webhooks/…']] },
  slack: { label: 'Slack', fields: [['url', 'Webhook address', 'secret', 'https://hooks.slack.com/services/…']] },
  webhook: { label: 'Webhook', fields: [['url', 'Address to post to (JSON)', 'text', 'https://example.com/hook']] },
};

function levelOptions(select, value) {
  select.replaceChildren(
    el('option', { value: 'info' }, 'Everything (info and up)'),
    el('option', { value: 'warning' }, 'Warnings and alerts'),
    el('option', { value: 'alert' }, 'Alerts only'),
  );
  select.value = value || 'warning';
}

// The name the server gives a destination in its delivery reports.
function destinationLabel(p) {
  const host = (url) => (url.split('://')[1] || url).split(/[/?]/)[0];
  switch (p.service) {
    case 'ntfy':
      return `ntfy (${p.url.split('://')[1] || p.url})`;
    case 'gotify':
      return `Gotify (${host(p.url)})`;
    case 'pushover':
      return 'Pushover';
    case 'telegram':
      return `Telegram (${p.chat})`;
    case 'discord':
      return 'Discord';
    case 'slack':
      return 'Slack';
    default:
      return `webhook (${host(p.url)})`;
  }
}

function showDelivery(node, label) {
  const d = notifyInfo && notifyInfo.deliveries.find((x) => x.destination === label);
  if (!d) {
    node.textContent = '';
    node.className = 'delivery field-wide';
    return;
  }
  const when = new Date(d.time * 1000).toLocaleString();
  let text = d.error ? `Last sending failed (${when}): ${d.error}` : `Last sent ${when}.`;
  if (d.waiting) {
    const again = d.retry_at ? `, tried again at ${new Date(d.retry_at * 1000).toLocaleTimeString()}` : '';
    text += ` ${d.waiting} notification${d.waiting === 1 ? '' : 's'} waiting${again}.`;
  }
  node.textContent = text;
  node.className = `delivery field-wide ${d.error ? 'crit' : 'ok'}`;
}

async function loadNotify(force) {
  if (!session.logged_in) return;
  if (notifyDirty && !force) return;
  try {
    const response = await fetch('/api/notify', { cache: 'no-store' });
    const body = await response.json();
    if (!response.ok) {
      $('notify-form').hidden = false;
      $('notify-error').textContent = capitalise(body.error || 'The settings could not be read.');
      return;
    }
    notifyInfo = body.notify;
    fillNotify();
  } catch {
    // The status poll reports a lost connection.
  }
}

let fieldNumber = 0;

function pushRow(p) {
  const kind = SERVICES[p.service] || SERVICES.webhook;
  const row = el('fieldset', { className: 'push-item' });
  row.dataset.service = p.service;
  row.dataset.id = p.id || 0;
  const remove = el('button', { type: 'button', className: 'button small' }, 'Remove');
  remove.dataset.pushRemove = '';
  row.append(el('legend', {}, kind.label), el('div', { className: 'push-remove' }, remove));
  const grid = el('div', { className: 'field-grid' });
  for (const [field, label, type, placeholder] of kind.fields) {
    const id = `push-field-${++fieldNumber}`;
    const input = el('input', {
      id,
      type: type === 'secret' ? 'password' : 'text',
      autocomplete: type === 'secret' ? 'new-password' : 'off',
      spellcheck: false,
      placeholder,
      value: p[field] || '',
    });
    input.dataset.field = field;
    grid.append(el('label', { htmlFor: id }, label), input);
  }
  const levelId = `push-field-${++fieldNumber}`;
  const level = el('select', { id: levelId, className: 'level-select' });
  level.dataset.field = 'level';
  levelOptions(level, p.level);
  grid.append(el('label', { htmlFor: levelId }, 'Send'), level);
  const delivery = el('p', { className: 'delivery field-wide' });
  if (p.id) showDelivery(delivery, destinationLabel(p));
  grid.append(delivery);
  row.append(grid);
  return row;
}

function fillNotify() {
  if (!notifyInfo) return;
  const s = notifyInfo.settings;
  const e = s.email;
  $('notify-form').hidden = false;
  $('notify-error').textContent = '';
  $('mail-on').checked = Boolean(e);
  $('mail-fields').hidden = !e;
  $('mail-server').value = e ? e.server : '';
  $('mail-security').value = e ? e.security : 'starttls';
  $('mail-port').value = e && e.port ? e.port : '';
  $('mail-user').value = e ? e.username : '';
  $('mail-password').value = e ? e.password : '';
  $('mail-from').value = e ? e.from : '';
  $('mail-to').value = e ? e.to.join(', ') : '';
  levelOptions($('mail-level'), e ? e.level : 'warning');
  showDelivery($('mail-delivery'), 'email');
  syncMailPort();
  const log = s.syslog;
  $('syslog-on').checked = Boolean(log);
  $('syslog-fields').hidden = !log;
  $('syslog-server').value = log ? log.server : '';
  $('syslog-transport').value = log ? log.transport : 'udp';
  $('syslog-port').value = log && log.port ? log.port : '';
  $('syslog-facility').value = log ? log.facility : 'daemon';
  levelOptions($('syslog-level'), log ? log.level : 'info');
  showDelivery($('syslog-delivery'), 'syslog');
  $('push-list').replaceChildren(...s.push.map(pushRow));
  $('push-none').hidden = s.push.length > 0;
  $('usage-warning').value = s.usage_warning;
  $('usage-alert').value = s.usage_alert;
  $('quiet-on').checked = Boolean(s.quiet);
  $('quiet-from').value = s.quiet ? s.quiet.from : '22:00';
  $('quiet-to').value = s.quiet ? s.quiet.to : '07:00';
  $('notify-authority').value = s.authority || '';
  $('digest-on').checked = Boolean(s.digest);
  $('digest-at').value = s.digest || '08:00';
  syncWhenSent();
  setNotifyDirty(false);
}

function syncWhenSent() {
  $('quiet-times').hidden = !$('quiet-on').checked;
  $('digest-times').hidden = !$('digest-on').checked;
}

function syncMailPort() {
  $('mail-port').placeholder = { starttls: '587', tls: '465', none: '25' }[$('mail-security').value];
}

function setNotifyDirty(dirty) {
  notifyDirty = dirty;
  $('notify-apply').disabled = !dirty;
  $('notify-reset').disabled = !dirty;
}

function notifyChanged(event) {
  if (event.target.id === 'push-kind') return;
  if (event.target.id === 'mail-on') $('mail-fields').hidden = !$('mail-on').checked;
  if (event.target.id === 'syslog-on') $('syslog-fields').hidden = !$('syslog-on').checked;
  if (event.target.id === 'mail-security') syncMailPort();
  syncWhenSent();
  setNotifyDirty(true);
}

function addPush() {
  const row = pushRow({ service: $('push-kind').value, level: 'warning' });
  $('push-list').append(row);
  $('push-none').hidden = true;
  setNotifyDirty(true);
  row.querySelector('input').focus();
}

function removePush(button) {
  button.closest('.push-item').remove();
  $('push-none').hidden = $('push-list').children.length > 0;
  setNotifyDirty(true);
}

function readNotify() {
  const number = (id) => {
    const v = $(id).value.trim();
    return v === '' ? 0 : Number(v);
  };
  const user = $('mail-user').value.trim();
  const email = $('mail-on').checked
    ? {
        server: $('mail-server').value.trim(),
        port: $('mail-port').value.trim() ? Number($('mail-port').value) : null,
        security: $('mail-security').value,
        username: user,
        password: user ? $('mail-password').value : '',
        from: $('mail-from').value.trim(),
        to: $('mail-to').value.split(',').map((t) => t.trim()).filter(Boolean),
        level: $('mail-level').value,
      }
    : null;
  const push = [...$('push-list').querySelectorAll('.push-item')].map((row) => {
    const p = { id: Number(row.dataset.id), service: row.dataset.service };
    for (const input of row.querySelectorAll('[data-field]')) {
      p[input.dataset.field] = input.tagName === 'SELECT' ? input.value : input.value.trim();
    }
    return p;
  });
  const syslog = $('syslog-on').checked
    ? {
        server: $('syslog-server').value.trim(),
        port: $('syslog-port').value.trim() ? Number($('syslog-port').value) : null,
        transport: $('syslog-transport').value,
        facility: $('syslog-facility').value,
        level: $('syslog-level').value,
      }
    : null;
  const quiet = $('quiet-on').checked ? { from: $('quiet-from').value, to: $('quiet-to').value } : null;
  const digest = $('digest-on').checked ? $('digest-at').value : null;
  return { email, push, syslog, usage_warning: number('usage-warning'), usage_alert: number('usage-alert'), quiet, digest, authority: $('notify-authority').value.trim() ? `${$('notify-authority').value.trim()}\n` : null };
}

async function applyNotify(event) {
  event.preventDefault();
  $('notify-apply').disabled = true;
  $('notify-error').textContent = '';
  const [ok, body] = await post('/api/notify', readNotify());
  if (!ok) {
    $('notify-apply').disabled = false;
    $('notify-error').textContent = capitalise(body.error || 'That did not work.');
    return;
  }
  showNotice('ok', capitalise(body.done));
  await loadNotify(true);
}

async function testNotify(button) {
  button.disabled = true;
  const label = button.textContent;
  button.textContent = 'Sending…';
  $('notify-error').textContent = '';
  const [ok, body] = await post('/api/notify/test', { settings: readNotify() });
  button.disabled = false;
  button.textContent = label;
  if (ok) showNotice('ok', capitalise(body.done));
  else $('notify-error').textContent = capitalise(body.error || 'That did not work.');
  // New delivery results, without touching what is being edited.
  try {
    const response = await fetch('/api/notify', { cache: 'no-store' });
    if (response.ok && notifyInfo) {
      notifyInfo.deliveries = (await response.json()).notify.deliveries;
      showDelivery($('mail-delivery'), 'email');
      showDelivery($('syslog-delivery'), 'syslog');
      for (const row of $('push-list').querySelectorAll('.push-item')) {
        const p = { service: row.dataset.service };
        for (const input of row.querySelectorAll('[data-field]')) p[input.dataset.field] = input.value.trim();
        showDelivery(row.querySelector('.delivery'), destinationLabel(p));
      }
    }
  } catch {
    // The status poll reports a lost connection.
  }
}

// --- A disk's page ---

let lastDisk = null;
let lastDiskKey = '';
let diskReadAt = 0;

async function refreshDisk(force) {
  if (route !== 'disk' || !session.logged_in) return;
  const running = lastDisk && lastDisk.self_tests.running != null;
  if (!force && Date.now() - diskReadAt < (running ? 5000 : 30000)) return;
  diskReadAt = Date.now();
  const wanted = routeArg;
  try {
    const response = await fetch(`/api/disk/${encodeURIComponent(wanted)}`, { cache: 'no-store' });
    const body = await readJson(response);
    if (route !== 'disk' || routeArg !== wanted) return;
    if (!response.ok) {
      $('disk-panel').hidden = true;
      $('disk-error').hidden = false;
      $('disk-error').textContent = capitalise(body.error || 'The disk could not be read.');
      return;
    }
    $('disk-error').hidden = true;
    renderDisk(body.disk);
  } catch {
    // The status poll reports a lost connection.
  }
}

function years(hours) {
  const y = hours / 8766;
  return y >= 1 ? ` (${y.toFixed(1)} years)` : ` (${Math.round(hours / 24)} days)`;
}

function renderDisk(d) {
  if (!session.logged_in) return;
  lastDisk = d;
  $('disk-panel').hidden = false;
  const key = JSON.stringify(d);
  if (key === lastDiskKey) return;
  lastDiskKey = key;
  $('disk-title').textContent = capitalise(d.name);
  document.title = `${capitalise(d.name)} · Paritas`;
  const h = d.health;
  const row = (label, ...value) => el('tr', {}, el('th', { scope: 'row' }, label), el('td', { className: 'wrap' }, ...value));
  const rows = [row('Device', d.disk ? el('code', {}, d.disk) : el('span', { className: 'muted' }, 'not present'))];
  if (d.about) {
    const [link, slow] = connection(d.about);
    if (link !== '—') rows.push(row('Connection', slow ? el('span', { className: 'badge warn' }, link) : link, slow ? el('div', { className: 'problem warn-text' }, slow) : null));
  }
  const model = (h && h.model) || (d.about && d.about.model);
  if (model) rows.push(row('Model', model));
  if (serialOf(d)) rows.push(row('Serial number', el('code', {}, serialOf(d))));
  if (h) {
    const info = HEALTH[h.state] || { label: capitalise(h.state), tone: 'off' };
    rows.push(
      row(
        'Health',
        el('span', { className: `badge ${info.tone}` }, info.label),
        h.smart_passed === false ? ' · SMART says it is failing' : '',
      ),
    );
    if (h.rotational != null) rows.push(row('Kind', h.rotational ? 'Hard disk' : 'SSD'));
    if (h.temperature != null && h.state !== 'unavailable') rows.push(row('Temperature', temp(h.temperature)));
    if (h.power_on_hours != null) {
      rows.push(row('Powered on', `${h.power_on_hours.toLocaleString()} hours${years(h.power_on_hours)}`));
    }
    const count = (label, v) => {
      if (v == null) return;
      rows.push(row(label, el('span', { className: v > 0 ? 'warn-text' : '' }, v.toLocaleString())));
    };
    count('Reallocated sectors', h.reallocated);
    count('Pending sectors', h.pending);
    count('Uncorrectable sectors', h.uncorrectable);
    count('Link (CRC) errors', h.crc_errors);
    count('Media errors', h.media_errors);
    if (h.percentage_used != null) rows.push(row('Endurance used', `${h.percentage_used}%`));
  }
  $('disk-health').replaceChildren(...rows);
  const problems = (h && h.problems) || [];
  const acked = (h && h.acknowledged) || [];
  $('disk-problems-box').hidden = !problems.length;
  $('disk-problems-box').className = `callout ${h && h.state === 'failing' ? 'crit' : 'warn'} with-action`;
  $('disk-problems').textContent = problems.join(' · ');
  // The counts that can be acknowledged: sectors and link errors.
  $('disk-ack').hidden = !problems.some((p) => /reallocat|link CRC/.test(p));
  $('disk-acked-box').hidden = !acked.length;
  $('disk-acked').textContent = acked.length
    ? `Acknowledged, so not warned about while the counts stay the same: ${acked.join(' · ')}.`
    : '';
  const read = [];
  if (h && h.checked_at) read.push(`Read ${new Date(h.checked_at * 1000).toLocaleString()}.`);
  if (h && h.note) read.push(`${capitalise(h.note)}.`);
  if (!h) read.push('Not read yet.');
  $('disk-read').textContent = read.join(' ');

  const t = d.self_tests;
  const running = t.running != null;
  const usable = t.supported && !t.note && d.disk;
  for (const b of document.querySelectorAll('[data-self-test]')) {
    if (b.dataset.selfTest === 'abort') {
      b.hidden = !running;
      b.disabled = false;
    } else {
      b.hidden = !usable && !running;
      b.disabled = running;
    }
  }
  const state = $('disk-test-state');
  if (running) {
    const bar = el('progress', { max: 100, value: 100 - t.running });
    bar.setAttribute('aria-label', 'Self-test progress');
    state.replaceChildren(el('span', { className: 'bar' }, bar, el('span', {}, `A test is running: ${t.running}% left.`)));
  } else if (t.note) {
    state.replaceChildren(`${capitalise(t.note)}.`);
  } else if (!t.supported) {
    state.replaceChildren('This disk cannot run self-tests.');
  } else if (t.minutes) {
    const [short, long] = t.minutes;
    const l = long >= 120 ? `${Math.round(long / 6) / 10} hours` : plural(long, 'minute', 'minutes');
    state.replaceChildren(
      `No test running. A short test takes about ${plural(short, 'minute', 'minutes')}, an extended one about ${l}.`,
    );
  } else {
    state.replaceChildren('No test running.');
  }
  $('disk-tests-wrap').hidden = !t.log.length;
  $('disk-tests').replaceChildren(
    ...t.log.slice(0, 21).map((e) => {
      const [tone, label] = e.passed === true ? ['ok', 'Passed'] : e.passed === false ? ['crit', 'Failed'] : ['off', 'Ended'];
      return el(
        'tr',
        {},
        el('th', { scope: 'row' }, e.kind),
        el(
          'td',
          { className: 'wrap' },
          el('span', { className: `badge ${tone}` }, label),
          ' ',
          e.status,
          e.lba != null ? el('span', { className: 'muted' }, ` · first bad sector ${e.lba}`) : '',
        ),
        el('td', { className: 'num' }, e.hours != null ? e.hours.toLocaleString() : '—'),
      );
    }),
  );

  renderAttributes((d.health && d.health.attributes) || []);
  renderHealthCharts(d.history, d.temperatures || []);
  const history = [...d.history].reverse();
  const shown = diskHistoryAll ? 100 : 10;
  $('disk-history-more').hidden = history.length <= 10;
  $('disk-history-more').textContent = diskHistoryAll ? 'Show the latest 10' : `Show all ${Math.min(history.length, 100)}`;
  $('disk-history').replaceChildren(
    ...(history.length
      ? history.slice(0, shown).map((r) => {
          const info = HEALTH[r.state] || { label: capitalise(r.state), tone: 'off' };
          const n = (v) => el('td', { className: v > 0 ? 'num warn-text' : 'num' }, v == null ? '—' : v.toLocaleString());
          const link = r.crc_errors != null || r.media_errors != null ? (r.crc_errors || 0) + (r.media_errors || 0) : null;
          return el(
            'tr',
            {},
            el('td', {}, new Date(r.time * 1000).toLocaleString()),
            el('td', {}, el('span', { className: `badge ${info.tone}` }, info.label)),
            el('td', { className: 'num' }, r.temperature == null ? '—' : temp(r.temperature)),
            n(r.reallocated),
            n(r.pending),
            n(r.uncorrectable),
            n(link),
          );
        })
      : [el('tr', {}, el('td', { colSpan: 7, className: 'muted' }, 'None yet: readings are kept from the first one on.'))]),
  );
}

// Every SMART attribute: ATA's id, value, worst and threshold, or NVMe's
// raw values. The ones judged in the health are marked.
const JUDGED = new Set([5, 197, 198, 199, 9, 194, 190]);
function renderAttributes(attrs) {
  $('disk-attributes-panel').hidden = !attrs.length;
  if (!attrs.length) return;
  const ata = attrs.some((a) => a.id != null);
  const failing = attrs.filter((a) => a.failed).length;
  $('disk-attributes-count').textContent = ` · ${plural(attrs.length, 'attribute', 'attributes')}${failing ? `, ${failing} failed` : ''}`;
  const th = (t, num) => el('th', { scope: 'col', className: num ? 'num' : '' }, t);
  $('disk-attributes-head').replaceChildren(
    el('tr', {}, ...(ata ? [th('ID', true), th('Name'), th('Value', true), th('Worst', true), th('Threshold', true), th('Raw')] : [th('Name'), th('Value')])),
  );
  const n = (v) => el('td', { className: 'num' }, v == null ? '—' : String(v));
  $('disk-attributes').replaceChildren(
    ...attrs.map((a) => {
      const name = el('td', {}, a.name.replaceAll('_', ' '));
      if (a.failed) name.append(' ', el('span', { className: 'badge crit' }, a.failed === 'now' ? 'Failing now' : 'Failed in the past'));
      const row = ata
        ? el('tr', {}, n(a.id), name, n(a.value), n(a.worst), n(a.threshold), el('td', { className: 'mono' }, a.raw))
        : el('tr', {}, name, el('td', { className: 'mono' }, a.raw));
      if (a.id != null && JUDGED.has(a.id)) row.classList.add('judged');
      return row;
    }),
  );
}

// The health history as charts, oldest to newest: temperature, of late and
// over time, and the sectors that are reallocated, pending or unreadable.
// Each its own axis.
function renderHealthCharts(history, temperatures) {
  const points = history.filter((r) => r.time);
  const late = temperatures.length > 1;
  $('disk-charts').hidden = points.length < 2 && !late;
  for (const id of ['chart-temp', 'chart-sectors']) $(id).hidden = points.length < 2;
  $('chart-warmth').hidden = !late;
  if (late) {
    const title = temperatures.length > 1 && temperatures.at(-1)[0] - temperatures[0][0] > 2.5 * 86400 ? 'Temperature, the last three days' : 'Temperature since the server started';
    lineChart($('chart-warmth'), temperatures.map(([time, degrees]) => ({ time, degrees })), (r) => r.degrees, title, temp);
  }
  if (points.length < 2) return;
  lineChart($('chart-temp'), points, (r) => r.temperature, 'Temperature, once a day', temp);
  lineChart(
    $('chart-sectors'),
    points,
    (r) => (r.reallocated == null && r.pending == null && r.uncorrectable == null ? null : (r.reallocated || 0) + (r.pending || 0) + (r.uncorrectable || 0)),
    'Problem sectors (reallocated, pending, unreadable)',
    (v) => v.toLocaleString(),
    true,
  );
}

const SVG = 'http://www.w3.org/2000/svg';
function svg(tag, attrs, ...children) {
  const node = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs || {})) node.setAttribute(k, v);
  node.append(...children);
  return node;
}

// One series over time, on an axis from about its least to its most.
function lineChart(figure, points, value, title, format, stepped) {
  const data = points.map((r) => ({ t: r.time, v: value(r) })).filter((p) => p.v != null);
  const times = data.map((p) => p.t);
  const values = data.map((p) => p.v);
  let lo = Math.min(...values), hi = Math.max(...values);
  if (hi === lo) { hi += 1; lo = Math.max(0, lo - 1); }
  const pad = (hi - lo) * 0.15;
  lo = Math.max(0, Math.floor(lo - pad)); hi = Math.ceil(hi + pad);
  // With the time of day, over a few days only.
  const short = times.at(-1) - times[0] < 4 * 86400;
  window.paritasCharts.draw(figure, {
    title,
    times,
    series: [{ values }],
    format,
    stepped,
    lo,
    hi,
    ticks: [lo, Math.round((lo + hi) / 2), hi],
    label: (t) => new Date(t * 1000).toLocaleString([], { month: 'short', day: 'numeric', ...(short ? { hour: 'numeric', minute: '2-digit' } : {}) }),
    when: (t) => new Date(t * 1000).toLocaleString(),
  });
}

async function acknowledgeHealth(undo) {
  const member = lastDisk ? lastDisk.name : routeArg;
  if (!undo && !window.confirm(`Acknowledge ${member}'s counts as they are now? They will not warn, nor light the bell and banner, until they grow.`)) return;
  for (const id of ['disk-ack', 'disk-unack']) $(id).disabled = true;
  const [ok, body] = await post('/api/disk/acknowledge', { member: routeArg, undo });
  for (const id of ['disk-ack', 'disk-unack']) $(id).disabled = false;
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'That did not work.'));
  refreshDisk(true);
  refresh();
}
$('disk-ack').addEventListener('click', () => acknowledgeHealth(false));
$('disk-unack').addEventListener('click', () => acknowledgeHealth(true));

let diskHistoryAll = false;
$('disk-history-more').addEventListener('click', () => {
  diskHistoryAll = !diskHistoryAll;
  lastDiskKey = '';
  if (lastDisk) renderDisk(lastDisk);
});

async function selfTest(test) {
  const name = lastDisk ? lastDisk.name : routeArg;
  if (test === 'abort' && !window.confirm(`Stop the self-test running on ${name}?`)) return;
  for (const b of document.querySelectorAll('[data-self-test]')) b.disabled = true;
  const [ok, body] = await post('/api/disk/self-test', { member: routeArg, test });
  showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'That did not work.'));
  lastDiskKey = '';
  await refreshDisk(true);
  refreshNotes(true);
}

let formatting = null;
let formattingErases = false; // it holds data that is not known

// What is typed to confirm.
const formatWord = () => (formattingErases ? 'erase ' : '') + cliName(formatting);

function openFormat(name) {
  const device = disksNow()?.devices.find((d) => d.name === name);
  if (!device) return;
  formatting = name;
  const word = cliName(name);
  $('format-title').textContent = `Format ${name}`;
  formattingErases = Boolean(device.unknown_data);
  $('format-intro').textContent = formattingErases
    ? `${capitalise(name)} (${device.path}, ${human(device.bytes)}) is not empty: it holds data that Paritas does not ` +
      'know. It may be a filesystem whose first blocks are damaged, which could still be repaired, or one that ' +
      `Paritas does not use. Formatting erases it, makes a new filesystem and mounts it on /mnt/${word}.`
    : `No filesystem was found on ${name} (${device.path}, ${human(device.bytes)}). ` +
      `Formatting makes one and mounts it on /mnt/${word}. Anything else on the disk is erased.`;
  $('format-word-label').textContent = `Type ${formatWord()} to confirm`;
  $('format-word').value = '';
  $('format-fs').value = 'xfs';
  $('format-error').textContent = '';
  askToEncrypt(name);
  $('format-dialog').showModal();
  $('format-word').focus();
}

// All data disks of an array are encrypted, or none.
async function askToEncrypt(name) {
  const box = $('format-encrypt');
  const all = disksNow();
  // Those of its own array: each is encrypted or not by itself.
  const its = [all, ...(all?.beside || [])].find((a) => a?.devices?.some((d) => d.name === name));
  const others = (its?.devices || []).filter((d) => d.name !== name && !d.pending);
  const encrypted = others.some((d) => d.encrypted);
  const plain = others.some((d) => !d.encrypted && (d.filesystem || d.unknown_data));
  box.checked = encrypted;
  box.disabled = true;
  const note = $('format-encrypt-note');
  note.textContent = '';
  if (plain && !encrypted) {
    note.textContent = 'It cannot be encrypted, as the other disks of the array are not: all of them are, or none.';
    return;
  }
  const state = window.paritasEncryption ? await window.paritasEncryption.state() : null;
  if (formatting !== name) return;
  const ready = Boolean(state && state.unlocked);
  box.disabled = encrypted || !ready;
  if (encrypted) {
    note.textContent = ready
      ? 'The other disks of the array are encrypted, so this one is, too.'
      : 'The other disks of the array are encrypted, so this one has to be, too: give the passphrase under Storage › Encryption first.';
  } else {
    note.textContent = ready
      ? 'Then all disks of this array have to be. Without the passphrase and the recovery key, nobody can read them. Files that were on the disk before are not overwritten by this: old ones could still be found on it.'
      : 'To encrypt it, choose a passphrase, or give it, under Storage › Encryption first.';
  }
}

async function submitFormat(event) {
  event.preventDefault();
  if ($('format-word').value.trim() !== formatWord()) {
    $('format-error').textContent = `Type ${formatWord()} to confirm.`;
    return;
  }
  $('format-submit').disabled = true;
  $('format-submit').textContent = 'Formatting…';
  const [ok, body] = await post('/api/format', {
    member: cliName(formatting),
    filesystem: $('format-fs').value,
    erase: formattingErases,
    ...($('format-encrypt').checked ? { encrypt: true } : {}),
  });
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
  // A click outside the bell's menu closes it.
  if (!$('bell-menu').hidden && !event.target.closest('#bell-menu, #bell')) closeBell();
  const target = event.target.closest('button');
  if (!target) return;
  if (target.dataset.close !== undefined) target.closest('dialog').close();
  else if (target.dataset.member) openReplace(target.dataset.member);
  else if (target.dataset.format) openFormat(target.dataset.format);
  else if (target.dataset.shareEdit) openShare(target.dataset.shareEdit);
  else if (target.dataset.gather) gather(target);
  else if (target.dataset.shareSnapshots) paritasSnapshots.show(target.dataset.shareSnapshots);
  else if (target.dataset.shareRemove) removeShare(target.dataset.shareRemove);
  else if (target.id === 'share-new') openShare(null);
  else if (target.dataset.userPassword) openUser(target.dataset.userPassword);
  else if (target.dataset.userRemove) removeUser(target.dataset.userRemove);
  else if (target.id === 'user-new') openUser(null);
  else if (target.dataset.selfTest) selfTest(target.dataset.selfTest);
  else if (target.dataset.noteRead) markNotesRead([Number(target.dataset.noteRead)]);
  else if (target.id === 'notes-read') markNotesRead(null);
  else if (target.id === 'notes-clear') clearNotes();
  else if (target.dataset.pushRemove !== undefined) removePush(target);
  else if (target.id === 'push-add') addPush();
  else if (target.id === 'notify-reset') fillNotify();
  else if (target.id === 'notify-test') testNotify(target);
  else if (target.id === 'root-open') openRoot();
  else if (target.dataset.detach) detachDisk(target);
  else if (target.id === 'rescan') rescanDisks(target);
  else if (target.id === 'unassigned-rescan') rescanUnassigned(target);
  else if (target.id === 'trust-open') openTrust();
  else if (target.dataset.addDisk) openAdd(target.dataset.addDisk);
  else if (target.dataset.diskMount) mountDisk(target, true);
  else if (target.dataset.diskUnmount) mountDisk(target, false);
  else if (target.id === 'login-open') openLogin();
  else if (target.id === 'bell') {
    if ($('bell-menu').hidden) openBell();
    else closeBell();
  } else if (target.id === 'bell-read') markNotesRead(null);
  else if (target.dataset.clockSet !== undefined) setClock(target);
  else if (target.dataset.setupOpen !== undefined) openSetup();
  else if (target.id === 'clock-set') setClock(target);
  else if (target.id === 'logout') logout();
  else if (target.id === 'notice-close') $('notice').hidden = true;
  else if (target.id === 'start-array') startArray();
  else if (target.dataset?.checkAction) checkAction(target.dataset.checkAction);
  else if (target.id === 'check-every') checkAction('schedule');
  else if (target.id === 'stop-open') {
    $('stop-error').textContent = '';
    $('stop-dialog').showModal();
  }
});
$('hotswap').addEventListener('change', () => {
  $('hotswap-panel').hidden = !$('hotswap').checked;
});
$('login-form').addEventListener('submit', submitLogin);
$('setup-form').addEventListener('submit', submitSetup);
$('replace-form').addEventListener('submit', submitReplace);
$('add-form').addEventListener('submit', submitAdd);
$('trust-form').addEventListener('submit', submitTrust);
$('check-form').addEventListener('submit', submitCheck);
$('schedule-form').addEventListener('submit', submitSchedule);
for (const id of ['schedule-days', 'schedule-when']) $(id).addEventListener('change', showScheduleHours);
$('trust-consent').addEventListener('change', () => {
  $('trust-submit').disabled = !$('trust-consent').checked;
});
$('add-erase').addEventListener('change', () => {
  $('add-submit').disabled = !$('add-erase').checked;
});
$('stop-form').addEventListener('submit', submitStop);
$('format-form').addEventListener('submit', submitFormat);
$('share-form').addEventListener('submit', submitShare);
$('share-all').addEventListener('change', syncDiskPicks);
$('share-array').addEventListener('change', () => fillDiskPicks(null));
$('share-smb').addEventListener('change', syncSmb);
$('share-tm').addEventListener('change', syncSmb);
$('user-form').addEventListener('submit', submitUser);
$('system-panel').addEventListener('submit', submitSystem);
$('system-panel').addEventListener('input', syncSystemActions);
$('system-panel').addEventListener('change', syncSystemActions);
$('system-reset').addEventListener('click', resetSystem);
$('root-form').addEventListener('submit', submitRoot);
$('net-keep').addEventListener('click', () => answerPendingNetwork(true));
$('net-revert').addEventListener('click', () => answerPendingNetwork(false));
$('notify-form').addEventListener('submit', applyNotify);
$('notify-form').addEventListener('input', notifyChanged);
$('notify-form').addEventListener('change', notifyChanged);
window.addEventListener('beforeunload', (event) => {
  if (notifyDirty) event.preventDefault();
});

function renderError(title, detail) {
  document.body.classList.add('stale');
  lastRendered = '';
  setBanner('crit', title, detail);
  renderDashboard();
}

let timer = null;

async function refresh() {
  clearTimeout(timer);
  if (!session.logged_in) return;
  // Someone with files only: nothing of the server is polled.
  if (window.paritasPeople && !window.paritasPeople.mayAsk('/api/status')) {
    $('mode').textContent = 'Logged in';
    return;
  }
  try {
    const response = await fetch('/api/status', { cache: 'no-store' });
    let body = null;
    try {
      body = await readJson(response);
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
      if (window.paritasCache) window.paritasCache.render(false);
      if (window.paritasEmpty) window.paritasEmpty.render(false);
      await refreshUsers();
      await refreshSystem(false);
      await refreshUpdate(false);
      await refreshUnassigned(false);
      await refreshNotes(false);
      await refreshDisk(false);
      await refreshDashboard(false);
      await refreshPendingNetwork(false);
      renderDashboard();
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
// Once the scripts after this one, which draw most pages, are there: an
// answer that came before them would find nothing to show its page with.
if (document.readyState === 'complete') loadSession().then(refresh);
else document.addEventListener('DOMContentLoaded', () => loadSession().then(refresh));

document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && !$('bell-menu').hidden) {
    closeBell();
    $('bell').focus();
  } else if (event.key === 'Escape' && $('side').classList.contains('open')) {
    closeSide();
    $('side-open').focus();
  } else if (
    event.key === '/' &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.altKey &&
    !event.target.closest('input, textarea, select, [contenteditable]') &&
    !document.body.classList.contains('gated') &&
    !document.querySelector('dialog[open]')
  ) {
    // "/" finds a page, as on many web apps.
    event.preventDefault();
    if (NARROW.matches) openSide();
    else if (sideCollapsed) {
      sideCollapsed = false;
      store('side.collapsed', false);
      applySide();
    }
    $('side-search').focus();
  }
});

// The theme switch: as the system, light, dark, in turn.
const THEMES = {
  system: {
    next: 'light',
    label: 'Theme: as the system',
    icon: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
  },
  light: {
    next: 'dark',
    label: 'Theme: light',
    icon: '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>',
  },
  dark: {
    next: 'system',
    label: 'Theme: dark',
    icon: '<path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5Z"/>',
  },
};
function renderThemeSwitch() {
  const button = $('theme-switch');
  if (!button || !window.paritasTheme) return;
  const t = THEMES[window.paritasTheme.choice()] || THEMES.system;
  $('theme-icon').innerHTML = t.icon;
  button.title = `${t.label} (click for ${THEMES[t.next].label.slice(7)})`;
  button.setAttribute('aria-label', t.label);
}
$('theme-switch')?.addEventListener('click', () => {
  const t = THEMES[window.paritasTheme.choice()] || THEMES.system;
  window.paritasTheme.set(t.next);
  renderThemeSwitch();
});
renderThemeSwitch();

$('dash-start-hide').addEventListener('click', () => savePrefs((p) => (p.getting_started_hidden = true)));
$('dash-start-show').addEventListener('click', () => savePrefs((p) => (p.getting_started_hidden = false)));
$('settings-start-show').addEventListener('click', async () => {
  await savePrefs((p) => {
    p.getting_started_hidden = false;
    p.skipped_steps = [];
  });
  location.hash = '#/dashboard';
});

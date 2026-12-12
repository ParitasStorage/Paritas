// The Paritas status page: polls /api/status and renders it. Everything
// from the server is inserted as text, never as HTML.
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

function progressCell(m) {
  if (m.checkpoint === null || m.checkpoint === undefined || !m.bytes) {
    return el('td', { className: 'muted' }, '—');
  }
  const pct = Math.min(100, (100 * m.checkpoint) / m.bytes);
  const bar = el('progress', { max: 100, value: pct });
  bar.setAttribute('aria-label', `${capitalise(m.name)} progress`);
  return el('td', {}, el('div', { className: 'bar' }, bar, el('span', {}, `${pct.toFixed(1)}%`)));
}

function errorsCell(m) {
  if (!m.read_errors) return el('td', { className: 'num muted' }, '0');
  return el('td', { className: 'num warn-text' }, String(m.read_errors));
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
    el('td', {}, badge(m.state)),
    progressCell(m),
    errorsCell(m),
  );
  return el('tr', { className: STATES[m.state]?.tone === 'crit' ? 'row-crit' : '' }, ...cells);
}

function setBanner(tone, title, detail) {
  $('banner').className = `banner ${tone}`;
  $('banner-title').textContent = title;
  $('banner-detail').textContent = detail || '';
}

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
        `Replace with: paritas replace ${first} <new disk>`,
    ];
  }
  if (rebuilding.length) return ['busy', `Rebuilding: can survive ${failures}`, until];
  return ['ok', `Protected: can survive ${failures}`, ''];
}

function render(body) {
  document.body.classList.remove('stale');
  if (!body.running) {
    $('array').hidden = true;
    $('stopped').hidden = false;
    $('meta').textContent = '';
    setBanner('off', 'Not running', 'No array is being served.');
    return;
  }
  const s = body.status;
  $('stopped').hidden = true;
  $('array').hidden = false;
  $('meta').textContent =
    `Array ${s.array_uuid} · generation ${s.generation} · ` +
    `${plural(s.dirty_regions, 'dirty region', 'dirty regions')}`;
  setBanner(...health(s));

  const parity = s.members.filter((m) => m.name.startsWith('parity'));
  const data = s.members.filter((m) => !m.name.startsWith('parity'));
  const devices = new Map(s.devices.map((d) => [d.name, d]));
  $('parity').replaceChildren(...parity.map((m) => memberRow(m)));
  $('data').replaceChildren(...data.map((m) => memberRow(m, devices.get(m.name) || null)));

  const capacity = s.devices.reduce((sum, d) => sum + d.bytes, 0);
  const emulated = s.devices.filter((d) => d.emulated).length;
  $('t-capacity').textContent = human(capacity);
  $('t-capacity-note').textContent = `across ${plural(s.devices.length, 'array device', 'array devices')}`;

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

function renderError(title, detail) {
  document.body.classList.add('stale');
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
refresh();

// Storage › Array, at its bottom: a diagram of what each disk is attached to
// (/api/drives): the server, its controllers, and the SAS expanders, port
// multipliers and USB hubs behind them, one behind the other as they are
// plugged. Drawn like the network's diagram, with its styles (.nm-…). Loaded
// after app.js, whose helpers ($, el, human, capitalise, session, route,
// lastStatus, arraysOf, diskHref, diskCondition) it uses. Everything from the
// server is inserted as text.
'use strict';

(() => {
  const EVERY_MS = 10000;
  let topology = null;
  let loadError = '';
  let timer = null;
  let drawn = '';

  // Lines from what is nearer to the server: {from, to, path}.
  let edges = [];
  let nodes = new Map();

  const KINDS = {
    controller: 'Controller',
    expander: 'SAS expander',
    multiplier: 'Port multiplier',
    hub: 'USB hub',
    enclosure: 'USB enclosure',
  };
  const ROLES_HERE = {
    data: 'Data',
    parity: 'Parity',
    cache: 'Cache',
    boot: 'Boot stick',
    free: 'Unassigned',
  };

  async function refresh() {
    try {
      const response = await fetch('/api/drives', { cache: 'no-store' });
      const body = await response.json();
      loadError = response.ok ? '' : body.error || 'What the disks are attached to could not be read.';
      if (response.ok) topology = body.drives;
    } catch {
      // The status poll reports a lost connection.
    }
    draw();
  }

  // What each disk is used for, by its device.
  function uses() {
    const out = new Map();
    const running = Boolean(lastStatus && lastStatus.running);
    const arrays = running ? arraysOf(lastStatus.status) : lastStatus && lastStatus.stopped ? [lastStatus.stopped] : [];
    for (const a of arrays) {
      for (const m of a.members || []) {
        if (!m.disk) continue;
        const several = arrays.length > 1 && !m.name.includes(' of ');
        out.set(m.disk, {
          role: m.name.startsWith('parity') ? 'parity' : 'data',
          name: `${capitalise(m.name)}${several ? ` · ${a.name || 'Main'}` : ''}`,
          href: diskHref(m.name),
          condition: diskCondition(m),
        });
      }
    }
    // Those of an array that is stopped, or not known here, beside this one.
    for (const a of window.paritasArrays ? window.paritasArrays.known() : []) {
      if (a.served) continue;
      for (const disk of a.devices || []) {
        if (!out.has(disk)) out.set(disk, { role: 'data', name: a.name ? `${a.name} · Stopped` : 'Unknown Array', href: '#/storage' });
      }
    }
    const cache = running ? lastStatus.status.cache : null;
    const cacheDisks = cache ? [cache.disk, ...((cache.mirror && cache.mirror.halves) || []).map((h) => h.disk)] : [];
    for (const disk of cacheDisks) {
      if (disk && !out.has(disk)) out.set(disk, { role: 'cache', name: 'Cache', href: '#/storage/cache', condition: ['OK', 'ok'] });
    }
    return out;
  }

  function node(id, className, ...children) {
    const n = el('div', { className: `nm-node ${className}` }, ...children);
    n.dataset.node = id;
    nodes.set(id, n);
    return n;
  }

  const note = (words) => (words ? el('span', { className: 'nm-note' }, words) : null);

  function drive(d, used) {
    const u = used.get(d.disk) || (d.boot ? { role: 'boot', name: 'Boot stick', href: '#/settings/boot' } : { role: 'free', name: 'Unassigned', href: '#/storage/unassigned' });
    const [words, tone] = u.condition || ['', 'off'];
    const chip = node(
      `disk:${d.disk}`,
      `nm-container dt-drive ${u.role}`,
      el(
        'span',
        { className: 'dt-drive-head' },
        el('a', { className: 'nm-name', href: u.href }, u.name),
        u.condition ? el('span', { className: `led ${tone}`, title: words }) : null,
      ),
      el('span', { className: 'nm-note' }, el('span', { className: 'mono' }, d.disk.replace('/dev/', '')), ` · ${human(d.bytes)}`),
      note([d.bay != null ? `Bay ${d.bay}` : '', d.link || ''].filter(Boolean).join(' · ')),
    );
    chip.title = [u.name, words, d.model, d.serial].filter(Boolean).join(', ');
    return chip;
  }

  // A part with what is behind it: its disks in one box, then the parts
  // plugged into it.
  function branch(part, used) {
    const own = topology.drives.filter((d) => d.parent === part.id);
    const parts = topology.parts.filter((p) => p.parent === part.id);
    const id = `part:${part.id}`;
    const card = node(
      id,
      `nm-net dt-part ${part.kind}`,
      el('span', { className: 'nm-kicker' }, KINDS[part.kind] || 'Part'),
      el('span', { className: 'nm-name' }, part.name),
      note(part.about),
      note(part.link ? `Linked at ${part.link}` : ''),
      part.at ? el('span', { className: 'nm-note mono' }, part.at) : null,
    );
    const behind = el('div', { className: 'dt-behind' });
    if (own.length) {
      const box = node(`${id}:disks`, 'dt-drives', ...own.map((d) => drive(d, used)));
      edges.push({ from: id, to: `${id}:disks`, kind: 'disks' });
      behind.append(box);
    }
    if (!own.length && !parts.length) {
      const none = node(`${id}:none`, 'dt-none', note('No disks yet'));
      edges.push({ from: id, to: `${id}:none`, kind: 'disks' });
      behind.append(none);
    }
    for (const p of parts) {
      edges.push({ from: id, to: `part:${p.id}`, kind: p.kind });
      behind.append(branch(p, used));
    }
    return el('div', { className: 'dt-branch' }, card, behind);
  }

  function draw() {
    const panel = $('drives-panel');
    panel.hidden = !session.logged_in || (!topology && !loadError);
    if (panel.hidden) return;
    $('drives-error').hidden = !loadError;
    $('drives-error').textContent = loadError;
    if (!topology) return;
    const used = uses();
    const key = JSON.stringify([topology, [...used]]);
    if (key === drawn) return;
    drawn = key;
    edges = [];
    nodes = new Map();
    const map = $('drivemap');
    const roots = topology.parts.filter((p) => !p.parent);
    if (!roots.length) {
      map.replaceChildren(el('p', { className: 'muted' }, 'No disks were found.'));
      $('drives-legend').replaceChildren();
      return;
    }
    const behind = el('div', { className: 'dt-behind' });
    for (const p of roots) {
      edges.push({ from: 'server', to: `part:${p.id}`, kind: p.kind });
      behind.append(branch(p, used));
    }
    const count = topology.drives.length;
    const server = node('server', 'nm-server dt-server', el('span', { className: 'nm-kicker' }, 'Server'), note(plural(count, 'disk', 'disks')), note(plural(roots.length, 'controller', 'controllers')));
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('class', 'nm-lines');
    svg.setAttribute('aria-hidden', 'true');
    for (const e of edges) {
      e.path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
      e.path.setAttribute('class', `nm-line dt-line ${e.kind}`);
      svg.append(e.path);
    }
    map.replaceChildren(svg, el('div', { className: 'dt-branch' }, server, behind));
    const roles = new Set([...map.querySelectorAll('.dt-drive')].map((n) => Object.keys(ROLES_HERE).find((r) => n.classList.contains(r))));
    $('drives-legend').replaceChildren(
      ...Object.entries(ROLES_HERE)
        .filter(([r]) => roles.has(r))
        .map(([r, words]) => el('li', {}, el('span', { className: `swatch ${r}` }), words)),
    );
    layLines();
  }

  // A curve to what is on the right, or a branch down to what is below (a
  // narrow window).
  function layLines() {
    const map = $('drivemap');
    if (!edges.length || !map.clientWidth) return;
    const origin = map.getBoundingClientRect();
    const place = (id) => {
      const r = nodes.get(id).getBoundingClientRect();
      const [left, top] = [r.left - origin.left + map.scrollLeft, r.top - origin.top];
      return { left, right: left + r.width, bottom: top + r.height, middle: top + r.height / 2 };
    };
    for (const e of edges) {
      const a = place(e.from);
      const b = place(e.to);
      const bend = Math.min(40, (b.left - a.right) / 2);
      const x = a.left + 14;
      e.path.setAttribute(
        'd',
        b.left >= a.right + 8
          ? `M ${a.right} ${a.middle} C ${a.right + bend} ${a.middle}, ${b.left - bend} ${b.middle}, ${b.left} ${b.middle}`
          : `M ${x} ${a.bottom} V ${b.middle - 8} Q ${x} ${b.middle} ${x + 8} ${b.middle} H ${b.left}`,
      );
    }
  }

  // Pointing at a disk lights the way to it; pointing at a part, all that is
  // behind it too: what goes away with it.
  function light(target) {
    const map = $('drivemap');
    const start = target && target.closest && target.closest('.dt-drive, .dt-part, .dt-server');
    map.classList.toggle('lit', Boolean(start));
    for (const n of nodes.values()) n.classList.remove('on');
    for (const e of edges) e.path.classList.remove('on');
    if (!start) return;
    start.classList.add('on');
    const box = start.classList.contains('dt-drive') ? start.parentElement : null;
    if (box) box.classList.add('on');
    let at = (box || start).dataset.node;
    for (let e = edges.find((x) => x.to === at); e; e = edges.find((x) => x.to === at)) {
      e.path.classList.add('on');
      nodes.get(e.from).classList.add('on');
      at = e.from;
    }
    if (box) return;
    const todo = [start.dataset.node];
    while (todo.length) {
      const id = todo.pop();
      for (const e of edges.filter((x) => x.from === id)) {
        e.path.classList.add('on');
        const n = nodes.get(e.to);
        n.classList.add('on');
        for (const d of n.querySelectorAll('.dt-drive')) d.classList.add('on');
        todo.push(e.to);
      }
    }
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (!session.logged_in) {
      topology = null;
      drawn = '';
      $('drives-panel').hidden = true;
      $('drivemap').replaceChildren();
      return;
    }
    if (route !== 'storage') return;
    refresh();
    timer = setInterval(() => {
      if (route === 'storage') refresh();
    }, EVERY_MS);
  }

  $('drivemap').addEventListener('pointerover', (e) => light(e.target));
  $('drivemap').addEventListener('pointerleave', () => light(null));
  $('drivemap').addEventListener('focusin', (e) => light(e.target));
  $('drivemap').addEventListener('focusout', () => light(null));
  new ResizeObserver(layLines).observe($('drivemap'));

  window.paritasDrives = { show, render: () => route === 'storage' && draw() };
})();

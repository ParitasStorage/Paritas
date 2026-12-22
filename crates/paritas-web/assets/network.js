// Settings › Network: how the server gets its address, and under it a
// diagram of its networks: the local network, the server's interfaces,
// Docker's networks and the running containers on each, and the virtual
// machines that run. Loaded after
// app.js, whose helpers ($, el, human, capitalise, post, session, route,
// systemSettingsOf, refreshPendingNetwork, showNotice) it uses. Everything
// from the server is inserted as text.
'use strict';

(() => {
  const EVERY_MS = 5000;
  let info = null;
  let docker = null;
  let objects = null;
  let vms = null;
  let timer = null;
  // The network settings as saved (JSON): edits are kept unless they
  // change under them.
  let saved = null;
  let drawnForm = '';
  let drawnMap = '';

  async function getJson(url) {
    try {
      const response = await fetch(url, { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      return response.ok ? await response.json() : null;
    } catch (e) {
      return null;
    }
  }

  async function refresh() {
    if (!session.logged_in || route !== 'settings/network') return;
    const [system, d, v] = await Promise.all([getJson('/api/system'), getJson('/api/docker'), getJson('/api/vms')]);
    if (!session.logged_in || route !== 'settings/network') return;
    if (system) info = system.system;
    docker = d ? d.docker : null;
    vms = v ? v.vms : null;
    const o = docker && docker.running ? await getJson('/api/docker/objects') : null;
    objects = o ? o.objects : null;
    if (!info || !session.logged_in) return;
    $('network-page').hidden = false;
    drawForm();
    drawMap();
  }

  // ----- The settings -----

  function form() {
    if ($('system-network').value !== 'static') return { mode: 'dhcp' };
    return {
      mode: 'static',
      interface: $('system-interface').value,
      address: $('system-address').value.trim(),
      gateway: $('system-gateway').value.trim() || null,
      dns: $('system-dns').value.split(',').map((d) => d.trim()).filter(Boolean),
    };
  }

  const changed = () => saved !== null && JSON.stringify(form()) !== saved;

  function sync() {
    $('system-static').hidden = $('system-network').value !== 'static';
    const c = changed();
    $('network-submit').disabled = !c;
    $('network-reset').disabled = !c;
    $('network-state').textContent = c ? 'Not applied yet' : 'No changes';
    $('network-state').className = `apply-state ${c ? 'warn-text' : 'muted'}`;
    $('network-actions').classList.toggle('changed', c);
  }

  function fill() {
    const net = info.settings.network;
    $('system-network').value = net.mode;
    const names = info.interfaces.map((i) => i.name);
    if (net.mode === 'static' && !names.includes(net.interface)) names.unshift(net.interface);
    $('system-interface').replaceChildren(
      ...names.map((n) => {
        const found = info.interfaces.find((i) => i.name === n);
        const label = found ? `${n} (${found.up ? 'link up' : 'no link'}${found.addresses.length ? `, now ${found.addresses[0]}` : ''})` : `${n} (not found)`;
        return el('option', { value: n }, label);
      }),
    );
    const up = info.interfaces.find((i) => i.up);
    const fixed = net.mode === 'static' ? net : null;
    $('system-interface').value = fixed ? fixed.interface : (up || info.interfaces[0] || {}).name || '';
    $('system-address').value = fixed ? fixed.address : (up && up.addresses.find((a) => a.includes('.'))) || '';
    $('system-gateway').value = fixed ? fixed.gateway || '' : (up && up.gateway) || '';
    $('system-dns').value = fixed ? fixed.dns.join(', ') : '';
    $('network-error').textContent = '';
  }

  function drawForm() {
    const key = JSON.stringify([info.settings.network, info.interfaces, info.managed]);
    if (key === drawnForm) return;
    drawnForm = key;
    $('network-unmanaged').hidden = info.managed;
    $('network-actions').hidden = !info.managed;
    for (const id of ['system-network', 'system-interface', 'system-address', 'system-gateway', 'system-dns']) $(id).disabled = !info.managed;
    const was = saved;
    const edited = changed();
    saved = JSON.stringify(systemSettingsOf(info.settings).network);
    if (!edited || was !== saved) fill();
    $('system-interfaces').replaceChildren(
      ...(info.interfaces.length
        ? info.interfaces.map((i) =>
            el(
              'tr',
              {},
              el('th', { scope: 'row' }, i.name),
              el('td', {}, el('span', { className: i.up ? 'badge ok' : 'badge off' }, i.up ? 'Up' : 'No link')),
              el('td', { className: i.addresses.length ? 'wrap' : 'wrap muted' }, i.addresses.join(', ') || 'None'),
              el('td', { className: i.gateway ? '' : 'muted' }, i.gateway || 'None'),
              el('td', {}, el('code', {}, i.mac)),
            ),
          )
        : [el('tr', {}, el('td', { colSpan: 5, className: 'muted' }, 'No wired interfaces found.'))]),
    );
    sync();
  }

  async function submit(event) {
    event.preventDefault();
    if (!changed()) return;
    const network = form();
    $('network-submit').disabled = true;
    $('network-error').textContent = '';
    const [ok, body] = await post('/api/system', { ...systemSettingsOf(info.settings), network });
    if (!ok) {
      $('network-error').textContent = capitalise(body.error || 'That did not work.');
      sync();
      return;
    }
    saved = JSON.stringify(network);
    sync();
    showNotice('ok', capitalise(body.done));
    refreshPendingNetwork(true);
    refresh();
  }

  // ----- The diagram -----

  // "192.168.1.10/24" → "192.168.1.0/24".
  function subnetOf(cidr) {
    const m = cidr.match(/^(\d+)\.(\d+)\.(\d+)\.(\d+)\/(\d+)$/);
    if (!m) return null;
    const bits = Number(m[5]);
    const mask = bits ? (0xffffffff << (32 - bits)) >>> 0 : 0;
    const base = (((m[1] << 24) | (m[2] << 16) | (m[3] << 8) | m[4]) & mask) >>> 0;
    return `${[24, 16, 8, 0].map((s) => (base >>> s) & 255).join('.')}/${bits}`;
  }

  // "0.0.0.0:8096->8096/tcp, [::]:8096->8096/tcp" → ["8096"], and
  // "8080 → 80" where the two differ.
  function portWords(ports) {
    const out = new Set();
    for (const part of (ports || '').split(',')) {
      const m = part.trim().match(/:(\d+(?:-\d+)?)->(\d+(?:-\d+)?)\/(\w+)$/);
      if (m) out.add(`${m[1] === m[2] ? m[1] : `${m[1]} → ${m[2]}`}${m[3] === 'tcp' ? '' : `/${m[3]}`}`);
    }
    return [...out];
  }

  const DIRECT = ['macvlan', 'ipvlan'];
  const kindOf = (n) => (n.name === 'host' ? 'host' : DIRECT.includes(n.driver) ? 'direct' : 'bridge');
  const KINDS = {
    lan: 'Local network',
    bridge: 'Private network, reached through the server',
    direct: 'On the local network, with its own addresses',
    host: 'Shares the server’s own network',
  };

  // Edges drawn, from one node to another: {from, to, kind}.
  let edges = [];
  // Each node's element, by ID.
  let nodes = new Map();

  function node(id, className, ...children) {
    const n = el('div', { className: `nm-node ${className}` }, ...children);
    n.dataset.node = id;
    nodes.set(id, n);
    return n;
  }

  function drawMap() {
    const cs = objects ? objects.containers : [];
    const ns = (objects ? objects.networks : []).filter((n) => n.name !== 'none' && (n.attached.length || !n.builtin));
    const up = vms ? vms.machines.filter((m) => m.state !== 'stopped') : [];
    const key = JSON.stringify([up.map((m) => [m.name, m.state, m.network, m.addresses, m.on_interface]), vms && vms.private, info.settings.hostname, info.interfaces, ns, cs.map((c) => [c.name, c.ports]), docker && [docker.enabled, docker.running, docker.unavailable]]);
    if (key === drawnMap) return;
    drawnMap = key;
    edges = [];
    nodes = new Map();
    const map = $('netmap');

    // The local networks: one for each subnet an interface with a link is
    // on, with its router.
    const lans = new Map();
    for (const i of info.interfaces.filter((x) => x.up)) {
      const subnet = i.addresses.map(subnetOf).find(Boolean) || (i.addresses.length ? 'IPv6 only' : 'No address');
      if (!lans.has(subnet)) lans.set(subnet, { interfaces: [], gateway: null });
      const lan = lans.get(subnet);
      lan.interfaces.push(i);
      lan.gateway = lan.gateway || i.gateway || null;
    }
    const lanColumn = el('div', { className: 'nm-column nm-lans' });
    [...lans].forEach(([subnet, lan], n) => {
      const facts = [el('span', { className: 'nm-kicker' }, 'Local network'), el('span', { className: 'nm-address' }, subnet)];
      if (lan.gateway) facts.push(el('span', { className: 'nm-note' }, 'Router ', el('span', { className: 'mono' }, lan.gateway)));
      lanColumn.append(node(`lan${n}`, 'nm-lan', ...facts));
      for (const i of lan.interfaces) edges.push({ from: `lan${n}`, to: `if:${i.name}`, kind: 'lan' });
    });
    if (!lans.size) lanColumn.append(node('nolan', 'nm-lan nm-faint', el('span', { className: 'nm-kicker' }, 'Local network'), el('span', { className: 'nm-note' }, 'No interface has a link.')));

    const rows = info.interfaces.map((i) =>
      node(
        `if:${i.name}`,
        `nm-interface${i.up ? '' : ' nm-faint'}`,
        el('span', { className: `led ${i.up ? 'ok' : 'off'}` }),
        el('span', { className: 'nm-interface-name' }, i.name),
        el('span', { className: 'nm-addresses' }, ...(i.addresses.length ? i.addresses.map((a) => el('span', { className: 'mono' }, a)) : [el('span', { className: 'nm-note' }, i.up ? 'No address' : 'No link')])),
      ),
    );
    const server = node('server', 'nm-server', el('div', { className: 'nm-server-head' }, el('span', { className: 'nm-kicker' }, 'Server'), el('span', { className: 'nm-host' }, info.settings.hostname)), ...rows);

    const lanes = el('div', { className: 'nm-column nm-lanes' });
    const order = { host: 0, direct: 1, bridge: 2 };
    for (const n of [...ns].sort((a, b) => order[kindOf(a)] - order[kindOf(b)] || b.attached.length - a.attached.length || a.name.localeCompare(b.name))) {
      const kind = kindOf(n);
      const net = `net:${n.name}`;
      const parent = kind === 'direct' && n.parent && nodes.has(`if:${n.parent.split('.')[0]}`) ? `if:${n.parent.split('.')[0]}` : 'server';
      edges.push({ from: parent, to: net, kind });
      const card = node(
        net,
        `nm-net ${kind}${n.attached.length ? '' : ' nm-faint'}`,
        el('span', { className: 'nm-kicker' }, kind === 'host' ? 'Host network' : n.internal ? `${n.driver}, internal` : n.driver),
        el('a', { className: 'nm-name', href: '#/docker/networks' }, kind === 'host' ? 'The server’s own' : n.name),
        n.subnets.length ? el('span', { className: 'nm-address' }, n.subnets.join(', ')) : null,
        kind === 'direct' && n.parent ? el('span', { className: 'nm-note' }, `On ${n.parent}`) : null,
      );
      const list = el('div', { className: 'nm-containers' });
      n.attached.forEach((a) => {
        const c = cs.find((x) => x.name === a.name) || { networks: [] };
        const id = `c:${n.name}:${a.name}`;
        const ports = portWords(c.ports);
        const chip = node(
          id,
          `nm-container ${kind}`,
          el('a', { className: 'nm-name', href: `#/docker/containers/${encodeURIComponent(a.name)}` }, a.name),
          el('span', { className: 'mono nm-note' }, a.address || 'the server’s addresses'),
          ports.length ? el('span', { className: 'nm-ports', title: 'Ports published on the server' }, ...ports.map((p) => el('span', { className: 'nm-port' }, p))) : null,
        );
        // On several networks: drawn on each, and found together.
        chip.dataset.container = a.name;
        if (c.networks.length > 1) chip.append(el('span', { className: 'nm-note' }, `On ${c.networks.length} networks`));
        list.append(chip);
        edges.push({ from: net, to: id, kind });
      });
      if (!n.attached.length) list.append(el('span', { className: 'nm-note nm-none' }, 'No running containers'));
      lanes.append(el('div', { className: 'nm-lane' }, card, list));
    }
    // The virtual machines that run: on the local network through an
    // interface, on the private one behind the server, or both.
    const interfaces = [...new Set(up.filter((m) => m.on_interface).map((m) => m.on_interface))];
    const groups = interfaces.map((i) => ({ id: `vm:${i}`, kind: 'direct', from: nodes.has(`if:${i}`) ? `if:${i}` : 'server', title: 'On the local network', note: `Through ${i}`, network: 'lan', machines: up.filter((m) => m.on_interface === i) }));
    const inside = up.filter((m) => m.network === 'private' || m.network === 'both');
    if (inside.length) groups.push({ id: 'vm:private', kind: 'bridge', from: 'server', title: 'Private network', address: vms.private ? vms.private.subnet : '', network: 'private', machines: inside });
    for (const g of groups) {
      edges.push({ from: g.from, to: g.id, kind: g.kind });
      const card = node(g.id, `nm-net ${g.kind}`, el('span', { className: 'nm-kicker' }, 'Virtual machines'), el('a', { className: 'nm-name', href: '#/vms' }, g.title), g.address ? el('span', { className: 'nm-address' }, g.address) : null, g.note ? el('span', { className: 'nm-note' }, g.note) : null);
      const list = el('div', { className: 'nm-containers' });
      for (const m of g.machines) {
        const id = `${g.id}:${m.name}`;
        const address = (m.addresses.find((a) => a.network === g.network) || {}).address;
        const chip = node(id, `nm-container nm-vm ${g.kind}`, el('span', { className: 'nm-vm-head' }, el('a', { className: 'nm-name', href: `#/vms/machines/${encodeURIComponent(m.name)}` }, m.name), el('span', { className: 'nm-tag' }, m.state === 'paused' ? 'VM, paused' : 'VM')), el('span', { className: `nm-note${address ? ' mono' : ''}` }, address || 'Address not known'));
        chip.dataset.container = `vm ${m.name}`;
        if (m.network === 'both') chip.append(el('span', { className: 'nm-note' }, 'On both networks'));
        list.append(chip);
        edges.push({ from: g.id, to: id, kind: g.kind });
      }
      lanes.append(el('div', { className: 'nm-lane' }, card, list));
    }
    if (!lanes.childElementCount) {
      const words = !docker || docker.unavailable ? 'Docker is not managed here.' : docker.running ? 'No containers are running.' : docker.enabled ? 'Docker starts with the array.' : 'Docker is off.';
      lanes.append(el('p', { className: 'nm-note nm-none' }, words, ' ', el('a', { href: docker && docker.running ? '#/docker/templates' : '#/docker/settings' }, docker && docker.running ? 'Templates' : 'Docker Settings')));
    }

    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('class', 'nm-lines');
    svg.setAttribute('aria-hidden', 'true');
    for (const e of edges) {
      e.path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
      e.path.setAttribute('class', `nm-line ${e.kind}`);
      svg.append(e.path);
    }
    map.replaceChildren(svg, lanColumn, server, lanes);
    const kinds = new Set(edges.map((e) => e.kind));
    $('netmap-legend').replaceChildren(
      ...Object.entries(KINDS)
        .filter(([k]) => kinds.has(k))
        .map(([k, words]) => el('li', {}, el('span', { className: `nm-swatch ${k}` }), words)),
    );
    layLines();
  }

  // Draws each line between its nodes, where they are now: a curve to a
  // node on the right, or a branch down to one below (a narrow window).
  function layLines() {
    const map = $('netmap');
    const svg = map.querySelector('.nm-lines');
    if (!svg || !map.clientWidth) return;
    const origin = map.getBoundingClientRect();
    const place = (id) => {
      const r = nodes.get(id).getBoundingClientRect();
      const [left, top] = [r.left - origin.left, r.top - origin.top];
      return { left, top, right: left + r.width, bottom: top + r.height, middle: top + r.height / 2 };
    };
    for (const e of edges) {
      let a = place(e.from);
      let b = place(e.to);
      let d;
      if (b.left >= a.right + 8) {
        const bend = Math.min(60, (b.left - a.right) / 2);
        d = `M ${a.right} ${a.middle} C ${a.right + bend} ${a.middle}, ${b.left - bend} ${b.middle}, ${b.left} ${b.middle}`;
      } else {
        // From the server's card, not from an interface inside it.
        if (e.from.startsWith('if:')) a = place('server');
        if (e.to.startsWith('if:')) b = place('server');
        const x = a.left + 18;
        const r = 8;
        d = b.left <= x ? `M ${x} ${a.bottom} V ${b.top}` : `M ${x} ${a.bottom} V ${b.middle - r} Q ${x} ${b.middle} ${x + r} ${b.middle} H ${b.left}`;
      }
      e.path.setAttribute('d', d);
    }
  }

  // Pointing at anything lights what it is connected through, and dims the
  // rest.
  function light(target) {
    const map = $('netmap');
    const start = target && target.closest('[data-node]');
    map.classList.toggle('lit', Boolean(start));
    for (const n of nodes.values()) n.classList.remove('on');
    for (const e of edges) e.path.classList.remove('on');
    if (!start) return;
    const from = start.dataset.container ? [...nodes.values()].filter((n) => n.dataset.container === start.dataset.container) : [start];
    for (const s of from) {
      for (const [near, far] of [['from', 'to'], ['to', 'from']]) {
        const todo = [s.dataset.node];
        const seen = new Set();
        while (todo.length) {
          const id = todo.pop();
          if (seen.has(id)) continue;
          seen.add(id);
          nodes.get(id).classList.add('on');
          for (const e of edges) {
            if (e[near] !== id) continue;
            e.path.classList.add('on');
            todo.push(e[far]);
          }
          // The server and its interfaces are one, on the way through.
          if (id === 'server' && near === 'to') for (const i of info.interfaces.filter((x) => x.up)) todo.push(`if:${i.name}`);
          if (id.startsWith('if:') && near === 'from') todo.push('server');
          if (id.startsWith('if:')) nodes.get('server').classList.add('on');
        }
      }
    }
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'settings/network' || !session.logged_in) return;
    refresh();
    timer = setInterval(() => {
      if (route === 'settings/network' && session.logged_in) refresh();
      else {
        clearInterval(timer);
        timer = null;
      }
    }, EVERY_MS);
  }

  function clear() {
    info = docker = objects = vms = saved = null;
    drawnForm = drawnMap = '';
    $('network-page').hidden = true;
    $('netmap').replaceChildren();
  }

  $('network-form').addEventListener('submit', submit);
  $('network-form').addEventListener('input', sync);
  $('network-form').addEventListener('change', sync);
  $('network-reset').addEventListener('click', () => {
    fill();
    sync();
  });
  $('netmap').addEventListener('pointerover', (e) => light(e.target));
  $('netmap').addEventListener('pointerleave', () => light(null));
  $('netmap').addEventListener('focusin', (e) => light(e.target));
  $('netmap').addEventListener('focusout', () => light(null));
  new ResizeObserver(layLines).observe($('netmap'));

  window.paritasNetwork = { show, clear, refresh };
})();

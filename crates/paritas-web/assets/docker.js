// The Docker pages, after Portainer's: an Overview, Templates (apps
// deployed as stacks), Stacks (Compose projects: their containers, brought
// up or down, edited, their logs), Containers, Images, Networks and Volumes, each
// container and stack on its own page, and Docker's settings (on or off,
// its disk). Loaded after app.js and docker-templates.js, whose helpers
// ($, el, human, capitalise, post, session, route, pageArg, lastStatus,
// showNotice, setMark, isDockerPage) and templates it uses. Everything
// from the server is inserted as text.
'use strict';

(() => {
  const TEMPLATES = window.paritasTemplates || [];
  let info = null;
  let objects = null;
  let images = null;
  let imagesAt = 0;
  let detail = null;
  let detailOf = null;
  let timer = null;
  // What each page was last drawn from, so it is redrawn only on change.
  const drawn = {};
  const selected = { containers: new Set(), images: new Set(), networks: new Set(), volumes: new Set() };
  let editing = null;
  // Whether the variables shown are the stack's own, to be saved with it.
  let editingEnv = false;
  let logsOf = null;
  let confirming = null;
  let template = null;
  let templateEdited = false;
  // The settings form as drawn (the disks offered, Docker's state), and
  // whether it was changed since: redrawn only when it was not.
  let settingsKey = '';
  let settingsTouched = false;

  const STACK_ACTIONS = [
    ['up', 'Start', 'Create and start its containers (docker compose up -d)'],
    ['restart', 'Restart', 'Restart its containers'],
    ['update', 'Update', 'Download newer images, and recreate the containers using them'],
    ['down', 'Stop', 'Stop and remove its containers and networks; volumes are kept'],
  ];
  // [action, label, whether it fits a container in that state]
  const CONTAINER_ACTIONS = [
    ['start', 'Start', (s) => s !== 'running' && s !== 'paused'],
    ['stop', 'Stop', (s) => s === 'running' || s === 'restarting' || s === 'paused'],
    ['kill', 'Kill', (s) => s === 'running' || s === 'restarting'],
    ['restart', 'Restart', (s) => s !== 'paused'],
    ['pause', 'Pause', (s) => s === 'running'],
    ['unpause', 'Resume', (s) => s === 'paused'],
    ['remove', 'Remove…', () => true],
  ];

  const page = () => document.querySelector(`.page[data-page="${route}"]`);
  const needsObjects = () => ['docker', 'docker/containers', 'docker/networks', 'docker/volumes'].includes(route);

  async function getJson(url) {
    try {
      const response = await fetch(url, { cache: 'no-store' });
      const body = await response.json().catch(() => ({}));
      return [response.ok, response.ok ? body : { error: body.error || `The web server answered ${response.status}.` }];
    } catch (e) {
      return [false, { error: 'Cannot reach the server.' }];
    }
  }

  function showError(text) {
    const p = page();
    if (!p) return;
    for (const e of p.querySelectorAll('[data-docker-error]')) {
      e.hidden = !text;
      e.textContent = text ? capitalise(text) : '';
    }
  }

  async function load(force) {
    const [ok, body] = await getJson('/api/docker');
    info = ok ? body.docker : null;
    let error = ok ? '' : body.error;
    objects = null;
    if (info && info.running && needsObjects()) {
      const [okO, bodyO] = await getJson('/api/docker/objects');
      if (okO) objects = bodyO.objects;
      else error = bodyO.error;
    }
    if (!info || !info.running) images = null;
    else if (route === 'docker/images' || route === 'docker') {
      // The engine adds these up: not asked for each time.
      if (force || !images || Date.now() - imagesAt > 15000) {
        const [okI, bodyI] = await getJson('/api/docker/images');
        images = okI ? bodyI.images : null;
        imagesAt = Date.now();
        if (!okI && route === 'docker/images') error = bodyI.error;
      }
    }
    if (route === 'docker/container' && info && info.running) {
      const [okD, bodyD] = await getJson(`/api/docker/container?name=${encodeURIComponent(pageArg || '')}`);
      detail = okD ? bodyD.container : null;
      detailOf = pageArg;
      if (!okD) error = bodyD.error;
    }
    showError(error);
    marks();
  }

  function marks() {
    const failed = info ? info.projects.filter((p) => p.error).length : 0;
    const busy = info ? info.projects.some((p) => p.busy) : false;
    if (failed) setMark('docker', String(failed), 'crit');
    else if (info && info.error) setMark('docker', '!', 'crit');
    else if (busy) setMark('docker', '…', 'busy');
    else setMark('docker', '', '');
  }

  // The engine's state, in words, for every page.
  function engineWords(d) {
    if (d.unavailable) return d.unavailable;
    if (!d.enabled) return 'Docker is off.';
    if (d.error) return `Docker did not start: ${d.error}`;
    if (!d.running) return 'Docker is on, and starts with the array.';
    return `Docker ${d.version || ''} is running, its data in ${d.data_dir}.`.replace('  ', ' ');
  }

  function drawState() {
    const p = page();
    if (!p) return;
    for (const state of p.querySelectorAll('[data-docker-state]')) {
      state.hidden = !info || info.running;
      if (info) state.replaceChildren(engineWords(info), ' ', info.unavailable ? '' : el('a', { href: '#/docker/settings' }, 'Docker Settings'));
    }
  }

  // Published host ports as links to this server: "0.0.0.0:8096->8096/tcp".
  // A link only where a web page may be: not for a database's port, say.
  const NOT_WEB = new Set(['21', '22', '53', '853', '1883', '3306', '5432', '6379', '6881', '22000', '27017']);
  function portLinks(ports, words, image) {
    const seen = new Set();
    const out = [];
    for (const part of (ports || '').split(',')) {
      const m = part.trim().match(/:(\d+)->(\d+)\/tcp$/);
      if (!m || seen.has(m[1])) continue;
      seen.add(m[1]);
      if (NOT_WEB.has(m[2])) {
        if (words) continue;
        if (out.length) out.push(', ');
        out.push(document.createTextNode(m[1]));
        continue;
      }
      // code-server is on 8443 without HTTPS, unlike the others there.
      const https = m[2] === '443' || (m[2] === '8443' && !/code-server/.test(image || ''));
      const scheme = https ? 'https' : 'http';
      const a = el('a', { href: `${scheme}://${location.hostname}:${m[1]}/`, target: '_blank', rel: 'noopener' }, words || m[1]);
      if (out.length) out.push(', ');
      out.push(a);
    }
    return out;
  }

  function stateBadge(state, status) {
    const unhealthy = /unhealthy/.test(status || '');
    const tone = state === 'running' ? (unhealthy ? 'warn' : 'ok') : state === 'restarting' || state === 'paused' ? 'warn' : state === 'exited' && status && !/Exited \(0\)/.test(status) ? 'crit' : 'off';
    const label = state === 'running' && unhealthy ? 'Unhealthy' : state === 'running' && /\(healthy\)/.test(status || '') ? 'Healthy' : capitalise(state || 'unknown');
    return el('span', { className: `badge ${tone}`, title: status || '' }, label);
  }

  // Said beside a stack whose images have newer ones.
  function newerBadge(p) {
    if (!p.newer || !p.newer.length) return null;
    return el('span', { className: 'badge busy', title: `Newer images: ${p.newer.join(', ')}` }, 'Update available');
  }

  const BUSY_WORDS = { up: 'Starting', down: 'Stopping', restart: 'Restarting', pull: 'Downloading', update: 'Updating' };

  function stackSummary(p) {
    const running = p.containers.filter((c) => c.state === 'running').length;
    if (p.busy) return el('span', { className: 'badge busy' }, p.progress ? capitalise(p.progress) : `${BUSY_WORDS[p.busy] || capitalise(p.busy)}…`);
    if (!p.containers.length) return el('span', { className: 'badge off' }, 'Stopped');
    if (running === p.containers.length) return el('span', { className: 'badge ok' }, 'Running');
    return el('span', { className: 'badge warn' }, `${running} of ${p.containers.length} running`);
  }

  function fmtTime(words) {
    if (!words) return '';
    const m = String(words).match(/^(\d{4}-\d\d-\d\d) (\d\d:\d\d:\d\d) ([+-]\d\d)(\d\d)/);
    const d = new Date(m ? `${m[1]}T${m[2]}${m[3]}:${m[4]}` : words);
    return Number.isNaN(d.getTime()) ? words : d.toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });
  }

  const stackLink = (name) => (name ? el('a', { href: `#/docker/stacks/${encodeURIComponent(name)}` }, name) : el('span', { className: 'muted' }, '—'));
  // What a container takes, filled in as it changes (usage.js).
  const usage = (c) => ['cpu', 'memory'].map((of) => el('td', { className: 'usage-col' }, window.paritasUsage.value('containers', c.id || '', of)));
  const containerLink = (name) => el('a', { href: `#/docker/containers/${encodeURIComponent(name)}` }, name);

  function joinNodes(nodes) {
    const out = [];
    nodes.forEach((n, i) => {
      if (i) out.push(', ');
      out.push(n);
    });
    return out;
  }

  const th = (...names) => el('thead', {}, el('tr', {}, ...names.map((h) => el('th', { scope: 'col' }, h))));
  const table = (head, rows) => el('div', { className: 'table-wrap' }, el('table', { className: 'docker-table' }, head, el('tbody', {}, ...rows)));
  const filterText = (id) => $(id).value.trim().toLowerCase();
  const matches = (words, filter) => !filter || words.filter(Boolean).join(' ').toLowerCase().includes(filter);

  // ----- Overview -----

  function drawOverview() {
    const key = JSON.stringify([info, objects, images]);
    if (drawn.overview === key) return;
    drawn.overview = key;
    const tiles = $('docker-tiles');
    if (!info || info.unavailable) {
      tiles.replaceChildren();
      return;
    }
    const tile = (href, title, count, text) => el('a', { className: 'card docker-tile', href }, el('span', { className: 'card-title' }, title), el('span', { className: 'docker-count' }, count), el('span', { className: 'card-text' }, text));
    const stacks = info.projects;
    const up = stacks.filter((p) => p.containers.some((c) => c.state === 'running')).length;
    const list = [tile('#/docker/stacks', 'Stacks', String(stacks.length), `${up} running, ${stacks.length - up} stopped`)];
    if (objects) {
      const cs = objects.containers;
      const count = (f) => cs.filter(f).length;
      const words = [`${count((c) => c.state === 'running')} running`, `${count((c) => c.state !== 'running' && c.state !== 'paused')} stopped`];
      const paused = count((c) => c.state === 'paused');
      const healthy = count((c) => /\(healthy\)/.test(c.status));
      const unhealthy = count((c) => /unhealthy/.test(c.status));
      if (paused) words.push(`${paused} paused`);
      if (healthy) words.push(`${healthy} healthy`);
      if (unhealthy) words.push(`${unhealthy} unhealthy`);
      list.push(tile('#/docker/containers', 'Containers', String(cs.length), words.join(', ')));
      if (images) list.push(tile('#/docker/images', 'Images', String(images.images.length), `${human(images.bytes)}, ${images.unused_bytes ? `${human(images.unused_bytes)} of it unused` : 'all in use'}`));
      const own = objects.networks.filter((n) => !n.builtin).length;
      list.push(tile('#/docker/networks', 'Networks', String(objects.networks.length), `${own} made by stacks or by hand, ${objects.networks.length - own} Docker’s own`));
      const unused = objects.volumes.filter((v) => !v.containers.length).length;
      list.push(tile('#/docker/volumes', 'Volumes', String(objects.volumes.length), unused ? `${unused} unused` : 'All in use'));
    }
    list.push(tile('#/docker/templates', 'Templates', String(TEMPLATES.length), 'Apps to deploy as a stack'));
    list.push(tile('#/docker/settings', 'Docker Settings', info.running ? 'On' : info.enabled ? 'Waiting' : 'Off', engineWords(info)));
    tiles.replaceChildren(...list);
  }

  // ----- Templates -----

  function drawTemplates() {
    const category = $('docker-templates-category');
    if (category.options.length === 1) {
      for (const c of [...new Set(TEMPLATES.map((t) => t.category))].sort()) category.append(el('option', { value: c }, c));
    }
    const filter = filterText('docker-templates-filter');
    const usable = Boolean(info && !info.unavailable);
    const key = JSON.stringify([filter, category.value, usable]);
    if (drawn.templates === key) return;
    drawn.templates = key;
    const shown = TEMPLATES.filter((t) => (!category.value || t.category === category.value) && matches([t.title, t.category, t.description], filter));
    $('docker-templates').replaceChildren(
      ...shown.map((t) => {
        const logo = el('span', { className: 'docker-logo' }, t.title.slice(0, 1).toUpperCase());
        logo.setAttribute('aria-hidden', 'true');
        const card = el('button', { type: 'button', className: 'card docker-template', disabled: !usable }, el('span', { className: 'docker-template-head' }, logo, el('span', { className: 'card-title' }, t.title)), el('span', { className: 'card-text' }, t.description), el('span', { className: 'badge off' }, t.category));
        card.addEventListener('click', () => openTemplate(t));
        return card;
      }),
    );
    $('docker-templates-none').hidden = shown.length > 0;
  }

  function secret() {
    const chars = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789';
    const bytes = crypto.getRandomValues(new Uint8Array(24));
    return [...bytes].map((b) => chars[b % chars.length]).join('');
  }

  function freeName(base) {
    const names = new Set(info ? info.projects.map((p) => p.name) : []);
    if (!names.has(base)) return base;
    for (let i = 2; ; i++) if (!names.has(`${base}-${i}`)) return `${base}-${i}`;
  }

  // The names of the shares there are, once read; and the share that `path`
  // is in, if there is none of that name.
  let shareNames = null;
  function shareMissing(path) {
    const m = path.match(/^\/mnt\/user\/([^/]+)/);
    return m && shareNames && !shareNames.has(m[1]) ? m[1] : null;
  }

  async function openTemplate(t) {
    try {
      const response = await fetch('/api/shares', { cache: 'no-store' });
      shareNames = response.ok ? new Set((await response.json()).shares.map((s) => s.config.name)) : null;
    } catch {
      shareNames = null;
    }
    template = t;
    templateEdited = false;
    $('docker-template-title').textContent = `Deploy ${t.title}`;
    $('docker-template-text').textContent = t.description;
    $('docker-template-name').value = freeName(t.id);
    $('docker-template-error').textContent = '';
    $('docker-template-autostart').checked = true;
    const fields = t.fields.map((f) => {
      const id = `docker-template-field-${f.key}`;
      if (f.type === 'choice') {
        const select = el('select', { id });
        f.options.forEach((o, i) => {
          const lacks = o.needs && !(info && info[o.needs]);
          select.append(el('option', { value: String(i), disabled: Boolean(lacks) }, `${o.label}${lacks ? ' (not found in this server)' : ''}`));
        });
        select.dataset.key = f.key;
        return el('div', { className: 'docker-template-field' }, el('label', { htmlFor: id }, f.label), select);
      }
      const input = el('input', { type: 'text', id, value: f.type === 'secret' ? secret() : f.value || '', autocomplete: 'off', spellcheck: false });
      input.dataset.key = f.key;
      if (f.type === 'port') input.inputMode = 'numeric';
      const note = f.type === 'path' ? 'A folder on this server: shares are under /mnt/user.' : f.type === 'secret' ? 'Made up here: note it if you will need it.' : f.type === 'port' ? 'The port on this server.' : f.optional ? 'May be left empty.' : '';
      const line = el('p', { className: 'dialog-note' }, note);
      if (f.type === 'path') {
        const say = () => {
          const missing = shareMissing(input.value.trim());
          line.textContent = missing ? `There is no share ${missing} yet: it is made too, and not shared over the network until you choose that.` : note;
        };
        input.addEventListener('input', say);
        say();
      }
      return el('div', { className: 'docker-template-field' }, el('label', { htmlFor: id }, f.label), input, note ? line : null);
    });
    $('docker-template-fields').replaceChildren(...fields);
    fillTemplate();
    $('docker-template-dialog').showModal();
    $('docker-template-name').focus();
  }

  function templateValues() {
    const values = {};
    for (const input of $('docker-template-fields').querySelectorAll('input, select')) values[input.dataset.key] = input.value.trim();
    return values;
  }

  function fillTemplate() {
    if (!template || templateEdited) return;
    const values = templateValues();
    // A password is not in the Compose file, but in the variables beside it,
    // so that the file can be shown to others.
    const secrets = new Set(template.fields.filter((f) => f.type === 'secret').map((f) => f.key));
    let text = template.compose;
    for (const f of template.fields.filter((x) => x.type === 'choice')) {
      const chosen = f.options[Number(values[f.key])].text;
      text = text.replace(`{{${f.key}}}\n`, chosen ? `${chosen}\n` : '');
    }
    // The server's own, where a template names one.
    if (info && info.timezone) text = text.replaceAll('Etc/UTC', info.timezone);
    $('docker-template-compose').value = text.replace(/\{\{([A-Z_]+)\}\}/g, (_, k) => (secrets.has(k) ? `\${${k}}` : values[k] ?? ''));
    $('docker-template-secrets').hidden = !secrets.size;
  }

  // The variables that go with the Compose file: `KEY='value'` lines.
  function templateEnv() {
    const values = templateValues();
    const used = $('docker-template-compose').value;
    return template.fields
      .filter((f) => f.type === 'secret' && used.includes(`\${${f.key}}`))
      .map((f) => `${f.key}='${values[f.key]}'\n`)
      .join('');
  }

  // Who has a port of the server already, if anyone: the server itself, or
  // a container.
  const OWN_PORTS = { 22: 'the server’s SSH', 80: 'Paritas’s own web page', 111: 'the server’s shares', 139: 'the server’s shares', 443: 'Paritas’s own web page', 445: 'the server’s shares', 2049: 'the server’s shares' };
  function portUser(port) {
    if (OWN_PORTS[port]) return OWN_PORTS[port];
    const has = (c) => new RegExp(`:${Number(port)}->`).test(c.ports || '');
    const p = info && info.projects.find((x) => x.containers.some(has));
    return p ? `the stack ${p.name}` : '';
  }

  function checkTemplate() {
    const values = templateValues();
    for (const f of template.fields) {
      const v = values[f.key];
      if (f.type === 'choice' || (f.optional && !v)) continue;
      if (!v) return `Give the ${f.label.toLowerCase()}.`;
      if (/["'\\\n\r$]|\{\{/.test(v)) return `${f.label}: no quotes, backslashes or $.`;
      if (f.type === 'port' && !(/^\d+$/.test(v) && Number(v) >= 1 && Number(v) <= 65535)) return `${f.label}: a port is a number from 1 to 65535.`;
      if (f.type === 'port' && portUser(v)) return `${f.label}: ${v} is used by ${portUser(v)}. Choose another.`;
      if (f.type === 'path' && !v.startsWith('/')) return `${f.label}: give a full path, starting with /.`;
    }
    return '';
  }

  async function submitTemplate(event) {
    event.preventDefault();
    const name = $('docker-template-name').value.trim();
    const env = templateEnv();
    const problem = !name ? 'Give the stack a name.' : templateEdited && !env ? '' : checkTemplate();
    if (problem) {
      $('docker-template-error').textContent = problem;
      return;
    }
    $('docker-template-submit').disabled = true;
    const values = templateValues();
    const missing = templateEdited ? [] : template.fields.filter((f) => f.type === 'path').map((f) => shareMissing(values[f.key]));
    const failed = await makeShares(new Set(missing.filter(Boolean)));
    if (failed) {
      $('docker-template-submit').disabled = false;
      $('docker-template-error').textContent = capitalise(failed);
      return;
    }
    const [ok, res] = await post('/api/docker/project', { name, compose: $('docker-template-compose').value, autostart: $('docker-template-autostart').checked, ...(env ? { env } : {}) });
    $('docker-template-submit').disabled = false;
    if (!ok) {
      $('docker-template-error').textContent = capitalise(res.error || 'Not deployed.');
      return;
    }
    $('docker-template-dialog').close();
    showNotice('ok', res.done);
    location.hash = `#/docker/stacks/${encodeURIComponent(name)}`;
  }

  // ----- Stacks -----

  function drawStacks() {
    const filter = filterText('docker-stacks-filter');
    const key = JSON.stringify([info, filter]);
    if (drawn.stacks === key) return;
    drawn.stacks = key;
    $('docker-add').hidden = !info || Boolean(info.unavailable);
    const list = info ? info.projects.filter((p) => matches([p.name, ...p.containers.map((c) => c.image)], filter)) : [];
    $('docker-stacks').replaceChildren(
      ...list.map((p) => {
        const running = p.containers.filter((c) => c.state === 'running').length;
        const ports = joinNodes(p.containers.flatMap((c) => portLinks(c.ports, null, c.image)).filter((n) => n instanceof Node));
        const failed = p.error ? el('span', { className: 'badge crit', title: p.error }, 'Failed') : null;
        return el('tr', {}, el('td', {}, stackLink(p.name), failed ? ' ' : null, failed, ' ', newerBadge(p)), el('td', {}, stackSummary(p)), el('td', {}, p.containers.length ? `${running} of ${p.containers.length}` : '—'), el('td', {}, p.autostart ? 'Yes' : 'No: by hand'), el('td', {}, ...ports));
      }),
    );
    const none = $('docker-stacks-none');
    if (info && info.projects.length) {
      none.hidden = list.length > 0;
      none.textContent = 'No stack matches.';
    } else {
      none.hidden = !info || Boolean(info.unavailable);
    }
  }

  function drawStack() {
    const p = info && info.projects.find((x) => x.name === pageArg);
    const key = JSON.stringify([p, pageArg, Boolean(info), info && info.running]);
    if (drawn.stack === key) return;
    drawn.stack = key;
    $('docker-stack-title').textContent = pageArg || 'Stack';
    document.title = `${pageArg} · Docker › Stacks · Paritas`;
    const box = $('docker-stack');
    if (!info) {
      box.replaceChildren();
      return;
    }
    if (!p) {
      box.replaceChildren(el('section', { className: 'panel' }, el('p', {}, `There is no stack ${pageArg}. `, el('a', { href: '#/docker/stacks' }, 'See the stacks'), '.')));
      return;
    }
    const panel = el('section', { className: 'panel docker-project' }, el('div', { className: 'panel-head' }, el('h2', {}, 'Containers'), stackSummary(p)));
    panel.append(el('p', { className: 'muted' }, p.autostart ? 'Starts with Docker.' : 'Started by hand.', p.folder ? ' Relative paths: ' : '', p.folder ? el('code', {}, p.folder) : ''));
    if (p.missing_shares && p.missing_shares.length) panel.append(missingShares(p));
    else if (p.error) panel.append(el('p', { className: 'callout crit' }, `Failed: ${p.error}`));
    if (p.newer && p.newer.length) panel.append(el('p', { className: 'callout info' }, 'Newer images are there for ', ...joinNodes(p.newer.map((i) => el('code', {}, i))), '. ', el('strong', {}, 'Update'), ' downloads them and makes the containers anew; what they keep in folders and volumes stays.'));
    if (p.variables && p.variables.length) panel.append(el('p', { className: 'muted' }, 'Variables: ', ...joinNodes(p.variables.map((v) => el('code', {}, v)))));
    if (p.containers.length) {
      panel.append(table(th('Name', 'Service', 'Image', 'State', 'Status', 'Processor', 'Memory', 'Ports'), p.containers.map((c) => el('tr', {}, el('td', {}, containerLink(c.name)), el('td', {}, c.service), el('td', { className: 'mono' }, c.image), el('td', {}, stateBadge(c.state, c.status)), el('td', {}, c.status), ...usage(c), el('td', {}, ...portLinks(c.ports, null, c.image))))));
    } else if (p.busy) {
      panel.append(el('p', { className: 'note' }, p.progress ? `${capitalise(p.progress)}. ` : 'Being started. ', 'The first start downloads the images, which takes minutes, and longer on a slow disk.'));
    } else {
      panel.append(el('p', { className: 'note' }, 'Its containers are not made yet: start it to make them.'));
    }
    const actions = el('div', { className: 'form-actions' });
    const live = info.running && !p.busy;
    for (const [action, label, title] of STACK_ACTIONS) {
      const b = el('button', { type: 'button', className: 'button small secondary', title, disabled: !live }, label);
      b.addEventListener('click', () => stackAction(p.name, action, b));
      actions.append(b);
    }
    const logs = el('button', { type: 'button', className: 'button small secondary', disabled: !info.running }, 'Logs');
    logs.addEventListener('click', () => openLogs(p.name));
    const edit = el('button', { type: 'button', className: 'button small secondary', disabled: Boolean(p.busy) }, 'Edit…');
    edit.addEventListener('click', () => openEdit(p.name));
    const remove = el('button', { type: 'button', className: 'button small danger-outline', disabled: Boolean(p.busy) }, 'Remove…');
    remove.addEventListener('click', () => openRemoveStack(p.name));
    actions.append(logs, el('span', { className: 'spacer' }), edit, remove);
    panel.append(actions);
    box.replaceChildren(panel);
  }

  // Makes shares that a stack names: with the usual settings, and not on the
  // network until that is chosen.
  async function makeShares(names) {
    for (const name of names) {
      const [ok, res] = await post('/api/share', { name });
      if (!ok) return res.error || `The share ${name} could not be made.`;
    }
    return '';
  }

  // A stack that names shares there are none of: they are made here.
  function missingShares(p) {
    const names = p.missing_shares;
    const one = names.length === 1;
    const make = el('button', { type: 'button', className: 'button small primary' }, one ? `Make ${names[0]} and Start` : 'Make Them and Start');
    make.addEventListener('click', async () => {
      make.disabled = true;
      const problem = await makeShares(names);
      if (problem) {
        make.disabled = false;
        showNotice('crit', capitalise(problem));
        return;
      }
      await stackAction(p.name, 'up', make);
    });
    return el('div', { className: 'callout warn with-action' }, el('span', {}, `Not started: there ${one ? 'is no share' : 'are no shares'} `, ...joinNodes(names.map((n) => el('strong', {}, n))), ', where it keeps files. What it wrote there would be in memory only, and lost at the next start.'), make);
  }

  async function stackAction(name, action, button) {
    button.disabled = true;
    const [ok, res] = await post('/api/docker/project/action', { name, action });
    showNotice(ok ? 'ok' : 'crit', ok ? res.done : res.error || 'Not done.');
    await refresh(true);
  }

  async function openEdit(name) {
    editing = name;
    $('docker-edit-error').textContent = '';
    $('docker-edit-title').textContent = name ? `Edit ${name}` : 'Add a Stack';
    $('docker-edit-name').value = name || '';
    $('docker-edit-name').disabled = Boolean(name);
    const p = name && info.projects.find((x) => x.name === name);
    $('docker-edit-autostart').checked = p ? p.autostart : true;
    $('docker-edit-compose').value = '';
    $('docker-edit-env').value = '';
    // What is there is fetched only when it is looked at: these are passwords.
    editingEnv = !name;
    $('docker-edit-env-part').open = false;
    const names = (p && p.variables) || [];
    $('docker-edit-env-names').textContent = names.length ? `(${names.join(', ')})` : '';
    $('docker-edit-folder').textContent = `appdata/${name || '<name>'}`;
    $('docker-edit-dialog').showModal();
    if (name) {
      const [ok, body] = await getJson(`/api/docker/compose?name=${encodeURIComponent(name)}`);
      if (ok) $('docker-edit-compose').value = body.compose;
      else $('docker-edit-error').textContent = capitalise(body.error || 'Cannot read its Compose file.');
    } else {
      $('docker-edit-compose').value = 'services:\n  app:\n    image: \n    ports:\n      - 8080:80\n    volumes:\n      - ./data:/data\n    restart: unless-stopped\n';
      $('docker-edit-name').focus();
    }
  }

  async function openEnv() {
    if (!$('docker-edit-env-part').open || editingEnv) return;
    const name = editing;
    $('docker-edit-env').disabled = true;
    const [ok, body] = await getJson(`/api/docker/env?name=${encodeURIComponent(name)}`);
    if (editing !== name || !$('docker-edit-dialog').open) return;
    $('docker-edit-env').disabled = !ok;
    if (ok) {
      $('docker-edit-env').value = body.env;
      editingEnv = true;
    } else {
      $('docker-edit-error').textContent = capitalise(body.error || 'Cannot read its variables.');
    }
  }

  async function submitEdit(event) {
    event.preventDefault();
    const name = editing || $('docker-edit-name').value.trim();
    if (!name) {
      $('docker-edit-error').textContent = 'Give the stack a name.';
      return;
    }
    $('docker-edit-submit').disabled = true;
    const project = { name, compose: $('docker-edit-compose').value, autostart: $('docker-edit-autostart').checked };
    // Those never looked at stay as they are.
    if (editingEnv) project.env = $('docker-edit-env').value;
    const [ok, res] = await post('/api/docker/project', project);
    $('docker-edit-submit').disabled = false;
    if (!ok) {
      $('docker-edit-error').textContent = capitalise(res.error || 'Not saved.');
      return;
    }
    $('docker-edit-dialog').close();
    showNotice('ok', res.done);
    if (!editing) location.hash = `#/docker/stacks/${encodeURIComponent(name)}`;
    else await refresh(true);
  }

  async function openLogs(name) {
    logsOf = name;
    $('docker-logs-title').textContent = `Logs of ${name}`;
    $('docker-logs-text').textContent = 'Reading…';
    if (!$('docker-logs-dialog').open) $('docker-logs-dialog').showModal();
    const [ok, body] = await getJson(`/api/docker/logs?name=${encodeURIComponent(name)}&lines=300`);
    $('docker-logs-text').textContent = ok ? body.logs || 'Nothing logged: its containers are not running.' : capitalise(body.error || 'Cannot read its logs.');
    $('docker-logs-text').scrollTop = $('docker-logs-text').scrollHeight;
  }

  function openRemoveStack(name) {
    openConfirm(`Remove ${name}?`, 'Its containers and networks are stopped and removed, and its Compose file deleted. Its volumes, and its folder in appdata, are kept: adding it again finds them.', async () => {
      const answer = await post('/api/docker/project/remove', { name });
      if (answer[0]) location.hash = '#/docker/stacks';
      return answer;
    });
  }

  // A question before removing something; `run` does it, giving [ok, answer].
  function openConfirm(title, text, run) {
    confirming = run;
    $('docker-remove-title').textContent = title;
    $('docker-remove-text').textContent = text;
    $('docker-remove-error').textContent = '';
    $('docker-remove-dialog').showModal();
  }

  async function submitConfirm(event) {
    event.preventDefault();
    if (!confirming) return;
    $('docker-remove-submit').disabled = true;
    const [ok, res] = await confirming();
    $('docker-remove-submit').disabled = false;
    if (!ok) {
      $('docker-remove-error').textContent = capitalise(res.error || 'Not removed.');
      await refresh(true);
      return;
    }
    $('docker-remove-dialog').close();
    showNotice('ok', res.done);
    await refresh(true);
  }

  // ----- Containers -----

  // A row's checkbox, its choice kept in `set` across redraws.
  function checkCell(set, name, disabled) {
    const box = el('input', { type: 'checkbox', checked: set.has(name) && !disabled, disabled: Boolean(disabled) });
    box.setAttribute('aria-label', `Select ${name}`);
    box.addEventListener('change', () => {
      if (box.checked) set.add(name);
      else set.delete(name);
      redraw();
    });
    return el('td', { className: 'check-col' }, box);
  }

  function selectAll(id, set, names) {
    const all = $(`${id}-all`);
    all.checked = names.length > 0 && names.every((n) => set.has(n));
    all.indeterminate = !all.checked && names.some((n) => set.has(n));
    all.disabled = names.length === 0;
    all.onchange = () => {
      for (const n of names) {
        if (all.checked) set.add(n);
        else set.delete(n);
      }
      redraw();
    };
  }

  function redraw() {
    for (const k of Object.keys(drawn)) delete drawn[k];
    draw();
  }

  function keepKnown(set, names) {
    for (const n of [...set]) if (!names.includes(n)) set.delete(n);
  }

  function drawContainers() {
    const filter = filterText('docker-containers-filter');
    const all = objects ? objects.containers : [];
    const list = all.filter((c) => matches([c.name, c.image, c.stack, c.state, c.status], filter));
    if (objects) keepKnown(selected.containers, all.map((c) => c.name));
    const key = JSON.stringify([list, [...selected.containers]]);
    if (drawn.containers === key) return;
    drawn.containers = key;
    $('docker-containers').replaceChildren(...list.map((c) => el('tr', {}, checkCell(selected.containers, c.name), el('td', {}, containerLink(c.name)), el('td', {}, stateBadge(c.state, c.status)), ...usage(c), el('td', {}, stackLink(c.stack)), el('td', { className: 'mono' }, c.image), el('td', {}, fmtTime(c.created)), el('td', {}, ...portLinks(c.ports)))));
    selectAll('docker-containers', selected.containers, list.map((c) => c.name));
    const none = $('docker-containers-none');
    none.hidden = list.length > 0 || !objects;
    none.textContent = all.length ? 'No container matches.' : 'No containers yet: start a stack, or deploy a template.';
    const chosen = all.filter((c) => selected.containers.has(c.name));
    $('docker-containers-actions').replaceChildren(...containerButtons(chosen));
  }

  function containerButtons(chosen) {
    return CONTAINER_ACTIONS.map(([action, label, fits]) => {
      const b = el('button', { type: 'button', className: `button small ${action === 'remove' ? 'danger-outline' : 'secondary'}`, disabled: !chosen.some((c) => fits(c.state)) }, label);
      b.addEventListener('click', () => {
        const names = chosen.filter((c) => fits(c.state)).map((c) => c.name);
        if (action === 'remove') {
          const stacked = chosen.some((c) => c.stack);
          openConfirm(names.length === 1 ? `Remove ${names[0]}?` : `Remove ${names.length} containers?`, `${names.join(', ')}: stopped first if running, then removed. Their volumes are kept.${stacked ? ' A stack’s container comes back when its stack is started again.' : ''}`, () => containerAction(names, 'remove'));
          return;
        }
        b.disabled = true;
        containerAction(names, action).then(([ok, res]) => {
          showNotice(ok ? 'ok' : 'crit', ok ? res.done : res.error);
          refresh(true);
        });
      });
      return b;
    });
  }

  // Does `action` to each container in turn: [ok, {done} or {error}].
  async function containerAction(names, action) {
    const done = [];
    const failed = [];
    for (const name of names) {
      const [ok, res] = await post('/api/docker/container/action', { name, action });
      if (ok) {
        done.push(res.done);
        if (action === 'remove') selected.containers.delete(name);
      } else failed.push(res.error || `${name}: not done`);
    }
    if (action === 'remove' && !failed.length && route === 'docker/container') location.hash = '#/docker/containers';
    return failed.length ? [false, { error: failed.join('; ') }] : [true, { done: capitalise(done.join(', ')) }];
  }

  // ----- A container -----

  let logsPanel = null;

  // The log panel, made once and kept across redraws.
  function logsBox() {
    if (logsPanel) return logsPanel;
    const lines = el('select', { id: 'docker-clogs-lines' }, ...[100, 500, 1000, 5000].map((n) => el('option', { value: String(n) }, `Last ${n} lines`)));
    lines.setAttribute('aria-label', 'How many lines');
    const follow = el('input', { type: 'checkbox', id: 'docker-clogs-follow' });
    const again = el('button', { type: 'button', className: 'button small secondary' }, 'Refresh');
    const text = el('pre', { className: 'docker-logs', id: 'docker-clogs-text', tabIndex: 0 });
    again.addEventListener('click', () => loadContainerLogs());
    lines.addEventListener('change', () => loadContainerLogs());
    logsPanel = el('section', { className: 'panel' }, el('div', { className: 'panel-head docker-tools' }, el('h2', {}, 'Logs'), el('span', { className: 'spacer' }), lines, el('label', { className: 'confirm' }, follow, el('span', {}, 'Follow')), again), text);
    return logsPanel;
  }

  async function loadContainerLogs() {
    if (route !== 'docker/container' || !pageArg || !$('docker-clogs-text')) return;
    const text = $('docker-clogs-text');
    const atEnd = !text.textContent || text.scrollTop + text.clientHeight >= text.scrollHeight - 8;
    const [ok, body] = await getJson(`/api/docker/container/logs?name=${encodeURIComponent(pageArg)}&lines=${$('docker-clogs-lines').value}`);
    text.textContent = ok ? body.logs || 'Nothing logged yet.' : capitalise(body.error || 'Cannot read its log.');
    if (atEnd) text.scrollTop = text.scrollHeight;
  }

  function facts(pairs) {
    const dl = el('dl', { className: 'fb-dl docker-facts' });
    for (const [k, v] of pairs) if (v !== null && v !== undefined && v !== '') dl.append(el('dt', {}, k), el('dd', {}, v));
    return dl;
  }

  function section(title, head, rows, empty) {
    return el('section', { className: 'panel' }, el('h2', {}, title), rows.length ? table(head, rows) : el('p', { className: 'note' }, empty));
  }

  function drawContainer() {
    const d = detailOf === pageArg ? detail : null;
    const key = JSON.stringify([d, pageArg]);
    if (drawn.container === key) return;
    const arrived = drawn.containerOf !== pageArg;
    drawn.container = key;
    drawn.containerOf = pageArg;
    $('docker-container-title').textContent = pageArg || 'Container';
    document.title = `${pageArg} · Docker › Containers · Paritas`;
    const box = $('docker-container');
    if (!d) {
      box.replaceChildren();
      return;
    }
    const toolbar = el('div', { className: 'docker-actions', role: 'toolbar' }, ...containerButtons([{ name: d.name, state: d.state, stack: d.stack }]));
    toolbar.setAttribute('aria-label', `For ${d.name}`);
    if (d.state === 'running') toolbar.prepend(el('a', { className: 'button small secondary', id: 'docker-container-console', href: `#/console/${encodeURIComponent(d.name)}` }, 'Console'));
    const status = el(
      'section',
      { className: 'panel' },
      el('div', { className: 'panel-head' }, el('h2', {}, 'Status'), stateBadge(d.state, d.health ? `(${d.health})` : '')),
      facts([
        ['ID', el('code', {}, d.id.slice(0, 12))],
        ['Image', el('code', {}, d.image)],
        ['Stack', d.stack ? stackLink(d.stack) : null],
        ['Created', fmtTime(d.created)],
        ['Started', d.started ? fmtTime(d.started) : null],
        ['Stopped', d.finished ? fmtTime(d.finished) : null],
        ['Exit code', d.exit_code === undefined ? null : String(d.exit_code)],
        ['Health', d.health ? capitalise(d.health) : null],
        ['Processor', window.paritasUsage.value('containers', d.id, 'cpu')],
        ['Memory', window.paritasUsage.value('containers', d.id, 'memory')],
        ['Restart policy', d.restart_policy],
        ['Restarts', String(d.restart_count)],
        ['Command', d.command ? el('code', {}, d.command) : null],
      ]),
      toolbar,
    );
    const ports = d.ports.map((p) => {
      const open = p.host && /\/tcp$/.test(p.container) ? portLinks(`${p.host}->${p.container}`, 'Open', d.image) : [];
      return el('tr', {}, el('td', { className: 'mono' }, p.container), el('td', {}, el('span', { className: 'mono' }, p.host || 'Not published'), open.length ? ' ' : null, ...open));
    });
    const env = d.env.map((e) => {
      const i = e.indexOf('=');
      return el('tr', {}, el('td', { className: 'mono' }, i < 0 ? e : e.slice(0, i)), el('td', { className: 'mono docker-wrap' }, i < 0 ? '' : e.slice(i + 1)));
    });
    const parts = [
      status,
      section('Ports', th('Container', 'On this server'), ports, 'It publishes no ports.'),
      section('Networks', th('Network', 'Address', 'Gateway'), d.networks.map((n) => el('tr', {}, el('td', {}, n.name), el('td', { className: 'mono' }, n.address || '—'), el('td', { className: 'mono' }, n.gateway || '—'))), 'It is on no network.'),
      section('Volumes and Folders', th('Type', 'Source', 'In the container', 'Access'), d.mounts.map((m) => el('tr', {}, el('td', {}, capitalise(m.kind)), el('td', { className: 'mono docker-wrap' }, m.source), el('td', { className: 'mono' }, m.destination), el('td', {}, m.read_only ? 'Read only' : 'Read and write'))), 'Nothing is mounted in it.'),
      section('Environment', th('Name', 'Value'), env, 'No environment variables.'),
    ];
    const labels = Object.entries(d.labels);
    if (labels.length) parts.push(el('section', { className: 'panel' }, el('details', {}, el('summary', {}, `Labels (${labels.length})`), table(th('Label', 'Value'), labels.map(([k, v]) => el('tr', {}, el('td', { className: 'mono docker-wrap' }, k), el('td', { className: 'mono docker-wrap' }, v)))))));
    parts.push(logsBox());
    box.replaceChildren(...parts);
    if (arrived) loadContainerLogs();
  }

  // ----- Images -----

  const unusedImages = () => (images ? images.images.filter((i) => !i.containers.length) : []);
  const imageName = (i) => i.tags[0] || i.was || i.id;
  const alone = (list) => list.reduce((sum, i) => sum + i.own_bytes, 0);

  function drawImages() {
    const filter = filterText('docker-images-filter');
    const only = $('docker-images-unused').checked;
    const all = images ? images.images : [];
    const list = all.filter((i) => (!only || !i.containers.length) && matches([...i.tags, i.was, i.id, ...i.containers], filter));
    // Those in use cannot be removed, so they are not chosen either.
    if (images) keepKnown(selected.images, unusedImages().map((i) => i.id));
    const key = JSON.stringify([list, [...selected.images], images && images.bytes, info && info.running]);
    if (drawn.images === key) return;
    drawn.images = key;
    $('docker-images').replaceChildren(
      ...list.map((i) => {
        const name = i.tags.length ? i.tags.map((t) => el('span', { className: 'mono' }, t)) : [el('span', { className: 'mono' }, i.was || i.id), el('span', { className: 'muted' }, 'Replaced by an update')];
        const users = i.containers.length ? joinNodes(i.containers.map(containerLink)) : [el('span', { className: 'badge warn' }, 'Unused')];
        return el('tr', {}, checkCell(selected.images, i.id, i.containers.length > 0), el('td', {}, el('div', { className: 'docker-names' }, ...name)), el('td', {}, ...users), el('td', { className: 'num' }, human(i.bytes)), el('td', { className: 'num' }, human(i.own_bytes)), el('td', {}, i.created > 0 ? when(i.created) : '—'));
      }),
    );
    selectAll('docker-images', selected.images, list.filter((i) => !i.containers.length).map((i) => i.id));
    $('docker-images-none').hidden = list.length > 0 || !images;
    $('docker-images-none').textContent = all.length ? 'No image matches.' : 'No images yet: starting a stack downloads its images.';
    const unused = unusedImages();
    $('docker-images-sum').hidden = !images || !all.length;
    if (images) $('docker-images-sum').textContent = `${all.length} ${all.length === 1 ? 'image takes' : 'images take'} ${human(images.bytes)}. ${unused.length ? `No container uses ${unused.length} of them: ${human(images.unused_bytes)} can be given back.` : 'All are in use.'}`;
    $('docker-images-remove').disabled = selected.images.size === 0;
    $('docker-images-clean').disabled = unused.length === 0;
  }

  function removeImages() {
    const chosen = unusedImages().filter((i) => selected.images.has(i.id));
    openConfirm(chosen.length === 1 ? `Remove ${imageName(chosen[0])}?` : `Remove ${chosen.length} images?`, `${chosen.map(imageName).join(', ')}: ${human(alone(chosen))} given back. A stack using one downloads it again when it starts.`, () => removeEach(chosen.map((i) => i.id), '/api/docker/image/remove', selected.images, 'id'));
  }

  function openClean() {
    const unused = unusedImages();
    const old = unused.filter((i) => !i.tags.length);
    const words = (list) => `(${list.length}, ${human(alone(list))})`;
    $('docker-clean-old-size').textContent = words(old);
    $('docker-clean-all-size').textContent = words(unused);
    $('docker-clean-old').disabled = !old.length;
    $('docker-clean-old').checked = old.length > 0;
    $('docker-clean-all').checked = !old.length;
    $('docker-clean-error').textContent = '';
    $('docker-clean-dialog').showModal();
  }

  async function submitClean(event) {
    event.preventDefault();
    $('docker-clean-submit').disabled = true;
    const [ok, res] = await post('/api/docker/images/prune', { all: $('docker-clean-all').checked });
    $('docker-clean-submit').disabled = false;
    if (!ok) {
      $('docker-clean-error').textContent = capitalise(res.error || 'Not removed.');
      return;
    }
    $('docker-clean-dialog').close();
    showNotice('ok', capitalise(res.done));
    await refresh(true);
  }

  // ----- Networks -----

  function drawNetworks() {
    const filter = filterText('docker-networks-filter');
    const all = objects ? objects.networks : [];
    const list = all.filter((n) => matches([n.name, n.driver, n.stack, ...n.subnets], filter));
    if (objects) keepKnown(selected.networks, all.filter((n) => !n.builtin).map((n) => n.name));
    const key = JSON.stringify([list, [...selected.networks], info && info.running]);
    if (drawn.networks === key) return;
    drawn.networks = key;
    $('docker-networks').replaceChildren(
      ...list.map((n) => {
        const marks = [];
        if (n.builtin) marks.push(' ', el('span', { className: 'badge off', title: 'One of Docker’s own: it cannot be removed' }, 'System'));
        if (n.internal) marks.push(' ', el('span', { className: 'badge off' }, 'Internal'));
        const users = n.containers.length ? joinNodes(n.containers.map(containerLink)) : [el('span', { className: 'muted' }, 'None')];
        return el('tr', {}, checkCell(selected.networks, n.name, n.builtin), el('td', {}, n.name, ...marks), el('td', {}, stackLink(n.stack)), el('td', {}, n.driver), el('td', { className: 'mono' }, n.subnets.join(', ') || '—'), el('td', { className: 'mono' }, n.gateways.join(', ') || '—'), el('td', {}, ...users));
      }),
    );
    selectAll('docker-networks', selected.networks, list.filter((n) => !n.builtin).map((n) => n.name));
    $('docker-networks-none').hidden = list.length > 0 || !objects;
    $('docker-networks-none').textContent = 'No network matches.';
    $('docker-networks-remove').disabled = selected.networks.size === 0;
    $('docker-network-add').disabled = !info || !info.running;
  }

  function openNetwork() {
    for (const id of ['name', 'vlan', 'subnet', 'gateway', 'range']) $(`docker-network-${id}`).value = '';
    $('docker-network-driver').value = 'bridge';
    $('docker-network-internal').checked = false;
    $('docker-network-error').textContent = '';
    networkDriverChanged();
    $('docker-network-dialog').showModal();
    fillParents();
    $('docker-network-name').focus();
  }

  // The server's interfaces: those with a link first, and VLANs' own, which
  // are tagged already.
  async function fillParents() {
    const [ok, body] = await getJson('/api/system');
    const all = ok ? body.system.interfaces : [];
    const order = (i) => (i.vlan ? 2 : i.up ? 0 : 1);
    $('docker-network-parent').replaceChildren(
      ...[...all]
        .sort((a, b) => order(a) - order(b))
        .map((i) => {
          const o = el('option', { value: i.name }, `${i.name}${i.vlan ? ` (VLAN ${i.vlan.id})` : i.up ? '' : ' (no link)'}`);
          o.tagged = Boolean(i.vlan);
          return o;
        }),
    );
    parentChanged();
  }

  function parentChanged() {
    const chosen = $('docker-network-parent').selectedOptions[0];
    const tagged = Boolean(chosen && chosen.tagged);
    $('docker-network-vlan').disabled = tagged;
    if (tagged) $('docker-network-vlan').value = '';
  }

  function networkDriverChanged() {
    const bridge = $('docker-network-driver').value === 'bridge';
    $('docker-network-parent-row').hidden = bridge;
    $('docker-network-subnet-note').textContent = bridge ? 'Docker chooses one if left empty.' : 'Needed: the local network’s, such as 192.168.1.0/24. Give the containers an address range outside the router’s DHCP range.';
  }

  async function submitNetwork(event) {
    event.preventDefault();
    const name = $('docker-network-name').value.trim();
    if (!name) {
      $('docker-network-error').textContent = 'Give the network a name.';
      return;
    }
    const v = (id) => $(`docker-network-${id}`).value.trim() || undefined;
    $('docker-network-submit').disabled = true;
    const [ok, res] = await post('/api/docker/network', { name, driver: $('docker-network-driver').value, ...($('docker-network-driver').value === 'bridge' ? {} : { parent: v('parent'), vlan: Number(v('vlan')) || undefined }), subnet: v('subnet'), gateway: v('gateway'), ip_range: v('range'), internal: $('docker-network-internal').checked });
    $('docker-network-submit').disabled = false;
    if (!ok) {
      $('docker-network-error').textContent = capitalise(res.error || 'Not made.');
      return;
    }
    $('docker-network-dialog').close();
    showNotice('ok', capitalise(res.done));
    await refresh(true);
  }

  function removeNetworks() {
    const names = [...selected.networks];
    openConfirm(names.length === 1 ? `Remove the network ${names[0]}?` : `Remove ${names.length} networks?`, `${names.join(', ')}: a network with containers on it is kept.`, () => removeEach(names, '/api/docker/network/remove', selected.networks));
  }

  async function removeEach(names, path, set, key = 'name') {
    const done = [];
    const failed = [];
    for (const name of names) {
      const [ok, res] = await post(path, { [key]: name });
      if (ok) {
        done.push(res.done);
        set.delete(name);
      } else failed.push(res.error || `${name}: not removed`);
    }
    return failed.length ? [false, { error: failed.join('; ') }] : [true, { done: capitalise(done.join(', ')) }];
  }

  // ----- Volumes -----

  function drawVolumes() {
    const filter = filterText('docker-volumes-filter');
    const unused = $('docker-volumes-unused').checked;
    const all = objects ? objects.volumes : [];
    const list = all.filter((v) => (!unused || !v.containers.length) && matches([v.name, v.stack, v.mountpoint], filter));
    if (objects) keepKnown(selected.volumes, all.map((v) => v.name));
    const key = JSON.stringify([list, [...selected.volumes], info && info.running]);
    if (drawn.volumes === key) return;
    drawn.volumes = key;
    $('docker-volumes').replaceChildren(
      ...list.map((v) => {
        const users = v.containers.length ? joinNodes(v.containers.map(containerLink)) : [el('span', { className: 'badge warn' }, 'Unused')];
        return el('tr', {}, checkCell(selected.volumes, v.name), el('td', {}, v.name), el('td', {}, stackLink(v.stack)), el('td', {}, ...users), el('td', { className: 'mono docker-wrap' }, v.mountpoint), el('td', {}, fmtTime(v.created)));
      }),
    );
    selectAll('docker-volumes', selected.volumes, list.map((v) => v.name));
    $('docker-volumes-none').hidden = list.length > 0 || !objects;
    $('docker-volumes-none').textContent = all.length ? 'No volume matches.' : 'No volumes yet.';
    $('docker-volumes-remove').disabled = selected.volumes.size === 0;
    $('docker-volume-add').disabled = !info || !info.running;
  }

  function openVolume() {
    $('docker-volume-name').value = '';
    $('docker-volume-error').textContent = '';
    $('docker-volume-dialog').showModal();
    $('docker-volume-name').focus();
  }

  async function submitVolume(event) {
    event.preventDefault();
    const name = $('docker-volume-name').value.trim();
    if (!name) {
      $('docker-volume-error').textContent = 'Give the volume a name.';
      return;
    }
    $('docker-volume-submit').disabled = true;
    const [ok, res] = await post('/api/docker/volume', { name });
    $('docker-volume-submit').disabled = false;
    if (!ok) {
      $('docker-volume-error').textContent = capitalise(res.error || 'Not made.');
      return;
    }
    $('docker-volume-dialog').close();
    showNotice('ok', capitalise(res.done));
    await refresh(true);
  }

  function removeVolumes() {
    const names = [...selected.volumes];
    openConfirm(names.length === 1 ? `Remove the volume ${names[0]}?` : `Remove ${names.length} volumes?`, `${names.join(', ')}: their files are deleted for good. A volume a container uses, even a stopped one, is kept.`, () => removeEach(names, '/api/docker/volume/remove', selected.volumes));
  }

  // ----- Docker Settings -----

  function settingsState() {
    const s = disksNow();
    return JSON.stringify([info, paritasPools.known().map((p) => [p.pool.name, Boolean(p.mount_point)]), s ? s.devices.map((v) => [v.name, v.filesystem, v.mount_point]) : null]);
  }

  function drawSettings() {
    const d = info;
    settingsKey = settingsState();
    settingsTouched = false;
    $('docker-settings').hidden = !d;
    if (!d) return;
    drawRegistries(d);
    $('docker-unavailable').hidden = !d.unavailable;
    $('docker-unavailable').textContent = d.unavailable || '';
    $('docker-enabled').checked = d.enabled;
    const s = disksNow();
    const disks = s ? s.devices.filter((v) => v.mount_point || v.filesystem) : [];
    const auto = d.location === 'auto' && d.disk ? `Auto (now ${d.disk})` : 'Auto (the data disk with the most free space)';
    const options = [el('option', { value: 'auto' }, auto), el('option', { value: 'usb' }, 'Boot USB')];
    if ((s && s.cache && s.cache.config) || d.location === 'cache') options.splice(1, 0, el('option', { value: 'cache' }, 'Cache'));
    const diskOptions = disks.map((v) => el('option', { value: v.name.replace(' ', '') }, `${capitalise(v.name)}${v.space ? `, ${human(v.space.free)} free` : ''}`));
    // A disk set but not there now (missing, or the array stopped).
    if (/^disk/.test(d.location) && !diskOptions.some((o) => o.value === d.location)) diskOptions.unshift(el('option', { value: d.location }, capitalise(d.disk || d.location)));
    if (diskOptions.length) options.push(el('optgroup', { label: 'Data disk' }, ...diskOptions));
    options.push(...paritasPools.options(d.location));
    $('docker-disk').replaceChildren(...options);
    $('docker-disk').value = d.location;
    drawLocationNote();
    $('docker-now').textContent = engineWords(d);
    $('docker-look').checked = d.updates.on;
    drawUpdates(d);
    for (const input of $('docker-settings').querySelectorAll('input, select, button')) input.disabled = Boolean(d.unavailable);
  }

  // ----- Registries -----

  function drawRegistries(d) {
    const list = d.registries || [];
    $('docker-registries-panel').hidden = Boolean(d.unavailable);
    $('docker-registries-table').hidden = !list.length;
    $('docker-registries-none').hidden = list.length > 0;
    $('docker-registries').replaceChildren(
      ...list.map((r) => {
        const change = el('button', { type: 'button', className: 'button small secondary' }, 'Edit…');
        change.addEventListener('click', () => openRegistry(r));
        const remove = el('button', { type: 'button', className: 'button small danger-outline' }, 'Remove…');
        remove.addEventListener('click', async () => {
          if (!window.confirm(`Remove the registry ${r.address}, and its login? Images from it that are here stay.`)) return;
          const [ok, res] = await post('/api/docker/registry/remove', { address: r.address });
          showNotice(ok ? 'ok' : 'crit', capitalise(ok ? res.done : res.error || 'Not removed.'));
          await refresh(true);
          if (info) drawRegistries(info);
        });
        const how = [r.insecure ? 'Without a check' : r.own_ca ? 'HTTPS, a certificate of its own' : 'HTTPS', r.mirror ? 'mirror of Docker Hub' : ''].filter(Boolean).join(', ');
        return el(
          'tr',
          {},
          el('th', { scope: 'row', className: 'mono' }, r.address),
          el('td', {}, r.user || el('span', { className: 'muted' }, 'None')),
          el('td', {}, r.insecure ? el('span', { className: 'badge warn' }, how) : how),
          el('td', { className: 'actions' }, change, ' ', remove),
        );
      }),
    );
  }

  let registry = null;

  // One to be changed, or `null` for a new one. Its password and its
  // certificate are never sent here.
  function openRegistry(r) {
    registry = r;
    $('docker-registry-title').textContent = r ? `Edit ${r.address}` : 'Add Registry';
    $('docker-registry-address').value = r ? r.address : '';
    $('docker-registry-address').disabled = Boolean(r);
    $('docker-registry-user').value = r ? r.user : '';
    $('docker-registry-password').value = '';
    $('docker-registry-password-note').textContent = r && r.user ? 'Leave it empty to keep the one there is.' : 'Leave both empty if it wants no login. A token that may only read is safest.';
    $('docker-registry-ca').value = '';
    $('docker-registry-ca-note').textContent = r && r.own_ca ? 'There is one: leave this empty to keep it.' : 'Only if no public authority signed the registry’s own certificate.';
    $('docker-registry-insecure').checked = Boolean(r && r.insecure);
    $('docker-registry-mirror').checked = Boolean(r && r.mirror);
    $('docker-registry-more').open = Boolean(r && (r.insecure || r.mirror || r.own_ca));
    $('docker-registry-error').textContent = '';
    $('docker-registry-dialog').showModal();
    $(r ? 'docker-registry-user' : 'docker-registry-address').focus();
  }

  async function submitRegistry(event) {
    event.preventDefault();
    const body = {
      address: $('docker-registry-address').value.trim(),
      user: $('docker-registry-user').value.trim(),
      insecure: $('docker-registry-insecure').checked,
      mirror: $('docker-registry-mirror').checked,
    };
    if ($('docker-registry-password').value) body.password = $('docker-registry-password').value;
    if ($('docker-registry-ca').value.trim()) body.ca = $('docker-registry-ca').value;
    $('docker-registry-error').textContent = '';
    $('docker-registry-submit').disabled = true;
    $('docker-registry-submit').textContent = body.user ? 'Logging in…' : 'Saving…';
    const [ok, res] = await post('/api/docker/registry', body);
    $('docker-registry-submit').disabled = false;
    $('docker-registry-submit').textContent = 'Save';
    if (!ok) {
      $('docker-registry-error').textContent = capitalise(res.error || 'Not saved.');
      return;
    }
    $('docker-registry-dialog').close();
    showNotice('ok', `${capitalise(res.done)}.`);
    await refresh(true);
    if (info) drawRegistries(info);
  }

  $('docker-registry-add').addEventListener('click', () => openRegistry(null));
  $('docker-registry-form').addEventListener('submit', submitRegistry);

  // What the chosen place means, under the list.
  function drawLocationNote() {
    const v = $('docker-disk').value;
    $('docker-location-note').textContent =
      v === 'auto'
        ? 'Docker’s data goes on the data disk with the most free space when it first starts, and stays there while that disk is in the array; if it is gone, another is chosen and Docker starts afresh there.'
        : v === 'cache'
          ? 'Docker’s data goes on the cache, the fastest place, as no parity is written for it. So it is not protected by parity: only a cache on two disks survives losing one. The share appdata stays on the cache too, whatever it is set to, and the mover leaves it there.'
        : v.startsWith('pool:')
          ? 'Docker’s data goes in this pool: fast, and everything on two or three of its disks. The share appdata belongs to the pool too, whatever it is set to.'
        : v === 'usb'
          ? `Docker’s data goes in an image file on the boot stick (docker.img, 4 GiB, the most the stick’s FAT allows in one file; the stick needs 16 GB or more), outside the array: not protected by parity, and lost with the stick. Images and containers write often, which wears a USB stick out: a good stick, or few containers, is best.`
          : 'Docker’s data goes on this disk, protected by parity like the rest.';
  }

  // What is known of newer images, in words.
  function drawUpdates(d) {
    const u = d.updates;
    const unknown = Object.keys(u.unknown || {});
    const words = [];
    if (!u.asked) words.push('Not looked for yet.');
    else words.push(`Last looked for ${fmtTime(new Date(u.asked * 1000).toISOString())}:`, u.newer.length ? `newer ones for ${u.newer.join(', ')}.` : 'no newer ones.');
    if (unknown.length) words.push(`Could not be looked up: ${unknown.join(', ')}.`);
    $('docker-updates-now').textContent = words.join(' ');
    $('docker-updates-look').disabled = !d.running;
  }

  async function lookForUpdates() {
    $('docker-updates-look').disabled = true;
    $('docker-updates-now').textContent = 'Asking the registries…';
    const [ok, res] = await post('/api/docker/updates', {});
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? res.done : res.error || 'Not done.'));
    await refresh(true);
    if (info) drawUpdates(info);
  }

  async function submitSettings(event) {
    event.preventDefault();
    const payload = { enabled: $('docker-enabled').checked, look_for_updates: $('docker-look').checked };
    if ($('docker-disk').value) payload.location = $('docker-disk').value;
    $('docker-save').disabled = true;
    const [ok, res] = await post('/api/docker', payload);
    $('docker-save').disabled = false;
    $('docker-settings-error').hidden = ok;
    $('docker-settings-error').textContent = ok ? '' : capitalise(res.error || 'Not saved.');
    if (ok) showNotice('ok', res.done);
    await refresh(true);
  }

  // ----- Drawing and refreshing -----

  function draw() {
    drawState();
    if (route === 'docker') drawOverview();
    if (route === 'docker/templates') drawTemplates();
    if (route === 'docker/stacks') drawStacks();
    if (route === 'docker/stack') drawStack();
    if (route === 'docker/containers') drawContainers();
    if (route === 'docker/container') drawContainer();
    if (route === 'docker/images') drawImages();
    if (route === 'docker/networks') drawNetworks();
    if (route === 'docker/volumes') drawVolumes();
  }

  async function refresh(force) {
    if (!session.logged_in || !isDockerPage()) return;
    await load(force);
    for (const view of document.querySelectorAll('[data-docker-view]')) view.hidden = false;
    if (force) {
      const of = drawn.containerOf;
      for (const k of Object.keys(drawn)) delete drawn[k];
      drawn.containerOf = of;
    }
    draw();
    window.paritasUsage.refresh();
    if (route === 'docker/container' && $('docker-clogs-follow') && $('docker-clogs-follow').checked) loadContainerLogs();
    // The settings form is drawn on arrival and after a save, and when
    // what it shows changes, unless it is being filled in.
    if (route === 'docker/settings' && (force || (!settingsTouched && settingsState() !== settingsKey))) drawSettings();
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (!session.logged_in) return;
    if (route === 'docker/container' && detailOf !== pageArg) {
      detail = null;
      drawn.containerOf = null;
      if (logsPanel) $('docker-clogs-text').textContent = '';
    }
    refresh(true);
    timer = setInterval(() => {
      if (!isDockerPage()) {
        clearInterval(timer);
        timer = null;
        return;
      }
      refresh(false);
    }, 3000);
  }

  function clear() {
    info = null;
    objects = null;
    images = null;
    detail = null;
    for (const k of Object.keys(drawn)) delete drawn[k];
    for (const view of document.querySelectorAll('[data-docker-view]')) view.hidden = true;
    $('docker-settings').hidden = true;
    setMark('docker', '', '');
  }

  // What the menu's mark needs, away from the Docker pages.
  async function loadMarks() {
    const [ok, body] = await getJson('/api/docker');
    info = ok ? body.docker : null;
    marks();
  }

  $('docker-add').addEventListener('click', () => openEdit(null));
  $('docker-edit-form').addEventListener('submit', submitEdit);
  $('docker-edit-env-part').addEventListener('toggle', openEnv);
  $('docker-updates-look').addEventListener('click', lookForUpdates);
  $('docker-edit-name').addEventListener('input', () => {
    $('docker-edit-folder').textContent = `appdata/${$('docker-edit-name').value.trim() || '<name>'}`;
  });
  $('docker-logs-refresh').addEventListener('click', () => logsOf && openLogs(logsOf));
  $('docker-remove-form').addEventListener('submit', submitConfirm);
  $('docker-template-form').addEventListener('submit', submitTemplate);
  $('docker-template-fields').addEventListener('input', fillTemplate);
  $('docker-template-compose').addEventListener('input', () => {
    templateEdited = true;
  });
  $('docker-network-add').addEventListener('click', openNetwork);
  $('docker-network-driver').addEventListener('change', networkDriverChanged);
  $('docker-network-parent').addEventListener('change', parentChanged);
  $('docker-network-form').addEventListener('submit', submitNetwork);
  $('docker-networks-remove').addEventListener('click', removeNetworks);
  $('docker-images-remove').addEventListener('click', removeImages);
  $('docker-images-clean').addEventListener('click', openClean);
  $('docker-clean-form').addEventListener('submit', submitClean);
  $('docker-volume-add').addEventListener('click', openVolume);
  $('docker-volume-form').addEventListener('submit', submitVolume);
  $('docker-volumes-remove').addEventListener('click', removeVolumes);
  for (const id of ['docker-templates-filter', 'docker-templates-category', 'docker-stacks-filter', 'docker-containers-filter', 'docker-images-filter', 'docker-images-unused', 'docker-networks-filter', 'docker-volumes-filter', 'docker-volumes-unused']) {
    $(id).addEventListener('input', draw);
    $(id).addEventListener('change', draw);
  }
  $('docker-settings').addEventListener('submit', submitSettings);
  $('docker-disk').addEventListener('change', drawLocationNote);
  $('docker-settings').addEventListener('input', () => {
    settingsTouched = true;
  });

  window.paritasDocker = { show, clear, load: loadMarks };
})();

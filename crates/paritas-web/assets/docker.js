// The Docker pages: Compose projects (their containers, brought up or
// down, edited, their logs) and Docker's settings (on or off, its disk).
// Loaded after app.js, whose helpers ($, el, human, capitalise, post,
// session, route, lastStatus, showNotice, setMark) it uses. Everything
// from the server is inserted as text.
'use strict';

(() => {
  let info = null;
  let lastKey = '';
  let timer = null;
  let editing = null;
  let logsOf = null;
  let removing = null;
  // The settings form as drawn (the disks offered, Docker's state), and
  // whether it was changed since: redrawn only when it was not.
  let settingsKey = '';
  let settingsTouched = false;

  const ACTIONS = [
    ['up', 'Start', 'Create and start its containers (docker compose up -d)'],
    ['restart', 'Restart', 'Restart its containers'],
    ['update', 'Update', 'Download newer images, and recreate the containers using them'],
    ['down', 'Stop', 'Stop and remove its containers and networks; volumes are kept'],
  ];

  async function load() {
    try {
      const response = await fetch('/api/docker', { cache: 'no-store' });
      const body = await response.json();
      if (!response.ok) throw new Error(body.error || `The web server answered ${response.status}.`);
      info = body.docker;
      $('docker-error').hidden = true;
    } catch (e) {
      info = null;
      $('docker-error').hidden = false;
      $('docker-error').textContent = capitalise(e.message || 'Cannot reach the server.');
    }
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

  // The engine's state, in words, for both pages.
  function engineWords(d) {
    if (d.unavailable) return d.unavailable;
    if (!d.enabled) return 'Docker is off.';
    if (d.error) return `Docker did not start: ${d.error}`;
    if (!d.running) return 'Docker is on, and starts with the array.';
    return `Docker ${d.version || ''} is running, its data in ${d.data_dir}.`.replace('  ', ' ');
  }

  // Published host ports as links to this server: "0.0.0.0:8096->8096/tcp".
  function portLinks(ports) {
    const seen = new Set();
    const out = [];
    for (const part of ports.split(',')) {
      const m = part.trim().match(/:(\d+)->(\d+)\/tcp$/);
      if (!m || seen.has(m[1])) continue;
      seen.add(m[1]);
      const scheme = m[2] === '443' || m[2] === '8443' ? 'https' : 'http';
      const a = el('a', { href: `${scheme}://${location.hostname}:${m[1]}/`, target: '_blank', rel: 'noopener' }, m[1]);
      if (out.length) out.push(', ');
      out.push(a);
    }
    return out;
  }

  function stateBadge(c) {
    const tone = c.state === 'running' ? (/unhealthy/.test(c.status) ? 'warn' : 'ok') : c.state === 'restarting' ? 'warn' : c.state === 'exited' && !/Exited \(0\)/.test(c.status) ? 'crit' : 'off';
    return el('span', { className: `badge ${tone}` }, capitalise(c.state));
  }

  function projectPanel(p) {
    const running = p.containers.filter((c) => c.state === 'running').length;
    const summary = p.busy
      ? el('span', { className: 'badge busy' }, `${capitalise(p.busy)} under way`)
      : !p.containers.length
        ? el('span', { className: 'badge off' }, 'Not started')
        : el('span', { className: `badge ${running === p.containers.length ? 'ok' : 'warn'}` }, `${running} of ${p.containers.length} running`);
    const head = el('div', { className: 'panel-head' }, el('h2', {}, p.name), summary);
    const panel = el('section', { className: 'panel docker-project' }, head);
    panel.append(el('p', { className: 'muted' }, p.autostart ? 'Starts with Docker.' : 'Started by hand.', p.folder ? ' Relative paths: ' : '', p.folder ? el('code', {}, p.folder) : ''));
    if (p.error) panel.append(el('p', { className: 'callout crit' }, `Failed: ${p.error}`));
    if (p.containers.length) {
      panel.append(
        el(
          'div',
          { className: 'table-wrap' },
          el(
          'table',
          { className: 'table' },
          el('thead', {}, el('tr', {}, ...['Service', 'Image', 'State', 'Status', 'Ports'].map((h) => el('th', { scope: 'col' }, h)))),
          el(
            'tbody',
            {},
            ...p.containers.map((c) =>
              el('tr', {}, el('td', {}, c.service), el('td', { className: 'mono' }, c.image), el('td', {}, stateBadge(c)), el('td', {}, c.status), el('td', {}, ...portLinks(c.ports))),
            ),
          ),
          ),
        ),
      );
    }
    const actions = el('div', { className: 'form-actions' });
    const live = info.running && !p.busy;
    for (const [action, label, title] of ACTIONS) {
      const b = el('button', { type: 'button', className: 'button small secondary', title, disabled: !live }, label);
      b.addEventListener('click', () => act(p.name, action, b));
      actions.append(b);
    }
    const logs = el('button', { type: 'button', className: 'button small secondary', disabled: !info.running }, 'Logs');
    logs.addEventListener('click', () => openLogs(p.name));
    const edit = el('button', { type: 'button', className: 'button small secondary', disabled: Boolean(p.busy) }, 'Edit…');
    edit.addEventListener('click', () => openEdit(p.name));
    const remove = el('button', { type: 'button', className: 'button small danger-outline', disabled: Boolean(p.busy) }, 'Remove…');
    remove.addEventListener('click', () => openRemove(p.name));
    actions.append(logs, el('span', { className: 'spacer' }), edit, remove);
    panel.append(actions);
    return panel;
  }

  function drawProjects(force) {
    if (!info) {
      $('docker-projects').replaceChildren();
      $('docker-empty').hidden = true;
      $('docker-state').hidden = true;
      return;
    }
    const key = JSON.stringify(info);
    if (key === lastKey && !force) return;
    lastKey = key;
    const state = $('docker-state');
    state.hidden = info.running;
    state.replaceChildren(engineWords(info), ' ', info.unavailable ? '' : el('a', { href: '#/docker/settings' }, 'Docker settings'));
    $('docker-add').hidden = Boolean(info.unavailable);
    $('docker-empty').hidden = info.projects.length > 0 || Boolean(info.unavailable);
    $('docker-projects').replaceChildren(...info.projects.map(projectPanel));
  }

  function settingsState() {
    const s = lastStatus && lastStatus.running ? lastStatus.status : null;
    return JSON.stringify([info, s ? s.devices.map((v) => [v.name, v.filesystem, v.mount_point]) : null]);
  }

  function drawSettings() {
    const d = info;
    settingsKey = settingsState();
    settingsTouched = false;
    $('docker-settings').hidden = !d;
    if (!d) return;
    $('docker-unavailable').hidden = !d.unavailable;
    $('docker-unavailable').textContent = d.unavailable || '';
    $('docker-enabled').checked = d.enabled;
    const s = lastStatus && lastStatus.running ? lastStatus.status : null;
    const disks = s ? s.devices.filter((v) => v.mount_point || v.filesystem) : [];
    const auto = d.location === 'auto' && d.disk ? `Auto (now ${d.disk})` : 'Auto (the data disk with the most free space)';
    const options = [el('option', { value: 'auto' }, auto), el('option', { value: 'usb' }, 'Boot USB')];
    const diskOptions = disks.map((v) => el('option', { value: v.name.replace(' ', '') }, `${capitalise(v.name)}${v.space ? `, ${human(v.space.free)} free` : ''}`));
    // A disk set but not there now (missing, or the array stopped).
    if (/^disk/.test(d.location) && !diskOptions.some((o) => o.value === d.location)) diskOptions.unshift(el('option', { value: d.location }, capitalise(d.disk || d.location)));
    if (diskOptions.length) options.push(el('optgroup', { label: 'Data disk' }, ...diskOptions));
    $('docker-disk').replaceChildren(...options);
    $('docker-disk').value = d.location;
    drawLocationNote();
    $('docker-now').textContent = engineWords(d);
    for (const input of $('docker-settings').querySelectorAll('input, select, button')) input.disabled = Boolean(d.unavailable);
  }

  // What the chosen place means, under the list.
  function drawLocationNote() {
    const v = $('docker-disk').value;
    $('docker-location-note').textContent =
      v === 'auto'
        ? 'Docker’s data goes on the data disk with the most free space when it first starts, and stays there while that disk is in the array; if it is gone, another is chosen and Docker starts afresh there.'
        : v === 'usb'
          ? `Docker’s data goes in an image file on the boot stick (docker.img, 4 GiB, the most the stick’s FAT allows in one file; the stick needs 16 GB or more), outside the array: not protected by parity, and lost with the stick. Images and containers write often, which wears a USB stick out: a good stick, or few containers, is best.`
          : 'Docker’s data goes on this disk, protected by parity like the rest.';
  }

  async function act(name, action, button) {
    button.disabled = true;
    const [ok, res] = await post('/api/docker/project/action', { name, action });
    showNotice(ok ? 'ok' : 'crit', ok ? res.done : res.error || 'Not done.');
    await refresh(true);
  }

  async function openEdit(name) {
    editing = name;
    $('docker-edit-error').textContent = '';
    $('docker-edit-title').textContent = name ? `Edit ${name}` : 'Add a project';
    $('docker-edit-name').value = name || '';
    $('docker-edit-name').disabled = Boolean(name);
    const p = name && info.projects.find((x) => x.name === name);
    $('docker-edit-autostart').checked = p ? p.autostart : true;
    $('docker-edit-compose').value = '';
    $('docker-edit-folder').textContent = `appdata/${name || '<name>'}`;
    $('docker-edit-dialog').showModal();
    if (name) {
      const response = await fetch(`/api/docker/compose?name=${encodeURIComponent(name)}`, { cache: 'no-store' });
      const body = await response.json().catch(() => ({}));
      if (response.ok) $('docker-edit-compose').value = body.compose;
      else $('docker-edit-error').textContent = capitalise(body.error || 'Cannot read its Compose file.');
    } else {
      $('docker-edit-compose').value = 'services:\n  app:\n    image: \n    ports:\n      - 8080:80\n    volumes:\n      - ./data:/data\n    restart: unless-stopped\n';
      $('docker-edit-name').focus();
    }
  }

  async function submitEdit(event) {
    event.preventDefault();
    const name = editing || $('docker-edit-name').value.trim();
    if (!name) {
      $('docker-edit-error').textContent = 'Give the project a name.';
      return;
    }
    $('docker-edit-submit').disabled = true;
    const [ok, res] = await post('/api/docker/project', {
      name,
      compose: $('docker-edit-compose').value,
      autostart: $('docker-edit-autostart').checked,
    });
    $('docker-edit-submit').disabled = false;
    if (!ok) {
      $('docker-edit-error').textContent = capitalise(res.error || 'Not saved.');
      return;
    }
    $('docker-edit-dialog').close();
    showNotice('ok', res.done);
    await refresh(true);
  }

  async function openLogs(name) {
    logsOf = name;
    $('docker-logs-title').textContent = `Logs of ${name}`;
    $('docker-logs-text').textContent = 'Reading…';
    if (!$('docker-logs-dialog').open) $('docker-logs-dialog').showModal();
    const response = await fetch(`/api/docker/logs?name=${encodeURIComponent(name)}&lines=300`, { cache: 'no-store' });
    const body = await response.json().catch(() => ({}));
    const text = response.ok ? body.logs || 'Nothing logged: its containers are not running.' : capitalise(body.error || 'Cannot read its logs.');
    $('docker-logs-text').textContent = text;
    $('docker-logs-text').scrollTop = $('docker-logs-text').scrollHeight;
  }

  function openRemove(name) {
    removing = name;
    $('docker-remove-title').textContent = `Remove ${name}?`;
    $('docker-remove-text').textContent = `Its containers and networks are stopped and removed, and its Compose file deleted. Its volumes, and its folder in appdata, are kept: adding it again finds them.`;
    $('docker-remove-error').textContent = '';
    $('docker-remove-dialog').showModal();
  }

  async function submitRemove(event) {
    event.preventDefault();
    $('docker-remove-submit').disabled = true;
    const [ok, res] = await post('/api/docker/project/remove', { name: removing });
    $('docker-remove-submit').disabled = false;
    if (!ok) {
      $('docker-remove-error').textContent = capitalise(res.error || 'Not removed.');
      return;
    }
    $('docker-remove-dialog').close();
    showNotice('ok', res.done);
    await refresh(true);
  }

  async function submitSettings(event) {
    event.preventDefault();
    const payload = { enabled: $('docker-enabled').checked };
    if ($('docker-disk').value) payload.location = $('docker-disk').value;
    $('docker-save').disabled = true;
    const [ok, res] = await post('/api/docker', payload);
    $('docker-save').disabled = false;
    $('docker-settings-error').hidden = ok;
    $('docker-settings-error').textContent = ok ? '' : capitalise(res.error || 'Not saved.');
    if (ok) showNotice('ok', res.done);
    await refresh(true);
  }

  async function refresh(force) {
    const here = route === 'docker' || route === 'docker/settings';
    if (!session.logged_in || !here) return;
    await load();
    $('docker-page').hidden = false;
    if (route === 'docker') drawProjects(force);
    // The settings form is drawn on arrival and after a save, and when
    // what it shows changes, unless it is being filled in.
    if (route === 'docker/settings' && (force || (!settingsTouched && settingsState() !== settingsKey))) drawSettings();
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (!session.logged_in) return;
    lastKey = '';
    refresh(true);
    timer = setInterval(() => {
      if (route !== 'docker' && route !== 'docker/settings') {
        clearInterval(timer);
        timer = null;
        return;
      }
      refresh(false);
    }, 3000);
  }

  function clear() {
    info = null;
    lastKey = '';
    $('docker-page').hidden = true;
    $('docker-settings').hidden = true;
    setMark('docker', '', '');
  }

  $('docker-add').addEventListener('click', () => openEdit(null));
  $('docker-edit-form').addEventListener('submit', submitEdit);
  $('docker-edit-name').addEventListener('input', () => {
    $('docker-edit-folder').textContent = `appdata/${$('docker-edit-name').value.trim() || '<name>'}`;
  });
  $('docker-logs-refresh').addEventListener('click', () => logsOf && openLogs(logsOf));
  $('docker-remove-form').addEventListener('submit', submitRemove);
  $('docker-settings').addEventListener('submit', submitSettings);
  $('docker-disk').addEventListener('change', drawLocationNote);
  $('docker-settings').addEventListener('input', () => {
    settingsTouched = true;
  });

  window.paritasDocker = { show, clear, load };
})();

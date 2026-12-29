// Shares › Remote Shares: shares of other computers, mounted here over SMB to
// read and write, or to read only (/api/remotes). Loaded after app.js, whose
// helpers ($, el, human, capitalise, post, session, route, showNotice) it
// uses. Everything from the server is inserted as text.
'use strict';

(() => {
  const EVERY_MS = 5000;
  // A password that is kept is shown as this, and kept if sent back.
  const KEPT = '********';
  let info = null;
  let timer = null;
  let drawn = '';
  let editing = null;

  const STATES_HERE = {
    connected: ['ok', 'Connected'],
    silent: ['warn', 'Not answering'],
    failed: ['crit', 'Not connected'],
    off: ['off', 'Disconnected'],
  };

  async function refresh() {
    if (!session.logged_in || route !== 'shares/remote') return;
    try {
      const response = await fetch('/api/remotes', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      if (response.ok) info = body.remotes;
    } catch {
      // The status poll reports a lost connection.
    }
    draw();
  }

  function row(s) {
    const [tone, words] = STATES_HERE[s.state] || ['off', capitalise(s.state)];
    const there = s.state === 'connected' || s.state === 'silent';
    const button = (label, action, cls = 'secondary') => {
      const b = el('button', { type: 'button', className: `button small ${cls}` }, label);
      b.dataset.remote = s.name;
      b.dataset.remoteAction = action;
      return b;
    };
    const folder = s.folder ? `/${s.folder}` : '';
    return el(
      'tr',
      {},
      el(
        'th',
        { scope: 'row' },
        there ? el('a', { href: `#/files/${encodeURIComponent(`remote/${s.name}`)}` }, s.name) : s.name,
        el('span', { className: 'assign-note mono' }, s.point),
      ),
      el('td', {}, el('span', { className: 'mono' }, `//${s.host}${s.port ? `:${s.port}` : ''}/${s.share}${folder}`), el('span', { className: 'assign-note' }, s.user ? `As ${s.domain ? `${s.domain}\\` : ''}${s.user}` : 'As a guest')),
      el('td', {}, s.read_only ? 'Read only' : 'Read and write'),
      el('td', {}, el('span', { className: `badge ${tone}` }, words), s.error ? el('span', { className: 'assign-note' }, `${s.error}.`) : null),
      el('td', { className: 'num' }, there && s.bytes ? `${human(s.free)} of ${human(s.bytes)}` : '—'),
      el('td', { className: 'actions' }, there ? button('Disconnect', 'disconnect') : button('Connect', 'connect', 'primary'), button('Change…', 'change'), button('Remove…', 'forget', 'danger-outline')),
    );
  }

  function draw() {
    if (!info) return;
    const key = JSON.stringify(info);
    if (key === drawn) return;
    drawn = key;
    $('remotes-unavailable').hidden = !info.unavailable;
    $('remotes-unavailable').textContent = info.unavailable ? `${capitalise(info.unavailable)}.` : '';
    $('remote-new').hidden = Boolean(info.unavailable);
    $('remotes-panel').hidden = !info.shares.length;
    $('remotes-none').hidden = Boolean(info.shares.length) || Boolean(info.unavailable);
    $('remotes-list').replaceChildren(...info.shares.map(row));
  }

  // ----- The form -----

  const TEXTS = { name: 'rs-name', host: 'rs-host', share: 'rs-share', folder: 'rs-folder', user: 'rs-user', password: 'rs-password', domain: 'rs-domain' };

  function open(share) {
    editing = share ? share.name : null;
    const s = share || { automatic: true, version: 'auto' };
    $('rs-title').textContent = share ? `Change ${share.name}` : 'New Remote Share';
    for (const [key, id] of Object.entries(TEXTS)) $(id).value = s[key] || '';
    if (s.port) $('rs-host').value = s.host.includes(':') ? `[${s.host}]:${s.port}` : `${s.host}:${s.port}`;
    $('rs-mode').value = s.read_only ? 'read' : 'write';
    $('rs-automatic').checked = Boolean(s.automatic);
    $('rs-version').value = s.version || 'auto';
    $('rs-encrypt').checked = Boolean(s.encrypt);
    $('rs-more').open = Boolean(share && (s.encrypt || s.domain || s.version !== 'auto'));
    $('rs-error').textContent = '';
    $('rs-submit').disabled = false;
    $('rs-submit').textContent = share ? 'Save' : 'Connect';
    sync();
    $('remote-dialog').showModal();
    $(share ? 'rs-host' : 'rs-name').focus();
  }

  function sync() {
    $('rs-password-row').hidden = !$('rs-user').value.trim();
    $('rs-old').hidden = $('rs-version').value !== '1';
  }

  async function submit(event) {
    event.preventDefault();
    const share = {
      read_only: $('rs-mode').value === 'read',
      automatic: $('rs-automatic').checked,
      version: $('rs-version').value,
      encrypt: $('rs-encrypt').checked,
    };
    for (const [key, id] of Object.entries(TEXTS)) share[key] = key === 'password' ? $(id).value : $(id).value.trim();
    $('rs-error').textContent = '';
    $('rs-submit').disabled = true;
    const label = $('rs-submit').textContent;
    $('rs-submit').textContent = 'Connecting…';
    const [ok, body] = await post('/api/remotes', { share, ...(editing ? { was: editing } : {}) });
    $('rs-submit').disabled = false;
    $('rs-submit').textContent = label;
    await refresh();
    if (!ok) {
      $('rs-error').textContent = `${capitalise(body.error || 'It could not be connected.')}`;
      // Saved all the same: what is sent next changes it.
      if (info && info.shares.some((s) => s.name === share.name) && !editing) {
        editing = share.name;
        if (share.password) $('rs-password').value = KEPT;
      }
      return;
    }
    $('remote-dialog').close();
    showNotice('ok', `${capitalise(body.done)}.`);
  }

  async function act(button) {
    const name = button.dataset.remote;
    const what = button.dataset.remoteAction;
    const share = info.shares.find((s) => s.name === name);
    if (what === 'change') {
      open(share);
      return;
    }
    if (what === 'forget' && !window.confirm(`Remove the remote share ${name}? Its files on ${share.host} stay.`)) return;
    button.disabled = true;
    let [ok, body] = await post('/api/remotes/act', { name, action: { what } });
    if (!ok && / in use/.test(body.error || '') && window.confirm(`${capitalise(body.error)}.\n\nDisconnect it by force? What uses it gets errors, and what was not written yet is lost.`)) {
      [ok, body] = await post('/api/remotes/act', { name, action: { what, force: true } });
    }
    button.disabled = false;
    showNotice(ok ? 'ok' : 'crit', `${capitalise(ok ? body.done : body.error || 'That did not work')}.`);
    refresh();
  }

  function show() {
    clearInterval(timer);
    timer = null;
    const on = session.logged_in;
    $('remote-new').hidden = !on || !info || Boolean(info.unavailable);
    if (!on) {
      info = null;
      drawn = '';
      $('remotes-list').replaceChildren();
      $('remotes-panel').hidden = $('remotes-none').hidden = true;
      return;
    }
    if (route !== 'shares/remote') return;
    refresh();
    timer = setInterval(refresh, EVERY_MS);
  }

  $('remote-new').addEventListener('click', () => open(null));
  $('remote-form').addEventListener('submit', submit);
  $('remote-form').addEventListener('input', sync);
  $('remotes-list').addEventListener('click', (event) => {
    const button = event.target.closest('[data-remote-action]');
    if (button) act(button);
  });

  window.paritasRemotes = { show };
})();

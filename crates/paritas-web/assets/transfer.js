// File Transfer: another computer on one side, this server on the other,
// and what is copied between them. Passwords stay in this page, for as long
// as it is open. Loaded after app.js, whose helpers ($, el, human,
// capitalise, post, session, route, showNotice) it uses. Everything from
// the server, and from the other computer, is inserted as text.
'use strict';

(() => {
  let info = null;
  let roots = [];
  let jobs = [];
  let timer = null;
  let drawnConnections = '';
  // The computer connected to, with the password given for it.
  let remote = null;
  let password = null;

  // One side: where it is, what is there, and what is ticked.
  const side = () => ({ path: '', entries: [], ticked: new Set(), error: '', busy: false });
  let there = side();
  let here = { ...side(), place: '' };

  const isSsh = (p) => p === 'sftp' || p === 'scp';
  const join = (path, name) => (path ? (path.endsWith('/') ? `${path}${name}` : `${path}/${name}`) : name);
  const up = (path) => {
    const at = path.replace(/\/+$/, '');
    const cut = at.lastIndexOf('/');
    return cut < 0 ? '' : cut === 0 && at !== '' ? '/' : at.slice(0, cut);
  };

  async function getJson(url) {
    try {
      const response = await fetch(url, { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      return [response.ok, response.ok ? body : { error: body.error || `The web server answered ${response.status}.` }];
    } catch {
      return [false, { error: 'Cannot reach the server.' }];
    }
  }

  // ----- The connection -----

  function readForm() {
    const protocol = $('tf-protocol').value;
    const port = Number($('tf-port').value) || undefined;
    return {
      protocol,
      host: $('tf-host').value.trim(),
      ...(port ? { port } : {}),
      user: $('tf-user').value.trim(),
      ...(protocol === 'smb' && $('tf-domain').value.trim() ? { domain: $('tf-domain').value.trim() } : {}),
      ...(protocol === 'ftp' ? { tls: $('tf-tls').value, any_certificate: $('tf-any').checked } : {}),
    };
  }

  function syncForm() {
    const protocol = $('tf-protocol').value;
    const ssh = isSsh(protocol);
    const key = ssh && $('tf-with').value === 'key';
    $('tf-port').placeholder = { sftp: '22', scp: '22', ftp: $('tf-tls').value === 'implicit' ? '990' : '21', smb: '445' }[protocol];
    $('tf-with-row').hidden = !ssh;
    $('tf-password-row').hidden = key;
    $('tf-key-row').hidden = !key;
    $('tf-domain-row').hidden = protocol !== 'smb';
    $('tf-tls-row').hidden = protocol !== 'ftp';
    $('tf-any-row').hidden = protocol !== 'ftp' || $('tf-tls').value === 'none';
    $('tf-plain').hidden = protocol !== 'ftp' || $('tf-tls').value !== 'none';
    $('tf-user').placeholder = ssh ? '' : 'Empty for a guest';
    $('tf-key').textContent = (info && info.key) || '';
    $('tf-key').parentElement.hidden = !(info && info.key);
    $('tf-key-make').hidden = Boolean(info && info.key);
    $('tf-key-copy').hidden = !(info && info.key);
    $('tf-key-words').textContent = info && info.key ? 'Add this line to ~/.ssh/authorized_keys of that user on the other computer.' : 'This server has no key yet.';
  }

  function drawConnections() {
    const all = info ? info.connections : [];
    const key = JSON.stringify(all);
    if (key !== drawnConnections) {
      drawnConnections = key;
      const now = $('tf-saved').value;
      $('tf-saved').replaceChildren(el('option', { value: '' }, 'New connection'), ...all.map((c) => el('option', { value: c.name }, c.name)));
      $('tf-saved').value = all.some((c) => c.name === now) ? now : '';
    }
    $('tf-forget').hidden = !$('tf-saved').value;
  }

  const saved = () => (info ? info.connections : []).find((c) => c.name === $('tf-saved').value);

  function fillForm(c) {
    $('tf-protocol').value = c ? c.protocol : 'sftp';
    $('tf-host').value = c ? c.host : '';
    $('tf-port').value = (c && c.port) || '';
    $('tf-user').value = c ? c.user : '';
    $('tf-domain').value = (c && c.domain) || '';
    $('tf-tls').value = (c && c.tls) || 'explicit';
    $('tf-any').checked = Boolean(c && c.any_certificate);
    $('tf-password').value = '';
    $('tf-name').value = c ? c.name : '';
    $('tf-error').textContent = '';
    disconnect();
    syncForm();
  }

  function disconnect() {
    remote = password = null;
    there = side();
    $('tf-panes').hidden = true;
  }

  // The host keys of an SSH computer: those kept with the connection, or
  // shown to be confirmed.
  async function identify(r) {
    const c = saved();
    const same = c && c.host === r.host && (c.port || 22) === (r.port || 22) && isSsh(c.protocol);
    if (same && (c.host_keys || []).length) return c.host_keys;
    const [ok, body] = await post('/api/transfers/identify', { host: r.host, port: r.port });
    if (!ok) throw new Error(body.error || 'It does not answer.');
    const { keys, fingerprints } = body.host_keys;
    $('tf-host-name').textContent = r.host;
    $('tf-prints').replaceChildren(...fingerprints.map((f) => el('li', {}, el('code', {}, f))));
    const dialog = $('tf-host-dialog');
    dialog.returnValue = '';
    dialog.showModal();
    await new Promise((done) => dialog.addEventListener('close', done, { once: true }));
    return dialog.returnValue === 'trust' ? keys : null;
  }

  async function connect(event) {
    event.preventDefault();
    const r = readForm();
    const problem = !r.host ? 'Give the other computer’s name or address.' : isSsh(r.protocol) && !r.user ? 'Give the user to log in as.' : '';
    $('tf-error').textContent = problem;
    if (problem) return;
    disconnect();
    const button = $('tf-connect');
    button.disabled = true;
    button.textContent = 'Connecting…';
    try {
      if (isSsh(r.protocol)) {
        const keys = await identify(r);
        if (!keys) return;
        r.host_keys = keys;
      }
      const usesKey = isSsh(r.protocol) && $('tf-with').value === 'key';
      const secret = usesKey ? null : $('tf-password').value || null;
      const path = (saved() && saved().path) || '';
      if (r.protocol !== 'scp') {
        const [ok, body] = await post('/api/transfers/list', { remote: r, password: secret, path });
        if (!ok) throw new Error(body.error || 'It did not connect.');
        there = { ...side(), path, entries: body.entries };
      } else there = { ...side(), path };
      remote = r;
      password = secret;
      $('tf-panes').hidden = false;
      drawThere();
      drawHere();
      $('tf-panes').scrollIntoView({ block: 'start', behavior: 'smooth' });
    } catch (e) {
      $('tf-error').textContent = capitalise(e.message);
    } finally {
      button.disabled = false;
      button.textContent = 'Connect';
    }
  }

  async function saveConnection() {
    const name = $('tf-name').value.trim();
    if (!name) {
      $('tf-error').textContent = 'Give the connection a name to save it by.';
      return;
    }
    const c = saved();
    const r = remote || { ...readForm(), ...(c && c.host_keys ? { host_keys: c.host_keys } : {}) };
    const [ok, body] = await post('/api/transfers/save', { ...r, name, path: remote ? there.path : (c && c.path) || '' });
    $('tf-error').textContent = ok ? '' : capitalise(body.error || 'Not saved.');
    if (!ok) return;
    showNotice('ok', capitalise(body.done));
    await loadInfo();
    $('tf-saved').value = name;
    drawConnections();
  }

  async function forget() {
    const name = $('tf-saved').value;
    if (!name || !window.confirm(`Forget the connection ${name}?`)) return;
    const [ok, body] = await post('/api/transfers/forget', { name });
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'Not forgotten.'));
    await loadInfo();
    fillForm(saved());
  }

  // ----- The two sides -----

  function crumbs(path, first, go) {
    const parts = path.split('/').filter(Boolean);
    const rooted = path.startsWith('/');
    const link = (words, to) => {
      const b = el('button', { type: 'button', className: 'tf-crumb' }, words);
      b.addEventListener('click', () => go(to));
      return b;
    };
    const out = [link(first, '')];
    let at = rooted ? '/' : '';
    if (rooted) out.push(link('/', '/'));
    for (const p of parts) {
      at = join(at, p);
      out.push(el('span', { className: 'muted', ariaHidden: 'true' }, '›'), link(p, at));
    }
    return out;
  }

  function drawSide(s, id, first, go) {
    $(`${id}-path`).replaceChildren(...crumbs(s.path, first, go));
    $(`${id}-error`).textContent = s.error;
    const rows = s.entries.map((e) => {
      const box = el('input', { type: 'checkbox', checked: s.ticked.has(e.name), ariaLabel: `Choose ${e.name}` });
      box.addEventListener('change', () => {
        if (box.checked) s.ticked.add(e.name);
        else s.ticked.delete(e.name);
        sync();
      });
      let name = el('span', {}, e.name);
      if (e.folder) {
        name = el('button', { type: 'button', className: 'tf-folder' }, `${e.name}/`);
        name.addEventListener('click', () => go(join(s.path, e.name)));
      }
      return el('tr', {}, el('td', { className: 'check-col' }, box), el('td', { className: 'wrap' }, name), el('td', { className: 'num muted' }, e.folder ? '' : human(e.bytes)));
    });
    if (s.path) {
      const back = el('button', { type: 'button', className: 'tf-folder' }, '.. (up)');
      back.addEventListener('click', () => go(up(s.path)));
      rows.unshift(el('tr', {}, el('td', {}), el('td', { colSpan: 2 }, back)));
    }
    if (!s.entries.length && !s.error) rows.push(el('tr', {}, el('td', {}), el('td', { colSpan: 2, className: 'muted' }, s.busy ? 'Reading…' : 'Empty.')));
    $(`${id}-rows`).replaceChildren(...rows);
    sync();
  }

  function drawThere() {
    const scp = remote && remote.protocol === 'scp';
    $('tf-there-title').textContent = remote ? remote.host : '';
    $('tf-there-list').hidden = scp;
    $('tf-there-scp').hidden = !scp;
    if (scp) {
      if (!$('tf-scp-path').value) $('tf-scp-path').value = there.path;
      sync();
      return;
    }
    drawSide(there, 'tf-there', remote && remote.protocol === 'smb' ? 'Shares' : 'Home', goThere);
  }

  const drawHere = () => drawSide(here, 'tf-here', (roots.find((r) => r.place === here.place) || {}).label || 'Here', goHere);

  async function goThere(path) {
    const r = remote;
    there = { ...side(), path, busy: true };
    drawThere();
    const [ok, body] = await post('/api/transfers/list', { remote: r, password, path });
    if (remote !== r || there.path !== path) return;
    there = { ...side(), path, entries: ok ? body.entries : [], error: ok ? '' : capitalise(body.error || 'It could not be read.') };
    drawThere();
  }

  async function goHere(path) {
    const { place } = here;
    here = { ...side(), place, path, busy: true };
    const [ok, body] = await getJson(`/api/files/list?${new URLSearchParams({ place, path })}`);
    if (here.place !== place || here.path !== path) return;
    const entries = (ok ? body.entries : [])
      .filter((e) => e.kind === 'dir' || e.kind === 'file')
      .map((e) => ({ name: e.name, folder: e.kind === 'dir', bytes: e.bytes }))
      .sort((a, b) => Number(b.folder) - Number(a.folder) || a.name.localeCompare(b.name));
    here = { ...side(), place, path, entries, error: ok ? '' : capitalise(body.error || 'It could not be read.') };
    drawHere();
  }

  // What SCP copies from there is typed: its folder, and its name.
  function scpParts() {
    const path = $('tf-scp-path').value.trim().replace(/\/+$/, '');
    const cut = path.lastIndexOf('/');
    return { folder: cut < 0 ? '' : path.slice(0, cut) || '/', name: path.slice(cut + 1) };
  }

  function sync() {
    const scp = Boolean(remote && remote.protocol === 'scp');
    const atShares = Boolean(remote && remote.protocol === 'smb' && !there.path);
    const from = scp ? (scpParts().name ? 1 : 0) : there.ticked.size;
    $('tf-get').disabled = !remote || !from || !here.place || atShares;
    $('tf-put').disabled = !remote || !here.ticked.size || atShares;
    $('tf-get').textContent = scp || !from ? 'Copy to This Server →' : `Copy ${from} to This Server →`;
    $('tf-put').textContent = here.ticked.size ? `← Copy ${here.ticked.size} to the Other Computer` : '← Copy to the Other Computer';
    $('tf-existing').disabled = scp;
    if (scp) $('tf-existing').value = 'replace';
    $('tf-start-error').textContent = '';
  }

  async function start(direction) {
    const scp = remote.protocol === 'scp';
    const get = direction === 'get';
    const parts = scpParts();
    const names = get ? (scp ? [parts.name] : [...there.ticked]) : [...here.ticked];
    const remotePath = scp ? (get ? parts.folder : $('tf-scp-path').value.trim()) : there.path;
    if (scp && !window.confirm('SCP replaces files that are there already by the same name. Copy?')) return;
    const button = $(get ? 'tf-get' : 'tf-put');
    button.disabled = true;
    const [ok, body] = await post('/api/transfers/start', { remote, ...(password ? { password } : {}), direction, remote_path: remotePath, place: here.place, path: here.path, names, existing: $('tf-existing').value });
    if (ok) {
      showNotice('ok', capitalise(body.done));
      (get ? there : here).ticked.clear();
      drawThere();
      drawHere();
      pollJobs();
    } else sync();
    $('tf-start-error').textContent = ok ? '' : capitalise(body.error || 'Not started.');
  }

  // ----- What goes -----

  async function pollJobs() {
    const [ok, body] = await getJson('/api/files/jobs');
    if (!ok) return;
    const before = new Map(jobs.map((j) => [j.id, j.state]));
    jobs = (body.jobs || []).filter((j) => j.kind === 'transfer');
    // One ended: what it brought is shown.
    if (jobs.some((j) => before.get(j.id) === 'running' && j.state !== 'running')) {
      if (here.place) goHere(here.path);
      if (remote && remote.protocol !== 'scp') goThere(there.path);
    }
    drawJobs();
  }

  function drawJobs() {
    $('tf-jobs-panel').hidden = !jobs.length;
    $('tf-jobs').replaceChildren(
      ...jobs.map((j) => {
        const busy = j.state === 'running';
        const detail = !busy
          ? capitalise(j.message || j.state)
          : j.bytes_total
            ? `${human(j.bytes_done)} of ${human(j.bytes_total)}, ${j.items_done} of ${j.items_total} files`
            : j.bytes_done
              ? `${human(j.bytes_done)} so far`
              : 'Starting…';
        const bar = el('progress', { max: j.bytes_total || 1, value: j.bytes_done || 0 });
        bar.setAttribute('aria-label', j.what);
        if (busy && !j.bytes_total) bar.removeAttribute('value');
        const cancel = el('button', { type: 'button', className: 'button small secondary' }, 'Cancel');
        cancel.addEventListener('click', async () => {
          cancel.disabled = true;
          await post('/api/files/cancel', { id: j.id });
          pollJobs();
        });
        const tone = busy ? 'busy' : j.state === 'done' ? 'ok' : j.state === 'cancelled' ? '' : 'crit';
        return el('li', { className: `fb-transfer ${tone}` }, el('div', { className: 'fb-transfer-text' }, el('strong', {}, j.what), el('span', { className: 'muted' }, detail)), busy ? bar : null, busy ? cancel : null);
      }),
    );
  }

  // ----- The page -----

  async function loadInfo() {
    const [ok, body] = await getJson('/api/transfers');
    info = ok ? body.transfers : null;
    const why = ok ? info.unavailable : body.error;
    $('tf-unavailable').hidden = !why;
    $('tf-unavailable').textContent = why ? capitalise(why) : '';
    $('tf-form').hidden = Boolean(why);
    drawConnections();
    syncForm();
  }

  async function loadRoots() {
    const [ok, body] = await getJson('/api/files/roots');
    roots = ok ? body.roots || [] : [];
    $('tf-place').replaceChildren(...roots.map((r) => el('option', { value: r.place }, r.label)));
    if (!roots.some((r) => r.place === here.place)) {
      here = { ...side(), place: roots.length ? roots[0].place : '' };
      if (here.place) await goHere('');
      else {
        here.error = 'Nothing to copy to or from here: start the array.';
        drawHere();
      }
    }
    $('tf-place').value = here.place;
  }

  async function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'transfer' || !session.logged_in) return;
    await Promise.all([loadInfo(), loadRoots(), pollJobs()]);
    if (route !== 'transfer' || !session.logged_in) return;
    $('tf-page').hidden = false;
    timer = setInterval(() => {
      if (route === 'transfer' && session.logged_in) {
        if (jobs.some((j) => j.state === 'running')) pollJobs();
      } else {
        clearInterval(timer);
        timer = null;
      }
    }, 1000);
  }

  function clear() {
    info = null;
    jobs = [];
    drawnConnections = '';
    disconnect();
    here = { ...side(), place: '' };
    $('tf-password').value = '';
    $('tf-page').hidden = true;
    for (const id of ['tf-there-rows', 'tf-here-rows', 'tf-jobs', 'tf-place']) $(id).replaceChildren();
  }

  $('tf-form').addEventListener('submit', connect);
  $('tf-saved').addEventListener('change', () => {
    fillForm(saved());
    drawConnections();
  });
  for (const id of ['tf-protocol', 'tf-with', 'tf-tls']) $(id).addEventListener('change', syncForm);
  $('tf-save').addEventListener('click', saveConnection);
  $('tf-forget').addEventListener('click', forget);
  $('tf-key-make').addEventListener('click', async () => {
    const [ok, body] = await post('/api/transfers/key', {});
    if (!ok) $('tf-error').textContent = capitalise(body.error || 'Not made.');
    await loadInfo();
  });
  $('tf-key-copy').addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText($('tf-key').textContent);
      showNotice('ok', 'Copied.');
    } catch {
      $('tf-error').textContent = 'The browser did not allow copying: select the line, and copy it.';
    }
  });
  $('tf-place').addEventListener('change', () => {
    here = { ...side(), place: $('tf-place').value };
    goHere('');
  });
  $('tf-scp-path').addEventListener('input', sync);
  $('tf-get').addEventListener('click', () => start('get'));
  $('tf-put').addEventListener('click', () => start('put'));

  window.paritasTransfer = { show, clear };
})();

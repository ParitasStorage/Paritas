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
  let beat = 0;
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

  // ----- On a schedule -----

  const DAYS = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
  let drawnPlans = '';
  // The plan being changed, or null for a new one.
  let changing = null;

  const labelOf = (place) => (roots.find((r) => r.place === place) || {}).label || place;
  const whenOf = (p) => {
    const days = p.days || [];
    return `Every ${days.length ? listed(days.map((d) => DAYS[d])) : 'day'} at ${p.at}`;
  };
  const listed = (a) => (a.length < 2 ? a.join('') : `${a.slice(0, -1).join(', ')} and ${a[a.length - 1]}`);

  // What a plan copies, and from where to where.
  function planWords(p) {
    const t = p.transfer;
    const far = `${t.remote.host}: ${t.remote_path || 'the first folder'}`;
    if (p.what === 'settings') return `This server’s settings → ${far}`;
    const near = `${labelOf(t.place)}${t.path ? `/${t.path}` : ''}`;
    const what = t.all ? 'Everything in ' : `${listed((t.names || []).slice(0, 3))}${(t.names || []).length > 3 ? ` and ${t.names.length - 3} more` : ''}, from `;
    return t.direction === 'put' ? `${what}${near} → ${far}` : `${what}${far} → ${near}`;
  }

  const ENDED = {
    done: ['ok', 'Done'],
    failed: ['crit', 'Failed'],
    cancelled: ['', 'Cancelled'],
    cut_short: ['warn', 'Cut short'],
  };

  function runWords(r) {
    const bytes = r.bytes ? `, ${human(r.bytes)}` : '';
    return `${ENDED[r.result][1]} ${ago(r.ended)}: ${r.message}${bytes}`;
  }

  function drawPlans() {
    const plans = (info && info.plans) || [];
    $('tf-plans-panel').hidden = !info || Boolean(info.unavailable);
    $('tf-plans-none').hidden = plans.length > 0;
    const key = JSON.stringify([plans, roots, Math.floor(Date.now() / 60000)]);
    if (key === drawnPlans) return;
    drawnPlans = key;
    const open = new Set([...$('tf-plans').querySelectorAll('details[open]')].map((d) => d.dataset.name));
    $('tf-plans').replaceChildren(
      ...plans.map((i) => {
        const p = i.plan;
        const last = i.runs[0];
        const [tone, word] = i.running ? ['busy', 'Under Way'] : p.paused ? ['off', 'Paused'] : last ? ENDED[last.result] : ['off', 'Not Yet Done'];
        const act = (words, does, cls = 'secondary') => {
          const b = el('button', { type: 'button', className: `button small ${cls}` }, words);
          b.addEventListener('click', () => does(b));
          return b;
        };
        const next = i.next_in_days;
        const nextWords = p.paused || next == null ? '' : `; next ${next === 0 ? 'today' : next === 1 ? 'tomorrow' : `in ${next} days`}`;
        const older = i.runs.slice(1);
        const history = older.length ? el('details', {}, el('summary', {}, 'Earlier'), el('ul', {}, ...older.map((r) => el('li', {}, runWords(r))))) : null;
        if (history) {
          history.dataset.name = p.name;
          history.open = open.has(p.name);
        }
        return el(
          'li',
          {},
          el('div', { className: 'tf-plan-head' }, el('strong', {}, p.name), el('span', { className: `badge ${tone || 'off'}` }, word)),
          el('p', {}, planWords(p)),
          el('p', { className: 'muted' }, `${whenOf(p)}${nextWords}`),
          last ? el('p', { className: last.result === 'failed' ? 'crit-text' : 'muted' }, runWords(last)) : null,
          el(
            'div',
            { className: 'actions' },
            act('Run Now', (b) => planPost(b, '/api/transfers/plan/run', { name: p.name })),
            act('Change…', () => openPlan(i)),
            act(p.paused ? 'Resume' : 'Pause', (b) => planPost(b, '/api/transfers/plan', { ...p, paused: !p.paused })),
            act('Remove', (b) => {
              if (window.confirm(`Stop doing ${p.name}? What it copied stays.`)) planPost(b, '/api/transfers/plan/forget', { name: p.name });
            }, 'danger-outline'),
          ),
          history,
        );
      }),
    );
  }

  async function planPost(button, url, what) {
    button.disabled = true;
    const [ok, body] = await post(url, what);
    button.disabled = false;
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'That did not work.'));
    await loadInfo();
    pollJobs();
  }

  // What can be scheduled, by what is open and ticked on the two sides.
  function planChoices() {
    const scp = remote.protocol === 'scp';
    const far = scp ? $('tf-scp-path').value.trim() : there.path;
    const noShare = remote.protocol === 'smb' && !far;
    const base = { remote, ...(password ? { password } : {}), remote_path: far, place: here.place, path: here.path };
    const files = (words, more) => ({ words, what: 'files', transfer: { ...base, ...more } });
    const items = (n) => plural(n, 'chosen item', 'chosen items');
    if (noShare) return [];
    return [
      here.place && !scp ? files('Everything in the folder here, to the other computer', { direction: 'put', all: true }) : null,
      here.place && here.ticked.size ? files(`The ${items(here.ticked.size)} here, to the other computer`, { direction: 'put', names: [...here.ticked] }) : null,
      here.place && !scp ? files('Everything in the folder there, to this server', { direction: 'get', all: true }) : null,
      here.place && !scp && there.ticked.size ? files(`The ${items(there.ticked.size)} there, to this server`, { direction: 'get', names: [...there.ticked] }) : null,
      { words: 'This server’s settings, to the other computer', what: 'settings', transfer: { ...base, place: '', path: '', direction: 'put' } },
    ].filter(Boolean);
  }

  let choices = [];

  function openPlan(old) {
    changing = old ? old.plan : null;
    choices = old ? [{ words: 'As before', what: old.plan.what, transfer: old.plan.transfer }] : planChoices();
    if (!choices.length) {
      $('tf-start-error').textContent = 'Open a share on the other computer first.';
      return;
    }
    $('tf-plan-title').textContent = old ? 'Change a Scheduled Transfer' : 'Schedule a Transfer';
    $('tf-plan-submit').textContent = old ? 'Save' : 'Schedule';
    $('tf-plan-name').value = old ? old.plan.name : '';
    $('tf-plan-name').disabled = Boolean(old);
    $('tf-plan-what').replaceChildren(...choices.map((c, i) => el('option', { value: String(i) }, c.words)));
    $('tf-plan-what').disabled = Boolean(old);
    const days = old ? old.plan.days || [] : [];
    $('tf-plan-days').replaceChildren(
      ...DAYS.map((d, i) => el('label', { className: 'confirm' }, el('input', { type: 'checkbox', value: String(i), checked: !days.length || days.includes(i) }), el('span', {}, d))),
    );
    $('tf-plan-at').value = old ? old.plan.at : '02:30';
    $('tf-plan-existing').value = old ? old.plan.transfer.existing || 'skip' : remote.protocol === 'scp' ? 'replace' : 'newer';
    $('tf-plan-error').textContent = '';
    syncPlan();
    $('tf-plan-dialog').showModal();
    if (!old) $('tf-plan-name').focus();
  }

  const chosenPlan = () => choices[Number($('tf-plan-what').value) || 0];

  function syncPlan() {
    const c = chosenPlan();
    $('tf-plan-words').textContent = planWords(c);
    const settings = c.what === 'settings';
    $('tf-plan-settings').hidden = !settings;
    $('tf-plan-existing-row').hidden = settings;
    const scp = c.transfer.remote.protocol === 'scp';
    $('tf-plan-existing').disabled = scp;
    if (scp) $('tf-plan-existing').value = 'replace';
    $('tf-plan-password').hidden = !c.transfer.password;
  }

  async function submitPlan(event) {
    event.preventDefault();
    const days = [...$('tf-plan-days').querySelectorAll('input:checked')].map((b) => Number(b.value));
    const problem = !$('tf-plan-name').value.trim() ? 'Give it a name.' : !days.length ? 'Choose at least one day.' : !$('tf-plan-at').value ? 'Give a time.' : '';
    $('tf-plan-error').textContent = problem;
    if (problem) return;
    const c = chosenPlan();
    const name = $('tf-plan-name').value.trim();
    if (!changing && ((info && info.plans) || []).some((i) => i.plan.name === name)) {
      $('tf-plan-error').textContent = 'There is one by that name already.';
      return;
    }
    $('tf-plan-submit').disabled = true;
    const [ok, body] = await post('/api/transfers/plan', {
      name,
      what: c.what,
      transfer: { ...c.transfer, existing: $('tf-plan-existing').value },
      days: days.length === 7 ? [] : days,
      at: $('tf-plan-at').value.slice(0, 5),
      paused: Boolean(changing && changing.paused),
    });
    $('tf-plan-submit').disabled = false;
    if (!ok) {
      $('tf-plan-error').textContent = capitalise(body.error || 'Not scheduled.');
      return;
    }
    $('tf-plan-dialog').close();
    showNotice('ok', capitalise(body.done));
    await loadInfo();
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
      loadInfo();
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
    drawPlans();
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
    drawPlans();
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
        // One on a schedule may start by itself.
        beat += 1;
        if (jobs.some((j) => j.state === 'running') || beat % 10 === 0) pollJobs();
        if (beat % 30 === 0 && !document.querySelector('dialog[open]')) loadInfo();
      } else {
        clearInterval(timer);
        timer = null;
      }
    }, 1000);
  }

  function clear() {
    info = null;
    jobs = [];
    drawnConnections = drawnPlans = '';
    choices = [];
    changing = null;
    disconnect();
    here = { ...side(), place: '' };
    $('tf-password').value = '';
    $('tf-page').hidden = true;
    for (const id of ['tf-there-rows', 'tf-here-rows', 'tf-jobs', 'tf-place', 'tf-plans']) $(id).replaceChildren();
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
  $('tf-plan-open').addEventListener('click', () => openPlan(null));
  $('tf-plan-what').addEventListener('change', syncPlan);
  $('tf-plan-form').addEventListener('submit', submitPlan);
  $('tf-get').addEventListener('click', () => start('get'));
  $('tf-put').addEventListener('click', () => start('put'));

  window.paritasTransfer = { show, clear };
})();

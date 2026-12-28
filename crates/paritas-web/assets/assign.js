// Storage › Array › Assignment: every slot of the array (parity P and Q, the
// data disks, the cache) with the disk in it, and a choice of disk for each
// empty one. With no array yet, the roles chosen make it (/api/create);
// with one, an empty slot takes a new disk (/api/add), a missing member a replacement (the Replace dialog), and the
// cache a disk (/api/cache, with the array running). Loaded after app.js,
// whose helpers ($, el, human, capitalise, plural, post, session,
// lastStatus, connection, contentsText, showNotice, openReplace, refresh)
// it uses. Everything from the server is inserted as text.
'use strict';

(() => {
  // The most parity disks there can be.
  const MAX_PARITY = 6;

  let disks = [];
  let readAt = 0;
  let reading = false;
  let loadError = '';
  // Create mode: the disk chosen for each slot ('parity0', 'data3', 'cache').
  let chosen = {};
  // An array exists: the one slot being filled ({ slot, role, label, disk }).
  let pending = null;
  let busy = false;
  // A further array is being made, beside those that run.
  let making = false;
  let lastKey = '';

  const usable = (d) => d.contents.kind !== 'in_use' && d.contents.kind !== 'unreadable';
  const dirty = (d) => d.contents.kind !== 'blank';
  // What a disk holds as a member: its data region, or the whole disk.
  const dataBytes = (d) => d.data_bytes || d.bytes;
  // As the server names them: P, Q, then 3 and up.
  const parityName = (i) => ['P', 'Q'][i] || String(i + 1);
  const anyOf = (n) => (n === 1 ? 'one disk' : `${['two', 'three', 'four', 'five', 'six'][n - 2]} disks`);

  // A <select> of the disks that can take a slot; `taken` are chosen
  // elsewhere.
  function picker(id, label, value, taken) {
    const select = el('select', { id, ariaLabel: label }, el('option', { value: '' }, 'Choose a disk…'));
    for (const d of disks.filter(usable)) {
      if (taken.has(d.path) && d.path !== value) continue;
      const note = dirty(d) ? ' — not blank' : '';
      const option = el('option', { value: d.path }, `${diskWords(d)}${note}`);
      option.selected = d.path === value;
      select.append(option);
    }
    if (select.options.length === 1) {
      select.options[0].textContent = 'No unassigned disk';
      select.disabled = true;
    }
    return select;
  }

  function stateBadge(state) {
    const tones = { active: 'ok', missing: 'crit', rebuilding: 'busy', foldingin: 'busy', foldingout: 'busy', stale: 'warn' };
    const words = { foldingin: 'Folding in', foldingout: 'Folding out' };
    return el('span', { className: `badge ${tones[state] || 'busy'}` }, words[state] || capitalise(state));
  }

  // One slot: its name, its disk (or a choice of one) with a note under
  // it, the size used, its state, and a button or link.
  function row(slot, disk, size, state, action, note) {
    return el(
      'tr',
      {},
      el('th', { scope: 'row' }, slot),
      el('td', { className: 'assign-disk' }, disk, note ? el('span', { className: 'assign-note' }, note) : null),
      el('td', { className: 'num' }, size),
      el('td', {}, state),
      el('td', { className: 'actions' }, action || ''),
    );
  }

  function byPath(path) {
    return disks.find((d) => d.path === path) || null;
  }

  // ----- No array yet: choose the roles, then create it -----

  function plan() {
    const parity = [];
    const data = [];
    for (let i = 0; i < MAX_PARITY; i += 1) if (chosen[`parity${i}`]) parity.push(byPath(chosen[`parity${i}`]));
    for (const key of Object.keys(chosen).filter((k) => k.startsWith('data')).sort((a, b) => Number(a.slice(4)) - Number(b.slice(4)))) {
      if (chosen[key]) data.push(byPath(chosen[key]));
    }
    const all = [...parity, ...data].filter(Boolean);
    const limit = parity.length ? Math.min(...parity.map(dataBytes)) : 0;
    let problem = null;
    if (!parity.length && !data.length) problem = 'Choose a disk for parity P and for the first data disk.';
    else if (!data.length) problem = 'Choose at least one data disk.';
    return { parity, data, all, limit, problem, alone: !parity.length && data.length > 0 };
  }

  function drawCreate() {
    const taken = new Set(Object.values(chosen).filter(Boolean));
    const rows = [];
    for (let i = 0; i < MAX_PARITY; i += 1) {
      const id = `parity${i}`;
      if (i > 0 && !chosen[`parity${i - 1}`] && !chosen[id]) break;
      const select = picker(`assign-${id}`, `Disk for parity ${parityName(i)}`, chosen[id] || '', taken);
      select.dataset.assignSlot = id;
      const d = byPath(chosen[id]);
      rows.push(row(`Parity ${parityName(i)}`, select, d ? human(dataBytes(d)) : '—', i === 0 ? 'Recommended' : 'Optional',
        null, i === 0 ? (d ? null : 'Protects the other disks: any one of them can fail without losing a file. It has to be the largest.') : i === 1 ? 'A second parity disk: the array survives any two disks failing.' : `Rarely needed, for arrays of very many disks: any ${anyOf(i + 1)} can fail then.`));
    }
    const p = plan();
    const dataKeys = Object.keys(chosen).filter((k) => k.startsWith('data') && chosen[k]);
    const count = Math.max(1, dataKeys.length + 1);
    for (let n = 0; n < count; n += 1) {
      const id = `data${n}`;
      const label = making ? `Data disk ${n + 1}` : `Disk ${n + 1}`;
      const select = picker(`assign-${id}`, `Disk for ${label.toLowerCase()}`, chosen[id] || '', taken);
      select.dataset.assignSlot = id;
      const d = byPath(chosen[id]);
      let size = '—';
      let note = null;
      if (d) {
        const used = p.limit ? Math.min(dataBytes(d), p.limit) : dataBytes(d);
        size = human(used);
        if (used < dataBytes(d)) note = `Uses ${human(used)} of its ${human(dataBytes(d))}: no more than the smallest parity disk.`;
      }
      rows.push(row(label, select, size, n === 0 ? 'Required' : 'Optional', null, note));
    }
    $('assign-slots').replaceChildren(...rows);

    const capped = p.data.filter((d) => p.limit && dataBytes(d) > p.limit);
    const usableBytes = p.data.reduce((sum, d) => sum + (p.limit ? Math.min(dataBytes(d), p.limit) : dataBytes(d)), 0);
    $('assign-alone-label').hidden = !p.alone;
    if (!p.alone) $('assign-alone').checked = false;
    $('assign-summary').className = `create-summary ${p.problem ? 'muted' : p.alone ? 'warn-text' : 'ok'}`;
    $('assign-summary').textContent = p.problem
      ? p.problem
      : p.alone
      ? `${plural(p.data.length, 'data disk', 'data disks')} and no parity disk: ${human(usableBytes)} for files, which nothing protects.`
      : `${plural(p.data.length, 'data disk', 'data disks')} and ${plural(p.parity.length, 'parity disk', 'parity disks')}: ` +
        `${human(usableBytes)} for files, surviving any ${anyOf(p.parity.length)} failing.` +
        (capped.length
          ? ` ${capped.map((d) => d.path).join(' and ')} ${capped.length === 1 ? 'is' : 'are'} larger than parity, and only ` +
            'partly used: make the largest disks parity to use all of every disk.'
          : '');
    const slow = p.all.filter((d) => connection(d)[1]);
    $('assign-slow').hidden = !slow.length;
    $('assign-slow').textContent = slow.length
      ? `${slow.map((d) => d.path).join(', ')} ${slow.length === 1 ? 'is' : 'are'} on a USB 2 link: computing parity, ` +
        'checks and rebuilds will be slow. A USB 3 port or hub is much faster.'
      : '';
    const toErase = p.all.filter(dirty);
    setErase(toErase);
    $('assign-apply').textContent = 'Create array';
    $('assign-apply').hidden = false;
    $('assign-apply').disabled = busy || !!p.problem || (p.alone && !$('assign-alone').checked) || (toErase.length > 0 && !$('assign-erase').checked);
  }

  async function create() {
    const p = plan();
    if (p.problem) return;
    busy = true;
    $('assign-error').textContent = '';
    $('assign-apply').disabled = true;
    $('assign-apply').textContent = 'Creating…';
    const [ok, body] = await post('/api/create', {
      parity: p.parity.map((d) => d.path),
      data: p.data.map((d) => d.path),
      erase: $('assign-erase').checked,
      ...(p.alone ? { unprotected: $('assign-alone').checked } : {}),
    });
    busy = false;
    if (!ok) {
      $('assign-error').textContent = capitalise(body.error || 'The array could not be created.');
      draw();
      return;
    }
    chosen = {};
    making = false;
    showNotice('ok', `${capitalise(body.done)}.`);
    await load(true);
    refresh();
  }

  // ----- An array: fill an empty slot, replace a missing member -----

  function drawArray(s) {
    const members = s.members || [];
    const parity = members.filter((m) => m.name.startsWith('parity'));
    const data = members.filter((m) => !m.name.startsWith('parity'));
    const running = Boolean(lastStatus && lastStatus.running);
    const working = members.filter((m) => m.state !== 'active' && m.state !== 'missing');
    const missing = members.filter((m) => m.state === 'missing' || (s.not_found || []).includes(m.name));
    // Without parity, a disk of any size is used in full.
    const smallestParity = parity.length ? Math.min(...parity.map((m) => m.bytes)) : Infinity;
    const largestData = data.length ? Math.max(...data.map((m) => m.bytes)) : 0;
    const largestParity = parity.length ? Math.max(...parity.map((m) => m.bytes)) : Infinity;
    // Why a disk cannot be added now, if it cannot.
    let blocked = null;
    if (s.changing) blocked = `Wait until ${s.changing.member} is on its new disk, or end that.`;
    if (working.length) blocked = `Wait for ${working.map((m) => m.name).join(', ')} to finish (${working.map((m) => (m.state === 'foldingin' ? 'folding in' : m.state)).join(', ')}).`;
    if (missing.length) blocked = `Replace ${missing.map((m) => m.name).join(', ')} first.`;
    if (!running && s.problem) blocked = capitalise(s.problem);

    const taken = new Set(pending ? [pending.disk] : []);
    const rows = [];
    const memberRow = (m) => {
      const d = m.disk ? el('span', { className: 'mono' }, m.disk) : el('span', { className: 'muted' }, 'Not found');
      let action = null;
      if (m.state === 'missing' && running) {
        action = el('button', { type: 'button', className: 'button small' }, 'Replace…');
        action.dataset.assignReplace = m.name;
      } else if (m.state === 'active' && running && !s.changing) {
        action = el('button', { type: 'button', className: 'button small' }, 'Change…');
        action.dataset.assignChange = m.name;
        action.title = 'For a larger disk, or because this one is getting worse';
      }
      const note = m.state === 'missing' && !running ? (parity.length ? 'Start the array to replace it (it is emulated from parity meanwhile).' : 'Put it back: there is no parity disk to make its files from.') : null;
      const line = row(capitalise(m.name), d, human(m.bytes), stateBadge(m.state), action, note);
      if (pending && pending.role === 'change' && pending.member === m.name) return [line, changeRow(m, parity)];
      if (s.changing && s.changing.member === m.name) return [line, changingRow(s.changing)];
      return [line];
    };
    for (const m of parity) rows.push(...memberRow(m));
    // The next parity row, empty.
    if (parity.length < MAX_PARITY) {
      const name = `Parity ${parityName(parity.length)}`;
      rows.push(emptyRow('parity', name, `a parity disk at least as large as the largest data disk (${human(largestData)})`, blocked, taken, (d) => {
        if (dataBytes(d) < largestData) return `Too small: parity must hold ${human(largestData)}.`;
        if (dataBytes(d) > largestParity) return `Uses ${human(largestParity)} of its ${human(dataBytes(d))}: as much as the largest parity disk.`;
        return null;
      }, (d) => Math.min(dataBytes(d), largestParity), parity.length > 1 ? 'Rarely needed: for arrays of very many disks.' : ''));
    }
    for (const m of data) rows.push(...memberRow(m));
    // The lowest number that is free, as a disk may have been taken out. With
    // several arrays the server alone knows which it is.
    const numbers = new Set(data.map((m) => Number(m.name.replace(/\D/g, ''))));
    let next = 1;
    while (numbers.has(next)) next += 1;
    rows.push(emptyRow('data', lastStatus?.status?.beside?.length ? 'A new data disk' : `Disk ${next}`, 'a new data disk', blocked, taken, (d) =>
      dataBytes(d) > smallestParity
        ? `Uses ${human(smallestParity)} of its ${human(dataBytes(d))}: no more than the smallest parity disk.`
        : null, (d) => Math.min(dataBytes(d), smallestParity)));
    // The one cache there is serves every array: it is listed with the first.
    if ((running && s.array_uuid === lastStatus.status.array_uuid) || (!running && lastCache)) rows.push(cacheRow(s, running, taken));
    $('assign-slots').replaceChildren(...rows);

    $('assign-summary').className = 'create-summary muted';
    $('assign-summary').textContent = [
      blocked || '',
      s.changing ? `The old disk of ${s.changing.member} is used, and the array protected, until the copy is done. After a restart the copy goes on where it was.` : '',
    ].filter(Boolean).join(' ');
    $('assign-slow').hidden = true;
    drawPending(smallestParity, largestParity);
  }

  // A member whose disk is to be changed: the new disk.
  function changeRow(m, parity) {
    const select = picker('assign-change-disk', `New disk for ${m.name}`, pending.disk, new Set());
    select.dataset.assignNew = 'change';
    const d = byPath(pending.disk);
    const most = m.name.startsWith('parity') ? Infinity : Math.min(...parity.map((p) => p.bytes));
    let note = `Choose a disk at least as large (${human(m.bytes)}).`;
    if (d && dataBytes(d) < m.bytes) note = `Too small: ${human(m.bytes)} are needed.`;
    else if (d) note = dataBytes(d) > most ? `Uses ${human(most)} of its ${human(dataBytes(d))}: no more than the smallest parity disk.` : null;
    const back = el('button', { type: 'button', className: 'button small ghost' }, 'Keep the Old Disk');
    back.dataset.assignKeep = '1';
    return row('New disk', select, d ? human(Math.min(dataBytes(d), most)) : '—', null, back, note);
  }

  // One being changed: how far it is.
  function changingRow(c) {
    const pct = c.total ? Math.min(100, (100 * c.done) / c.total) : 0;
    const bar = el('progress', { max: 100, value: pct });
    bar.setAttribute('aria-label', `Changing ${c.member}, progress`);
    const left = c.seconds_left ? `About ${took(c.seconds_left)} left.` : null;
    const cancel = el('button', { type: 'button', className: 'button small danger-outline' }, 'Cancel');
    cancel.dataset.assignCancel = c.member;
    return row('New disk', el('span', { className: 'mono' }, c.disk), human(c.total), el('span', { className: 'badge busy' }, `Copying, ${pct.toFixed(0)}%`), cancel, left);
  }

  // An empty slot: a disk to put in it, and what it would use. `rare` says
  // when it is wanted at all.
  function emptyRow(role, label, what, blocked, taken, judge, used, rare) {
    const id = `assign-${role}-new`;
    const value = pending && pending.role === role ? pending.disk : '';
    const select = picker(id, `Disk for ${label}`, value, new Set());
    select.dataset.assignNew = role;
    select.dataset.assignLabel = label;
    select.disabled = select.disabled || !!blocked;
    const d = byPath(value);
    const note = d ? judge(d) : [rare, blocked ? '' : `Empty: choose ${what}.`].filter(Boolean).join(' ') || null;
    return row(`${label} (empty)`, select, d ? human(used(d)) : '—', el('span', { className: 'badge' }, 'Empty'), null, note);
  }

  // The cache as last seen running (a stopped array's status has none).
  let lastCache = null;

  function cacheRow(s, running, taken) {
    if (running) lastCache = lastStatus.status.cache || null;
    const cache = lastCache;
    if (cache && (cache.device || cache.config)) {
      const link = el('a', { href: '#/storage/cache' }, 'Storage › Array › Cache');
      return row('Cache', el('span', { className: 'mono' }, cache.disk || cache.device || 'Not found'),
        cache.space ? human(cache.space.bytes) : '—', stateBadge(cache.mount_point ? 'active' : 'missing'), link);
    }
    const value = pending && pending.role === 'cache' ? pending.disk : '';
    const select = picker('assign-cache-new', 'Disk for the cache', value, taken);
    select.dataset.assignNew = 'cache';
    select.dataset.assignLabel = 'the cache';
    select.disabled = select.disabled || !running;
    return row('Cache (empty)', select, '—', el('span', { className: 'badge' }, 'Optional'), null,
      running ? 'A fast disk (an SSD) that shares write to first; the mover moves files to the array.' : 'Start the array to give it a cache.');
  }

  function drawPending(smallestParity, largestParity) {
    const d = pending ? byPath(pending.disk) : null;
    $('assign-plan').hidden = !d;
    if (!d) {
      setErase([]);
      $('assign-apply').hidden = true;
      return;
    }
    let text;
    if (pending.role === 'data') {
      const used = Math.min(dataBytes(d), smallestParity);
      text = `${d.path} becomes ${pending.label.toLowerCase()}${lastStatus.running ? ', ' : ': the array starts, '}` +
        (smallestParity === Infinity
          ? 'and the disk can be formatted and used. Nothing protects it until a parity disk is added.'
          : 'and the disk is folded into parity in the background; it can be formatted and used at once.') +
        (used < dataBytes(d) ? ` It uses ${human(used)} of its ${human(dataBytes(d))}; the rest is unused until parity is on larger disks.` : '');
    } else if (pending.role === 'parity') {
      text = `${d.path} becomes ${pending.label.toLowerCase()}${lastStatus.running ? ' and' : ': the array starts, and it'} is computed from the data disks in the ` +
        'background. Until that is done, the array survives no more failures than now.' +
        (dataBytes(d) > largestParity ? ` It uses ${human(largestParity)} of its ${human(dataBytes(d))}.` : '');
    } else if (pending.role === 'change') {
      const m = ((shownArray() || {}).members || []).find((x) => x.name === pending.member);
      if (!m || dataBytes(d) < m.bytes) {
        $('assign-plan').hidden = true;
        $('assign-apply').hidden = true;
        setErase([]);
        return;
      }
      text = `${capitalise(pending.member)} is copied to ${d.path} in the background, which takes hours for a large disk. ` +
        `The shares stay available${smallestParity === Infinity ? '' : ', and nothing is unprotected meanwhile'}. Then the old disk is free` +
        (pending.member.startsWith('parity')
          ? (dataBytes(d) > m.bytes ? `, and data disks of up to ${human(dataBytes(d))} can be used, once every parity disk is as large.` : '.')
          : ', with its files still on it.' + (dataBytes(d) > m.bytes ? ' The larger size is there after the array was stopped and started once.' : ''));
    } else {
      text = `${d.path} becomes the cache, formatted XFS and mounted at /mnt/cache. Choose which shares use it on the Shares page.`;
    }
    $('assign-plan-text').textContent = text;
    setErase(dirty(d) ? [d] : []);
    $('assign-apply').hidden = false;
    $('assign-apply').textContent = pending.role === 'cache' ? 'Make it the cache' : pending.role === 'change' ? `Change ${pending.member.replace(/^parity (.)/, (_, p) => `parity ${p.toUpperCase()}`)}` : `Add as ${pending.label.toLowerCase()}`;
    $('assign-apply').disabled = busy || (dirty(d) && !$('assign-erase').checked);
  }

  async function applyPending() {
    if (!pending) return;
    busy = true;
    $('assign-error').textContent = '';
    $('assign-apply').disabled = true;
    $('assign-apply').textContent = 'Adding…';
    const erase = $('assign-erase').checked;
    const [ok, body] = pending.role === 'change'
      ? await post('/api/change', { member: pending.member, disk: pending.disk, erase })
      : pending.role === 'cache'
      ? await post('/api/cache', { disk: pending.disk, filesystem: 'xfs', erase })
      : await post('/api/add', { disk: pending.disk, erase, parity: pending.role === 'parity', ...toArray() });
    busy = false;
    if (!ok) {
      $('assign-error').textContent = capitalise(body.error || 'The disk could not be added.');
      draw();
      return;
    }
    pending = null;
    showNotice('ok', `${capitalise(body.done)}.`);
    await load(true);
    refresh();
  }

  async function cancelChange(button) {
    button.disabled = true;
    const [ok, body] = await post('/api/change/cancel', toArray());
    showNotice(ok ? 'ok' : 'crit', `${capitalise(ok ? body.done : body.error || 'That did not work')}.`);
    await load(true);
    refresh();
  }

  // ----- Both -----

  function setErase(list) {
    $('assign-erase-label').hidden = !list.length;
    if (!list.length) $('assign-erase').checked = false;
    $('assign-erase-text').textContent = list.length
      ? `Erase ${list.map((d) => `${d.path}${d.model || d.serial ? ` (${[d.model, d.serial].filter(Boolean).join(', ')})` : ''}`).join(', ')}: ` +
        `${list.length === 1 ? 'it is not blank, and everything on it' : 'they are not blank, and everything on them'} is lost.`
      : '';
  }

  function mode() {
    if (!lastStatus) return 'none';
    if (!lastStatus.running) making = false;
    if (lastStatus.running) return making ? 'create' : 'array';
    if (!lastStatus.stopped) return 'none';
    return lastStatus.stopped.array_uuid ? 'array' : 'create';
  }

  function draw() {
    const m = mode();
    $('assign-panel').hidden = false;
    $('assign-error-load').hidden = !loadError;
    $('assign-error-load').textContent = loadError;
    $('assign-intro-create').hidden = m !== 'create' || making;
    $('assign-intro-another').hidden = !making;
    $('assign-back').hidden = !making;
    $('assign-intro-array').hidden = m !== 'array';
    $('assign-none').hidden = m !== 'none';
    $('assign-table').hidden = m === 'none';
    if (m === 'create') {
      pending = null;
      $('assign-plan').hidden = true;
      drawCreate();
    } else if (m === 'array') {
      drawArray(lastStatus.running ? shownArray() : lastStatus.stopped);
    } else {
      $('assign-apply').hidden = true;
    }
  }

  async function load(force) {
    if (reading || (!force && Date.now() - readAt < 15000)) return;
    reading = true;
    try {
      const response = await fetch('/api/disks', { cache: 'no-store' });
      const body = await response.json().catch(() => ({}));
      loadError = response.ok ? '' : capitalise(body.error || 'Cannot list the disks.');
      disks = response.ok ? body.disks : [];
      readAt = Date.now();
    } catch {
      // The status poll reports a lost connection.
    } finally {
      reading = false;
    }
    lastKey = '';
    show(route);
  }

  // Called on every page change and status poll.
  function show(page) {
    if (page !== 'storage/assign') {
      making = false;
      return;
    }
    $('assign-locked').hidden = session.logged_in;
    if (!session.logged_in) {
      $('assign-panel').hidden = true;
      disks = [];
      chosen = {};
      pending = null;
      return;
    }
    if (!readAt || Date.now() - readAt > 15000) load(false);
    // Redraw only on change, so a choice is not lost under the pointer.
    const key = JSON.stringify([lastStatus, arrayChosen, making, disks, chosen, pending, busy, loadError]);
    if (key === lastKey) return;
    lastKey = key;
    draw();
  }

  $('assign-panel').addEventListener('change', (event) => {
    const t = event.target;
    if (t.dataset.assignSlot) {
      chosen[t.dataset.assignSlot] = t.value;
      // A slot emptied: the optional ones after it go too (P before Q).
      const emptied = !t.value && t.dataset.assignSlot.startsWith('parity') ? Number(t.dataset.assignSlot.slice(6)) : MAX_PARITY;
      for (let i = emptied + 1; i < MAX_PARITY; i += 1) delete chosen[`parity${i}`];
    } else if (t.dataset.assignNew === 'change') {
      pending = { ...pending, disk: t.value };
      $('assign-error').textContent = '';
    } else if (t.dataset.assignNew) {
      pending = t.value ? { role: t.dataset.assignNew, label: t.dataset.assignLabel, disk: t.value } : null;
      $('assign-error').textContent = '';
    } else if (!['assign-erase', 'assign-alone'].includes(t.id)) {
      return;
    }
    lastKey = '';
    draw();
  });
  $('assign-panel').addEventListener('click', (event) => {
    const replace = event.target.closest('[data-assign-replace]');
    if (replace) openReplace(replace.dataset.assignReplace);
    const change = event.target.closest('[data-assign-change]');
    if (change) pending = { role: 'change', member: change.dataset.assignChange, label: change.dataset.assignChange, disk: '' };
    if (event.target.closest('[data-assign-keep]')) pending = null;
    if (change || event.target.closest('[data-assign-keep]')) {
      lastKey = '';
      draw();
    }
    const cancel = event.target.closest('[data-assign-cancel]');
    if (cancel && window.confirm(`Stop changing ${cancel.dataset.assignCancel}? It keeps its old disk, and what was copied is discarded.`)) cancelChange(cancel);
  });
  $('assign-apply').addEventListener('click', () => (mode() === 'create' ? create() : applyPending()));
  $('assign-rescan').addEventListener('click', () => load(true));

  $('assign-back').addEventListener('click', () => {
    making = false;
    chosen = {};
    lastKey = '';
    draw();
  });

  // Opens the page to make a further array.
  function make() {
    chosen = {};
    pending = null;
    location.hash = '#/storage/assign';
    // After the page was changed, which ends this otherwise.
    setTimeout(() => {
      making = true;
      lastKey = '';
      show('storage/assign');
    }, 0);
  }

  window.paritasAssign = { show, make };
})();

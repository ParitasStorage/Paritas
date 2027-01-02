// Storage › Pools: disks that hold everything twice or three times, beside the
// arrays (/api/pools). Loaded after app.js, whose helpers ($, el, human,
// capitalise, plural, post, session, route, showNotice, healthCell) it uses.
// Everything from the server is inserted as text.
'use strict';

(() => {
  const EVERY_MS = 3000;
  let pools = null;
  let spares = [];
  let timer = null;
  let drawn = '';
  // What the dialog is for: { act, pool, number }.
  let asked = null;

  async function read(url) {
    const response = await fetch(url, { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(body.error || 'The pools could not be read.');
    return body;
  }

  async function refresh() {
    if (!session.logged_in) return;
    let error = '';
    try {
      pools = (await read('/api/pools')).pools;
    } catch (e) {
      // The status poll reports a lost connection.
      error = e instanceof TypeError ? '' : e.message;
    }
    if (route !== 'storage/pools') return;
    $('pools-error').hidden = !error;
    $('pools-error').textContent = error ? `${capitalise(error)}.` : '';
    $('pool-new').hidden = Boolean(error);
    draw();
  }

  const nameOf = (uuid) => (pools || []).find((p) => p.pool.uuid === uuid)?.pool.name || null;

  // ----- The page -----

  function state(p) {
    if (!p.mount_point) return ['crit', 'Not in Use'];
    if (!p.may_fail) return ['crit', 'Not Protected'];
    return p.disks.some((d) => !d.whole) || p.pool.uneven ? ['warn', 'Degraded'] : ['ok', 'Protected'];
  }

  function may(p) {
    if (!p.mount_point) return `${capitalise(p.error || 'it is not mounted')}.`;
    const sealed = p.pool.encrypted ? ' They are encrypted.' : '';
    const left = ['If a disk fails now, files are lost.', 'Any one disk may fail without loss.', 'Any two disks may fail without loss.'];
    return `Everything is on ${p.pool.copies} disks. ${left[Math.min(p.may_fail, 2)]}${sealed}`;
  }

  function button(words, p, act, kind = 'secondary', number = null) {
    const b = el('button', { type: 'button', className: `button small ${kind}` }, words);
    b.dataset.act = act;
    b.addEventListener('click', () => begin(act, p, number, b));
    return b;
  }

  function diskRow(p, d) {
    const idle = !p.working && p.mount_point;
    const notes = [];
    if (d.disk && !d.whole) notes.push('does not have everything');
    if (d.errors) notes.push(plural(d.errors, 'error', 'errors'));
    const actions = idle
      ? [button(d.whole ? 'Replace…' : 'Put Another in Its Place…', p, 'replace', d.whole ? 'secondary' : 'primary', d.number), button('Take Out…', p, 'take-out', 'secondary', d.number)]
      : [];
    return el(
      'tr',
      {},
      el('th', { scope: 'row' }, `Disk ${d.number}`),
      el('td', { className: d.disk ? 'mono' : 'crit-text' }, d.disk || 'Gone', notes.length ? el('span', { className: 'assign-note warn-text' }, capitalise(notes.join(', '))) : null),
      el('td', { className: 'num' }, human(d.bytes)),
      healthCell({ name: `${p.pool.name} ${d.number}`, health: d.health || null }),
      el('td', { className: 'actions' }, ...actions),
    );
  }

  function checked(p) {
    const c = p.pool.checked;
    const every = p.pool.check_every ? `every ${p.pool.check_every} days` : 'only when asked';
    if (!c) return `Not checked yet; ${every}.`;
    const blocks = (n) => plural(n, 'block', 'blocks');
    const how = c.lost ? `${blocks(c.lost)} damaged on every disk, ${blocks(c.corrected)} put right` : c.corrected ? `${blocks(c.corrected)} put right` : 'in order';
    return `Last checked ${new Date(c.at * 1000).toLocaleString()}: ${how}; ${every}.`;
  }

  function stranger(p) {
    const where = p.disks.map((d) => d.disk).filter(Boolean).join(', ');
    return el(
      'section',
      { className: 'panel' },
      el(
        'div',
        { className: 'panel-head' },
        el('div', {}, el('h2', {}, p.pool.name || 'A Pool Without a Name'), el('p', { className: 'note' }, `On ${plural(p.disks.length, 'connected disk', 'connected disks')} (${where}), and not in use here: made by another server, or before the settings were lost.`)),
        button('Use It Here…', p, 'adopt', 'primary'),
      ),
    );
  }

  function head(text, className) {
    return el('th', { scope: 'col', className: className || '' }, text);
  }

  function panel(p) {
    if (p.stranger) return stranger(p);
    const name = p.pool.name;
    const [tone, words] = state(p);
    const space = p.space;
    const pct = space && space.bytes ? Math.min(100, (100 * space.used) / space.bytes) : 0;
    const bar = el('progress', { max: 100, value: pct, className: pct >= 90 ? 'usage full' : 'usage' });
    bar.setAttribute('aria-label', `${name} space used`);
    const idle = [button('Add a Disk…', p, 'add', 'primary'), button('Check Now', p, 'check'), button('Rename…', p, 'rename'), button('Delete…', p, 'delete', 'danger-outline')];
    const actions = !p.mount_point ? [] : p.working ? [button('Stop This', p, 'stop')] : idle;
    const box = el(
      'section',
      { className: 'panel' },
      el(
        'div',
        { className: 'panel-head' },
        el('div', {}, el('h2', {}, name, ' ', el('span', { className: `badge ${tone}` }, words)), el('p', { className: 'note' }, may(p))),
        el('div', { className: 'panel-actions' }, ...actions),
      ),
      space ? el('div', { className: 'bar' }, bar, el('span', {}, `${human(space.free)} free of ${human(space.bytes)}`)) : null,
      p.working ? el('p', { className: 'callout info', role: 'status' }, `${capitalise(p.working)}. The pool can be used meanwhile, and this goes on after a restart.`) : null,
      p.problem ? el('p', { className: 'callout crit' }, `The last work on it did not end well: ${p.problem}.`) : null,
      el(
        'div',
        { className: 'table-wrap' },
        el(
          'table',
          {},
          el('thead', {}, el('tr', {}, head('Place'), head('Disk'), head('Size', 'num'), head('Health'), head(el('span', { className: 'visually-hidden' }, 'Actions')))),
          el('tbody', {}, ...p.disks.map((d) => diskRow(p, d))),
        ),
      ),
      el('p', { className: 'note' }, ...(p.shares.length ? [`Shares in it: ${p.shares.join(', ')}. `] : ['No share is in it yet: ', el('a', { href: '#/shares' }, 'choose it for one'), '. ']), checked(p)),
    );
    box.dataset.pool = name;
    return box;
  }

  function draw() {
    if (!pools) return;
    const key = JSON.stringify(pools);
    if (key === drawn) return;
    drawn = key;
    $('pools-none').hidden = pools.length > 0;
    $('pools-list').replaceChildren(...pools.map(panel));
  }

  // ----- What is done -----

  const QUESTIONS = {
    adopt: (p) => `Use the pool ${p.pool.name} here? It is mounted with its files, and its shares are added to this server’s.`,
    'take-out': (p, n) => `Take disk ${n} out of ${p.pool.name}? What is on it goes to the other disks first, which can take hours. The pool can be used meanwhile.`,
  };

  const send = (pool, act) => post('/api/pools', { pool, act });

  async function begin(act, p, number, from) {
    if (act === 'add' || act === 'replace') {
      openDisks(act, p, number);
      return;
    }
    if (QUESTIONS[act] && !window.confirm(QUESTIONS[act](p, number))) return;
    const body = { act };
    if (act === 'take-out') body.number = number;
    if (act === 'rename') {
      const to = window.prompt('What is it to be called? Its shares stay as they are.', p.pool.name);
      if (to === null || !to.trim()) return;
      body.to = to.trim();
    }
    if (act === 'delete') {
      const name = window.prompt(`Everything in ${p.pool.name} is deleted, and its disks are blank afterwards. To do that, type its name:`, '');
      if (name === null) return;
      body.confirm = name.trim();
    }
    from.disabled = true;
    const [ok, said] = await send(p.pool.uuid, body);
    from.disabled = false;
    showNotice(ok ? 'ok' : 'crit', `${capitalise(ok ? said.done : said.error || 'That did not work')}.`);
    refresh();
  }

  // ----- Choosing disks -----

  const usable = (d) => d.contents.kind !== 'in_use' && d.contents.kind !== 'unreadable';
  const dirty = (d) => d.contents.kind !== 'blank';
  const picked = () => [...$('pool-disks').querySelectorAll('input:checked')].map((b) => spares.find((d) => d.path === b.value)).filter(Boolean);

  // How much fits with everything on `copies` of disks of these sizes: as
  // paritasd::pools::usable works it out.
  function fits(sizes, copies) {
    let low = 0;
    let high = sizes.reduce((a, b) => a + b, 0);
    while (high - low > 1) {
      const t = Math.floor((low + high) / 2);
      if (sizes.reduce((a, b) => a + Math.min(b, t), 0) >= copies * t) low = t;
      else high = t;
    }
    return low;
  }

  function choice(d, old) {
    const box = el('input', { type: old === null ? 'checkbox' : 'radio', name: 'pool-disk', value: d.path });
    const small = Boolean(old && (d.data_bytes || d.bytes) < old.bytes);
    box.disabled = small;
    const note = small ? 'Too small' : dirty(d) ? 'Not blank' : '';
    return el(
      'label',
      { className: 'guide-choice' },
      box,
      el('span', {}, el('strong', { className: 'mono' }, d.path), el('small', {}, [human(d.bytes), d.model, d.serial].filter(Boolean).join(' · ')), note ? el('small', { className: 'warn-text' }, note) : null),
    );
  }

  async function openDisks(act, p, number) {
    asked = { act, pool: p, number };
    const create = act === 'create';
    // The disk whose place is taken; null where several can be chosen.
    const old = create ? null : (number && p.disks.find((d) => d.number === number)) || undefined;
    $('pool-title').textContent = { create: 'New Pool', add: `Add a Disk to ${p?.pool.name}`, replace: `Another Disk in the Place of Disk ${number}` }[act];
    $('pool-intro').textContent = {
      create: 'Everything in a pool is on two or three of its disks, whichever they are. It is fast and puts damaged files right by itself, and holds less than an array of the same disks.',
      add: 'The files are spread over the new disk too, in the background.',
      replace: `It is filled in the background, and needs at least ${old ? human(old.bytes) : 'as much room'}.${old && old.disk ? ' The old disk stays in use until then.' : ''}`,
    }[act];
    $('pool-name-field').hidden = $('pool-copies-field').hidden = !create;
    $('pool-name').value = '';
    $('pool-copies').value = '2';
    $('pool-erase').checked = false;
    $('pool-encrypt-field').hidden = !create;
    if (create && window.paritasEncryption) window.paritasEncryption.offer('pool', false);
    $('pool-error').textContent = '';
    $('pool-submit').textContent = { create: 'Create Pool', add: 'Add Disk', replace: 'Use This Disk' }[act];
    $('pool-disks').replaceChildren(el('p', { className: 'note' }, 'Looking for disks…'));
    sync();
    $('pool-dialog').showModal();
    try {
      spares = (await read('/api/disks')).disks;
    } catch (e) {
      spares = [];
      $('pool-error').textContent = `${capitalise(e.message)}.`;
    }
    const list = spares.filter(usable);
    const none = el('p', { className: 'note' }, 'There is no free disk: put one in, or look under Storage › Unassigned Disks.');
    $('pool-disks').replaceChildren(...(list.length ? list.map((d) => choice(d, old)) : [none]));
    sync();
    (create ? $('pool-name') : $('pool-disks').querySelector('input:enabled'))?.focus();
  }

  function sync() {
    if (!asked) return;
    const disks = picked();
    const copies = Number($('pool-copies').value);
    const create = asked.act === 'create';
    const needed = create ? copies : 1;
    const wipe = disks.filter(dirty);
    $('pool-erase-field').hidden = !wipe.length;
    if (!wipe.length) $('pool-erase').checked = false;
    $('pool-erase-text').textContent = `Erase ${wipe.map((d) => d.path).join(', ')}: everything on ${wipe.length === 1 ? 'it' : 'them'} is lost.`;
    const room = () => `Room for ${human(fits(disks.map((d) => d.data_bytes || d.bytes), copies))}. Any ${copies === 2 ? 'one disk' : 'two disks'} may fail.`;
    $('pool-room').textContent = !create ? '' : disks.length < needed ? `Choose at least ${needed} disks.` : room();
    $('pool-submit').disabled = disks.length < needed || (wipe.length > 0 && !$('pool-erase').checked) || (create && !$('pool-name').value.trim());
  }

  async function submit(event) {
    event.preventDefault();
    const disks = picked().map((d) => d.path);
    const { act, pool, number } = asked;
    const body = { act, erase: $('pool-erase').checked };
    if (act === 'create') Object.assign(body, { disks, copies: Number($('pool-copies').value), encrypt: $('pool-encrypt').checked });
    else body.disk = disks[0];
    if (act === 'replace') body.number = number;
    const words = $('pool-submit').textContent;
    $('pool-error').textContent = '';
    $('pool-submit').disabled = true;
    $('pool-submit').textContent = 'Working…';
    const [ok, said] = await send(act === 'create' ? $('pool-name').value.trim() : pool.pool.uuid, body);
    $('pool-submit').textContent = words;
    sync();
    if (!ok) {
      $('pool-error').textContent = `${capitalise(said.error || 'That did not work')}.`;
      return;
    }
    $('pool-dialog').close();
    showNotice('ok', `${capitalise(said.done)}.`);
    refresh();
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (!session.logged_in) {
      pools = null;
      drawn = '';
      $('pools-list').replaceChildren();
      $('pools-none').hidden = $('pool-new').hidden = true;
      return;
    }
    // The shares say which pool they are in; Docker's data and the machines'
    // disks can be in one.
    if (['shares', 'docker/settings', 'vms/settings'].includes(route)) refresh();
    if (route !== 'storage/pools') return;
    refresh();
    timer = setInterval(refresh, EVERY_MS);
  }

  $('pool-new').addEventListener('click', () => openDisks('create', null, null));
  $('pool-form').addEventListener('submit', submit);
  $('pool-form').addEventListener('input', sync);

  // Those that Docker's data or the machines' disks can be on, as options of a
  // list. `now` is the place chosen, of which the pool may be away.
  function options(now) {
    const known = (pools || []).filter((p) => !p.stranger && p.mount_point);
    const all = known.map((p) => el('option', { value: `pool:${p.pool.name}` }, `${p.pool.name}${p.space ? `, ${human(p.space.free)} free` : ''}`));
    if (/^pool:/.test(now || '') && !all.some((o) => o.value === now)) all.push(el('option', { value: now }, now.slice(5)));
    return all.length ? [el('optgroup', { label: 'Pool' }, ...all)] : [];
  }

  window.paritasPools = { options, show, nameOf, known: () => (pools || []).filter((p) => !p.stranger) };
})();

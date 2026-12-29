// Storage › Array, the panel Arrays: which arrays there are, each started,
// stopped, named, let in or forgotten by itself, and a further one made
// (/api/arrays). Loaded after app.js, whose helpers ($, el, plural, capitalise,
// post, session, route, lastStatus, showNotice, refresh) it uses. Everything
// from the server is inserted as text.
'use strict';

(() => {
  let arrays = null;
  let drawn = '';
  let busy = '';

  // Reads each disk's label, so it is asked for when the page is opened, and
  // after something was done: not all the time, which would keep disks awake.
  async function load() {
    if (!session.logged_in || route !== 'storage') return;
    try {
      const response = await fetch('/api/arrays', { cache: 'no-store' });
      const body = await response.json().catch(() => ({}));
      if (response.ok) arrays = body.arrays;
    } catch {
      // The status poll reports a lost connection.
    }
    draw();
  }

  // "1, 2 and 5"
  function numbers(list) {
    const n = [...list].map(String);
    return n.length < 2 ? n.join('') : `${n.slice(0, -1).join(', ')} and ${n[n.length - 1]}`;
  }

  function stateOf(a, first) {
    if (!a.name) return ['off', 'Not used here'];
    if (a.served) return ['ok', first ? 'Started, the first one' : 'Started'];
    if (!a.connected) return ['warn', 'Not connected'];
    return ['off', 'Stopped'];
  }

  function row(a, i) {
    const [tone, words] = stateOf(a, i === 0);
    const running = Boolean(lastStatus && lastStatus.running);
    const button = (label, action, cls = 'secondary') => {
      const b = el('button', { type: 'button', className: `button small ${cls}` }, busy === `${action} ${a.uuid}` ? 'Working…' : label);
      b.dataset.arrayAct = action;
      b.dataset.uuid = a.uuid;
      b.disabled = Boolean(busy);
      return b;
    };
    const actions = [];
    if (running && a.name) {
      if (a.served && i > 0) actions.push(button('Stop', 'stop'));
      if (!a.served && a.connected) actions.push(button('Start', 'start', 'primary'));
    }
    if (a.name) actions.push(button('Rename…', 'rename'));
    // The first one only while it is away: another takes its place then.
    if (a.name && (i > 0 || !a.connected)) actions.push(button('Forget…', 'forget', 'danger-outline'));
    if (!a.name) actions.push(button('Use It Here…', 'add', 'primary'));
    const here = a.connected < a.members ? `${a.connected} of ${plural(a.members, 'disk', 'disks')} connected` : plural(a.members, 'disk', 'disks');
    return el(
      'tr',
      {},
      el('th', { scope: 'row' }, a.name || 'An array that is not known', el('span', { className: 'assign-note mono' }, a.uuid)),
      el('td', {}, `${a.disks.length === 1 ? 'Disk' : 'Disks'} ${numbers(a.disks)}`, el('span', { className: 'assign-note' }, a.connected ? here : 'None connected')),
      el('td', {}, el('span', { className: `badge ${tone}` }, words)),
      el('td', { className: 'actions' }, ...actions),
    );
  }

  function draw() {
    const panel = $('arrays-panel');
    panel.hidden = !session.logged_in || !arrays || !arrays.length;
    if (panel.hidden) return;
    const running = Boolean(lastStatus && lastStatus.running);
    const key = JSON.stringify([arrays, running, busy]);
    if (key === drawn) return;
    drawn = key;
    $('array-new').hidden = !running;
    $('arrays-list').replaceChildren(...arrays.map(row));
  }

  async function act(button) {
    const { uuid, arrayAct: action } = button.dataset;
    const a = arrays.find((x) => x.uuid === uuid);
    const name = a.name || 'this array';
    const ask = {
      stop: `Stop ${name}? Its disks leave the shares until it is started again. The other arrays go on.`,
      forget: `Forget ${name}? It is stopped, and not started any more. What is on its disks stays, and it can be let in again.`,
    }[action];
    if (ask && !window.confirm(ask)) return;
    const body = { action, array: uuid };
    if (action === 'rename' || action === 'add') {
      const given = window.prompt(action === 'add' ? 'It is served from now on, beside the others. What is it to be called?' : `A new name for ${name}:`, a.name || '');
      if (given === null) return;
      if (given.trim()) body.name = given.trim();
    }
    busy = `${action} ${uuid}`;
    draw();
    const [ok, reply] = await post('/api/arrays/act', body);
    busy = '';
    showNotice(ok ? 'ok' : 'crit', `${capitalise(ok ? reply.done : reply.error || 'That did not work')}.`);
    await load();
    refresh();
  }

  function show() {
    if (!session.logged_in) {
      arrays = null;
      drawn = '';
      $('arrays-panel').hidden = true;
      $('arrays-list').replaceChildren();
      return;
    }
    load();
  }

  $('arrays-list').addEventListener('click', (event) => {
    const button = event.target.closest('[data-array-act]');
    if (button) act(button);
  });
  $('array-new').addEventListener('click', () => paritasAssign.make());

  window.paritasArrays = { show, known: () => arrays || [], render: () => route === 'storage' && draw() };
})();

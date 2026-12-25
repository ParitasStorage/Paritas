// Shares › Snapshots: how a share was at earlier times. Loaded after app.js,
// whose helpers ($, el, post, capitalise, showNotice, when) it uses.
// Everything from the server is inserted as text.
'use strict';

(() => {
  // How many are kept of each kind, by the names of the choices in the
  // share's dialog; other numbers, set with the paritas command, are shown
  // and kept as they are.
  const KINDS = ['hourly', 'daily', 'weekly', 'monthly'];
  const CHOICES = [
    ['', 'Off', [0, 0, 0, 0]],
    ['days', 'Every day, for a week', [0, 7, 0, 0]],
    ['month', 'Every hour for a day, every day for a week, every week for a month', [24, 7, 4, 0]],
    ['year', 'The same, and every month for a year', [24, 7, 4, 12]],
  ];
  const numbers = (keep) => KINDS.map((k) => (keep && keep[k]) || 0);
  const words = (keep) => KINDS.map((k, i) => [k, numbers(keep)[i]]).filter(([, n]) => n).map(([k, n]) => `${n} ${k}`).join(', ');

  function fill(keep) {
    const select = $('share-snapshots');
    const now = numbers(keep);
    select.replaceChildren(...CHOICES.map(([value, label]) => el('option', { value }, label)));
    const found = CHOICES.find(([, , n]) => n.every((v, i) => v === now[i]));
    if (!found) select.append(el('option', { value: now.join() }, `Keep ${words(keep)}`));
    select.value = found ? found[0] : now.join();
  }

  function chosen() {
    const value = $('share-snapshots').value;
    const found = CHOICES.find(([v]) => v === value);
    const n = found ? found[2] : value.split(',').map(Number);
    return Object.fromEntries(KINDS.map((k, i) => [k, n[i]]));
  }

  let share = null;
  let timer = null;
  let drawn = '';

  async function load() {
    const name = share;
    let body = {};
    try {
      const response = await fetch(`/api/share/snapshots?share=${encodeURIComponent(name)}`, { cache: 'no-store' });
      body = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(body.error || 'They could not be read.');
    } catch (e) {
      if (share === name) $('snapshots-error').textContent = capitalise(e.message);
      return;
    }
    if (share === name) draw(body.snapshots);
  }

  async function act(button, body) {
    button.disabled = true;
    const [ok, res] = await post('/api/share/snapshots', { share, ...body });
    button.disabled = false;
    $('snapshots-error').textContent = ok ? '' : capitalise(res.error || 'That did not work.');
    drawn = '';
    load();
    return ok;
  }

  function draw(s) {
    const key = JSON.stringify(s);
    if (key === drawn) return;
    drawn = key;
    const list = s.snapshots || [];
    $('snapshots-take').disabled = Boolean(s.taking);
    $('snapshots-take').textContent = s.taking ? 'Being Taken…' : 'Take One Now';
    if (s.problem) $('snapshots-error').textContent = `Not taken: ${s.problem}.`;
    $('snapshots-none').hidden = list.length > 0;
    $('snapshots-table').hidden = !list.length;
    $('snapshots-rows').replaceChildren(
      ...list.map((one) => {
        const at = when(one.time);
        const folder = one.path.split('/').pop();
        const open = el('a', { className: 'button small', href: `#/files/${encodeURIComponent(`snapshots/${share}`)}/${encodeURIComponent(folder)}` }, 'Open');
        open.setAttribute('aria-label', `Open the snapshot of ${at}`);
        open.addEventListener('click', () => $('snapshots-dialog').close());
        const remove = el('button', { type: 'button', className: 'button small' }, 'Remove');
        remove.setAttribute('aria-label', `Remove the snapshot of ${at}`);
        remove.addEventListener('click', () => {
          if (window.confirm(`Remove the snapshot of ${at}? What only it still has is gone for good.`)) act(remove, { action: 'remove', time: one.time });
        });
        return el('tr', {}, el('th', { scope: 'row' }, at), el('td', { className: 'wrap' }, one.label || el('span', { className: 'muted' }, 'Automatic')), el('td', { className: 'actions' }, open, remove));
      }),
    );
  }

  function show(name) {
    share = name;
    drawn = '';
    $('snapshots-title').textContent = `Snapshots of ${name}`;
    $('snapshots-error').textContent = '';
    $('snapshots-label').value = '';
    $('snapshots-rows').replaceChildren();
    $('snapshots-none').hidden = $('snapshots-table').hidden = true;
    $('snapshots-dialog').showModal();
    load();
    clearInterval(timer);
    timer = setInterval(load, 2000);
  }

  $('snapshots-dialog').addEventListener('close', () => {
    clearInterval(timer);
    share = null;
  });
  $('snapshots-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    if (await act($('snapshots-take'), { action: 'take', label: $('snapshots-label').value.trim() })) $('snapshots-label').value = '';
  });

  window.paritasSnapshots = { fill, chosen, words, show };
})();

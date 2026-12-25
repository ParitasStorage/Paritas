// Storage › Settings, File Checksums: finding silent damage. Loaded
// after app.js, whose helpers ($, el, human, when, capitalise, post,
// session, route, showNotice) it uses. Everything from the server is
// inserted as text.
'use strict';

(() => {
  let info = null;
  let timer = null;
  let drawn = '';

  async function load() {
    try {
      const response = await fetch('/api/checksums', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      if (response.ok) info = body.checksums;
    } catch {
      // The status poll reports a lost connection.
    }
  }

  async function refresh() {
    if (!session.logged_in || route !== 'storage/settings') return;
    await load();
    if (!info || !session.logged_in || route !== 'storage/settings') return;
    $('sums-panel').hidden = false;
    draw();
  }

  async function act(button, body) {
    button.disabled = true;
    const [ok, res] = await post('/api/checksums', body);
    button.disabled = false;
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? res.done : res.error || 'That did not work.'));
    drawn = '';
    refresh();
  }

  function button(label, action, cls = 'secondary', ask = null) {
    const b = el('button', { type: 'button', className: `button ${cls}` }, label);
    b.dataset.sums = action;
    b.addEventListener('click', () => {
      if (!ask || window.confirm(ask)) act(b, { action });
    });
    return b;
  }

  const HOW = { changed: 'Its contents changed', unsteady: 'It reads differently each time', unreadable: 'It cannot be read' };
  const count = (n) => n.toLocaleString();

  function draw() {
    const members = ((lastStatus && lastStatus.status) || {}).members || [];
    const parity = members.some((m) => m.name.startsWith('parity'));
    const key = JSON.stringify([info, parity]);
    if (key === drawn) return;
    drawn = key;
    const run = info.running;
    $('sums-actions').replaceChildren(
      ...(run
        ? [run.paused ? button('Resume', 'resume', 'primary') : button('Pause', 'pause'), button('Cancel', 'cancel', 'danger-outline', 'Cancel comparing the files? The next time goes on from there.')]
        : [button('Compare Now', 'start')]),
    );
    $('sums-progress').hidden = !run;
    if (run) {
      const total = Math.max(run.total, run.bytes, 1);
      const pct = Math.min(100, (100 * run.bytes) / total);
      const bar = el('progress', { max: 100, value: pct });
      bar.setAttribute('aria-label', 'Comparing the files, progress');
      const how = run.paused ? 'Paused' : run.waiting ? `Waiting: ${run.waiting}` : run.disk === undefined || run.disk === null ? 'Starting' : `Reading disk ${run.disk + 1}`;
      $('sums-progress').replaceChildren(
        el('div', { className: 'bar' }, bar, el('span', {}, `${pct.toFixed(1)}% of about ${human(total)}`)),
        el('p', { className: 'note' }, `${how}.`),
      );
    }
    const damaged = info.damaged || [];
    $('sums-damaged').hidden = !damaged.length;
    $('sums-how').textContent = parity
      ? 'Repair them from parity, or put them back from a backup.'
      : 'Put them back from a backup: there is no parity disk to repair them from.';
    $('sums-files').replaceChildren(
      ...damaged.map((d) => {
        const accept = el('button', { type: 'button', className: 'button small ghost' }, 'It Is Right');
        accept.title = 'Take the file as it is now';
        accept.setAttribute('aria-label', `${d.path} is right as it is`);
        accept.addEventListener('click', () => {
          if (window.confirm(`Take ${d.path} as it is now? Only if you opened it and it is right: it is not reported again.`)) act(accept, { action: 'accept', path: d.path });
        });
        const mend = el('button', { type: 'button', className: 'button small' }, 'Repair from Parity');
        mend.title = 'Make it anew from parity and the other disks. It is written only if that gives its old contents back.';
        mend.setAttribute('aria-label', `Repair ${d.path} from parity`);
        mend.addEventListener('click', () => act(mend, { action: 'mend', path: d.path }));
        const how = d.mending ? 'Being repaired from parity…' : `${HOW[d.wrong] || d.wrong} · found ${when(d.found)}`;
        return el(
          'li',
          {},
          el('span', { className: 'mono' }, d.path),
          el('span', { className: 'muted' }, how),
          d.mending || !parity ? null : mend,
          d.wrong === 'changed' && !d.mending ? accept : null,
          d.not_mended ? el('span', { className: 'crit-text' }, `Not repaired: ${d.not_mended}.`) : null,
        );
      }),
      ...(info.more_damaged ? [el('li', { className: 'muted' }, 'And more.')] : []),
    );
    const l = info.last;
    $('sums-last').textContent = l
      ? `Last compared ${when(l.at)}: ${count(l.counts.same)} files as they were, ${count(l.counts.new)} new or changed${l.counts.skipped ? `, ${count(l.counts.skipped)} in use and left out` : ''}.${info.next_due ? ` The next time is around ${when(info.next_due)}.` : ''}`
      : `Never compared yet.${info.next_due ? ` The first time is around ${when(info.next_due)}.` : ''}`;
    const every = $('sums-every');
    if (document.activeElement !== every) {
      const days = String(info.every_days || 0);
      if (![...every.options].some((o) => o.value === days)) every.append(el('option', { value: days }, `Every ${days} days`));
      every.value = days;
    }
  }

  $('sums-every').addEventListener('change', () => act($('sums-every'), { action: 'schedule', every_days: Number($('sums-every').value) }));

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'storage/settings' || !session.logged_in) return;
    refresh();
    timer = setInterval(() => {
      if (route === 'storage/settings' && session.logged_in) refresh();
      else {
        clearInterval(timer);
        timer = null;
      }
    }, 3000);
  }

  function clear() {
    info = null;
    drawn = '';
    $('sums-panel').hidden = true;
    $('sums-files').replaceChildren();
  }

  window.paritasSums = { show, clear };
})();

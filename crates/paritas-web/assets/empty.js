// A data disk's page › Empty This Disk: the plan of moving its files to the
// other disks, its progress, and what was left. Drawn from the status (its
// `emptying`), so it follows as the status is polled. Loaded after app.js,
// whose helpers ($, el, human, capitalise, post, session, route, routeArg,
// lastStatus, showNotice, cliName, diskHref, refresh) it uses. Everything
// from the server is inserted as text.
'use strict';

(() => {
  let lastKey = '';

  const status = () => disksNow();
  // An array without a parity disk.
  const alone = () => Boolean(status()) && !status().members.some((m) => m.name.startsWith('parity'));
  const files = (n) => `${n.toLocaleString()} ${n === 1 ? 'file' : 'files'}`;
  const isPage = (name) => route === 'disk' && routeArg && cliName(name).toLowerCase() === cliName(decodeURIComponent(routeArg)).toLowerCase();

  async function act(body, button) {
    if (button) button.disabled = true;
    const [ok, said] = await post('/api/empty', body);
    if (button) button.disabled = false;
    // A plan being made shows itself.
    if (!ok || body.action !== 'plan') showNotice(ok ? 'ok' : 'crit', capitalise(ok ? said.done : said.error || 'That did not work.'));
    await refresh();
  }

  function button(text, kind, body) {
    const b = el('button', { type: 'button', className: `button ${kind}`.trim() }, text);
    b.addEventListener('click', () => act(body, b));
    return b;
  }

  // Out of the array for good, once it holds nothing.
  let leaving = null;
  function takeOut(name, missing) {
    const b = el('button', { type: 'button', className: 'button danger-outline', id: 'take-out' }, 'Take It Out of the Array…');
    b.addEventListener('click', () => {
      leaving = name;
      $('take-out-title').textContent = `Take ${capitalise(name)} Out`;
      $('take-out-note').hidden = alone();
      $('take-out-text').textContent = missing && alone()
        ? `${capitalise(name)} is missing. The array goes on without it and without its files, which stay on the disk: another Linux computer can read them, this server cannot. If it still works, put it back instead.`
        : missing
        ? `${capitalise(name)} is missing. The array goes on without it, whole again, and with the space it gave gone.`
        : `${capitalise(name)} leaves the array, and the space it gave with it. Then it can be pulled out, or used for something else.`;
      $('take-out-error').textContent = '';
      $('take-out-submit').disabled = false;
      $('take-out-dialog').showModal();
    });
    return b;
  }

  $('take-out-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    $('take-out-submit').disabled = true;
    const [ok, said] = await post('/api/take-out', { disk: cliName(leaving) });
    $('take-out-submit').disabled = false;
    if (!ok) {
      $('take-out-error').textContent = capitalise(said.error || 'The disk was not taken out.');
      return;
    }
    $('take-out-dialog').close();
    showNotice('ok', capitalise(said.done));
    location.hash = '#/storage';
    await refresh();
  });

  function list(items, more) {
    const ul = el('ul', { className: 'plain-list' }, ...items.map((i) => el('li', {}, i)));
    if (more > 0) ul.append(el('li', { className: 'muted' }, `and ${more.toLocaleString()} more`));
    return ul;
  }

  // The form: where the files may go, and how a disk is chosen.
  function form(s, name) {
    const others = s.devices.filter((d) => d.name !== name && d.mount_point && !d.emulated);
    const boxes = others.map((d) => {
      const box = el('input', { type: 'checkbox', value: cliName(d.name) });
      box.checked = true;
      const free = d.space ? ` · ${human(d.space.free)} free` : '';
      return [box, el('label', { className: 'confirm' }, box, el('span', {}, `${capitalise(d.name)}${free}`))];
    });
    const order = el(
      'select',
      { id: 'empty-order' },
      el('option', { value: '' }, 'As each share places new files'),
      el('option', { value: 'most-free' }, 'The disk with the most free space'),
      el('option', { value: 'fill-up' }, 'Fill the disks in order'),
    );
    const plan = el('button', { type: 'button', className: 'button primary', id: 'empty-plan' }, 'See the Plan');
    const chosen = () => boxes.filter(([b]) => b.checked).map(([b]) => b.value);
    const check = () => {
      plan.disabled = !chosen().length;
    };
    boxes.forEach(([b]) => b.addEventListener('change', check));
    check();
    plan.addEventListener('click', () => {
      const to = chosen();
      const body = { action: 'plan', disk: cliName(name), to: to.length === boxes.length ? [] : to };
      if (order.value) body.order = order.value;
      act(body, plan);
    });
    return [
      el(
        'p',
        {},
        'Moves every share’s files from this disk to the others, to take the disk out of use or use it for something else. You see what would go where before anything moves.',
      ),
      others.length
        ? el(
            'div',
            { className: 'field-grid empty-form' },
            el('span', { className: 'field-label' }, 'Files may go to'),
            el('div', { id: 'empty-to' }, ...boxes.map(([, label]) => label)),
            el('label', { htmlFor: 'empty-order' }, 'Each file goes to'),
            order,
          )
        : el('p', { className: 'callout warn' }, 'There is no other mounted data disk to move the files to.'),
      el('div', { className: 'panel-actions' }, plan),
    ];
  }

  function planned(e) {
    const p = e.plan;
    const out = [];
    if (p.problems.length) {
      out.push(el('div', { className: 'callout warn' }, el('p', {}, `${capitalise(e.disk)} cannot be emptied yet:`), list(p.problems.map(capitalise), 0)));
    } else if (!p.files) {
      out.push(el('p', {}, 'No share has files on this disk: there is nothing to move.'));
    } else {
      out.push(el('p', {}, `${files(p.files)}, ${human(p.bytes)}, would be moved:`));
    }
    if (p.files) {
      const rows = p.shares.map((s) =>
        el(
          'tr',
          {},
          el('th', { scope: 'row' }, s.share),
          el('td', { className: 'num' }, s.files.toLocaleString()),
          el('td', { className: 'num' }, human(s.bytes)),
          el(
            'td',
            { className: 'wrap' },
            Object.entries(s.to)
              .map(([disk, bytes]) => `${capitalise(disk)} (${human(bytes)})`)
              .join(', ') || '—',
          ),
        ),
      );
      const head = el('tr', {}, el('th', { scope: 'col' }, 'Share'), el('th', { scope: 'col', className: 'num' }, 'Files'), el('th', { scope: 'col', className: 'num' }, 'Size'), el('th', { scope: 'col' }, 'Goes to'));
      out.push(el('div', { className: 'table-wrap' }, el('table', {}, el('thead', {}, head), el('tbody', {}, ...rows))));
    }
    if (p.stays.length) {
      out.push(el('p', { className: 'note' }, 'Outside the shares, and left on the disk: ', p.stays.join(', '), '.'));
    }
    out.push(
      el(
        'p',
        { className: 'note' },
        `Each copy is read back and compared before the original is deleted${alone() ? '' : ', and parity protects the files throughout'}. The shares can be used meanwhile, but put no new files on this disk. It goes on by itself after a restart.`,
      ),
    );
    const go = button(`Empty ${capitalise(e.disk)}`, 'primary', { action: 'start' });
    go.id = 'empty-start';
    go.disabled = p.problems.length > 0;
    out.push(el('div', { className: 'panel-actions' }, go, button('Cancel', 'secondary', { action: 'stop' })));
    return out;
  }

  function moving(e) {
    const total = Math.max(e.plan.bytes, e.bytes);
    const pct = total ? Math.min(100, (100 * e.bytes) / total) : 0;
    const bar = el('progress', { max: 100, value: pct });
    bar.setAttribute('aria-label', 'Files moved');
    return [
      el('div', { className: 'bar' }, bar, el('span', {}, `${human(e.bytes)} of ${human(total)} (${files(e.files)})`)),
      e.waiting
        ? el('p', {}, el('span', { className: 'badge busy' }, 'Waiting'), ` ${capitalise(e.waiting)}.`)
        : el('p', { className: 'note wrap' }, e.current ? `Moving ${e.current}` : 'Looking for files…'),
      e.left_count ? el('p', { className: 'note' }, `${files(e.left_count)} left where ${e.left_count === 1 ? 'it is' : 'they are'} so far.`) : null,
      el('div', { className: 'panel-actions' }, button('Stop', 'secondary', { action: 'stop' })),
      el('p', { className: 'note' }, 'If you stop, the files moved stay where they are now, and this disk takes new files again.'),
    ];
  }

  function left(e) {
    return [
      el(
        'div',
        { className: 'callout warn' },
        el('p', {}, `${files(e.files)} (${human(e.bytes)}) moved, ${files(e.left_count)} left on this disk:`),
        list(e.left, e.left_count - e.left.length),
      ),
      el('p', { className: 'note' }, 'Close what uses them, then try again. This disk gets no new files until you use it again.'),
      el('div', { className: 'panel-actions' }, button('Try Again', 'primary', { action: 'start' }), button('Use This Disk Again', 'secondary', { action: 'stop' })),
    ];
  }

  function empty(e, device) {
    return [
      el('p', {}, el('span', { className: 'badge ok' }, 'Empty'), ` ${files(e.files)} (${human(e.bytes)}) moved to the other disks. This disk gets no new files.`),
      e.plan.stays.length ? el('p', { className: 'note' }, 'Outside the shares, and still on it: ', e.plan.stays.join(', '), '.') : null,
      el('div', { className: 'panel-actions' }, takeOut(e.disk, device.emulated), button('Use This Disk Again', 'secondary', { action: 'stop' })),
    ];
  }

  function render(force) {
    const s = status();
    const panel = $('empty-panel');
    if (route !== 'disk') {
      lastKey = '';
      return;
    }
    const device = s ? s.devices.find((d) => isPage(d.name)) : null;
    panel.hidden = !device || !session.logged_in;
    if (panel.hidden) return;
    const e = s.emptying || null;
    const here = e && e.disk === device.name;
    // The form is drawn once, so that what is chosen in it stays.
    const key = JSON.stringify(here ? e : [device.name, device.mount_point, device.emulated, e && e.disk, e && e.phase, s.devices.map((d) => [d.name, d.mount_point])]);
    if (key === lastKey && !force) return;
    lastKey = key;
    let parts;
    if (!device.mount_point && !device.filesystem) parts = [el('p', {}, 'This disk has no filesystem, so there are no files to move.'), el('div', { className: 'panel-actions' }, takeOut(device.name, device.emulated))];
    else if (device.emulated && alone()) {
      parts = [
        el('p', {}, 'This disk is missing, and its files are away with it, as there is no parity disk. If it still works, put it back: it is used again as it is. If it is gone for good, replace it, or take it out of the array.'),
        el('div', { className: 'panel-actions' }, takeOut(device.name, true)),
      ];
    } else if (!device.mount_point) parts = [el('p', { className: 'muted' }, 'This disk is not mounted, so its files cannot be moved.')];
    else if (here && e.phase === 'planning') parts = [el('p', {}, 'Counting the files on this disk…'), el('div', { className: 'panel-actions' }, button('Cancel', 'secondary', { action: 'stop' }))];
    else if (here && e.phase === 'planned') parts = planned(e);
    else if (here && e.phase === 'moving') parts = moving(e);
    else if (here && e.phase === 'left') parts = left(e);
    else if (here) parts = empty(e, device);
    else if (e && e.phase !== 'planning' && e.phase !== 'planned') {
      const link = e.share ? el('a', { href: '#/shares' }, `The share ${e.share}`) : el('a', { href: diskHref(e.disk) }, capitalise(e.disk));
      parts = [el('p', {}, link, e.share ? ' is being moved into its array: one thing at a time.' : e.phase === 'moving' ? ' is being emptied: one disk at a time.' : ' was emptied and gets no new files. Use it again before emptying another.')];
    } else parts = form(s, device.name);
    $('empty-body').replaceChildren(...parts.filter(Boolean));
  }

  // What the Array page says of a disk being emptied.
  function tag(name) {
    const s = status();
    const e = s && s.emptying;
    if (!e || e.disk !== name || e.phase === 'planning' || e.phase === 'planned') return null;
    return el('span', { className: 'tag' }, { moving: 'emptying', left: 'not all moved', empty: 'emptied' }[e.phase]);
  }

  window.paritasEmpty = { render, tag };
})();

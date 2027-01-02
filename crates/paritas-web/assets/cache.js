// Storage › Array › Cache: the cache disk, what waits on it for the mover, the
// mover, its settings, and making or removing the cache. Drawn from the
// status (its `cache`), so it follows the mover as the status is polled.
// Loaded after app.js, whose helpers ($, el, human, capitalise, post,
// session, route, lastStatus, lastShares, setMark, setStepResult, ago,
// when) it uses. Everything from the server is inserted as text.
'use strict';

(() => {
  let lastKey = '';
  // The settings form as drawn, and whether it was changed since: redrawn
  // only when it was not.
  let settingsKey = '';
  let settingsTouched = false;
  let disks = [];

  const MODES = { yes: 'to the cache first', only: 'kept on the cache', prefer: 'prefers the cache' };

  function summary(run) {
    let s = `${run.files} ${run.files === 1 ? 'file' : 'files'} moved (${human(run.bytes)})`;
    if (run.skipped_count) s += `, ${run.skipped_count} left where ${run.skipped_count === 1 ? 'it was' : 'they were'}`;
    if (run.cancelled) s += ', stopped before the end';
    return s;
  }

  // The two disks of a mirror, and what is being done about them.
  function drawMirror(cache) {
    const m = cache.mirror;
    $('cache-halves').hidden = $('cache-halves-label').hidden = !m;
    if (!m) return;
    const line = (h) => {
      const words = h.whole ? ['ok', 'Has everything'] : m.working ? ['busy', 'Being filled'] : ['crit', h.disk ? 'Not in use' : 'Gone'];
      return el(
        'div',
        {},
        el('span', { className: 'mono' }, h.disk || 'The other disk'),
        ' ',
        el('span', { className: `badge ${words[0]}` }, words[1]),
        h.errors ? el('span', { className: 'warn-text' }, ` ${plural(h.errors, 'error', 'errors')}`) : null,
      );
    };
    $('cache-halves').replaceChildren(
      ...m.halves.map(line),
      ...(m.working ? [el('div', { className: 'muted' }, capitalise(m.working))] : []),
      ...(m.problem ? [el('div', { className: 'crit-text' }, `Not mirrored: ${m.problem}`)] : []),
    );
  }

  function marks(cache) {
    if (!cache) setMark('cache', '', '');
    else if (cache.mirror && !cache.mirror.working && !cache.mirror.halves.every((h) => h.whole)) setMark('cache', '!', 'crit');
    else if (cache.error && cache.error !== 'not mounted yet') setMark('cache', '!', 'crit');
    else if (cache.mover.running) setMark('cache', '…', 'busy');
    else setMark('cache', '', '');
  }

  function render(force) {
    const body = lastStatus;
    const s = body && body.running ? body.status : null;
    const cache = s ? s.cache || null : null;
    marks(cache);
    if (route !== 'storage/cache') return;
    const shares = lastShares.filter((sh) => sh.config.cache && sh.config.cache !== 'no');
    const key = JSON.stringify([Boolean(s), cache, session.logged_in, shares.map((sh) => [sh.config.name, sh.config.cache])]);
    if (key === lastKey && !force) return;
    lastKey = key;
    $('cache-stopped').hidden = Boolean(s);
    $('cache-none').hidden = !s || Boolean(cache);
    $('cache-none-login').hidden = session.logged_in;
    $('cache-none-actions').hidden = !session.logged_in;
    for (const id of ['cache-panel', 'cache-mover-panel']) $(id).hidden = !cache;
    $('cache-settings').hidden = !cache || !session.logged_in;
    if (!cache) return;

    const c = cache.config || {};
    const disk = cache.device ? (cache.disk && cache.disk !== cache.device ? `${cache.device} on ${cache.disk}` : cache.device) : '—';
    const diskCell = $('cache-disk');
    diskCell.replaceChildren(el('span', { className: 'mono' }, disk), ` · ${c.filesystem || ''}`);
    if (cache.health && cache.health.model) diskCell.append(` · ${cache.health.model}`);
    if (cache.health && cache.health.state !== 'ok' && cache.health.state !== 'standby') {
      diskCell.append(' ', el('span', { className: cache.health.state === 'failing' ? 'badge crit' : 'badge warn' }, capitalise(cache.health.state)));
    }
    const space = $('cache-space');
    if (cache.space && cache.mount_point) {
      const { bytes, used, free } = cache.space;
      const pct = bytes ? Math.min(100, (100 * used) / bytes) : 0;
      const bar = el('progress', { max: 100, value: pct, className: free < (c.min_free || 0) ? 'usage full' : 'usage' });
      bar.setAttribute('aria-label', 'Cache space used');
      space.replaceChildren(
        el('div', {}, el('span', { className: 'mono' }, cache.mount_point)),
        el('div', { className: 'bar' }, bar, el('span', {}, `${human(free)} free of ${human(bytes)}; ${human(c.min_free || 0)} kept free`)),
      );
    } else {
      space.replaceChildren(el('span', { className: 'crit-text' }, capitalise(cache.error || 'not mounted')));
    }
    $('cache-waiting').textContent = cache.unprotected_bytes
      ? `${human(cache.unprotected_bytes)} waits for the mover: on the cache alone until it is moved to the array.`
      : 'Nothing: the files of shares moved to the array are all there.';
    $('cache-shares').textContent = shares.length
      ? shares.map((sh) => `${sh.config.name} (${MODES[sh.config.cache] || sh.config.cache})`).join(', ')
      : 'None yet: set a share to use it in its settings on the Shares page.';

    drawMirror(cache);
    const trim = cache.trimmed;
    $('cache-trim').hidden = $('cache-trim-label').hidden = !trim;
    if (trim) {
      $('cache-trim').textContent = trim.error
        ? `The disk could not be told ${ago(trim.at)}: ${trim.error}`
        : `The disk was told ${ago(trim.at)}, as it is once a week, which keeps an SSD fast.`;
      $('cache-trim').title = when(trim.at);
    }

    const actions = $('cache-actions');
    actions.replaceChildren();
    if (session.logged_in) {
      const remove = el('button', { type: 'button', className: 'button small secondary', disabled: Boolean(cache.mover.running) }, 'Stop using it…');
      remove.addEventListener('click', openRemove);
      if (c.filesystem === 'btrfs') {
        const m = cache.mirror;
        const whole = m && m.halves.every((h) => h.whole);
        const button = el('button', { type: 'button', className: 'button small secondary', disabled: Boolean(m && m.working) }, whole ? 'Replace a disk…' : 'Mirror it…');
        button.addEventListener('click', () => openMirror(cache));
        actions.append(button, ' ');
      }
      actions.append(remove);
    }

    const run = cache.mover.running;
    const last = cache.mover.last;
    const schedule = c.mover_at ? `Runs every day at ${c.mover_at}.` : 'Runs only when asked.';
    const now = $('cache-mover-now');
    if (run) {
      now.replaceChildren(
        el('span', { className: 'badge busy' }, 'Moving'),
        ` ${summary(run)} so far${run.current ? `, now ${run.current}` : ''}. `,
        el('span', { className: 'muted' }, `Started ${ago(run.started)}.`),
      );
    } else if (last) {
      now.replaceChildren(
        `${schedule} Last run ${ago(last.finished || last.started)} (${last.why === 'schedule' ? 'on schedule' : 'asked'}): ${summary(last)}.`,
      );
      now.title = when(last.finished || last.started);
    } else {
      now.replaceChildren(`${schedule} It has not run since the server started.`);
    }
    const shown = run || last;
    $('cache-mover-left').replaceChildren(
      ...(shown ? shown.skipped : []).map((what) => el('li', {}, `Left: ${what}`)),
    );
    const moverActions = $('cache-mover-actions');
    moverActions.replaceChildren();
    if (session.logged_in) {
      const button = el('button', { type: 'button', className: run ? 'button small secondary' : 'button small' }, run ? 'Stop' : 'Move now');
      button.addEventListener('click', () => mover(button, run ? 'stop' : 'start'));
      moverActions.append(button);
    }

    const formKey = JSON.stringify([c.mover_at, c.min_free]);
    if (formKey !== settingsKey && !settingsTouched) {
      settingsKey = formKey;
      $('cache-mover-when').value = c.mover_at ? 'daily' : 'off';
      $('cache-mover-at').value = c.mover_at || '03:40';
      $('cache-mover-at').disabled = !c.mover_at;
      $('cache-min-free').value = String(Math.round(((c.min_free || 0) / 2 ** 30) * 100) / 100);
    }
  }

  async function mover(button, action) {
    button.disabled = true;
    const [ok, body] = await post('/api/cache/mover', { action });
    setStepResult('cache-result', ok ? 'ok' : 'crit', capitalise(ok ? body.done : body.error || 'The mover did not answer.'));
    if (typeof refresh === 'function') refresh();
  }

  async function save(event) {
    event.preventDefault();
    const error = $('cache-settings-error');
    const gib = Number($('cache-min-free').value);
    if (!Number.isFinite(gib) || gib < 0) {
      error.textContent = 'Give the space to keep free in GiB, such as 20.';
      error.hidden = false;
      return;
    }
    const daily = $('cache-mover-when').value === 'daily';
    const at = $('cache-mover-at').value;
    if (daily && !/^\d{2}:\d{2}$/.test(at)) {
      error.textContent = 'Give the time the mover runs, such as 03:40.';
      error.hidden = false;
      return;
    }
    $('cache-save').disabled = true;
    const [ok, body] = await post('/api/cache/settings', { min_free: Math.round(gib * 2 ** 30), mover_at: daily ? at : 'off' });
    $('cache-save').disabled = false;
    if (!ok) {
      error.textContent = capitalise(body.error || 'The settings were not saved.');
      error.hidden = false;
      return;
    }
    error.hidden = true;
    settingsTouched = false;
    settingsKey = '';
    setStepResult('cache-result', 'ok', capitalise(body.done));
    if (typeof refresh === 'function') refresh();
  }

  // The disks a cache can be made on: unassigned, readable, not in use.
  function usable(d) {
    return d.contents && ['blank', 'data', 'other_array'].includes(d.contents.kind);
  }

  function pickChanged() {
    const d = disks.find((x) => x.path === $('cache-pick').value);
    const dirty = d && d.contents.kind !== 'blank';
    // Another one, for a mirror, if there is one.
    const was = $('cache-mirror').value;
    const others = disks.filter((x) => x !== d);
    $('cache-mirror').replaceChildren(el('option', { value: '' }, 'No: one disk only'), ...others.map(diskOption));
    $('cache-mirror').value = others.some((x) => x.path === was) ? was : '';
    mirrorChanged();
  }

  function mirrorChanged() {
    const chosen = [$('cache-pick').value, $('cache-mirror').value].map((p) => disks.find((x) => x.path === p)).filter(Boolean);
    const dirty = chosen.filter((d) => d.contents.kind !== 'blank');
    const mirrored = Boolean($('cache-mirror').value);
    $('cache-fs').disabled = mirrored;
    if (mirrored) $('cache-fs').value = 'btrfs';
    $('cache-erase').checked = false;
    $('cache-erase-label').hidden = !dirty.length;
    $('cache-erase-text').textContent = dirty.length
      ? `${dirty.map((d) => `${d.path}${d.contents.kind === 'other_array' ? ' (of another array)' : ''}`).join(' and ')} ${dirty.length > 1 ? 'are' : 'is'} not blank. Erase ${dirty.length > 1 ? 'them' : 'it'}: everything there is lost.`
      : '';
    $('cache-submit').disabled = !chosen.length || dirty.length > 0;
  }

  const diskOption = (d) => el('option', { value: d.path }, `${diskWords(d)}${d.contents.kind === 'blank' ? '' : ' · not blank'}`);

  // The disks a cache can be on, the solid-state ones first: it is meant to
  // be fast.
  async function listDisks() {
    const response = await fetch('/api/disks', { cache: 'no-store' });
    const body = await response.json();
    if (!response.ok) throw new Error(body.error || 'Cannot list the disks.');
    const found = body.disks.filter(usable);
    found.sort((a, b) => Number(a.health?.rotational !== false) - Number(b.health?.rotational !== false) || (a.transport === 'nvme' ? -1 : 0));
    return found;
  }

  async function openMirror(cache) {
    const m = cache.mirror;
    const whole = m && m.halves.every((h) => h.whole);
    $('cache-mirror-title').textContent = whole ? 'Replace a Disk of the Cache' : 'Mirror the Cache';
    $('cache-mirror-submit').textContent = whole ? 'Replace' : 'Mirror';
    $('cache-mirror-error').textContent = '';
    $('cache-mirror-instead-row').hidden = !whole;
    $('cache-mirror-instead').replaceChildren(...(whole ? m.halves.map((h) => el('option', { value: h.disk }, h.disk)) : []));
    $('cache-mirror-disk').replaceChildren();
    $('cache-mirror-submit').disabled = true;
    $('cache-mirror-dialog').showModal();
    try {
      disks = await listDisks();
    } catch (e) {
      disks = [];
      $('cache-mirror-error').textContent = capitalise(e.message || 'Cannot list the disks.');
    }
    $('cache-mirror-disk').replaceChildren(...disks.map(diskOption));
    $('cache-mirror-none').hidden = disks.length > 0;
    mirrorPicked();
  }

  function mirrorPicked() {
    const d = disks.find((x) => x.path === $('cache-mirror-disk').value);
    const dirty = Boolean(d) && d.contents.kind !== 'blank';
    $('cache-mirror-erase').checked = false;
    $('cache-mirror-erase-label').hidden = !dirty;
    $('cache-mirror-submit').disabled = !d || dirty;
  }

  async function mirrorOn(event) {
    event.preventDefault();
    $('cache-mirror-submit').disabled = true;
    const instead = $('cache-mirror-instead-row').hidden ? null : $('cache-mirror-instead').value;
    const [ok, body] = await post('/api/cache/mirror', {
      disk: $('cache-mirror-disk').value,
      erase: $('cache-mirror-erase').checked,
      ...(instead ? { instead } : {}),
    });
    if (!ok) {
      $('cache-mirror-error').textContent = capitalise(body.error || 'The cache was not mirrored.');
      $('cache-mirror-submit').disabled = false;
      return;
    }
    $('cache-mirror-dialog').close();
    setStepResult('cache-result', 'ok', capitalise(body.done));
    if (typeof refresh === 'function') refresh();
  }

  async function openMake() {
    $('cache-error').textContent = '';
    $('cache-pick').replaceChildren();
    $('cache-submit').disabled = true;
    $('cache-dialog').showModal();
    try {
      disks = await listDisks();
    } catch (e) {
      disks = [];
      $('cache-error').textContent = capitalise(e.message || 'Cannot list the disks.');
    }
    $('cache-pick').replaceChildren(...disks.map(diskOption));
    $('cache-pick-none').hidden = disks.length > 0;
    $('cache-pick').hidden = !disks.length;
    if (window.paritasEncryption) window.paritasEncryption.offer('cache', true);
    pickChanged();
  }

  async function make(event) {
    event.preventDefault();
    const disk = $('cache-pick').value;
    if (!disk) return;
    $('cache-submit').disabled = true;
    $('cache-submit').textContent = 'Making…';
    const [ok, body] = await post('/api/cache', {
      disk,
      filesystem: $('cache-fs').value,
      erase: $('cache-erase').checked,
      ...($('cache-mirror').value ? { mirror: $('cache-mirror').value } : {}),
      ...($('cache-encrypt').checked ? { encrypt: true } : {}),
    });
    $('cache-submit').textContent = 'Make cache';
    if (!ok) {
      $('cache-error').textContent = capitalise(body.error || 'The cache was not made.');
      $('cache-submit').disabled = false;
      return;
    }
    $('cache-dialog').close();
    setStepResult('cache-result', 'ok', capitalise(body.done));
    if (typeof refresh === 'function') refresh();
  }

  function openRemove() {
    $('cache-remove-error').textContent = '';
    $('cache-force').checked = false;
    $('cache-force-label').hidden = true;
    $('cache-remove-submit').disabled = false;
    $('cache-remove-dialog').showModal();
  }

  async function remove(event) {
    event.preventDefault();
    $('cache-remove-submit').disabled = true;
    const [ok, body] = await post('/api/cache/remove', { force: $('cache-force').checked });
    if (!ok) {
      $('cache-remove-error').textContent = capitalise(body.error || 'The cache was not removed.');
      // Refused for the shares' files on it: it may be forced.
      if (/holds files/.test(body.error || '')) {
        $('cache-force-label').hidden = false;
        $('cache-remove-submit').disabled = !$('cache-force').checked;
      } else {
        $('cache-remove-submit').disabled = false;
      }
      return;
    }
    $('cache-remove-dialog').close();
    setStepResult('cache-result', 'ok', capitalise(body.done));
    if (typeof refresh === 'function') refresh();
  }

  $('cache-make').addEventListener('click', openMake);
  $('cache-pick').addEventListener('change', pickChanged);
  $('cache-mirror').addEventListener('change', mirrorChanged);
  $('cache-mirror-disk').addEventListener('change', mirrorPicked);
  $('cache-mirror-erase').addEventListener('change', () => {
    $('cache-mirror-submit').disabled = !$('cache-mirror-erase').checked;
  });
  $('cache-mirror-form').addEventListener('submit', mirrorOn);
  $('cache-erase').addEventListener('change', () => {
    $('cache-submit').disabled = !$('cache-erase').checked;
  });
  $('cache-form').addEventListener('submit', make);
  $('cache-remove-form').addEventListener('submit', remove);
  $('cache-force').addEventListener('change', () => {
    $('cache-remove-submit').disabled = !$('cache-force').checked;
  });
  $('cache-settings').addEventListener('submit', save);
  $('cache-settings').addEventListener('input', () => {
    settingsTouched = true;
  });
  $('cache-mover-when').addEventListener('change', () => {
    $('cache-mover-at').disabled = $('cache-mover-when').value !== 'daily';
  });

  window.paritasCache = { render };
})();

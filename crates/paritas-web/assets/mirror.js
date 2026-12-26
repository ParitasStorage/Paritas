// Tools › Mirror Backup: copies of this server's shares on another Paritas
// server, encrypted here, and the copies of others that are kept here. Loaded
// after app.js, whose helpers ($, el, post, capitalise, human, when, session,
// route, showNotice) it uses. Everything from the server is inserted as text.
'use strict';

(() => {
  const DAYS = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
  let info = null;
  let shares = [];
  let timer = null;
  let drawn = '';
  // The receiving settings as they were filled in: what is typed stays.
  let saved = null;

  const button = (words, tone, act) => {
    const b = el('button', { type: 'button', className: `button small ${tone}` }, words);
    b.addEventListener('click', () => act(b));
    return b;
  };
  const badge = (tone, words) => el('span', { className: `badge ${tone}` }, words);
  const fail = (body) => capitalise((body && body.error) || 'That did not work.');

  async function get(url) {
    const response = await fetch(url, { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
    const body = await response.json().catch(() => ({}));
    return response.ok ? body : null;
  }

  async function refresh() {
    if (!session.logged_in || route !== 'mirror') return;
    try {
      const [mirror, there] = await Promise.all([get('/api/mirror'), get('/api/files/roots')]);
      if (mirror) info = mirror;
      if (there) shares = (there.roots || []).filter((r) => r.place.startsWith('share/')).map((r) => r.place.slice(6));
    } catch {
      return; // The status poll reports a lost connection.
    }
    if (!info || !session.logged_in || route !== 'mirror') return;
    $('mirror-page').hidden = false;
    draw();
  }

  // Asks for something, says how it went, and shows what is there now.
  async function act(b, url, body, quiet) {
    if (b) b.disabled = true;
    const [ok, res] = await post(url, body);
    if (b) b.disabled = false;
    if (!quiet || !ok) showNotice(ok ? 'ok' : 'crit', ok ? capitalise(res.done || 'Done') : fail(res));
    drawn = '';
    await refresh();
    return [ok, res];
  }

  const serverOf = (name) => info.sending.servers.find((s) => s.name === name);
  const labelOf = (name) => (serverOf(name) || { label: '?' }).label;

  function draw() {
    const key = JSON.stringify([info, shares, Math.floor(Date.now() / 60000)]);
    if (key === drawn) return;
    drawn = key;
    const s = info.sending || { servers: [], copies: [] };
    $('mirror-unavailable').hidden = !info.unavailable;
    $('mirror-unavailable').textContent = info.unavailable ? capitalise(info.unavailable) : '';
    $('mirror-parts').hidden = Boolean(info.unavailable);
    if (info.unavailable) return;
    drawSending(s);
    drawReceiving(info.receiving);
  }

  // ----- Copies of this server -----

  function drawSending(s) {
    const none = !s.servers.length;
    $('mirror-none').hidden = !none;
    $('mirror-accept').textContent = none ? 'Enter an Invitation…' : 'Add a Server…';
    $('mirror-key-note').hidden = !s.key || s.key_noted;
    $('mirror-key').hidden = !s.key;
    $('mirror-key-missing').hidden = none || s.key;
    $('mirror-enter-old').hidden = !none || (s.key && s.key_noted);
    $('mirror-send').hidden = none || !s.key_noted;
    $('mirror-restore').hidden = none;
    $('mirror-servers').hidden = none;
    $('mirror-servers').replaceChildren(
      ...s.servers.map((x) =>
        el(
          'li',
          {},
          el('strong', {}, x.label),
          ' ',
          el('span', { className: 'muted mono' }, x.addresses[0] || ''),
          ' ',
          button('Forget…', 'danger-outline', (b) => {
            const used = s.copies.filter((c) => c.to === x.name).length;
            const more = used ? ` ${used === 1 ? 'One share' : `${used} shares`} will no longer be sent.` : '';
            if (window.confirm(`Forget ${x.label}?${more} The copies there stay, until they are deleted there.`)) act(b, '/api/mirror/forget', { name: x.name });
          }),
        ),
      ),
    );
    $('mirror-copies-none').hidden = none || s.copies.length > 0;
    $('mirror-copies').replaceChildren(...s.copies.map(copyCard));
  }

  function nextWords(c) {
    if (c.next_in_days === undefined || c.next_in_days === null) return '';
    const day = c.next_in_days === 0 ? 'today' : c.next_in_days === 1 ? 'tomorrow' : `in ${c.next_in_days} days`;
    return `Next ${day} at ${c.at}.`;
  }

  const RESULTS = { done: ['ok', 'Sent'], failed: ['crit', 'Failed'], cancelled: ['off', 'Cancelled'], cut_short: ['busy', 'Will Continue'] };

  function copyCard(c) {
    const last = c.runs[0];
    const good = c.runs.find((r) => r.result === 'done');
    const [tone, word] = c.running ? ['busy', 'Being sent'] : c.paused ? ['off', 'Paused'] : last ? RESULTS[last.result] || ['off', last.result] : ['off', 'Not sent yet'];
    const days = c.days && c.days.length ? c.days.map((d) => DAYS[d]).join(', ') : 'Every day';
    const { share, to } = c;
    const plan = { share, to, days: c.days || [], at: c.at, paused: c.paused, keep: c.keep || {}, ...(c.limit ? { limit: c.limit } : {}) };
    const age = last && last.result !== 'done' ? el('p', { className: 'warn-text' }, good ? `The last good copy is from ${when(good.ended)}.` : 'There is no copy of it there yet.') : null;
    return el(
      'li',
      { className: 'tf-plan' },
      el('div', { className: 'tf-plan-head' }, el('strong', {}, share), badge(tone, word)),
      el('p', {}, `To ${labelOf(to)}. ${days} at ${c.at}${c.limit ? `, at most ${human(c.limit * 1024)} a second` : ''}. ${c.paused ? '' : nextWords(c)}`),
      last ? el('p', { className: 'muted' }, `${when(last.ended)}: ${last.message}`) : null,
      age,
      el(
        'div',
        { className: 'panel-actions' },
        c.running ? null : button('Send Now', 'secondary', (b) => act(b, '/api/mirror/copy/run', { share, to })),
        button('Change…', 'secondary', () => openCopy(plan)),
        button(c.paused ? 'Resume' : 'Pause', 'secondary', (b) => act(b, '/api/mirror/copy', { ...plan, paused: !c.paused })),
        button('Stop Sending…', 'danger-outline', (b) => {
          if (window.confirm(`Stop sending ${share} to ${labelOf(to)}? The copies there stay.`)) act(b, '/api/mirror/copy/forget', { share, to });
        }),
      ),
    );
  }

  // ----- The key -----

  // First it is shown, to be written down; then it has to be typed.
  async function openKey(enter) {
    $('mirror-key-error').textContent = '';
    $('mirror-key-typed').value = '';
    $('mirror-key-shown').hidden = enter;
    $('mirror-key-enter').hidden = !enter;
    $('mirror-key-print').hidden = $('mirror-key-next').hidden = enter;
    $('mirror-key-submit').hidden = !enter;
    $('mirror-key-title').textContent = enter ? 'Type the Key' : 'The Key to the Copies';
    if (!enter) {
      const [ok, body] = await post('/api/mirror/key', {});
      if (!ok) {
        showNotice('crit', fail(body));
        return;
      }
      $('mirror-key-text').textContent = body.key;
    }
    if (!$('mirror-key-dialog').open) $('mirror-key-dialog').showModal();
    if (enter) $('mirror-key-typed').focus();
  }

  $('mirror-key').addEventListener('click', () => openKey(false));
  $('mirror-key-now').addEventListener('click', () => openKey(false));
  $('mirror-enter-old').addEventListener('click', () => openKey(true));
  $('mirror-key-again').addEventListener('click', () => openKey(true));
  $('mirror-key-next').addEventListener('click', () => openKey(true));
  $('mirror-key-print').addEventListener('click', () => {
    document.body.classList.add('print-key');
    window.print();
    document.body.classList.remove('print-key');
  });
  $('mirror-key-dialog').addEventListener('close', () => {
    $('mirror-key-text').textContent = '';
    $('mirror-key-typed').value = '';
  });
  $('mirror-key-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    if ($('mirror-key-enter').hidden) return;
    $('mirror-key-submit').disabled = true;
    const [ok, body] = await post('/api/mirror/enter', { key: $('mirror-key-typed').value });
    $('mirror-key-submit').disabled = false;
    if (!ok) {
      $('mirror-key-error').textContent = fail(body);
      return;
    }
    $('mirror-key-text').textContent = '';
    $('mirror-key-dialog').close();
    showNotice('ok', capitalise(body.done));
    drawn = '';
    refresh();
  });

  // ----- Accepting an invitation -----

  $('mirror-accept').addEventListener('click', () => {
    $('mirror-accept-error').textContent = '';
    $('mirror-accept-text').value = '';
    $('mirror-accept-dialog').showModal();
    $('mirror-accept-text').focus();
  });
  $('mirror-accept-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const b = $('mirror-accept-submit');
    b.disabled = true;
    b.textContent = 'Connecting…';
    const [ok, body] = await post('/api/mirror/accept', { invitation: $('mirror-accept-text').value });
    b.disabled = false;
    b.textContent = 'Connect';
    if (!ok) {
      $('mirror-accept-error').textContent = fail(body);
      return;
    }
    $('mirror-accept-dialog').close();
    showNotice('ok', capitalise(body.done));
    drawn = '';
    await refresh();
    if (info && !info.sending.key_noted) openKey(false);
  });

  // Which versions stay: by how many of the last days, weeks and months.
  const KEEPS = [
    ['year', 'A month of days, 12 weeks, 2 years of months', { hourly: 0, daily: 30, weekly: 12, monthly: 24 }],
    ['quarter', 'A week of days, 8 weeks, 6 months', { hourly: 0, daily: 7, weekly: 8, monthly: 6 }],
    ['all', 'Keep all of them', { hourly: 0, daily: 0, weekly: 0, monthly: 0 }],
  ];
  const sameKeep = (a, b) => ['hourly', 'daily', 'weekly', 'monthly'].every((k) => ((a && a[k]) || 0) === ((b && b[k]) || 0));
  function fillKeep(keep) {
    const found = KEEPS.find(([, , k]) => sameKeep(k, keep));
    const own = found ? [] : [['own', `Keep ${['hourly', 'daily', 'weekly', 'monthly'].filter((k) => keep[k]).map((k) => `${keep[k]} ${k}`).join(', ')}`]];
    $('mirror-copy-keep').replaceChildren(...[...KEEPS, ...own].map(([value, words]) => el('option', { value }, words)));
    $('mirror-copy-keep').value = found ? found[0] : 'own';
  }
  const chosenKeep = () => (KEEPS.find(([v]) => v === $('mirror-copy-keep').value) || [0, 0, changing.keep])[2];

  // ----- What is sent, and when -----

  let changing = null;

  function openCopy(plan) {
    const s = info.sending;
    changing = plan;
    $('mirror-copy-title').textContent = plan ? `Change How ${plan.share} Is Sent` : 'Send a Share';
    $('mirror-copy-to').replaceChildren(...s.servers.filter((x) => !plan || x.name === plan.to).map((x) => el('option', { value: x.name }, x.label)));
    $('mirror-copy-share').disabled = $('mirror-copy-to').disabled = Boolean(plan);
    pickShares();
    const days = plan ? plan.days : [];
    $('mirror-copy-days').replaceChildren(...DAYS.map((d, i) => el('label', { className: 'confirm' }, el('input', { type: 'checkbox', value: String(i), checked: !days.length || days.includes(i) }), ' ', el('span', {}, d))));
    $('mirror-copy-at').value = plan ? plan.at : '02:00';
    $('mirror-copy-limit').value = plan && plan.limit ? String(plan.limit) : '';
    fillKeep(plan ? plan.keep : KEEPS[0][2]);
    $('mirror-copy-dialog').showModal();
  }

  // Those that are not sent to that server yet.
  function pickShares() {
    const to = $('mirror-copy-to').value;
    const names = changing ? [changing.share] : shares.filter((n) => !info.sending.copies.some((c) => c.share === n && c.to === to));
    $('mirror-copy-share').replaceChildren(...names.map((n) => el('option', { value: n }, n)));
    $('mirror-copy-error').textContent = names.length ? '' : `Every share is sent to ${labelOf(to)} already.`;
    $('mirror-copy-submit').disabled = !names.length;
  }

  $('mirror-copy-to').addEventListener('change', pickShares);
  $('mirror-send').addEventListener('click', () => openCopy(null));
  $('mirror-copy-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const days = [...$('mirror-copy-days').querySelectorAll('input:checked')].map((b) => Number(b.value));
    const [share, to, at] = [$('mirror-copy-share').value, $('mirror-copy-to').value, $('mirror-copy-at').value.slice(0, 5)];
    const limit = Number($('mirror-copy-limit').value) || 0;
    const problem = !share ? 'There is no share to send.' : !days.length ? 'Choose at least one day.' : !at ? 'Give a time.' : '';
    $('mirror-copy-error').textContent = problem;
    if (problem) return;
    $('mirror-copy-submit').disabled = true;
    const [ok, body] = await post('/api/mirror/copy', { share, to, at, days: days.length === 7 ? [] : days, paused: Boolean(changing && changing.paused), keep: chosenKeep(), ...(limit ? { limit } : {}) });
    $('mirror-copy-submit').disabled = false;
    if (!ok) {
      $('mirror-copy-error').textContent = fail(body);
      return;
    }
    $('mirror-copy-dialog').close();
    showNotice('ok', capitalise(body.done));
    drawn = '';
    refresh();
  });

  // ----- Getting files back -----

  async function openRestore() {
    const s = info.sending;
    $('mirror-restore-from').replaceChildren(...s.servers.map((x) => el('option', { value: x.name }, x.label)));
    $('mirror-restore-into').replaceChildren(...shares.map((n) => el('option', { value: n }, n)));
    $('mirror-restore-path').value = '';
    $('mirror-restore-dialog').showModal();
    readVersions();
  }

  async function readVersions() {
    const to = $('mirror-restore-from').value;
    $('mirror-restore-error').textContent = '';
    $('mirror-restore-submit').disabled = true;
    $('mirror-restore-version').replaceChildren(el('option', { value: '' }, 'Asking the server…'));
    const [ok, body] = await post('/api/mirror/versions', { to });
    if (!$('mirror-restore-dialog').open || $('mirror-restore-from').value !== to) return;
    const all = ok ? body.versions : [];
    $('mirror-restore-version').replaceChildren(
      ...(all.length ? all : [null]).map((v) => {
        if (!v) return el('option', { value: '' }, ok ? 'There are no copies yet' : 'None');
        const at = new Date(v.time);
        const time = Number.isNaN(at.getTime()) ? v.time : at.toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });
        return el('option', { value: v.id }, `${v.share}, ${time} (${v.part ? 'a part: ' : ''}${v.files.toLocaleString()} files, ${human(v.bytes)})`);
      }),
    );
    $('mirror-restore-submit').disabled = !all.length;
    if (!ok) $('mirror-restore-error').textContent = fail(body);
  }

  $('mirror-restore').addEventListener('click', openRestore);
  $('mirror-restore-from').addEventListener('change', readVersions);
  $('mirror-restore-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    $('mirror-restore-submit').disabled = true;
    const [ok, body] = await post('/api/mirror/restore', {
      to: $('mirror-restore-from').value,
      version: $('mirror-restore-version').value,
      path: $('mirror-restore-path').value.trim(),
      into: $('mirror-restore-into').value,
    });
    $('mirror-restore-submit').disabled = false;
    if (!ok) {
      $('mirror-restore-error').textContent = fail(body);
      return;
    }
    $('mirror-restore-dialog').close();
    showNotice('ok', `${capitalise(body.done)}. The File Explorer shows how far it is.`);
  });

  // ----- Copies of other servers -----

  const form = () => ({ share: $('mirror-in-share').value, room: Number($('mirror-in-room').value) || 0 });

  function drawReceiving(r) {
    const { settings } = r;
    const on = settings.enabled;
    $('mirror-in-badge').replaceChildren(on ? badge(r.running ? 'ok' : 'crit', r.running ? 'On' : 'Not running') : badge('off', 'Off'));
    $('mirror-in-error').hidden = !r.error;
    $('mirror-in-error').textContent = r.error ? capitalise(r.error) : '';
    const typed = saved !== null && JSON.stringify(form()) !== saved;
    if (!typed) {
      const names = settings.share && !shares.includes(settings.share) ? [settings.share, ...shares] : shares;
      $('mirror-in-share').replaceChildren(...names.map((n) => el('option', { value: n }, n)));
      if (settings.share) $('mirror-in-share').value = settings.share;
      $('mirror-in-room').value = settings.room ? String(settings.room) : '';
      saved = JSON.stringify(form());
    }
    $('mirror-in-submit').textContent = on ? 'Save' : 'Take Copies In';
    $('mirror-in-off').hidden = !on;
    $('mirror-in-senders').hidden = !on && !r.senders.length;
    $('mirror-invite').hidden = !on;
    $('mirror-in-none').hidden = r.senders.length > 0 || (r.left || []).length > 0;
    const again = (name, label) => button('New Invitation…', 'secondary', () => openInvite(name, label));
    $('mirror-in-list').replaceChildren(
      ...r.senders.map((x) =>
        el(
          'li',
          { className: 'tf-plan' },
          el('div', { className: 'tf-plan-head' }, el('strong', {}, x.label), badge(x.used ? 'ok' : 'busy', x.used ? 'Sends here' : 'Invited')),
          x.alarm ? el('div', { className: 'callout crit' }, el('p', {}, `Much of these copies was removed. If ${x.label} did not mean that, someone may have broken in there.`), el('div', { className: 'panel-actions' }, button('Bring Them Back', 'primary', (b) => act(b, '/api/mirror/settle', { name: x.name, bring_back: true })), button('That Is Right', 'secondary', (b) => {
            if (window.confirm(`Did you ask ${x.label}? What was removed is gone for good in a month.`)) act(b, '/api/mirror/settle', { name: x.name, bring_back: false });
          }))) : null,
          el('p', { className: 'muted' }, x.used ? (x.last ? `Last copy ${when(x.last)}. ${x.removes ? 'It may remove its old copies, once a month.' : 'All its copies stay.'}` : 'No copy has come to its end yet') : `Invited ${when(x.invited)}. An invitation is good for a day.`),
          el(
            'div',
            { className: 'panel-actions' },
            on && x.used ? again(x.name, x.label) : null,
            button(x.removes ? 'Keep All Its Copies' : 'Let It Remove Old Copies', 'secondary', (b) => act(b, '/api/mirror/removes', { name: x.name, removes: !x.removes })),
            button(x.used ? 'End…' : 'Take Back', 'danger-outline', (b) => endSender(b, x)),
          ),
        ),
      ),
      ...(r.left || []).map((name) => el('li', { className: 'tf-plan' }, el('div', { className: 'tf-plan-head' }, el('strong', { className: 'mono' }, name), badge('off', 'Copies kept')), el('p', { className: 'muted' }, 'From a server that no longer sends.'), el('div', { className: 'panel-actions' }, on ? again(name, '') : null, button('Delete…', 'danger-outline', (b) => {
        if (window.confirm(`Delete these copies? They may be the last ones there are, and nobody can bring them back.`)) act(b, '/api/mirror/end', { name, delete: true });
      })))),
    );
  }

  function endSender(b, x) {
    if (!x.used) {
      act(b, '/api/mirror/end', { name: x.name });
      return;
    }
    $('mirror-end-title').textContent = `End the Copies of ${x.label}`;
    $('mirror-end-delete').checked = false;
    $('mirror-end-dialog').dataset.name = x.name;
    $('mirror-end-dialog').showModal();
  }
  $('mirror-end-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const name = $('mirror-end-dialog').dataset.name;
    $('mirror-end-dialog').close();
    act(null, '/api/mirror/end', { name, delete: $('mirror-end-delete').checked });
  });

  $('mirror-in-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const { share, room } = form();
    const [ok] = await act($('mirror-in-submit'), '/api/mirror/receiving', { enabled: true, share, ...(room ? { room } : {}) });
    if (ok) {
      saved = null;
      drawn = '';
      refresh();
    }
  });
  $('mirror-in-off').addEventListener('click', () => {
    if (window.confirm('Stop taking copies in? Those already here stay. The other servers will report that they cannot reach this one.')) act($('mirror-in-off'), '/api/mirror/receiving', { ...info.receiving.settings, enabled: false });
  });

  function openInvite(again, label) {
    $('mirror-invite-dialog').dataset.again = again || '';
    $('mirror-invite-title').textContent = again ? 'Invite a New Server in Its Place' : 'Invite a Server';
    $('mirror-invite-again').hidden = !again;
    $('mirror-invite-name').value = label || '';
    $('mirror-invite-removes').checked = true;
    $('mirror-invite-error').textContent = '';
    $('mirror-invite-made').hidden = true;
    $('mirror-invite-ask').hidden = false;
    $('mirror-invite-submit').hidden = false;
    $('mirror-invite-dialog').showModal();
    $('mirror-invite-name').focus();
  }
  $('mirror-invite').addEventListener('click', () => openInvite(null, ''));
  $('mirror-invite-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const again = $('mirror-invite-dialog').dataset.again;
    $('mirror-invite-submit').disabled = true;
    const [ok, body] = await post('/api/mirror/invite', { label: $('mirror-invite-name').value, removes: $('mirror-invite-removes').checked, ...(again ? { again } : {}) });
    $('mirror-invite-submit').disabled = false;
    if (!ok) {
      $('mirror-invite-error').textContent = fail(body);
      return;
    }
    $('mirror-invite-error').textContent = '';
    $('mirror-invite-text').value = body.invitation;
    $('mirror-invite-made').hidden = false;
    $('mirror-invite-ask').hidden = $('mirror-invite-submit').hidden = true;
    drawn = '';
    refresh();
  });
  $('mirror-invite-copy').addEventListener('click', async () => {
    $('mirror-invite-text').select();
    try {
      await navigator.clipboard.writeText($('mirror-invite-text').value);
      $('mirror-invite-copy').textContent = 'Copied';
      setTimeout(() => ($('mirror-invite-copy').textContent = 'Copy'), 2000);
    } catch {
      // It is selected: it can be copied by hand.
    }
  });
  $('mirror-invite-dialog').addEventListener('close', () => ($('mirror-invite-text').value = ''));

  for (const b of document.querySelectorAll('[data-page="mirror"] dialog [data-close], dialog.mirror-dialog [data-close]')) {
    b.addEventListener('click', () => b.closest('dialog').close());
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'mirror' || !session.logged_in) return;
    refresh();
    timer = setInterval(() => {
      if (route === 'mirror' && session.logged_in) refresh();
      else {
        clearInterval(timer);
        timer = null;
      }
    }, 4000);
  }

  function clear() {
    info = saved = null;
    shares = [];
    drawn = '';
    $('mirror-page').hidden = true;
    for (const id of ['mirror-copies', 'mirror-servers', 'mirror-in-list']) $(id).replaceChildren();
    $('mirror-key-text').textContent = '';
    $('mirror-invite-text').value = '';
    for (const d of document.querySelectorAll('dialog.mirror-dialog[open]')) d.close();
  }

  window.paritasMirror = { show, clear };
})();

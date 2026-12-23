// Settings › UPS: the battery the server is plugged into, and when the
// server shuts down in a power cut. Loaded after app.js, whose helpers ($,
// el, capitalise, post, session, route, showNotice) it uses. Everything from
// the server is inserted as text.
'use strict';

(() => {
  let info = null;
  let timer = null;
  let drawn = '';
  // The form as last filled in (JSON): edits are kept unless the settings
  // change under them.
  let filled = null;
  let of = null;

  async function load() {
    try {
      const response = await fetch('/api/ups', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      if (response.ok) info = body.ups;
    } catch {
      // The status poll reports a lost connection.
    }
  }

  async function refresh() {
    if (!session.logged_in || route !== 'settings/ups') return;
    await load();
    if (!info || !session.logged_in || route !== 'settings/ups') return;
    $('ups-page').hidden = false;
    draw();
  }

  const BADGES = { off: ['off', 'Off'], starting: ['busy', 'Starting'], silent: ['warn', 'Does not answer'], mains: ['ok', 'Power is on'], battery: ['crit', 'On battery'], stopping: ['crit', 'Shutting down'] };

  const lasting = (s) => (s < 90 ? `${s} seconds` : `${Math.floor(s / 60)} minutes`);

  function draw() {
    const key = JSON.stringify(info);
    if (key === drawn) return;
    drawn = key;
    const { state, settings } = info;
    const [tone, words] = BADGES[state] || ['busy', capitalise(state)];
    $('ups-badge').replaceChildren(el('span', { className: `badge ${tone}` }, words));
    $('ups-unavailable').hidden = !info.unavailable;
    $('ups-unavailable').textContent = info.unavailable ? capitalise(info.unavailable) : '';
    $('ups-error').hidden = !info.error;
    $('ups-error').className = `callout ${state === 'starting' ? 'info' : 'crit'}`;
    $('ups-error').textContent = info.error ? capitalise(info.error) : '';
    const r = info.reading;
    const facts = !r ? [] : [
      ['Model', r.model],
      ['Power out for', info.out_for === undefined ? null : lasting(info.out_for)],
      ['Battery', r.charge === undefined ? null : `${r.charge}%${r.charging ? ', charging' : ''}${r.replace ? '. It is worn out: replace it' : ''}`],
      ['Lasts about', r.seconds_left === undefined ? null : lasting(r.seconds_left)],
      ['Load', r.load === undefined ? null : `${r.load}%${r.watts === undefined ? '' : `, ${r.watts} W`}${r.overload ? '. That is too much: plug less into it' : ''}`],
      ['Mains', r.volts === undefined || r.on_battery ? null : `${r.volts} V`],
    ];
    $('ups-facts').replaceChildren(...facts.filter(([, v]) => v).flatMap(([k, v]) => [el('dt', {}, k), el('dd', {}, v)]));
    $('ups-off-row').hidden = !settings.enabled;
    $('ups-form').hidden = Boolean(info.unavailable);
    const now = JSON.stringify(settings);
    if (now !== of || !changed()) {
      of = now;
      fill();
    }
    sync();
  }

  // ----- The form -----

  const number = (id) => ($(id).value.trim() === '' ? null : Number($(id).value));

  function form() {
    const network = $('ups-source').value === 'network';
    return {
      enabled: true,
      source: $('ups-source').value,
      ...(network ? { host: $('ups-host').value.trim(), name: $('ups-name').value.trim(), port: number('ups-port') || 0 } : {}),
      below_percent: number('ups-below'),
      below_minutes: number('ups-left'),
      after_minutes: number('ups-after'),
    };
  }

  const changed = () => filled !== null && JSON.stringify(form()) !== filled;

  function fill() {
    const s = info.settings;
    $('ups-source').value = s.source;
    $('ups-host').value = s.host || '';
    $('ups-name').value = s.name || '';
    $('ups-port').value = s.port || '';
    $('ups-below').value = s.below_percent;
    $('ups-left').value = s.below_minutes;
    $('ups-after').value = s.after_minutes;
    $('ups-form-error').textContent = '';
    filled = JSON.stringify(form());
  }

  function sync() {
    const network = $('ups-source').value === 'network';
    for (const e of document.querySelectorAll('.ups-network')) e.hidden = !network;
    $('ups-source-note').textContent = network
      ? 'One that runs a NUT server: many NAS systems do, once their UPS is shared on the network.'
      : 'Plug the UPS’s data cable into a USB port of this server.';
    const c = changed();
    const on = info.settings.enabled;
    $('ups-submit').textContent = on ? 'Apply' : 'Turn On';
    $('ups-submit').disabled = on && !c;
    $('ups-reset').disabled = !c;
    $('ups-state').textContent = c ? 'Not applied yet' : on ? 'No changes' : '';
    $('ups-state').className = `apply-state ${c ? 'warn-text' : 'muted'}`;
    $('ups-actions').classList.toggle('changed', c);
  }

  $('ups-form').addEventListener('input', sync);
  $('ups-form').addEventListener('change', sync);
  $('ups-reset').addEventListener('click', () => {
    fill();
    sync();
  });
  $('ups-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const settings = form();
    if ([settings.below_percent, settings.below_minutes, settings.after_minutes].some((n) => !Number.isInteger(n) || n < 0)) {
      $('ups-form-error').textContent = 'Give whole numbers for when to shut down.';
      return;
    }
    $('ups-submit').disabled = true;
    $('ups-form-error').textContent = '';
    $('ups-state').textContent = settings.source === 'usb' ? 'Looking for the UPS…' : 'Asking that computer…';
    const [ok, res] = await post('/api/ups', settings);
    if (!ok) {
      sync();
      $('ups-form-error').textContent = capitalise(res.error || 'That did not work.');
      return;
    }
    showNotice('ok', capitalise(res.done));
    drawn = '';
    filled = null;
    refresh();
  });
  $('ups-off').addEventListener('click', async () => {
    if (!window.confirm('Stop watching the UPS? In a long power cut the server would then lose power without shutting down.')) return;
    $('ups-off').disabled = true;
    const { found, ...settings } = info.settings;
    const [ok, res] = await post('/api/ups', { ...settings, enabled: false });
    $('ups-off').disabled = false;
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? res.done : res.error || 'That did not work.'));
    drawn = '';
    refresh();
  });

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'settings/ups' || !session.logged_in) return;
    refresh();
    timer = setInterval(() => {
      if (route === 'settings/ups' && session.logged_in) refresh();
      else {
        clearInterval(timer);
        timer = null;
      }
    }, 3000);
  }

  function clear() {
    info = filled = of = null;
    drawn = '';
    $('ups-page').hidden = true;
    $('ups-facts').replaceChildren();
  }

  window.paritasUps = { show, clear };
})();

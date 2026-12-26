// Settings › Remote Access: Tailscale, turned on, logged in to, and what it
// shares of this network. Loaded after app.js, whose helpers ($, el,
// capitalise, post, session, route, showNotice) it uses. Everything from
// the server is inserted as text.
'use strict';

(() => {
  let info = null;
  let timer = null;
  let drawn = '';
  // The settings as saved (JSON): edits are kept unless they change under
  // them.
  let saved = null;

  async function load() {
    try {
      const response = await fetch('/api/tailscale', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      if (response.ok) info = body.tailscale;
    } catch {
      // The status poll reports a lost connection.
    }
  }

  async function refresh() {
    if (!session.logged_in || route !== 'settings/remote') return;
    await load();
    if (!info || !session.logged_in || route !== 'settings/remote') return;
    $('remote-page').hidden = false;
    draw();
  }

  const BADGES = { off: ['off', 'Off'], starting: ['busy', 'Starting'], login: ['warn', 'Not logged in'], approval: ['warn', 'Waiting for approval'], on: ['ok', 'Connected'] };

  function draw() {
    const key = JSON.stringify(info);
    if (key === drawn) return;
    drawn = key;
    const { state, settings } = info;
    const on = settings.enabled;
    const [tone, words] = BADGES[state] || ['busy', capitalise(state)];
    $('ts-badge').replaceChildren(el('span', { className: `badge ${tone}` }, words));
    $('ts-unavailable').hidden = !info.unavailable;
    $('ts-unavailable').textContent = info.unavailable ? capitalise(info.unavailable) : '';
    $('ts-error').hidden = !info.error;
    $('ts-error').textContent = info.error ? capitalise(info.error) : '';
    $('ts-on').hidden = on;
    $('ts-on').disabled = Boolean(info.unavailable);
    $('ts-off').hidden = !on;
    $('ts-logout').hidden = state !== 'on' && state !== 'approval';
    $('ts-login').hidden = state !== 'login';
    $('ts-login-text').textContent = info.login_url ? 'Log in to add this server to your network.' : 'Getting the address to log in at…';
    $('ts-login-link').hidden = !info.login_url;
    if (info.login_url) $('ts-login-link').href = info.login_url;
    $('ts-key-row').hidden = state !== 'login';
    const waiting = (info.waiting || []).map((r) => (r === '0.0.0.0/0' ? 'the exit node' : r));
    $('ts-waiting').hidden = !waiting.length;
    $('ts-waiting').textContent = waiting.length ? `Not approved yet: ${waiting.join(', ')}. In Tailscale’s administration, open this server under Machines, and choose Edit route settings.` : '';
    const mono = (t) => el('span', { className: 'mono' }, t);
    const expires = info.expires ? new Date(info.expires) : null;
    const facts = state !== 'on' ? [] : [
      ['Name', info.name ? el('a', { href: `https://${info.name}/` }, info.name) : null],
      ['Addresses', mono(info.addresses.join(', '))],
      ['Network', info.network],
      ['Logged in until', expires && !Number.isNaN(expires.getTime()) ? `${expires.toLocaleDateString([], { dateStyle: 'long' })}. Then it has to log in again: to avoid that, choose Disable key expiry for it in Tailscale’s administration` : null],
    ];
    if (on && info.version) facts.push(['Version', info.version]);
    $('ts-facts').replaceChildren(...facts.filter(([, v]) => v).flatMap(([k, v]) => [el('dt', {}, k), el('dd', {}, v)]));
    $('ts-health').hidden = !(info.health || []).length || state === 'login';
    $('ts-health').replaceChildren(...(info.health || []).map((h) => el('li', {}, h)));
    $('ts-form').hidden = !on;
    const was = saved;
    const edited = changed();
    saved = JSON.stringify(settings);
    if (!edited || was !== saved) fill();
    sync();
    const peers = info.peers || [];
    $('ts-peers-panel').hidden = !peers.length;
    $('ts-peers').replaceChildren(
      ...peers.map((p) =>
        el(
          'tr',
          {},
          el('th', { scope: 'row' }, p.name),
          el('td', {}, mono(p.address)),
          el('td', {}, p.os || '—'),
          el('td', {}, el('span', { className: `badge ${p.online ? 'ok' : 'off'}` }, p.online ? 'Connected' : 'Away'), p.by ? el('span', { className: 'muted', title: p.by === 'relay' ? 'Through a relay of Tailscale’s, still encrypted end to end, and slower' : 'Straight from device to device' }, p.by === 'relay' ? ' · relayed' : ' · direct') : null),
        ),
      ),
    );
  }

  // ----- What it shares -----

  function form() {
    const s = info.settings;
    const ticked = [...$('ts-here').querySelectorAll('input:checked')].map((b) => b.value);
    const others = $('ts-routes').value.split(',').map((r) => r.trim()).filter(Boolean);
    const server = $('ts-server').value.trim();
    return { enabled: s.enabled, names: $('ts-names').checked, routes: [...ticked, ...others], exit_node: $('ts-exit').checked, ...(server ? { server } : {}) };
  }

  const changed = () => saved !== null && !$('ts-form').hidden && JSON.stringify(form()) !== saved;

  function fill() {
    const s = info.settings;
    const here = info.here || [];
    $('ts-here').replaceChildren(...here.map((n) => el('label', { className: 'confirm' }, el('input', { type: 'checkbox', value: n, checked: s.routes.includes(n) }), ' ', el('span', {}, n))));
    $('ts-routes').value = s.routes.filter((r) => !here.includes(r)).join(', ');
    $('ts-exit').checked = s.exit_node;
    $('ts-names').checked = s.names;
    $('ts-server').value = s.server || '';
    $('ts-form-error').textContent = '';
    // In the form's own order, so that only a change is one.
    saved = JSON.stringify(form());
  }

  function sync() {
    const c = changed();
    $('ts-submit').disabled = $('ts-reset').disabled = !c;
    $('ts-state').textContent = c ? 'Not applied yet' : 'No changes';
    $('ts-state').className = `apply-state ${c ? 'warn-text' : 'muted'}`;
    $('ts-actions').classList.toggle('changed', c);
  }

  // Whether this page is open through Tailscale itself.
  const throughIt = () => {
    const at = location.hostname.replace(/^\[|\]$/g, '');
    return Boolean(info && (at === info.name || (info.addresses || []).includes(at)));
  };

  async function act(button, url, body) {
    button.disabled = true;
    const [ok, res] = await post(url, body);
    button.disabled = false;
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? res.done : res.error || 'That did not work.'));
    drawn = '';
    await refresh();
    return ok;
  }

  $('ts-on').addEventListener('click', () => act($('ts-on'), '/api/tailscale', { ...info.settings, enabled: true }));
  $('ts-off').addEventListener('click', () => {
    if (throughIt() && !window.confirm('This page is open over Tailscale: it stops answering here once that is off. Turn it off?')) return;
    act($('ts-off'), '/api/tailscale', { ...info.settings, enabled: false });
  });
  $('ts-logout').addEventListener('click', () => {
    const more = throughIt() ? ' This page is open over it, and stops answering here.' : '';
    if (window.confirm(`Log this server out of your Tailscale network?${more} It has to log in again to be reached over it.`)) act($('ts-logout'), '/api/tailscale/logout', {});
  });
  $('ts-key-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const key = $('ts-key').value.trim();
    $('ts-key').value = '';
    if (key) act($('ts-key-submit'), '/api/tailscale/login', { key });
  });
  $('ts-form').addEventListener('input', sync);
  $('ts-form').addEventListener('change', sync);
  $('ts-reset').addEventListener('click', () => {
    fill();
    sync();
  });
  $('ts-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    if (!changed()) return;
    const settings = form();
    $('ts-submit').disabled = true;
    $('ts-form-error').textContent = '';
    const [ok, res] = await post('/api/tailscale', settings);
    if (!ok) {
      $('ts-form-error').textContent = capitalise(res.error || 'That did not work.');
      sync();
      return;
    }
    showNotice('ok', capitalise(res.done));
    drawn = '';
    saved = null;
    refresh();
  });

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'settings/remote' || !session.logged_in) return;
    refresh();
    timer = setInterval(() => {
      if (route === 'settings/remote' && session.logged_in) refresh();
      else {
        clearInterval(timer);
        timer = null;
      }
    }, 3000);
  }

  function clear() {
    info = saved = null;
    drawn = '';
    $('remote-page').hidden = true;
    $('ts-peers').replaceChildren();
    $('ts-facts').replaceChildren();
  }

  window.paritasRemote = { show, clear };
})();

// Settings › Remote Access: the allowlists, who may reach the server.
(() => {
  const NAMES = { web: 'This Web Page', shares: 'Shares', ssh: 'SSH', mirror: 'Mirror Backup, for copies of other servers', containers: 'Docker Containers, those in the server’s network too' };
  let info = null;
  let saved = null;

  function form() {
    const open = [...$('allow-open').querySelectorAll('input:checked')].map((b) => b.value);
    const networks = $('allow-networks').value.split(/[\s,]+/).filter(Boolean);
    return { enabled: $('allow-on').checked, open, networks };
  }
  const changed = () => saved !== null && JSON.stringify(form()) !== saved;

  function fill() {
    const s = info.settings;
    $('allow-on').checked = s.enabled;
    $('allow-networks').value = s.networks.join('\n');
    $('allow-open').replaceChildren(...Object.entries(NAMES).map(([value, words]) => el('label', { className: 'confirm' }, el('input', { type: 'checkbox', value, checked: s.open.includes(value) }), ' ', el('span', {}, words))));
    $('allow-form-error').textContent = '';
    saved = JSON.stringify(form());
  }

  function sync() {
    const c = changed();
    const on = $('allow-on').checked;
    $('allow-more').hidden = !on;
    $('allow-off-note').hidden = on;
    $('allow-submit').disabled = $('allow-reset').disabled = !c;
    $('allow-state').textContent = c ? 'Not applied yet' : 'No changes';
    $('allow-state').className = `apply-state ${c ? 'warn-text' : 'muted'}`;
    $('allow-actions').classList.toggle('changed', c);
  }

  async function refresh() {
    if (!session.logged_in || route !== 'settings/remote') return;
    let now = null;
    try {
      const response = await fetch('/api/allowlist', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      if (response.ok) now = (await response.json()).allowlist;
    } catch {
      // The status poll reports a lost connection.
    }
    $('allow-form').hidden = !now || Boolean(now.unavailable);
    if ($('allow-form').hidden) return;
    const other = !info || JSON.stringify(info.settings) !== JSON.stringify(now.settings);
    info = now;
    const on = info.settings.enabled;
    $('allow-badge').replaceChildren(el('span', { className: `badge ${info.error ? 'crit' : on ? 'ok' : 'warn'}` }, info.error ? 'Not in use' : on ? 'On' : 'Off'));
    $('allow-error-now').hidden = !info.error;
    $('allow-error-now').textContent = info.error ? `Who may reach the server is not limited as chosen: ${info.error}` : '';
    $('allow-here').textContent = info.here.join(', ');
    $('allow-refused').textContent = on ? `${info.refused.toLocaleString()} ${info.refused === 1 ? 'attempt' : 'attempts'} from elsewhere dropped since this was last changed.` : '';
    if (other) fill();
    sync();
  }

  for (const event of ['input', 'change']) $('allow-form').addEventListener(event, sync);
  $('allow-reset').addEventListener('click', () => {
    fill();
    sync();
  });
  $('allow-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    if (!changed()) return;
    const settings = form();
    if (!settings.enabled && info.settings.enabled && !window.confirm('Turn the allowlists off? Everyone who finds this server can then try to log in, and use its public shares.')) return;
    $('allow-submit').disabled = true;
    $('allow-form-error').textContent = '';
    const [ok, res] = await post('/api/allowlist', settings);
    if (!ok) {
      $('allow-form-error').textContent = capitalise(res.error || 'That did not work.');
      sync();
      return;
    }
    showNotice('ok', capitalise(res.done));
    info = null;
    await refresh();
  });
  setInterval(refresh, 5000);
  const page = window.paritasRemote;
  window.paritasRemote = {
    show() {
      page.show();
      refresh();
    },
    clear() {
      page.clear();
      info = saved = null;
      $('allow-form').hidden = true;
    },
  };
})();

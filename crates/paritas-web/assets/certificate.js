// Settings › System: the certificate the page is served with, and the
// administrator's own in its place. Loaded after app.js, whose helpers ($,
// el, capitalise, post, session, route, showNotice) it uses. Everything from
// the server is inserted as text.
'use strict';

(() => {
  let info = null;
  let acme = null;
  let timer = null;

  // The DNS providers offered by name, and the access each needs, as lego
  // names it; any other of its can be given by its code.
  const PROVIDERS = [
    ['cloudflare', 'Cloudflare', { CLOUDFLARE_DNS_API_TOKEN: 'API token' }],
    ['desec', 'deSEC', { DESEC_TOKEN: 'Token' }],
    ['digitalocean', 'DigitalOcean', { DO_AUTH_TOKEN: 'Token' }],
    ['duckdns', 'DuckDNS', { DUCKDNS_TOKEN: 'Token' }],
    ['gandiv5', 'Gandi', { GANDIV5_API_KEY: 'API key' }],
    ['godaddy', 'GoDaddy', { GODADDY_API_KEY: 'API key', GODADDY_API_SECRET: 'API secret' }],
    ['hetzner', 'Hetzner', { HETZNER_API_KEY: 'API key' }],
    ['infomaniak', 'Infomaniak', { INFOMANIAK_ACCESS_TOKEN: 'Access token' }],
    ['ionos', 'IONOS', { IONOS_API_KEY: 'API key (prefix.secret)' }],
    ['namecheap', 'Namecheap', { NAMECHEAP_API_USER: 'API user', NAMECHEAP_API_KEY: 'API key' }],
    ['netcup', 'netcup', { NETCUP_CUSTOMER_NUMBER: 'Customer number', NETCUP_API_KEY: 'API key', NETCUP_API_PASSWORD: 'API password' }],
    ['ovh', 'OVH', { OVH_ENDPOINT: 'Endpoint (ovh-eu or ovh-ca)', OVH_APPLICATION_KEY: 'Application key', OVH_APPLICATION_SECRET: 'Application secret', OVH_CONSUMER_KEY: 'Consumer key' }],
    ['porkbun', 'Porkbun', { PORKBUN_API_KEY: 'API key', PORKBUN_SECRET_API_KEY: 'Secret API key' }],
    ['route53', 'Amazon Route 53', { AWS_ACCESS_KEY_ID: 'Access key ID', AWS_SECRET_ACCESS_KEY: 'Secret access key', AWS_REGION: 'Region' }],
  ];

  // Whether a certificate's `name` (`nas.home`, `*.home`, an address) is for
  // the name the page was opened with.
  function covers(name, host) {
    const [a, b] = [name.toLowerCase(), host.toLowerCase().replace(/^\[|\]$/g, '')];
    if (a === b) return true;
    return a.startsWith('*.') && b.includes('.') && b.slice(b.indexOf('.')) === a.slice(1);
  }

  const day = (seconds) => new Date(seconds * 1000).toLocaleDateString([], { dateStyle: 'medium' });

  async function load() {
    try {
      const response = await fetch('/api/certificate', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      if (response.ok) info = await response.json();
      const got = await fetch('/api/acme', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      acme = got.ok ? (await got.json()).acme : null;
    } catch {
      // The status poll reports a lost connection.
    }
  }

  function draw() {
    const c = info && info.certificate;
    $('cert-panel').hidden = !info;
    if (!info) return;
    $('cert-fixed').hidden = Boolean(c);
    $('cert-fixed').textContent = info.https
      ? 'The certificate was given when the web server was started (--cert), and is changed there.'
      : 'This page is served without HTTPS, on this computer only: it has no certificate.';
    $('cert-body').hidden = !c;
    if (!c) return;
    const left = Math.floor((c.until - Date.now() / 1000) / 86400);
    const facts = [
      ['In use', c.own ? 'Your own' : 'Made by Paritas: browsers warn about it'],
      ['For', c.names.join(', ') || 'No name'],
      ['Signed by', c.self_signed ? 'Itself' : c.issuer],
      ['Good until', `${day(c.until)}${left < 0 ? ', which is over' : left < 60 ? `: ${left === 1 ? '1 day' : `${left} days`} left` : ''}`],
      ['Fingerprint', el('code', {}, c.fingerprint)],
    ];
    $('cert-facts').replaceChildren(...facts.flatMap(([k, v]) => [el('dt', {}, k), el('dd', {}, v)]));
    const warnings = [];
    if (c.problem) warnings.push(`Your own certificate is not used: ${c.problem}. The one Paritas made is served instead.`);
    if (c.own && left < 0) warnings.push('It has ended: browsers warn about this page until it has a new one.');
    else if (c.own && left < 21) warnings.push('It ends soon: put a new one in its place in time.');
    if (c.own && c.self_signed) warnings.push('It is signed by itself: browsers trust it only where it was added by hand.');
    if (c.own && location.protocol === 'https:' && !c.names.some((n) => covers(n, location.hostname))) {
      warnings.push(`It is not for ${location.hostname}, as you opened this page: browsers warn there. Use ${c.names.find((n) => !n.startsWith('*')) || 'a name it is for'} instead.`);
    }
    $('cert-warning').hidden = !warnings.length;
    $('cert-warning').textContent = warnings.join(' ');
    $('cert-open').textContent = c.own ? 'Replace…' : 'Use Your Own…';
    $('cert-remove').hidden = !c.own && !c.problem;
    drawAcme();
  }

  function drawAcme() {
    const on = acme && acme.settings;
    $('acme-open').hidden = !acme || Boolean(acme.unavailable);
    $('acme-open').disabled = Boolean(acme && acme.working);
    $('acme-open').textContent = on ? 'Let’s Encrypt…' : 'Get One from Let’s Encrypt…';
    const state = $('acme-state');
    state.hidden = !on;
    if (!on) return;
    const failed = !acme.working && acme.last && acme.last.error;
    state.className = `callout ${failed ? 'warn' : 'info'}`;
    state.textContent = acme.working
      ? `A certificate for ${on.domain} is being gotten from Let’s Encrypt: it takes some minutes.`
      : failed
        ? `The certificate for ${on.domain} was not gotten: ${acme.last.error}.`
        : `Paritas renews the certificate for ${on.domain} in time.`;
    // Followed until it is there.
    clearTimeout(timer);
    if (acme.working) timer = setTimeout(show, 3000);
  }

  function drawAccess() {
    const [code, , needs] = PROVIDERS.find(([c]) => c === $('acme-provider').value) || [];
    $('acme-other-row').hidden = Boolean(code);
    const kept = code && acme.settings && acme.settings.provider === code;
    $('acme-access').replaceChildren(
      ...Object.entries(needs || {}).flatMap(([key, words]) => {
        const id = `acme-access-${key}`;
        const input = el('input', { type: 'text', id, className: 'secret', autocomplete: 'off', spellcheck: false, placeholder: kept ? 'As it was' : ' ' });
        input.dataset.key = key;
        return [el('label', { htmlFor: id }, words), input];
      }),
    );
  }

  function openAcme() {
    const s = acme.settings;
    const known = s && PROVIDERS.some(([c]) => c === s.provider);
    $('acme-provider').replaceChildren(...PROVIDERS.map(([c, name]) => el('option', { value: c }, name)), el('option', { value: '' }, 'Another…'));
    $('acme-provider').value = s ? (known ? s.provider : '') : 'cloudflare';
    $('acme-domain').value = s ? s.domain : '';
    $('acme-email').value = s ? s.email : '';
    $('acme-other').value = s && !known ? s.provider : '';
    $('acme-lines').value = s && !known ? Object.keys(s.access || {}).map((k) => `${k}=`).join('\n') : '';
    $('acme-address').textContent = location.hostname;
    $('acme-error').textContent = '';
    $('acme-forget').hidden = !s;
    drawAccess();
    $('acme-dialog').showModal();
  }

  async function submitAcme(event) {
    event.preventDefault();
    const provider = $('acme-provider').value || $('acme-other').value.trim();
    const access = {};
    if ($('acme-provider').value) {
      for (const input of $('acme-access').querySelectorAll('input')) access[input.dataset.key] = input.value.trim();
    } else {
      for (const line of $('acme-lines').value.split('\n').map((l) => l.trim()).filter(Boolean)) {
        const cut = line.indexOf('=');
        if (cut < 1) {
          $('acme-error').textContent = 'Give the access as NAME=value, one on each line.';
          return;
        }
        access[line.slice(0, cut).trim()] = line.slice(cut + 1).trim();
      }
    }
    $('acme-submit').disabled = true;
    const [ok, res] = await post('/api/acme', { domain: $('acme-domain').value, email: $('acme-email').value, provider, access });
    $('acme-submit').disabled = false;
    if (!ok) {
      $('acme-error').textContent = `${capitalise(res.error || 'that did not work')}.`;
      return;
    }
    $('acme-dialog').close();
    showNotice('ok', capitalise(res.done));
    show();
  }

  async function show() {
    if (route !== 'settings/system' || !session.logged_in) return;
    await load();
    if (session.logged_in) draw();
  }

  function clear() {
    info = null;
    acme = null;
    clearTimeout(timer);
    $('cert-panel').hidden = true;
    $('cert-facts').replaceChildren();
  }

  function reset() {
    $('cert-form').reset();
    $('cert-error').textContent = '';
  }

  $('acme-open').addEventListener('click', openAcme);
  $('acme-provider').addEventListener('change', drawAccess);
  $('acme-form').addEventListener('submit', submitAcme);
  // What was typed is not kept in the page.
  $('acme-dialog').addEventListener('close', () => {
    $('acme-access').replaceChildren();
    $('acme-lines').value = '';
  });
  $('acme-forget').addEventListener('click', async () => {
    const [ok, res] = await post('/api/acme/forget', {});
    $('acme-dialog').close();
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? res.done : res.error || 'That did not work.'));
    show();
  });
  $('cert-open').addEventListener('click', () => {
    reset();
    $('cert-dialog').showModal();
  });

  // The key is not kept in the page once the dialog is closed.
  $('cert-dialog').addEventListener('close', reset);

  for (const [file, text] of [['cert-file', 'cert-text'], ['cert-key-file', 'cert-key']]) {
    $(file).addEventListener('change', async () => {
      const [chosen] = $(file).files;
      if (!chosen) return;
      $('cert-error').textContent = chosen.size > 48 * 1024 ? `${chosen.name} is too large for a certificate or key.` : '';
      if (chosen.size <= 48 * 1024) $(text).value = await chosen.text();
    });
  }

  $('cert-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const pem = `${$('cert-text').value.trim()}\n${$('cert-key').value.trim()}\n`;
    if (!pem.trim()) {
      $('cert-error').textContent = 'Give the certificate and its key.';
      return;
    }
    $('cert-submit').disabled = true;
    const [ok, res] = await post('/api/certificate', { pem });
    $('cert-submit').disabled = false;
    if (!ok) {
      $('cert-error').textContent = `${capitalise(res.error || 'it was not taken')}.`;
      return;
    }
    $('cert-dialog').close();
    showNotice('ok', `${capitalise(res.done)}. Browsers show it once the page is opened again.`);
    show();
  });

  $('cert-remove').addEventListener('click', async () => {
    if (!window.confirm('Go back to the certificate Paritas made? Browsers warn about it, and your own is deleted from the server.')) return;
    const [ok, res] = await post('/api/certificate/remove', {});
    showNotice(ok ? 'ok' : 'crit', capitalise(ok ? res.done : res.error || 'That did not work.'));
    show();
  });

  window.paritasCertificate = { show, clear };
})();

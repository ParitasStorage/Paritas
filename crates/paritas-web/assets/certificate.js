// Settings › System: the certificate the page is served with, and the
// administrator's own in its place. Loaded after app.js, whose helpers ($,
// el, capitalise, post, session, route, showNotice) it uses. Everything from
// the server is inserted as text.
'use strict';

(() => {
  let info = null;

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
  }

  async function show() {
    if (route !== 'settings/system' || !session.logged_in) return;
    await load();
    if (session.logged_in) draw();
  }

  function clear() {
    info = null;
    $('cert-panel').hidden = true;
    $('cert-facts').replaceChildren();
  }

  function reset() {
    $('cert-form').reset();
    $('cert-error').textContent = '';
  }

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

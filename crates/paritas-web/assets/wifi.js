// Settings › Network › Wi-Fi: the networks that are heard, and joining one
// (/api/wifi). Loaded after app.js, whose helpers ($, el, capitalise, post,
// session, route, showNotice) it uses. Everything from the server is inserted as
// text, above all the names of networks, which anybody nearby chooses.
'use strict';

(() => {
  const EVERY_MS = 5000;
  let info = null;
  let heard = [];
  let timer = null;

  async function update() {
    if (!session.logged_in || route !== 'settings/network') return;
    try {
      const response = await fetch('/api/wifi', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      info = response.ok ? (await response.json()).wifi : null;
    } catch {
      return;
    }
    draw();
  }

  function words(a) {
    if (!a.ssid) return `${a.name}: in no network.`;
    const parts = [a.signal === undefined ? '' : `signal ${a.signal}%`, a.speed || '', (a.addresses || []).join(', ')];
    return `${a.name}: in ${a.ssid} (${parts.filter(Boolean).join(', ')}).`;
  }

  function draw() {
    // Without an adapter there is nothing to say: most servers have none.
    const has = Boolean(info && !info.unavailable && (info.adapters.length || info.network));
    $('wifi-panel').hidden = !has;
    if (!has) return;
    const lines = info.adapters.map(words);
    if (!info.adapters.length) lines.push('The Wi-Fi adapter is not there.');
    if (info.network && !info.adapters.some((a) => a.ssid === info.network.ssid)) lines.push(`${info.network.ssid} is to be joined, and is not.`);
    $('wifi-now').textContent = lines.join(' ');
    $('wifi-forget').hidden = !info.network;
    $('wifi-choose').hidden = !info.adapters.length;
  }

  // ----- Choosing one -----

  const chosen = () => $('wifi-networks').querySelector('input:checked');

  function sync() {
    const c = chosen();
    const other = Boolean(c && c.value === '');
    const open = Boolean(c && !other && c.dataset.security === 'open');
    $('wifi-name-field').hidden = !other;
    $('wifi-password-field').hidden = !c || open;
    $('wifi-join').disabled = !c || !$('wifi-country').value;
  }

  function choice(n) {
    const other = n === null;
    const box = el('input', { type: 'radio', name: 'wifi-network', value: other ? '' : n.ssid });
    box.dataset.security = other ? '' : n.security;
    box.disabled = !other && n.security === 'other';
    const small = other ? 'One that hides its name' : `Signal ${n.signal}%${n.security === 'open' ? ' · Open: everybody can listen' : n.security === 'other' ? ' · Not supported: WEP, or with a login' : ''}`;
    return el('label', { className: 'guide-choice' }, box, el('span', {}, el('strong', {}, other ? 'Another Network' : n.ssid), el('small', {}, small)));
  }

  async function look() {
    $('wifi-error').textContent = '';
    $('wifi-again').disabled = true;
    $('wifi-networks').replaceChildren(el('p', { className: 'note' }, 'Listening for networks…'));
    sync();
    const [ok, body] = await post('/api/wifi', { act: 'scan' });
    $('wifi-again').disabled = false;
    heard = ok ? body.networks : [];
    if (!ok) $('wifi-error').textContent = `${capitalise(body.error || 'nothing is heard')}.`;
    $('wifi-networks').replaceChildren(...heard.map(choice), choice(null));
    sync();
  }

  function open() {
    const list = [el('option', { value: '' }, 'Choose…'), ...(info.countries || []).map(([code, name]) => el('option', { value: code }, name))];
    $('wifi-country').replaceChildren(...list);
    // What the browser is set to is a good guess, and is seen.
    const guess = (navigator.language.split('-')[1] || '').toUpperCase();
    const known = info.network?.country || guess;
    $('wifi-country').value = (info.countries || []).some(([code]) => code === known) ? known : '';
    $('wifi-name').value = $('wifi-password').value = '';
    $('wifi-dialog').showModal();
    look();
  }

  async function join(event) {
    event.preventDefault();
    const c = chosen();
    if (!c) return;
    const hidden = c.value === '';
    const ssid = hidden ? $('wifi-name').value : c.value;
    const password = $('wifi-password-field').hidden ? '' : $('wifi-password').value;
    const button = $('wifi-join');
    button.disabled = true;
    button.textContent = 'Joining…';
    $('wifi-error').textContent = '';
    const [ok, body] = await post('/api/wifi', { act: { join: { country: $('wifi-country').value, ssid, password: password || null, hidden } } });
    button.disabled = false;
    button.textContent = 'Join';
    if (!ok) {
      $('wifi-error').textContent = `${capitalise(body.error || 'that did not work')}.`;
      return;
    }
    $('wifi-dialog').close();
    showNotice('ok', `${capitalise(body.done)}.`);
    update();
  }

  async function forget() {
    const cable = info.adapters.length && window.location.hostname && info.adapters.some((a) => (a.addresses || []).some((x) => x.split('/')[0] === window.location.hostname));
    const warn = cable ? ' You are on this page over it: without a cable, the server cannot be reached after this.' : '';
    if (!window.confirm(`Leave ${info.network.ssid}, and forget its password?${warn}`)) return;
    const [ok, body] = await post('/api/wifi', { act: 'forget' });
    showNotice(ok ? 'ok' : 'crit', `${capitalise(ok ? body.done : body.error || 'that did not work')}.`);
    update();
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'settings/network') return;
    update();
    timer = setInterval(update, EVERY_MS);
  }

  $('wifi-choose').addEventListener('click', open);
  $('wifi-again').addEventListener('click', look);
  $('wifi-forget').addEventListener('click', forget);
  $('wifi-form').addEventListener('submit', join);
  $('wifi-form').addEventListener('change', sync);
  $('wifi-dialog').addEventListener('close', () => {
    $('wifi-password').value = '';
  });

  window.paritasWifi = { show };
  show();
})();

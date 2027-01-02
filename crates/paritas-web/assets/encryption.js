// Storage › Encryption: the passphrase of a server whose disks are encrypted
// (/api/encryption). Loaded after app.js, whose helpers ($, el, capitalise,
// plural, post, session, route, showNotice, refresh) it uses. Everything from
// the server is inserted as text, and nothing that was typed is kept.
'use strict';

(() => {
  const EVERY_MS = 4000;
  let info = null;
  let timer = null;
  let drawn = '';
  let key = '';

  async function read() {
    const response = await fetch('/api/encryption', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
    const body = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(body.error || 'It could not be read what is encrypted.');
    return body.encryption;
  }

  async function update() {
    if (!session.logged_in) return;
    let error = '';
    try {
      info = await read();
    } catch (e) {
      // The status poll reports a lost connection.
      error = e instanceof TypeError ? '' : e.message;
    }
    if (route !== 'storage/encryption') return;
    $('crypt-error').hidden = !error;
    $('crypt-error').textContent = error ? `${capitalise(error)}.` : '';
    draw(Boolean(error));
  }

  function diskRow(d) {
    const notes = [];
    if (d.problem) notes.push(d.problem);
    if (!d.header_kept) notes.push('the boot drive has no copy of its header');
    const restore = d.open || !d.problem ? null : el('button', { type: 'button', className: 'button small secondary' }, 'Restore Its Header…');
    if (restore) restore.addEventListener('click', () => ask('restore', d.name));
    return el(
      'tr',
      {},
      el('th', { scope: 'row' }, capitalise(d.name)),
      el('td', {}, el('span', { className: `badge ${d.open ? 'ok' : 'warn'}` }, d.open ? 'Open' : 'Locked')),
      el('td', { className: 'warn-text' }, notes.length ? `${capitalise(notes.join('; '))}.` : ''),
      el('td', {}, restore),
    );
  }

  function draw(failed) {
    const has = info && (info.set_up || info.disks.length);
    const now = JSON.stringify([info, failed, candidates().map((a) => a.name)]);
    if (now === drawn) return;
    drawn = now;
    $('crypt-none').hidden = failed || !info || Boolean(has);
    $('crypt-waits').hidden = failed || !info?.waiting;
    $('crypt-state').hidden = failed || !has;
    drawConverting(failed);
    if (!has) return;
    $('crypt-unlock').hidden = info.waiting || info.unlocked;
    $('crypt-change').hidden = info.waiting;
    $('crypt-renew').hidden = info.waiting;
    $('crypt-alone-field').hidden = !info.set_up;
    $('crypt-alone').textContent = info.starts_alone ? 'Ask for the Passphrase at Each Start…' : 'Start by Itself…';
    $('crypt-alone-words').textContent = info.starts_alone
      ? 'A key on the boot drive opens the disks at each start. Whoever has that drive and a disk can read the disk.'
      : 'After each start, also after a power cut, the server waits for the passphrase.';
    $('crypt-words').textContent = info.waiting
      ? 'The disks are locked. What is on them cannot be read by anyone without the passphrase.'
      : info.unlocked
        ? 'The server has its passphrase until the array stops. Disks formatted now can be encrypted.'
        : 'The disks are open. Before another disk is formatted encrypted, the server needs the passphrase again.';
    $('crypt-table').hidden = !info.disks.length;
    $('crypt-empty').hidden = Boolean(info.disks.length);
    $('crypt-disks').replaceChildren(...info.disks.map(diskRow));
  }

  // ----- An array that has files -----

  // The arrays with a data disk in the clear that has files, and another one
  // for them to go to.
  function candidates() {
    const main = disksNow();
    const all = main ? [main, ...(main.beside || [])] : [];
    return all.filter((a) => (a.devices || []).length > 1 && a.devices.some((d) => d.filesystem && !d.encrypted && !d.locked));
  }

  const arrayName = (a) => (a.name ? `the Array ${a.name}` : 'the Array');

  function drawConverting(failed) {
    const c = info?.converting;
    const open = candidates();
    const offered = !failed && info?.unlocked && !info.waiting && open.length > 0;
    $('crypt-convert').hidden = !c && !offered;
    if (!c && !offered) return;
    $('crypt-convert-title').textContent = c ? `Encrypting ${c.array ? `the Array ${c.array}` : 'the Array'}` : 'An Array That Has Files';
    $('crypt-convert-text').textContent = c
      ? `${c.disk ? `${capitalise(c.disk)}: ${c.doing}` : capitalise(c.doing)}.`
      : 'Its disks can be encrypted one after the other, while it is used: each is emptied onto the others first.';
    $('crypt-convert-bar').hidden = !c || c.percent === undefined;
    $('crypt-convert-far').value = c?.percent || 0;
    $('crypt-convert-pct').textContent = `${c?.percent || 0}%`;
    const parts = c ? [c.done.length ? `Encrypted: ${c.done.join(', ')}.` : '', c.left.length ? `Still to come: ${c.left.join(', ')}.` : ''] : [];
    $('crypt-convert-left').textContent = parts.filter(Boolean).join(' ');
    $('crypt-convert-problem').hidden = !c?.problem;
    $('crypt-convert-problem').textContent = c?.problem ? `It does not go on: ${c.problem}.` : '';
    const button = (words, kind, act) => {
      const b = el('button', { type: 'button', className: `button small ${kind}` }, words);
      b.addEventListener('click', () => act(b));
      return b;
    };
    const send = (act) => async (b) => {
      b.disabled = true;
      const [ok, body] = await post('/api/encryption', { act });
      showNotice(ok ? 'ok' : 'crit', `${capitalise(ok ? body.done : body.error || 'that did not work')}.`);
      drawn = '';
      update();
    };
    $('crypt-convert-actions').replaceChildren(
      ...(c
        ? [c.problem ? button('Go On', 'primary', send('go_on')) : null, button('End It', 'secondary', send('end_converting'))].filter(Boolean)
        : open.map((a) => button(`Encrypt ${arrayName(a)}…`, 'primary', () => askConvert(a)))),
    );
  }

  let converted = null;

  function askConvert(a) {
    converted = a;
    $('crypt-convert-ask-title').textContent = `Encrypt ${arrayName(a)}`;
    $('crypt-convert-overwrite').checked = true;
    $('crypt-convert-error').textContent = '';
    $('crypt-convert-ask').showModal();
  }

  async function submitConvert(event) {
    event.preventDefault();
    const button = $('crypt-convert-submit');
    button.disabled = true;
    const act = { convert: { array: converted.name || null, overwrite: $('crypt-convert-overwrite').checked } };
    const [ok, body] = await post('/api/encryption', { act });
    button.disabled = false;
    if (!ok) {
      $('crypt-convert-error').textContent = `${capitalise(body.error || 'that did not work')}.`;
      return;
    }
    $('crypt-convert-ask').close();
    showNotice('ok', `${capitalise(body.done)}.`);
    drawn = '';
    update();
  }

  // ----- Unlocking, here and in the dialog -----

  let asked = null;

  const ASKS = {
    unlock: ['Unlock', 'Unlock', 'Disks can be formatted encrypted once the server has the passphrase.'],
    restore: [
      'Restore the Header of',
      'Restore',
      'The start of the disk, where its keys are, is damaged. The boot drive has a copy of it, which is put back. The files behind it are not touched.',
    ],
    change: ['Change the Passphrase', 'Change', 'The old one opens nothing after this. The recovery key stays as it is. No file is written anew, so it takes a few seconds for each disk.'],
    alone: [
      'Start by Itself',
      'Keep a Key There',
      'A key is kept on the boot drive, which opens the disks at each start. A disk that is sent in or stolen alone stays secret. If the boot drive, a copy of it, or the whole server is stolen with the disks, they can be read.',
    ],
    ask: ['Ask for the Passphrase at Each Start', 'Remove the Key', 'The key on the boot drive is removed, and opens nothing any more. A copy of the drive made before still has one that does: erase it, and make a new recovery key, which ends it for good.'],
    renew: ['New Recovery Key', 'Make It', 'For when the old one was lost, or seen by someone. The old one opens nothing once the new one was typed in.'],
  };

  function ask(what, disk) {
    asked = { what, disk };
    const [title, submit, intro] = ASKS[what];
    $('crypt-ask-title').textContent = disk ? `${title} ${capitalise(disk)}` : title;
    $('crypt-ask-intro').textContent = intro;
    $('crypt-ask-label').textContent = ['renew', 'alone', 'ask'].includes(what) ? 'Passphrase' : what === 'change' ? 'Passphrase as it is, or recovery key' : 'Passphrase, or recovery key';
    $('crypt-ask-change').hidden = what !== 'change';
    forgetAsked();
    $('crypt-ask-error').textContent = '';
    $('crypt-ask-submit').textContent = submit;
    $('crypt-ask').showModal();
    $('crypt-ask-secret').focus();
  }

  function forgetSuggested() {
    for (const b of document.querySelectorAll('[data-crypt-suggest]')) {
      b.textContent = 'Suggest Random Words';
      $(b.dataset.cryptSuggest).textContent = '';
    }
  }

  function forgetAsked() {
    forgetSuggested();
    for (const id of ['crypt-ask-secret', 'crypt-ask-new', 'crypt-ask-again']) $(id).value = '';
  }

  async function send(act, field, button, error) {
    const words = button.textContent;
    button.disabled = true;
    button.textContent = 'Opening the Disks…';
    error.textContent = '';
    const [ok, body] = await post('/api/encryption', { act });
    button.disabled = false;
    button.textContent = words;
    if (!ok) {
      error.textContent = `${capitalise(body.error || 'that did not work')}.`;
      field.select();
      return false;
    }
    field.value = '';
    showNotice('ok', `${capitalise(body.done)}.`);
    drawn = '';
    update();
    refresh();
    return true;
  }

  async function unlock(event) {
    event.preventDefault();
    const field = $('crypt-secret');
    await send({ unlock: { secret: field.value } }, field, $('crypt-open'), $('crypt-open-error'));
  }

  async function submitAsk(event) {
    event.preventDefault();
    const field = $('crypt-ask-secret');
    const secret = field.value;
    const error = $('crypt-ask-error');
    if (asked.what === 'renew') {
      const [ok, body] = await post('/api/encryption', { act: { renew_key: { now: secret } } });
      if (!ok) {
        error.textContent = `${capitalise(body.error || 'that did not work')}.`;
        return;
      }
      $('crypt-ask').close();
      forget();
      $('crypt-setup-title').textContent = 'New Recovery Key';
      $('crypt-setup').showModal();
      showKey(body.recovery_key);
      return;
    }
    if (asked.what === 'change' && $('crypt-ask-new').value !== $('crypt-ask-again').value) {
      error.textContent = 'The two new ones are not the same.';
      return;
    }
    const act = {
      restore: { restore_header: { disk: asked.disk, secret } },
      change: { change: { now: secret, new: $('crypt-ask-new').value } },
      unlock: { unlock: { secret } },
      alone: { start_alone: { now: secret, on: true } },
      ask: { start_alone: { now: secret, on: false } },
    }[asked.what];
    if (await send(act, field, $('crypt-ask-submit'), error)) $('crypt-ask').close();
  }

  // ----- Choosing the passphrase -----

  function step(n) {
    for (const i of [1, 2, 3]) $(`crypt-step-${i}`).hidden = i !== n;
    $('crypt-setup-next').textContent = ['Next', 'I Have Written It Down', 'Use It'][n - 1];
    $('crypt-setup-next').dataset.step = n;
    $('crypt-key-print').hidden = n !== 2;
    $('crypt-setup-error').textContent = '';
  }

  function forget() {
    key = '';
    for (const id of ['crypt-new', 'crypt-again', 'crypt-key-typed']) $(id).value = '';
    $('crypt-key').textContent = '';
    forgetSuggested();
  }

  function showKey(made) {
    key = made;
    $('crypt-key').textContent = key;
    step(2);
  }

  function setup() {
    forget();
    $('crypt-setup-title').textContent = 'Choose a Passphrase';
    step(1);
    $('crypt-setup').showModal();
    $('crypt-new').focus();
  }

  async function next(event) {
    event.preventDefault();
    const button = $('crypt-setup-next');
    const error = $('crypt-setup-error');
    const at = Number(button.dataset.step);
    if (at === 1) {
      if ($('crypt-new').value !== $('crypt-again').value) {
        error.textContent = 'The two are not the same.';
        return;
      }
      button.disabled = true;
      const [ok, body] = await post('/api/encryption', { act: { prepare: { passphrase: $('crypt-new').value } } });
      button.disabled = false;
      if (!ok) {
        error.textContent = `${capitalise(body.error || 'that did not work')}.`;
        return;
      }
      showKey(body.recovery_key);
    } else if (at === 2) {
      step(3);
      $('crypt-key-typed').focus();
    } else {
      button.disabled = true;
      const [ok, body] = await post('/api/encryption', { act: { set_up: { recovery: $('crypt-key-typed').value } } });
      button.disabled = false;
      if (!ok) {
        error.textContent = `${capitalise(body.error || 'that did not work')}.`;
        return;
      }
      $('crypt-setup').close();
      showNotice('ok', `${capitalise(body.done)}.`);
      update();
    }
  }

  // Words to write down and type in: not filled in, as they have to be known.
  async function suggest(event) {
    const button = event.currentTarget;
    const [ok, body] = await post('/api/encryption', { act: 'suggest' });
    $(button.dataset.cryptSuggest).textContent = ok ? body.done : capitalise(body.error || 'that did not work');
    if (ok) button.textContent = 'Suggest Others';
  }

  function print() {
    const page = window.open('', '_blank', 'width=640,height=480');
    if (!page) return;
    page.document.title = 'Recovery key';
    const line = (text, style) => {
      const p = page.document.createElement('p');
      p.textContent = text;
      p.style.cssText = style;
      page.document.body.append(p);
    };
    line(`Recovery key of the encrypted disks of ${window.location.hostname}`, 'font: 16px sans-serif');
    line(key, 'font: bold 20px monospace');
    line('It opens the disks without the passphrase. Keep it away from the server.', 'font: 14px sans-serif');
    page.print();
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'storage/encryption') return;
    drawn = '';
    update();
    timer = setInterval(update, EVERY_MS);
  }

  for (const b of document.querySelectorAll('[data-crypt-suggest]')) b.addEventListener('click', suggest);
  $('crypt-setup-open').addEventListener('click', setup);
  $('crypt-setup-form').addEventListener('submit', next);
  $('crypt-setup').addEventListener('close', forget);
  $('crypt-key-print').addEventListener('click', print);
  $('crypt-unlock').addEventListener('click', () => ask('unlock'));
  $('crypt-unlock-form').addEventListener('submit', unlock);
  $('crypt-ask-form').addEventListener('submit', submitAsk);
  $('crypt-convert-form').addEventListener('submit', submitConvert);
  $('crypt-ask').addEventListener('close', forgetAsked);
  $('crypt-change').addEventListener('click', () => ask('change'));
  $('crypt-renew').addEventListener('click', () => ask('renew'));
  $('crypt-alone').addEventListener('click', () => ask(info.starts_alone ? 'ask' : 'alone'));

  // The switch in the dialogs that make a cache or a pool: on beside an encrypted
  // array, and for a cache not to be turned off there, as its files wait on it.
  async function offer(what, must) {
    const box = $(`${what}-encrypt`);
    const note = $(`${what}-encrypt-note`);
    box.checked = false;
    box.disabled = true;
    note.textContent = '';
    const state = await read().catch(() => null);
    const arrays = [disksNow(), ...(disksNow()?.beside || [])];
    const sealed = arrays.some((a) => a?.devices?.some((d) => d.encrypted));
    const ready = Boolean(state?.unlocked);
    box.checked = sealed;
    box.disabled = !ready || (sealed && must);
    note.textContent = !ready
      ? `${sealed && must ? 'It has to be encrypted, as the array is' : 'To encrypt it'}: choose a passphrase, or give it, under Storage › Encryption first.`
      : sealed
        ? 'The array is encrypted: without this, files kept here could be read from the disk.'
        : 'Without the passphrase and the recovery key, nobody can read what is on it. The server waits for the passphrase at every start then.';
  }

  window.paritasEncryption = {
    show,
    offer,
    // For the dialog that formats a disk.
    state: () => read().catch(() => null),
  };
  show();
})();

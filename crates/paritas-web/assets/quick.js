// Quick Actions, in the bar at the top of every page: the arrays stopped and
// started, and the server turned off or started anew. Loaded after app.js,
// whose helpers ($, el, post, capitalise, showNotice, lastStatus, session,
// power, startArray, refresh) it uses. Everything from the server is inserted
// as text.
'use strict';

(() => {
  // As read when the menu was opened: what it offers does not change under the
  // pointer.
  let arrays = [];
  let managed = false;
  let busy = false;

  const may = (path) => session.logged_in && paritasPeople.mayAsk(path, 'POST');
  const isOpen = () => !$('quick-menu').hidden;

  // Called with every status: who may do none of it has no menu.
  function show() {
    $('quick-wrap').hidden = !may('/api/stop');
    if ($('quick-wrap').hidden) close();
  }

  function item(words, hint, act, kind = '') {
    const b = el('button', { type: 'button', className: `quick-item ${kind}`, disabled: busy }, el('strong', {}, words), hint ? el('small', {}, hint) : null);
    b.addEventListener('click', () => {
      close();
      act(b);
    });
    return b;
  }

  async function onArray(action, a) {
    if (action === 'stop' && !window.confirm(`Stop ${a.name}? Its disks leave the shares until it is started again. The other arrays go on.`)) return;
    busy = true;
    showNotice('info', `${a.name} is being ${action === 'stop' ? 'stopped' : 'started'}…`);
    const [ok, said] = await post('/api/arrays/act', { action, array: a.uuid });
    busy = false;
    showNotice(ok ? 'ok' : 'crit', `${capitalise(ok ? said.done : said.error || 'That did not work')}.`);
    refresh();
  }

  function stopAll() {
    $('stop-error').textContent = '';
    $('stop-dialog').showModal();
  }

  function arrayItems() {
    if (!lastStatus) return [];
    const known = arrays.filter((a) => a.name);
    const several = known.length > 1;
    if (!lastStatus.running) {
      if (!lastStatus.stopped || !lastStatus.stopped.array_uuid) {
        return [item('Create a New Array…', 'There is none yet', () => (location.hash = '#/storage/assign'))];
      }
      return [item(several ? 'Start Arrays' : 'Start Array', 'The disks, the shares and what uses them', startArray)];
    }
    // The first one is what the others, the shares and Docker count on: it
    // stops with all of them.
    return [
      item(several ? 'Stop All Arrays…' : 'Stop Array…', 'Ends the shares, containers and machines', stopAll),
      ...known.slice(1).filter((a) => a.served || a.connected).map((a) => (a.served ? item(`Stop ${a.name}…`, 'The others go on', () => onArray('stop', a)) : item(`Start ${a.name}`, 'Beside the others', () => onArray('start', a)))),
    ];
  }

  function powerItems() {
    if (!managed) return [el('p', { className: 'note' }, 'This is not the Paritas OS: the system is shut down and rebooted with its own tools.')];
    const away = 'The array stops first. The shares and this page are away';
    return [
      item('Reboot…', 'Back in a few minutes', (b) => power(b, '/api/system/restart', `Reboot the server now? ${away} until it is back, in a few minutes.`, 'The server could not be rebooted.')),
      item('Shut Down…', 'Until it is turned on again', (b) => power(b, '/api/system/off', `Shut the server down now? ${away} until someone turns it on again, at its power button.`, 'The server could not be shut down.'), 'danger'),
    ];
  }

  function draw() {
    $('quick-list').replaceChildren(
      el('div', { role: 'group', ariaLabel: 'Arrays' }, ...arrayItems()),
      el('div', { role: 'group', ariaLabel: 'Server' }, ...powerItems()),
    );
  }

  async function read(url) {
    try {
      const response = await fetch(url, { cache: 'no-store' });
      return response.ok ? await response.json() : {};
    } catch {
      return {};
    }
  }

  async function open() {
    $('quick-menu').hidden = false;
    $('quick').setAttribute('aria-expanded', 'true');
    $('quick-list').replaceChildren(el('p', { className: 'note' }, 'Looking…'));
    const [its, system] = await Promise.all([read('/api/arrays'), read('/api/system')]);
    arrays = its.arrays || [];
    managed = Boolean((system.system || system).managed);
    if (!isOpen()) return;
    draw();
    $('quick-list').querySelector('button')?.focus();
  }

  function close() {
    $('quick-menu').hidden = true;
    $('quick').setAttribute('aria-expanded', 'false');
  }

  $('quick').addEventListener('click', () => (isOpen() ? close() : open()));
  document.addEventListener('click', (event) => {
    if (isOpen() && !event.target.closest('#quick-wrap')) close();
  });
  document.addEventListener('keydown', (event) => {
    if (!isOpen()) return;
    if (event.key === 'Escape') {
      close();
      $('quick').focus();
      return;
    }
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    const all = [...$('quick-list').querySelectorAll('button')];
    if (!step || !all.length) return;
    event.preventDefault();
    const at = all.indexOf(document.activeElement);
    all[(at + step + all.length) % all.length].focus();
  });

  window.paritasQuick = { show };
})();

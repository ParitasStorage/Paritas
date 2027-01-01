// The virtual machines' pages: every machine, each on a page of its own
// with its screen, and their settings; and the Packages page. The screen is
// a VNC client (RFB 3.8) of the page's own, whose bytes the server relays
// as it does the Console's. Loaded after app.js, whose helpers ($, el,
// human, capitalise, post, session, route, pageArg, lastStatus, setMark,
// showNotice) it uses. Everything from the server is inserted as text.
'use strict';

(() => {
  const isVmPage = () => route === 'vms' || route.startsWith('vms/');
  let info = null;
  let timer = null;
  const drawn = {};
  let editing = null;
  let removing = null;
  let settingsTouched = false;

  // [action, label, title, whether it fits a machine in that state]
  const ACTIONS = [
    ['start', 'Start', 'Turn it on', (s) => s === 'stopped'],
    ['shutdown', 'Shut Down', 'Press its power button, so that its system shuts down', (s) => s !== 'stopped'],
    ['pause', 'Pause', 'Stop it where it is, keeping its memory', (s) => s === 'running'],
    ['resume', 'Resume', 'Go on after a pause', (s) => s === 'paused'],
    ['reset', 'Reset', 'Press its reset button: what it had not written is lost', (s) => s !== 'stopped'],
    ['force-off', 'Force Off', 'Cut its power: what it had not written is lost', (s) => s !== 'stopped'],
  ];
  const NETWORKS = { lan: 'Local network', private: 'Private network' };

  async function getJson(url) {
    try {
      const response = await fetch(url, { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
      const body = await response.json().catch(() => ({}));
      return [response.ok, response.ok ? body : { error: body.error || `The web server answered ${response.status}.` }];
    } catch (e) {
      return [false, { error: 'Cannot reach the server.' }];
    }
  }

  const memory = (mib) => human(mib * 1048576);
  // What a machine takes, filled in as it changes (usage.js).
  const usage = (m, of) => window.paritasUsage.value('machines', m.name, of);
  const machineLink = (name) => el('a', { href: `#/vms/machines/${encodeURIComponent(name)}` }, name);

  function badge(m) {
    if (m.busy) return el('span', { className: 'badge busy' }, capitalise(m.busy));
    const tone = m.state === 'running' ? 'ok' : m.state === 'paused' ? 'warn' : 'off';
    return el('span', { className: `badge ${tone}` }, capitalise(m.state));
  }

  function words(d) {
    if (d.unavailable) return d.unavailable;
    if (!d.enabled) return 'Virtual machines are off.';
    if (d.error) return `Virtual machines cannot run: ${d.error}`;
    if (!d.ready) return 'Virtual machines are on, and run while the array is started.';
    return `Virtual machines are on, their disks in ${d.folder}.`;
  }

  async function load() {
    const [ok, body] = await getJson('/api/vms');
    info = ok ? body.vms : null;
    const page = document.querySelector(`.page[data-page="${route}"]`);
    for (const e of page ? page.querySelectorAll('[data-vm-error]') : []) {
      e.hidden = ok;
      e.textContent = ok ? '' : capitalise(body.error);
    }
    const failed = info ? info.machines.filter((m) => m.error).length : 0;
    setMark('vms', failed ? String(failed) : info && info.error ? '!' : '', 'crit');
  }

  function drawState() {
    const page = document.querySelector(`.page[data-page="${route}"]`);
    for (const s of page ? page.querySelectorAll('[data-vm-state]') : []) {
      s.hidden = !info || (info.ready && info.accelerated);
      if (!info) continue;
      const slow = info.ready && !info.accelerated;
      s.className = `callout ${slow ? 'warn' : 'info'}`;
      s.replaceChildren(slow ? 'The processor’s virtualization is off, so machines are emulated and very slow: turn on VT-x, AMD-V or SVM in the server’s BIOS.' : words(info), ' ', slow || info.unavailable ? '' : el('a', { href: '#/vms/settings' }, 'VM Settings'));
    }
  }

  // ----- Every machine -----

  function buttons(m, small) {
    return ACTIONS.filter(([a, , , fits]) => fits(m.state) || (!small && (a === 'start' || a === 'shutdown'))).map(([action, label, title, fits]) => {
      const b = el('button', { type: 'button', className: `button small ${action === 'force-off' ? 'danger-outline' : 'secondary'}`, title, disabled: !info.ready || Boolean(m.busy && action !== 'force-off') || !fits(m.state) }, label);
      b.addEventListener('click', async () => {
        const harsh = action === 'force-off' || action === 'reset';
        if (harsh && !window.confirm(`${label} ${m.name}? What its system has not written to its disk is lost.`)) return;
        b.disabled = true;
        const [ok, res] = await post('/api/vms/action', { name: m.name, action });
        showNotice(ok ? 'ok' : 'crit', ok ? res.done : capitalise(res.error || 'Not done.'));
        refresh(true);
      });
      return b;
    });
  }

  function drawList() {
    const key = JSON.stringify(info);
    if (drawn.list === key) return;
    drawn.list = key;
    const all = info ? info.machines : [];
    $('vm-add').hidden = !info || !info.ready;
    $('vm-table').hidden = !all.length;
    $('vm-none').hidden = !info || Boolean(info.unavailable) || all.length > 0;
    $('vm-rows').replaceChildren(
      ...all.map((m) =>
        el(
          'tr',
          {},
          el('td', {}, machineLink(m.name), m.error ? ' ' : null, m.error ? el('span', { className: 'badge crit', title: m.error }, 'Failed') : null),
          el('td', {}, badge(m)),
          el('td', {}, String(m.cpus)),
          el('td', { className: 'usage-col' }, usage(m, 'cpu')),
          el('td', {}, memory(m.memory_mib)),
          el('td', { className: 'usage-col' }, usage(m, 'memory')),
          el('td', {}, m.disk_gib ? `${m.disk_gib} GiB` : '—', m.disk_used ? el('span', { className: 'muted' }, `, ${human(m.disk_used)} used`) : null),
          el('td', { className: 'mono' }, m.addresses.map((a) => a.address).join(', ') || '—'),
          el('td', {}, el('div', { className: 'docker-actions' }, ...buttons(m, true).filter((b) => /^(Start|Shut Down|Resume)$/.test(b.textContent)))),
        ),
      ),
    );
    const used = all.filter((m) => m.state !== 'stopped').reduce((n, m) => n + m.memory_mib, 0);
    $('vm-summary').textContent = info && info.ready ? `${all.filter((m) => m.state !== 'stopped').length} of ${all.length} running, with ${memory(used)} of memory; ${memory(info.memory_free_mib)} free for more.` : '';
  }

  // ----- A machine -----

  function drawMachine() {
    const m = info && info.machines.find((x) => x.name === pageArg);
    $('vm-title').textContent = pageArg || 'Virtual machine';
    document.title = `${pageArg} · Virtual Machines · Paritas`;
    $('vm-missing').hidden = !info || Boolean(m);
    $('vm-panels').hidden = !m;
    if (!m) {
      screen.leave();
      return;
    }
    screen.follow(m);
    const key = JSON.stringify([m, info.ready, info.tools]);
    if (drawn.machine === key) return;
    drawn.machine = key;
    $('vm-badge').replaceChildren(badge(m));
    $('vm-failed').hidden = !m.error;
    $('vm-failed').textContent = m.error ? capitalise(m.error) : '';
    const about = templateNote(m);
    $('vm-template-note').hidden = !about;
    $('vm-template-note').replaceChildren(...(about ? [about] : []));
    const facts = [
      ['Processors', el('span', {}, String(m.cpus), ...(m.state === 'stopped' ? [] : ['; ', usage(m, 'cpu'), ' of all the server’s in use']))],
      ['Memory', el('span', {}, memory(m.memory_mib), ...(m.state === 'stopped' ? [] : ['; ', usage(m, 'memory'), ' in use']))],
      ['Disk', m.disk_gib ? `${m.disk_gib} GiB${m.disk_used ? `, ${human(m.disk_used)} used` : ''}` : 'None'],
      ['Disk file', m.disk_path ? el('code', {}, m.disk_path) : null],
      ['CD drive', m.tools_disc ? 'The guest tools’ disc' : m.iso ? el('code', {}, m.iso) : 'Empty'],
      ['Firmware', m.secure ? 'UEFI with Secure Boot, and a TPM 2.0' : m.uefi ? 'UEFI' : 'BIOS'],
      ['Hardware for', m.os === 'windows' ? 'Windows' : 'Linux'],
      [m.nics.length > 1 ? 'Network cards' : 'Network card', m.nics.length ? el('span', {}, ...m.nics.flatMap((c, i) => [i ? el('br') : null, nicWords(c, (m.through || [])[i]), ' ', el('code', {}, c.mac)]).filter(Boolean)) : 'None'],
      ['Addresses', m.addresses.length ? el('span', { className: 'mono' }, m.addresses.map((a) => a.address).join(', ')) : m.state === 'stopped' || !m.nics.length ? null : 'Not known: on the local network, they show once it has guest tools'],
      ['Guest tools', m.state === 'stopped' ? null : guestTools(m)],
      ['PCIe devices', (m.pci || []).length ? el('span', {}, ...m.pci.flatMap((p, i) => [i ? el('br') : null, p.name || p.slot]).filter(Boolean)) : null],
      ['USB devices', (m.usb || []).length ? el('span', {}, ...m.usb.flatMap((u, i) => [i ? el('br') : null, usbName(u), m.usb_there && m.usb_there.length ? (m.usb_there[i] ? null : ' (not plugged in)') : null]).filter(Boolean)) : null],
      ['Starts with the array', m.autostart ? 'Yes' : 'No'],
    ];
    $('vm-facts').replaceChildren(...facts.filter(([, v]) => v !== null).flatMap(([k, v]) => [el('dt', {}, k), el('dd', {}, v)]));
    const edit = el('button', { type: 'button', className: 'button small secondary', disabled: m.state !== 'stopped' || Boolean(m.busy) || !info.ready, title: 'Its hardware is changed while it is off' }, 'Edit…');
    edit.addEventListener('click', () => openEdit(m));
    const remove = el('button', { type: 'button', className: 'button small danger-outline', disabled: m.state !== 'stopped' || Boolean(m.busy) }, 'Remove…');
    remove.addEventListener('click', () => openRemove(m));
    $('vm-actions').replaceChildren(...buttons(m, false), el('span', { className: 'spacer' }), edit, remove);
  }

  // ----- Guest tools -----

  function guestTools(m) {
    if (m.guest) return `Installed${m.guest.system ? `: ${m.guest.system}` : ''} (version ${m.guest.agent})`;
    const open = el('button', { type: 'button', className: 'button small secondary' }, 'Install Guest Tools…');
    open.addEventListener('click', () => openTools(m));
    const words = m.os === 'windows' && info.tools.fetching != null ? `Downloading, ${info.tools.fetching}%` : 'Not found';
    const out = el('button', { type: 'button', className: 'button small secondary' }, 'Take the Disc Out');
    out.addEventListener('click', () => disc(m.name, 'eject-tools', out));
    return el('span', { className: 'with-button' }, words, m.tools_disc ? out : open);
  }

  // One with tools may still have their disc.
  async function disc(name, action, button) {
    button.disabled = true;
    const [ok, res] = await post('/api/vms/action', { name, action });
    button.disabled = false;
    if (ok || !$('vm-tools-dialog').open) showNotice(ok ? 'ok' : 'crit', capitalise(ok ? res.done : res.error || 'Not done.'));
    if (ok) $('vm-tools-dialog').close();
    else $('vm-tools-error').textContent = capitalise(res.error || 'Not done.');
    refresh(true);
  }

  const toolsLine = () => {
    const c = info.tools.commands[$('vm-tools-system').value];
    return c.steps.map((s) => ($('vm-tools-root').checked ? s : `sudo ${s}`)).join(' && ');
  };

  function openTools(m) {
    const windows = m.os === 'windows';
    $('vm-tools-title').textContent = `Install Guest Tools in ${m.name}`;
    $('vm-tools-error').textContent = '';
    $('vm-tools-linux').hidden = $('vm-tools-copy').hidden = $('vm-tools-type').hidden = windows;
    $('vm-tools-windows').hidden = $('vm-tools-disc').hidden = !windows;
    if (windows) {
      $('vm-tools-fetch').textContent = info.tools.have ? '' : `The server downloads it first (${human(info.tools.bytes)}, from fedorapeople.org), and keeps it for other machines.`;
      $('vm-tools-disc').disabled = info.tools.fetching != null;
    } else {
      const file = (m.iso || '').toLowerCase();
      const guess = info.tools.commands.findIndex((c) => c.known_by.some((w) => `${m.name} ${file}`.includes(w)));
      $('vm-tools-system').replaceChildren(...info.tools.commands.map((c, i) => el('option', { value: String(i) }, c.system)));
      $('vm-tools-system').value = String(Math.max(0, guess));
      $('vm-tools-line').textContent = toolsLine();
      $('vm-tools-type').disabled = !(screen.vnc && screen.vnc.live);
    }
    $('vm-tools-dialog').machine = m.name;
    $('vm-tools-dialog').showModal();
  }

  for (const id of ['vm-tools-system', 'vm-tools-root']) $(id).addEventListener('change', () => ($('vm-tools-line').textContent = toolsLine()));
  $('vm-tools-disc').addEventListener('click', () => disc($('vm-tools-dialog').machine, 'insert-tools', $('vm-tools-disc')));
  $('vm-tools-copy').addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText($('vm-tools-line').textContent);
      showNotice('ok', 'Copied.');
    } catch {
      $('vm-tools-error').textContent = 'The browser did not allow copying: select the line, and copy it.';
    }
  });
  $('vm-tools-type').addEventListener('click', () => {
    const text = $('vm-tools-line').textContent;
    $('vm-tools-dialog').close();
    canvas.scrollIntoView({ block: 'center' });
    canvas.focus({ preventScroll: true });
    if (screen.vnc) screen.vnc.type(text);
  });

  function nicWords(c, through) {
    const way = through || c.interface;
    return [NETWORKS[c.network], c.vlan ? `VLAN ${c.vlan}` : '', c.trunk ? 'trunk' : '', way ? `through ${way}` : ''].filter(Boolean).join(', ');
  }

  // ----- Making and changing one -----

  // The server's interfaces, but for VLANs' own: a card names its VLAN.
  let interfaces = [];
  let nicCount = 0;

  // One network card's fields; its `nic()` is what they say.
  function nicRow(c) {
    nicCount += 1;
    const field = (name, label, input, note) => {
      input.id = `vm-nic-${nicCount}-${name}`;
      return el('div', {}, el('label', { htmlFor: input.id }, label), input, note ? el('p', { className: 'dialog-note' }, note) : null);
    };
    const choose = (options, value) => {
      const s = el('select', {}, ...options.map(([v, words]) => el('option', { value: v }, words)));
      s.value = value;
      return s;
    };
    const network = choose([['lan', 'Local network'], ['private', 'Private network']], c.network || 'lan');
    const names = () => [...new Set([...interfaces, ...(c.interface ? [c.interface] : [])])];
    const on = choose([['', 'Automatic'], ...names().map((n) => [n, n])], c.interface || '');
    const tag = choose([['none', 'None: untagged'], ['one', 'On one VLAN'], ['trunk', 'All, tagged (a trunk)']], c.trunk ? 'trunk' : c.vlan ? 'one' : 'none');
    const id = el('input', { type: 'number', min: 1, max: 4094, step: 1, value: c.vlan || '', placeholder: '20' });
    const model = choose([['', 'Automatic'], ['virtio', 'VirtIO: fast, needs drivers'], ['intel', 'Intel gigabit']], c.model || '');
    const mac = el('input', { type: 'text', autocomplete: 'off', spellcheck: false, value: c.mac || '', placeholder: 'Made up' });
    const remove = el('button', { type: 'button', className: 'button small danger-outline' }, 'Remove');
    const idField = field('vlan', 'VLAN ID', id);
    const trunkNote = el('p', { className: 'dialog-note vm-nic-wide' }, 'The machine gets the untagged traffic, and every VLAN’s with its tag, except VLANs this server is on itself through that interface.');
    const lan = [field('interface', 'Through the server’s', on), field('tag', 'VLANs', tag), idField];
    const row = el('fieldset', { className: 'vm-nic' }, field('network', 'Network', network), ...lan, field('model', 'Card', model), field('mac', 'MAC address', mac), trunkNote, remove);
    const show = () => {
      for (const f of lan) f.hidden = network.value !== 'lan';
      idField.hidden = network.value !== 'lan' || tag.value !== 'one';
      trunkNote.hidden = network.value !== 'lan' || tag.value !== 'trunk';
    };
    row.nic = () => ({
      network: network.value,
      ...(mac.value.trim() ? { mac: mac.value.trim() } : {}),
      ...(model.value ? { model: model.value } : {}),
      ...(network.value === 'lan' && on.value ? { interface: on.value } : {}),
      ...(network.value === 'lan' && tag.value === 'one' ? { vlan: Number(id.value) || 0 } : {}),
      ...(network.value === 'lan' && tag.value === 'trunk' ? { trunk: true } : {}),
    });
    row.offer = () => {
      const chosen = on.value;
      on.replaceChildren(...[['', 'Automatic'], ...names().map((n) => [n, n])].map(([v, words]) => el('option', { value: v }, words)));
      on.value = chosen;
    };
    network.addEventListener('change', show);
    tag.addEventListener('change', show);
    remove.addEventListener('click', () => {
      row.remove();
      syncEdit();
      $('vm-edit-nic-add').focus();
    });
    show();
    return row;
  }

  const usbName = (u) => u.name || `USB device ${u.id}`;
  const usbKey = (u) => JSON.stringify([u.id, u.serial || '', u.port || '']);

  // The devices to choose from: those there are, and those it was given
  // that are not plugged in now.
  function drawUsb(m) {
    const given = (m && m.usb) || [];
    const there = info.usb || [];
    const has = new Set(given.map(usbKey));
    const others = new Map();
    for (const o of info.machines) if (!m || o.name !== m.name) for (const u of o.usb || []) others.set(usbKey(u), o.name);
    const row = (u, words) => {
      const box = el('input', { type: 'checkbox', checked: has.has(usbKey(u)) });
      const { id, serial, port, name } = u;
      box.pick = { id, name, ...(serial ? { serial } : {}), ...(port ? { port } : {}) };
      return el('label', { className: 'confirm' }, box, el('span', {}, usbName(u), ' ', el('span', { className: 'muted' }, words)));
    };
    const rows = there.map((u) => {
      const other = others.get(usbKey(u));
      return row(u, `${u.id}, port ${u.at}${other ? `; ${other} is given it too: the first started has it` : ''}`);
    });
    const now = new Set(there.map(usbKey));
    for (const u of given) if (!now.has(usbKey(u))) rows.push(row(u, `${u.id}, not plugged in now`));
    $('vm-edit-usb').replaceChildren(...(rows.length ? rows : [el('p', { className: 'muted' }, 'None is plugged in that a machine can have.')]));
  }

  // The PCI devices to choose from, those it was given that are not there
  // now, and why the others cannot be chosen.
  function drawPci(m) {
    const given = (m && m.pci) || [];
    const all = info.pci_devices || [];
    const has = (p) => given.some((g) => g.slot === p.slot && g.id === p.id);
    const row = (p, words) => {
      const box = el('input', { type: 'checkbox', checked: has(p) });
      box.pick = { slot: p.slot, id: p.id, name: p.name };
      return el('label', { className: 'confirm' }, box, el('span', {}, p.name || p.slot, ' ', el('span', { className: 'muted' }, words)));
    };
    const rows = all.filter((c) => !c.refused || has(c)).map((c) => {
      const other = info.machines.find((o) => (!m || o.name !== m.name) && (o.pci || []).some((p) => p.slot === c.slot));
      const words = [c.slot.replace(/^0000:/, ''), (c.with || []).length ? `with ${c.with.join(', ')}` : '', c.note, c.refused ? `it stays with the server: ${c.refused}` : '', other ? `${other.name} is given it too: only one can run at a time` : ''];
      return row(c, words.filter(Boolean).join('; '));
    });
    for (const p of given) if (!all.some((c) => c.slot === p.slot && c.id === p.id)) rows.push(row(p, `${p.slot.replace(/^0000:/, '')}, not there now`));
    $('vm-edit-pci').replaceChildren(...(rows.length ? rows : [el('p', { className: 'muted' }, info.pci_unavailable ? `None can be given: ${info.pci_unavailable}.` : 'There is none that a machine can have.')]));
    const kept = all.filter((c) => c.refused && !has(c));
    $('vm-edit-pci-kept').hidden = !kept.length;
    $('vm-edit-pci-refused').replaceChildren(...kept.map((c) => el('li', {}, c.name, ' ', el('span', { className: 'muted' }, c.refused))));
  }

  async function openEdit(m) {
    editing = m ? m.name : null;
    $('vm-edit-title').textContent = m ? `Edit ${m.name}` : 'Add a Virtual Machine';
    $('vm-edit-error').textContent = '';
    $('vm-edit-name').value = m ? m.name : '';
    $('vm-edit-name').disabled = Boolean(m);
    $('vm-edit-os').value = m ? m.os : 'linux';
    $('vm-edit-cpus').max = info.cpus;
    $('vm-edit-cpus').value = m ? m.cpus : Math.min(2, info.cpus);
    $('vm-edit-memory').value = m ? m.memory_mib / 1024 : 2;
    $('vm-edit-memory-note').textContent = `GiB, of the server’s ${memory(info.memory_mib)}; ${memory(info.memory_free_mib)} are free now.`;
    $('vm-edit-disk').value = m ? m.disk_gib : 32;
    $('vm-edit-disk').min = m ? m.disk_gib : 0;
    $('vm-edit-iso').value = (m && m.iso) || '';
    $('vm-edit-image').value = '';
    $('vm-edit-image-row').hidden = Boolean(m);
    $('vm-edit-firmware').value = m && m.secure ? 'secure' : m && !m.uefi ? 'bios' : 'uefi';
    $('vm-edit-nics').replaceChildren(...(m ? m.nics : [{}]).map(nicRow));
    $('vm-edit-autostart').checked = Boolean(m && m.autostart);
    $('vm-edit-submit').textContent = m ? 'Save' : 'Add';
    drawUsb(m);
    drawPci(m);
    syncEdit();
    $('vm-edit-dialog').showModal();
    $(m ? 'vm-edit-cpus' : 'vm-edit-name').focus();
    const [[okI, images], [okS, system]] = await Promise.all([getJson('/api/vms/images'), getJson('/api/system')]);
    const isDisc = (i) => /\.iso$/i.test(i);
    if (okI) {
      $('vm-images').replaceChildren(...images.images.filter(isDisc).map((i) => el('option', { value: i })));
      $('vm-disk-images').replaceChildren(...images.images.filter((i) => !isDisc(i)).map((i) => el('option', { value: i })));
    }
    if (okS) {
      interfaces = system.system.interfaces.filter((i) => !i.vlan).map((i) => i.name);
      for (const row of $('vm-edit-nics').children) row.offer();
    }
  }

  function syncEdit() {
    const cards = $('vm-edit-nics').childElementCount;
    $('vm-edit-nics-none').hidden = cards > 0;
    $('vm-edit-nic-add').disabled = cards >= 8;
    $('vm-edit-windows').hidden = $('vm-edit-os').value !== 'windows';
  }

  // A new machine for Windows gets what Windows 11's installer asks for, as
  // far as nothing else was chosen.
  function chooseOs() {
    if (!editing) {
      const windows = $('vm-edit-os').value === 'windows';
      for (const [id, linux, win] of [['vm-edit-memory', '2', '4'], ['vm-edit-disk', '32', '64'], ['vm-edit-firmware', 'uefi', 'secure']]) {
        if ($(id).value === (windows ? linux : win)) $(id).value = windows ? win : linux;
      }
    }
    syncEdit();
  }

  async function submitEdit(event) {
    event.preventDefault();
    const name = editing || $('vm-edit-name').value.trim();
    const number = (id) => Number($(id).value);
    const problem = !name ? 'Give it a name.' : !(number('vm-edit-cpus') >= 1) ? 'Give it a processor or more.' : !(number('vm-edit-memory') > 0) ? 'Give it some memory.' : '';
    if (problem) {
      $('vm-edit-error').textContent = problem;
      return;
    }
    const spec = {
      name,
      os: $('vm-edit-os').value,
      cpus: Math.round(number('vm-edit-cpus')),
      memory_mib: Math.round(number('vm-edit-memory') * 1024),
      disk_gib: Math.round(number('vm-edit-disk') || 0),
      uefi: $('vm-edit-firmware').value !== 'bios',
      secure: $('vm-edit-firmware').value === 'secure',
      nics: [...$('vm-edit-nics').children].map((r) => r.nic()),
      autostart: $('vm-edit-autostart').checked,
      usb: [...$('vm-edit-usb').querySelectorAll('input:checked')].map((b) => b.pick),
      pci: [...$('vm-edit-pci').querySelectorAll('input:checked')].map((b) => b.pick),
    };
    const iso = $('vm-edit-iso').value.trim();
    const image = editing ? '' : $('vm-edit-image').value.trim();
    if (image) spec.image = image;
    if (iso) spec.iso = iso;
    $('vm-edit-submit').disabled = true;
    const [ok, res] = await post('/api/vms/save', { new: !editing, spec });
    $('vm-edit-submit').disabled = false;
    if (!ok) {
      $('vm-edit-error').textContent = capitalise(res.error || 'Not saved.');
      return;
    }
    $('vm-edit-dialog').close();
    showNotice('ok', res.done);
    if (editing) refresh(true);
    else location.hash = `#/vms/machines/${encodeURIComponent(name)}`;
  }

  // ----- Templates -----

  let template = null;

  function drawTemplates() {
    const list = (info && info.templates) || [];
    const key = JSON.stringify([list, info && info.ready]);
    if (drawn.templates === key) return;
    drawn.templates = key;
    $('vm-templates').replaceChildren(
      ...list.map((t) => {
        const card = el('button', { type: 'button', className: 'card docker-template', disabled: !info.ready }, el('span', { className: 'card-title' }, t.title), el('span', { className: 'card-text' }, t.text));
        card.addEventListener('click', () => openTemplate(t));
        return card;
      }),
    );
  }

  function openTemplate(t) {
    template = t;
    const names = new Set(info.machines.map((m) => m.name));
    let name = t.name;
    for (let i = 2; names.has(name); i += 1) name = `${t.name}-${i}`;
    $('vm-template-title').textContent = `Make a Machine with ${t.title}`;
    $('vm-template-text').textContent = t.text;
    $('vm-template-name').value = name;
    $('vm-template-cpus').max = info.cpus;
    $('vm-template-cpus').value = Math.min(t.cpus, info.cpus);
    $('vm-template-memory').min = t.least_mib / 1024;
    // What is suggested, or less if the server has not that much free.
    const roomy = info.memory_free_mib >= t.memory_mib;
    $('vm-template-memory').value = (roomy ? t.memory_mib : t.least_mib) / 1024;
    $('vm-template-memory-note').textContent = `At least ${memory(t.least_mib)}; ${memory(info.memory_free_mib)} are free now.`;
    $('vm-template-disk').min = t.disk_gib;
    $('vm-template-disk').value = t.disk_gib;
    $('vm-template-network').value = 'lan';
    $('vm-template-autostart').checked = true;
    $('vm-template-error').textContent = '';
    $('vm-template-dialog').showModal();
    $('vm-template-name').focus();
  }

  async function submitTemplate(event) {
    event.preventDefault();
    const name = $('vm-template-name').value.trim();
    const spec = {
      name,
      os: 'linux',
      cpus: Math.round(Number($('vm-template-cpus').value)),
      memory_mib: Math.round(Number($('vm-template-memory').value) * 1024),
      disk_gib: Math.round(Number($('vm-template-disk').value)),
      uefi: true,
      nics: [{ network: $('vm-template-network').value }],
      autostart: $('vm-template-autostart').checked,
      image: `template:${template.id}`,
    };
    if (!name || !(spec.cpus >= 1) || !(spec.memory_mib > 0)) {
      $('vm-template-error').textContent = !name ? 'Give it a name.' : 'Give it processors and memory.';
      return;
    }
    $('vm-template-submit').disabled = true;
    const [ok, res] = await post('/api/vms/save', { new: true, spec });
    $('vm-template-submit').disabled = false;
    if (!ok) {
      $('vm-template-error').textContent = capitalise(res.error || 'Not made.');
      return;
    }
    $('vm-template-dialog').close();
    showNotice('ok', `${res.done}.`);
    location.hash = `#/vms/machines/${encodeURIComponent(name)}`;
  }

  // Where the page of what a template put on a machine is.
  function templateNote(m) {
    const t = m.template && ((info && info.templates) || []).find((x) => x.id === m.template);
    if (!t || m.error) return null;
    if (/^downloading/.test(m.busy || '')) return el('p', {}, `${t.title} is being downloaded: about 600 MB. It goes on without this page.`);
    if (m.state !== 'running') return null;
    const at = m.addresses.map((a) => a.address).find((a) => /^\d+(\.\d+){3}$/.test(a));
    if (!at) return el('p', {}, `${t.title} is starting. Its address is shown here once it is known: the first start takes some minutes.`);
    const href = `http://${at}:${t.port}/`;
    return el('p', {}, `${t.title} is at `, el('a', { href, target: '_blank', rel: 'noopener' }, href), '. After its first start, its page takes some minutes to be ready.');
  }

  function openRemove(m) {
    removing = m.name;
    $('vm-remove-title').textContent = `Remove ${m.name}?`;
    $('vm-remove-disk').checked = false;
    $('vm-remove-disk-row').hidden = !m.disk_gib;
    $('vm-remove-error').textContent = '';
    $('vm-remove-dialog').showModal();
  }

  async function submitRemove(event) {
    event.preventDefault();
    $('vm-remove-submit').disabled = true;
    const [ok, res] = await post('/api/vms/remove', { name: removing, disk: $('vm-remove-disk').checked });
    $('vm-remove-submit').disabled = false;
    if (!ok) {
      $('vm-remove-error').textContent = capitalise(res.error || 'Not removed.');
      return;
    }
    $('vm-remove-dialog').close();
    showNotice('ok', res.done);
    location.hash = '#/vms';
  }

  // ----- VM Settings -----

  function drawSettings(force) {
    $('vm-settings').hidden = !info;
    if (!info) return;
    const s = disksNow();
    const disks = s ? s.devices.filter((v) => v.mount_point || v.filesystem) : [];
    const key = JSON.stringify([info.enabled, info.location, info.disk, info.ready, info.error, info.machines.length, disks.map((d) => d.name), paritasPools.known().map((p) => [p.pool.name, Boolean(p.mount_point)])]);
    if (!force && (settingsTouched || drawn.settings === key)) return;
    drawn.settings = key;
    settingsTouched = false;
    $('vm-enabled').checked = info.enabled;
    const options = [el('option', { value: 'auto' }, info.location === 'auto' && info.disk ? `Auto (now ${info.disk})` : 'Auto (the data disk with the most free space)')];
    options.push(...disks.map((v) => el('option', { value: v.name.replace(' ', '') }, `${capitalise(v.name)}${v.space ? `, ${human(v.space.free)} free` : ''}`)));
    options.push(...paritasPools.options(info.location));
    if (!options.some((o) => o.value === info.location) && !/^pool:/.test(info.location)) options.push(el('option', { value: info.location }, capitalise(info.disk || info.location)));
    $('vm-disk').replaceChildren(...options);
    $('vm-disk').value = info.location;
    const fixed = info.machines.some((m) => m.disk_gib > 0);
    $('vm-disk').disabled = Boolean(info.unavailable) || fixed;
    $('vm-disk-note').textContent = fixed ? 'It stays while there are machines with disks on it.' : 'A machine’s disk goes in the vms folder there, protected like the rest. A pool is faster than a data disk. Once chosen, Auto keeps its disk.';
    $('vm-now').textContent = words(info);
    $('vm-hardware').textContent = info.accelerated ? 'On' : 'Off or missing: machines are emulated, and very slow. Turn on VT-x, AMD-V or SVM in the server’s BIOS.';
    $('vm-enabled').disabled = $('vm-settings-save').disabled = Boolean(info.unavailable);
  }

  async function submitSettings(event) {
    event.preventDefault();
    const off = info.enabled && !$('vm-enabled').checked;
    const up = info.machines.filter((m) => m.state !== 'stopped').length;
    if (off && up && !window.confirm(`Shut down ${up === 1 ? 'the machine' : `the ${up} machines`} running, and turn virtual machines off?`)) return;
    const payload = { enabled: $('vm-enabled').checked };
    if (!$('vm-disk').disabled) payload.location = $('vm-disk').value;
    $('vm-settings-save').disabled = true;
    const [ok, res] = await post('/api/vms', payload);
    $('vm-settings-save').disabled = false;
    $('vm-settings-error').hidden = ok;
    $('vm-settings-error').textContent = ok ? '' : capitalise(res.error || 'Not saved.');
    if (ok) showNotice('ok', capitalise(res.done));
    settingsTouched = false;
    refresh(true);
  }

  // ----- A machine's screen -----

  // PC scan codes (set 1; 0xe0 before those of extended keys), which are
  // the key's place whatever the keyboard's language.
  const CODES = {};
  const row = (start, codes) => codes.split(' ').forEach((c, i) => (CODES[c] = start + i));
  row(0x01, 'Escape Digit1 Digit2 Digit3 Digit4 Digit5 Digit6 Digit7 Digit8 Digit9 Digit0 Minus Equal Backspace Tab KeyQ KeyW KeyE KeyR KeyT KeyY KeyU KeyI KeyO KeyP BracketLeft BracketRight Enter ControlLeft KeyA KeyS KeyD KeyF KeyG KeyH KeyJ KeyK KeyL Semicolon Quote Backquote ShiftLeft Backslash KeyZ KeyX KeyC KeyV KeyB KeyN KeyM Comma Period Slash ShiftRight NumpadMultiply AltLeft Space CapsLock F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 NumLock ScrollLock Numpad7 Numpad8 Numpad9 NumpadSubtract Numpad4 Numpad5 Numpad6 NumpadAdd Numpad1 Numpad2 Numpad3 Numpad0 NumpadDecimal');
  Object.assign(CODES, { IntlBackslash: 0x56, F11: 0x57, F12: 0x58, NumpadEnter: 0x9c, ControlRight: 0x9d, NumpadDivide: 0xb5, PrintScreen: 0xb7, AltRight: 0xb8, Home: 0xc7, ArrowUp: 0xc8, PageUp: 0xc9, ArrowLeft: 0xcb, ArrowRight: 0xcd, End: 0xcf, ArrowDown: 0xd0, PageDown: 0xd1, Insert: 0xd2, Delete: 0xd3, MetaLeft: 0xdb, MetaRight: 0xdc, ContextMenu: 0xdd });
  // X11's names for keys that are not characters.
  const SYMS = { Backspace: 0xff08, Tab: 0xff09, Enter: 0xff0d, Escape: 0xff1b, Home: 0xff50, ArrowLeft: 0xff51, ArrowUp: 0xff52, ArrowRight: 0xff53, ArrowDown: 0xff54, PageUp: 0xff55, PageDown: 0xff56, End: 0xff57, Insert: 0xff63, Delete: 0xffff, Shift: 0xffe1, Control: 0xffe3, CapsLock: 0xffe5, Alt: 0xffe9, AltGraph: 0xfe03, Meta: 0xffeb };
  const symOf = (key) => (/^F\d+$/.test(key) ? 0xffbd + Number(key.slice(1)) : SYMS[key] || (key.length <= 2 ? (key.codePointAt(0) > 255 ? 0x1000000 + key.codePointAt(0) : key.codePointAt(0)) : 0));

  // Where a US keyboard has the characters of the guest tools' commands,
  // and whether with Shift.
  const US = { ' ': ['Space'], '-': ['Minus'], '=': ['Equal'], '&': ['Digit7', true], _: ['Minus', true] };
  for (const c of 'abcdefghijklmnopqrstuvwxyz') {
    US[c] = [`Key${c.toUpperCase()}`];
    US[c.toUpperCase()] = [`Key${c.toUpperCase()}`, true];
  }
  for (const c of '0123456789') US[c] = [`Digit${c}`];

  const canvas = $('vm-canvas');
  const picture = canvas.getContext('2d');

  // One connection to a machine's screen.
  class Vnc {
    constructor(name, ended) {
      this.name = name;
      this.ended = ended;
      this.stop = new AbortController();
      this.parts = [];
      this.have = 0;
      this.queue = [];
      this.places = false;
      this.down = new Map();
      this.buttons = 0;
      this.live = false;
      this.run()
        .catch(() => {})
        .finally(() => {
          this.live = false;
          if (this.id && session.logged_in) post('/api/console/close', { id: this.id });
          if (!this.closed) ended();
        });
    }

    close() {
      this.closed = true;
      this.stop.abort();
    }

    // The next `n` bytes, once they have come.
    async take(n) {
      while (this.have < n) {
        const { done, value } = await this.reader.read();
        if (done) throw new Error('ended');
        this.parts.push(value);
        this.have += value.length;
      }
      const out = new Uint8Array(n);
      let at = 0;
      while (at < n) {
        const part = this.parts[0];
        const use = Math.min(part.length, n - at);
        out.set(part.subarray(0, use), at);
        at += use;
        if (use === part.length) this.parts.shift();
        else this.parts[0] = part.subarray(use);
      }
      this.have -= n;
      return out;
    }

    async number(bytes) {
      return (await this.take(bytes)).reduce((n, b) => n * 256 + b, 0);
    }

    // Sends in order, one request at a time; a pointer that only moved
    // gives way to where it is now.
    send(bytes, move) {
      if (move && this.queue.length && this.queue[this.queue.length - 1].move) this.queue.pop();
      this.queue.push({ bytes, move });
      if (!this.sending) this.pump();
    }

    async pump() {
      this.sending = true;
      while (this.queue.length && !this.closed) {
        let hex = '';
        while (this.queue.length && hex.length < 12000) for (const b of this.queue.shift().bytes) hex += b.toString(16).padStart(2, '0');
        const [ok] = await post('/api/console/input', { id: this.id, hex });
        if (!ok) {
          this.stop.abort();
          break;
        }
      }
      this.sending = false;
    }

    async run() {
      const [ok, body] = await post('/api/vms/screen', { name: this.name });
      if (!ok) throw new Error(body.error);
      this.id = body.id;
      const response = await fetch(`/api/console/output?id=${this.id}&from=0`, { cache: 'no-store', signal: this.stop.signal });
      if (!response.ok) throw new Error('refused');
      this.reader = response.body.getReader();
      await this.take(12);
      this.send([...'RFB 003.008\n'].map((c) => c.charCodeAt(0)));
      const kinds = await this.take(await this.number(1));
      // None: only the server reaches its socket.
      if (!kinds.includes(1)) throw new Error('needs a password');
      this.send([1]);
      if (await this.number(4)) throw new Error('refused');
      this.send([1]);
      this.size(await this.number(2), await this.number(2));
      await this.take(16);
      await this.take(await this.number(4));
      // Pixels as the canvas has them, then the encodings taken: Hextile,
      // copies, raw, and being told of the size and of keys by place.
      this.send([0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0]);
      const encodings = [5, 1, 0, -223, -258];
      this.send([2, 0, 0, encodings.length, ...encodings.flatMap((e) => [24, 16, 8, 0].map((s) => (e >> s) & 255))]);
      this.ask(0);
      this.live = true;
      $('vm-screen-message').hidden = true;
      for (;;) {
        const kind = await this.number(1);
        if (kind === 0) {
          await this.take(1);
          const count = await this.number(2);
          for (let i = 0; i < count; i++) await this.rectangle();
          this.ask(1);
        } else if (kind === 1) {
          await this.take(3);
          await this.take(6 * (await this.number(2)));
        } else if (kind === 3) {
          await this.take(3);
          await this.take(await this.number(4));
        } else if (kind !== 2) throw new Error('not understood');
      }
    }

    size(w, h) {
      this.w = canvas.width = w;
      this.h = canvas.height = h;
      canvas.style.aspectRatio = `${w} / ${h}`;
    }

    ask(changes) {
      this.send([3, changes, 0, 0, 0, 0, this.w >> 8, this.w & 255, this.h >> 8, this.h & 255]);
    }

    async rectangle() {
      const r = await this.take(12);
      const [x, y, w, h] = [0, 2, 4, 6].map((i) => r[i] * 256 + r[i + 1]);
      const encoding = (r[8] << 24) | (r[9] << 16) | (r[10] << 8) | r[11];
      if (encoding === -223) this.size(w, h);
      else if (encoding === -258) this.places = true;
      else if (encoding === 0) await this.raw(x, y, w, h);
      else if (encoding === 1) {
        const [fx, fy] = [await this.number(2), await this.number(2)];
        picture.drawImage(canvas, fx, fy, w, h, x, y, w, h);
      } else if (encoding === 5) await this.hextile(x, y, w, h);
      else throw new Error('not understood');
    }

    async raw(x, y, w, h) {
      if (!w || !h) return;
      const px = await this.take(w * h * 4);
      for (let i = 3; i < px.length; i += 4) px[i] = 255;
      picture.putImageData(new ImageData(new Uint8ClampedArray(px.buffer), w, h), x, y);
    }

    async hextile(x, y, w, h) {
      let back = 'rgb(0,0,0)';
      let front = 'rgb(255,255,255)';
      const pixel = async () => {
        const p = await this.take(4);
        return `rgb(${p[0]},${p[1]},${p[2]})`;
      };
      for (let ty = y; ty < y + h; ty += 16) {
        for (let tx = x; tx < x + w; tx += 16) {
          const [tw, th] = [Math.min(16, x + w - tx), Math.min(16, y + h - ty)];
          const has = await this.number(1);
          if (has & 1) {
            await this.raw(tx, ty, tw, th);
            continue;
          }
          if (has & 2) back = await pixel();
          if (has & 4) front = await pixel();
          picture.fillStyle = back;
          picture.fillRect(tx, ty, tw, th);
          if (!(has & 8)) continue;
          const count = await this.number(1);
          const each = has & 16 ? 6 : 2;
          const all = await this.take(count * each);
          for (let i = 0; i < all.length; i += each) {
            const c = each === 6 ? `rgb(${all[i]},${all[i + 1]},${all[i + 2]})` : front;
            const [xy, wh] = [all[i + each - 2], all[i + each - 1]];
            picture.fillStyle = c;
            picture.fillRect(tx + (xy >> 4), ty + (xy & 15), (wh >> 4) + 1, (wh & 15) + 1);
          }
        }
      }
    }

    key(code, sym, down) {
      if (!this.live) return;
      const s = [24, 16, 8, 0].map((n) => (sym >>> n) & 255);
      const place = CODES[code];
      if (this.places && place) this.send([255, 0, 0, down ? 1 : 0, ...s, 0, 0, 0, place]);
      else if (sym) this.send([4, down ? 1 : 0, 0, 0, ...s]);
      else return;
      if (down) this.down.set(code, sym);
      else this.down.delete(code);
    }

    // Types `text` as a US keyboard would, no faster than a small system
    // takes it in. Enter is left to the user.
    async type(text) {
      for (const c of text) {
        if (!this.live) return;
        const [code, shift] = US[c] || [];
        if (!code) continue;
        if (shift) this.key('ShiftLeft', SYMS.Shift, true);
        this.key(code, symOf(c), true);
        this.key(code, symOf(c), false);
        if (shift) this.key('ShiftLeft', SYMS.Shift, false);
        await new Promise((done) => setTimeout(done, 20));
      }
    }

    // No key stays down once the screen is left.
    release() {
      for (const [code, sym] of [...this.down]) this.key(code, sym, false);
    }

    pointer(e, move) {
      if (!this.live) return;
      const box = canvas.getBoundingClientRect();
      const x = Math.max(0, Math.min(this.w - 1, Math.round(((e.clientX - box.left) / box.width) * this.w)));
      const y = Math.max(0, Math.min(this.h - 1, Math.round(((e.clientY - box.top) / box.height) * this.h)));
      this.send([5, this.buttons, x >> 8, x & 255, y >> 8, y & 255], move);
    }
  }

  // The screen on the page: of the machine shown, while it runs.
  const screen = {
    vnc: null,
    lost: false,
    follow(m) {
      const up = m.state !== 'stopped';
      $('vm-screen-panel').hidden = !up;
      if (!up || !session.logged_in) return this.leave();
      if (this.vnc && this.vnc.name === m.name) return undefined;
      if (this.lost === m.name) return undefined;
      this.leave();
      this.say('Connecting…');
      this.vnc = new Vnc(m.name, () => {
        this.vnc = null;
        this.lost = m.name;
        this.say('The screen was disconnected.', () => {
          this.lost = false;
          refresh(true);
        });
      });
      return undefined;
    },
    leave() {
      this.lost = false;
      if (this.vnc) this.vnc.close();
      this.vnc = null;
    },
    say(text, again) {
      const m = $('vm-screen-message');
      m.hidden = false;
      m.replaceChildren(el('span', {}, text));
      if (again) {
        const b = el('button', { type: 'button', className: 'button small primary' }, 'Connect again');
        b.addEventListener('click', again);
        m.append(b);
      }
    },
  };

  const BUTTON = [1, 2, 4];
  canvas.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    canvas.focus({ preventScroll: true });
    if (!screen.vnc) return;
    canvas.setPointerCapture(e.pointerId);
    screen.vnc.buttons |= BUTTON[e.button] || 0;
    screen.vnc.pointer(e);
  });
  canvas.addEventListener('pointerup', (e) => {
    if (!screen.vnc) return;
    screen.vnc.buttons &= ~(BUTTON[e.button] || 0);
    screen.vnc.pointer(e);
  });
  canvas.addEventListener('pointermove', (e) => screen.vnc && screen.vnc.pointer(e, true));
  canvas.addEventListener('contextmenu', (e) => e.preventDefault());
  canvas.addEventListener(
    'wheel',
    (e) => {
      if (!screen.vnc || document.activeElement !== canvas) return;
      e.preventDefault();
      const wheel = e.deltaY < 0 ? 8 : 16;
      screen.vnc.buttons |= wheel;
      screen.vnc.pointer(e);
      screen.vnc.buttons &= ~wheel;
      screen.vnc.pointer(e);
    },
    { passive: false },
  );
  for (const [event, down] of [['keydown', true], ['keyup', false]]) {
    canvas.addEventListener(event, (e) => {
      // F6 leaves the screen, which takes every other key for itself.
      if (e.key === 'F6') {
        if (down) $('vm-screen-keys').focus();
        e.preventDefault();
        return;
      }
      if (!screen.vnc) return;
      e.preventDefault();
      screen.vnc.key(e.code, symOf(e.key), down);
    });
  }
  canvas.addEventListener('blur', () => screen.vnc && screen.vnc.release());
  $('vm-screen-keys').addEventListener('click', () => {
    const v = screen.vnc;
    if (!v) return;
    const keys = [['ControlLeft', 0xffe3], ['AltLeft', 0xffe9], ['Delete', 0xffff]];
    for (const [code, sym] of keys) v.key(code, sym, true);
    for (const [code, sym] of keys.reverse()) v.key(code, sym, false);
    canvas.focus({ preventScroll: true });
  });
  $('vm-screen-full').addEventListener('click', () => {
    if (document.fullscreenElement) document.exitFullscreen();
    else $('vm-screen').requestFullscreen().catch(() => {});
    canvas.focus({ preventScroll: true });
  });

  // ----- Refreshing -----

  async function refresh(force) {
    if (!session.logged_in || !isVmPage()) return;
    await load();
    if (!session.logged_in || !isVmPage()) return;
    if (force) for (const k of Object.keys(drawn)) delete drawn[k];
    for (const v of document.querySelectorAll('[data-vm-view]')) v.hidden = false;
    drawState();
    if (route === 'vms') drawList();
    if (route === 'vms/machine') drawMachine();
    window.paritasUsage.refresh();
    if (route === 'vms/templates') drawTemplates();
    if (route === 'vms/settings') drawSettings(force && !settingsTouched);
  }

  function show() {
    clearInterval(timer);
    timer = null;
    if (route !== 'vms/machine') screen.leave();
    if (!session.logged_in || !isVmPage()) return;
    settingsTouched = false;
    refresh(true);
    timer = setInterval(() => {
      if (isVmPage()) refresh(false);
      else {
        clearInterval(timer);
        timer = null;
      }
    }, 3000);
  }

  function clear() {
    info = null;
    screen.leave();
    for (const k of Object.keys(drawn)) delete drawn[k];
    for (const v of document.querySelectorAll('[data-vm-view]')) v.hidden = true;
    $('vm-settings').hidden = true;
    setMark('vms', '', '');
  }

  $('vm-add').addEventListener('click', () => openEdit(null));
  $('vm-edit-form').addEventListener('submit', submitEdit);
  $('vm-template-form').addEventListener('submit', submitTemplate);
  $('vm-edit-nic-add').addEventListener('click', () => {
    const row = nicRow({});
    $('vm-edit-nics').append(row);
    syncEdit();
    row.querySelector('select').focus();
  });
  $('vm-edit-os').addEventListener('change', chooseOs);
  $('vm-remove-form').addEventListener('submit', submitRemove);
  $('vm-settings').addEventListener('submit', submitSettings);
  $('vm-settings').addEventListener('input', () => {
    settingsTouched = true;
  });

  window.paritasVms = { show, clear };

  // ----- Packages -----

  let packages = null;

  async function refreshPackages() {
    if (!session.logged_in || route !== 'packages') return;
    const [ok, body] = await getJson('/api/packages');
    packages = ok ? body.packages : null;
    $('packages-page').hidden = false;
    const problem = ok ? packages.unavailable || packages.error : body.error;
    $('packages-problem').hidden = !problem;
    $('packages-problem').textContent = problem ? capitalise(problem) : '';
    const missing = ok ? packages.missing : [];
    $('packages-missing').hidden = !missing.length;
    $('packages-missing').textContent = missing.length ? `Installed, but not in this version of Paritas: ${missing.join(', ')}. They work again with a version that has them.` : '';
    drawPackages();
  }

  function drawPackages() {
    const filter = $('packages-filter').value.trim().toLowerCase();
    const all = packages && !packages.unavailable ? packages.packages : [];
    const shown = all.filter((p) => `${p.title} ${p.name} ${p.category} ${p.summary}`.toLowerCase().includes(filter));
    $('packages-none').hidden = !all.length || shown.length > 0;
    $('packages-list').replaceChildren(
      ...shown.map((p) => {
        const b = el('button', { type: 'button', className: `button small ${p.installed ? 'danger-outline' : 'primary'}` }, p.installed ? 'Remove' : 'Install');
        b.addEventListener('click', async () => {
          b.disabled = true;
          const [ok, res] = await post(`/api/packages/${p.installed ? 'remove' : 'install'}`, { name: p.name });
          showNotice(ok ? 'ok' : 'crit', ok ? res.done : capitalise(res.error || 'Not done.'));
          refreshPackages();
        });
        const state = !p.installed ? null : p.active ? el('span', { className: 'badge ok' }, 'Installed') : el('span', { className: 'badge crit' }, 'Not in use');
        return el(
          'article',
          { className: 'package' },
          el('div', { className: 'panel-head' }, el('h2', {}, p.title), state),
          el('p', { className: 'muted' }, `${p.category} · ${p.version} · ${human(p.bytes)}`),
          el('p', {}, p.summary),
          p.installed && p.usage ? el('p', { className: 'note' }, 'On the ', el('a', { href: '#/console' }, 'Console'), ': ', el('code', {}, p.usage)) : null,
          el('div', { className: 'form-actions' }, b, p.page ? el('a', { href: `#/${p.page}` }, 'Set it up') : null, p.homepage ? el('a', { href: p.homepage, target: '_blank', rel: 'noopener noreferrer' }, 'Its web page') : null),
        );
      }),
    );
  }

  $('packages-filter').addEventListener('input', drawPackages);
  window.paritasPackages = {
    show: refreshPackages,
    clear() {
      packages = null;
      $('packages-page').hidden = true;
      $('packages-list').replaceChildren();
    },
  };
})();

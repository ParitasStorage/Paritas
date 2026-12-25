// Tools › Hardware › Overview, PCI devices, USB devices and Kernel log, and
// Settings › Diagnostics. Read when a page is opened (and on Refresh), not
// polled. Loaded after app.js, whose helpers ($, el, human, capitalise,
// plural, session, route) it uses. Everything from the server is inserted
// as text.
'use strict';

(() => {
  let hardware = null;
  let kernel = null;
  let reading = false;

  const LEVELS = ['Emergency', 'Alert', 'Critical', 'Error', 'Warning', 'Notice', 'Info', 'Debug'];
  // The most kernel messages drawn at once (the newest).
  const SHOWN = 2000;

  const PAGES = {
    hardware: 'hw-overview-page',
    'hardware/pci': 'hw-pci-page',
    'hardware/usb': 'hw-usb-page',
    'hardware/kernel': 'hw-kernel-page',
    'settings/diagnostics': 'diag-page',
  };

  function duration(secs) {
    const d = Math.floor(secs / 86400);
    const h = Math.floor((secs % 86400) / 3600);
    const m = Math.floor((secs % 3600) / 60);
    if (d) return `${plural(d, 'day', 'days')}, ${plural(h, 'hour', 'hours')}`;
    if (h) return `${plural(h, 'hour', 'hours')}, ${plural(m, 'minute', 'minutes')}`;
    return plural(m, 'minute', 'minutes');
  }

  function speed(mbps) {
    if (mbps === null || mbps === undefined) return '—';
    if (mbps >= 1000) return `${mbps / 1000} Gbit/s`;
    return `${mbps} Mbit/s`;
  }

  function showError(id, text) {
    $(id).hidden = !text;
    $(id).textContent = text ? capitalise(text) : '';
  }

  async function readHardware() {
    if (reading) return;
    reading = true;
    try {
      await unitKnown();
      const response = await fetch('/api/hardware', { cache: 'no-store' });
      const body = await response.json();
      if (!response.ok) {
        hardware = null;
        for (const id of ['hw-overview-error', 'hw-pci-error', 'hw-usb-error']) showError(id, body.error || 'Cannot read the hardware.');
        return;
      }
      hardware = body.hardware;
      for (const id of ['hw-overview-error', 'hw-pci-error', 'hw-usb-error']) {
        showError(id, hardware.errors.length ? hardware.errors.join('; ') : '');
      }
      draw();
    } catch {
      // The status poll reports a lost connection.
    } finally {
      reading = false;
    }
  }

  async function readKernel() {
    try {
      const response = await fetch('/api/hardware/kernel-log', { cache: 'no-store' });
      const body = await response.json();
      if (!response.ok) {
        kernel = null;
        showError('hw-kernel-error', body.error || 'Cannot read the kernel’s messages.');
        $('hw-kernel-list').replaceChildren();
        $('hw-kernel-count').textContent = '';
        return;
      }
      showError('hw-kernel-error', '');
      kernel = body.log;
      drawKernel();
    } catch {
      // The status poll reports a lost connection.
    }
  }

  function fact(list, name, value) {
    if (value === null || value === undefined || value === '') return;
    list.append(el('dt', {}, name), el('dd', {}, value));
  }

  // Devices that nothing drives, though something should.
  function drawUndriven(at) {
    const found = hardware.without_driver || [];
    at.hidden = !found.length;
    at.replaceChildren(
      el('p', {}, el('strong', {}, `Without a driver: ${found.join('; ')}.`)),
      el(
        'p',
        {},
        `The system cannot use ${found.length === 1 ? 'it' : 'them'}. Please report this, with the report from `,
        el('a', { href: '#/settings/diagnostics' }, 'Settings › Diagnostics'),
        ', so that the driver can be added.',
      ),
    );
  }

  function drawOverview() {
    drawUndriven($('hw-overview-undriven'));
    const o = hardware.overview;
    const list = $('hw-system');
    list.replaceChildren();
    fact(list, 'System', o.system);
    fact(list, 'Mainboard', o.board);
    fact(list, 'Firmware', o.bios ? `${o.bios}${o.firmware ? `, started by ${o.firmware}` : ''}` : o.firmware);
    let cpu = o.cpu;
    if (cpu && o.cores) cpu += ` · ${plural(o.cores, 'core', 'cores')}${o.threads && o.threads !== o.cores ? `, ${o.threads} threads` : ''}`;
    fact(list, 'Processor', cpu);
    if (o.memory) fact(list, 'Memory', `${human(o.memory)}${o.memory_available ? ` · ${human(o.memory_available)} available` : ''}`);
    fact(list, 'Kernel', o.kernel ? `Linux ${o.kernel} (${o.architecture})` : o.architecture);
    if (o.uptime !== null && o.uptime !== undefined) fact(list, 'Running for', duration(o.uptime));
    fact(list, 'Devices', `${plural(hardware.pci.length, 'PCI device', 'PCI devices')}, ${plural(hardware.usb.length, 'USB device', 'USB devices')}`);

    const sensors = o.sensors || [];
    $('hw-sensors-none').hidden = sensors.length > 0;
    $('hw-sensors-table').hidden = sensors.length === 0;
    $('hw-sensors').replaceChildren(
      ...sensors.map((s) => {
        const value =
          s.kind === 'temperature' ? temp(s.value) : s.kind === 'fan' ? `${Math.round(s.value)} RPM` : `${s.value.toFixed(2)} V`;
        return el('tr', {}, el('td', {}, s.chip), el('td', {}, s.label), el('td', { className: 'num' }, value));
      }),
    );
  }

  function matches(filter, ...fields) {
    if (!filter) return true;
    const text = fields.filter(Boolean).join(' ').toLowerCase();
    return filter
      .toLowerCase()
      .split(/\s+/)
      .every((w) => text.includes(w));
  }

  function drawPci() {
    drawUndriven($('hw-pci-undriven'));
    const filter = $('hw-pci-filter').value.trim();
    const rows = hardware.pci.filter((d) => matches(filter, d.slot, d.class, d.vendor, d.device, d.id, d.driver, d.subsystem));
    $('hw-pci-count').textContent = filter ? `${rows.length} of ${hardware.pci.length}` : plural(hardware.pci.length, 'device', 'devices');
    $('hw-pci').replaceChildren(
      ...rows.map((d) =>
        el(
          'tr',
          {},
          el('td', { className: 'mono' }, d.slot),
          el('td', {}, el('div', {}, d.device), el('div', { className: 'muted small' }, d.subsystem ? `${d.vendor} · ${d.subsystem}` : d.vendor)),
          el('td', {}, d.class),
          el('td', { className: 'mono' }, d.id),
          d.driver
            ? el('td', { className: 'mono' }, d.driver)
            : el('td', { className: 'muted' }, d.modules.length ? `none (${d.modules.join(', ')} not loaded)` : 'none'),
        ),
      ),
    );
  }

  function usbDepth(port) {
    return port.startsWith('usb') ? 0 : port.split('.').length;
  }

  function drawUsb() {
    const filter = $('hw-usb-filter').value.trim();
    const rows = hardware.usb.filter((d) => matches(filter, d.port, d.id, d.vendor, d.product, d.class, d.drivers.join(' ')));
    $('hw-usb-count').textContent = filter ? `${rows.length} of ${hardware.usb.length}` : plural(hardware.usb.length, 'device', 'devices');
    $('hw-usb').replaceChildren(
      ...rows.map((d) => {
        // A root hub names itself after the kernel: its product says enough.
        const vendor = d.vendor && d.vendor.startsWith('Linux ') ? null : d.vendor;
        const name = [vendor, d.product].filter(Boolean).join(' ') || 'No name';
        const nameCell = el('td', {}, name);
        // Devices on a hub sit under it.
        if (!filter) nameCell.style.paddingLeft = `${0.75 + usbDepth(d.port) * 1.1}rem`;
        return el(
          'tr',
          {},
          el('td', { className: 'mono' }, d.port),
          nameCell,
          el('td', {}, d.class || '—'),
          el('td', { className: 'mono' }, d.id),
          el('td', { className: 'num' }, speed(d.speed)),
          d.drivers.length ? el('td', { className: 'mono' }, d.drivers.join(', ')) : el('td', { className: 'muted' }, 'none'),
        );
      }),
    );
  }

  function clock(log, m) {
    return new Date((log.boot_time + m.time) * 1000).toLocaleString(undefined, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
    });
  }

  function kernelRows() {
    if (!kernel) return [];
    const most = Number($('hw-kernel-level').value);
    const filter = $('hw-kernel-filter').value.trim();
    return kernel.messages.filter((m) => m.level <= most && matches(filter, m.text));
  }

  function drawKernel() {
    if (!kernel) return;
    const rows = kernelRows();
    const shown = rows.slice(-SHOWN);
    const total = kernel.messages.length;
    let count = rows.length === total ? plural(total, 'message', 'messages') : `${rows.length} of ${plural(total, 'message', 'messages')}`;
    if (shown.length < rows.length) count += `, the newest ${shown.length} shown`;
    $('hw-kernel-count').textContent = count;
    $('hw-kernel-none').hidden = rows.length > 0;
    $('hw-kernel-list').replaceChildren(
      ...shown.map((m) => {
        const time = el('span', { className: 'klog-time', title: `${m.time.toFixed(6)} s after the start` }, clock(kernel, m));
        const item = el('li', { className: `klog-level-${m.level}` }, time, ' ');
        if (m.level <= 4) item.append(el('span', { className: `badge ${m.level <= 3 ? 'crit' : 'warn'}` }, LEVELS[m.level]), ' ');
        item.append(el('span', { className: 'klog-text' }, m.text));
        return item;
      }),
    );
    // The newest at the bottom, in view.
    const list = $('hw-kernel-list');
    list.scrollTop = list.scrollHeight;
  }

  // The messages shown, as dmesg prints them, to save.
  function downloadKernel() {
    if (!kernel) return;
    const text = kernelRows()
      .map((m) => `[${m.time.toFixed(6).padStart(12)}] ${m.level <= 4 ? `${LEVELS[m.level].toLowerCase()}: ` : ''}${m.text}`)
      .join('\n');
    const link = el('a', { href: URL.createObjectURL(new Blob([`${text}\n`], { type: 'text/plain' })), download: 'paritas-kernel-log.txt' });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(link.href), 10000);
  }

  function draw() {
    if (!hardware) return;
    if (route === 'hardware') drawOverview();
    if (route === 'hardware/pci') drawPci();
    if (route === 'hardware/usb') drawUsb();
  }

  // Makes the report, and shows it or has it saved.
  async function makeDiagnostics(save) {
    const buttons = [$('diag-show'), $('diag-download')];
    for (const b of buttons) b.disabled = true;
    $('diag-status').textContent = 'Making the report…';
    try {
      const hide = $('diag-hide').value.split(',').map((w) => w.trim()).filter(Boolean);
      const response = hide.length
        ? await fetch('/api/diagnostics', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json', 'X-Paritas-CSRF': session.csrf || '' },
            body: JSON.stringify({ hide }),
          })
        : await fetch('/api/diagnostics', { cache: 'no-store' });
      const text = await response.text();
      if (!response.ok) {
        let why = text;
        try {
          why = JSON.parse(text).error || text;
        } catch {
          // Plain text.
        }
        $('diag-status').textContent = capitalise(why);
        return;
      }
      $('diag-status').textContent = `${human(new Blob([text]).size)}, ${plural(text.split('\n').length, 'line', 'lines')}`;
      if (save) {
        const url = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
        const link = el('a', { href: url, download: `paritas-diagnostics-${new Date().toISOString().slice(0, 10)}.txt` });
        document.body.append(link);
        link.click();
        link.remove();
        setTimeout(() => URL.revokeObjectURL(url), 10000);
        return;
      }
      $('diag-preview').hidden = false;
      $('diag-text').textContent = text;
    } catch {
      $('diag-status').textContent = 'The server did not answer.';
    } finally {
      for (const b of buttons) b.disabled = false;
    }
  }

  // Called by app.js on every page change and log in or out.
  function show(current) {
    for (const [page, id] of Object.entries(PAGES)) {
      $(id).hidden = !session.logged_in || current !== page;
    }
    if (!session.logged_in || !PAGES[current]) return;
    if (current === 'hardware/kernel') readKernel();
    else if (current !== 'settings/diagnostics') {
      draw();
      readHardware();
    }
  }

  document.addEventListener('DOMContentLoaded', () => {
    $('hw-pci-filter').addEventListener('input', () => hardware && drawPci());
    $('hw-usb-filter').addEventListener('input', () => hardware && drawUsb());
    $('hw-kernel-filter').addEventListener('input', drawKernel);
    $('hw-kernel-level').addEventListener('change', drawKernel);
    $('hw-kernel-refresh').addEventListener('click', readKernel);
    $('hw-kernel-download').addEventListener('click', downloadKernel);
    for (const button of document.querySelectorAll('[data-hw-refresh]')) button.addEventListener('click', readHardware);
    $('diag-show').addEventListener('click', () => makeDiagnostics(false));
    $('diag-download').addEventListener('click', () => makeDiagnostics(true));
  });

  window.paritasHardware = { show };
})();

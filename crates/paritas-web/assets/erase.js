// Erasing a disk that is not in the array (Storage › Unassigned Disks), or
// the filesystem of a data disk (its page › Filesystem): the dialog says
// what is lost, and wants the disk's name typed. Loaded after app.js, whose
// helpers ($, el, human, capitalise, post, cliName, contentsText, lastStatus,
// showNotice, refresh, refreshUnassigned, setStepResult) it uses. Everything
// from the server is inserted as text.
'use strict';

(() => {
  // What is to be erased, as the server names it, and the serial number of a
  // disk, as shown: another may have the name by the time it is confirmed.
  let target = null;
  let serial = '';

  const p = (...what) => el('p', {}, ...what);

  function open(name, number, title, ...lost) {
    target = name;
    serial = number;
    $('erase-title').textContent = title;
    $('erase-lost').replaceChildren(...lost);
    $('erase-word-label').textContent = `Type ${name} to confirm`;
    $('erase-word').value = '';
    $('erase-error').textContent = '';
    $('erase-submit').disabled = false;
    $('erase-submit').textContent = 'Erase';
    $('erase-dialog').showModal();
    $('erase-word').focus();
  }

  const STAYS = 'It is quick, as only what says that something is there is erased. With the right tools, old files could still be read, so overwrite all of a disk before you give it away.';

  // An unassigned disk, as the list of them has it.
  function disk(d) {
    const what = [d.model, d.serial].filter(Boolean).join(', ');
    open(
      d.path,
      d.serial || '',
      `Erase ${d.path}?`,
      p(el('strong', {}, `Everything on ${what || d.path} is lost`), `: ${human(d.bytes)}. ${contentsText(d.contents)[0]}. This cannot be undone.`),
      d.contents.kind === 'other_array' ? p('That array loses this disk. If more of its disks are gone than its parity covers, it loses files.') : '',
      p('Compare the serial number with the disk’s label. The disk is blank after that, and can be used for anything.'),
      el('p', { className: 'muted' }, STAYS),
    );
  }

  // A data disk of the array, by its device in the status.
  function filesystem(d) {
    const used = d.space ? `, ${human(d.space.used)}` : '';
    open(
      cliName(d.name),
      '',
      `Erase the filesystem on ${d.name}?`,
      p(el('strong', {}, `All files on ${d.name} are lost${used}`), ', in every share, and so are their folders. This cannot be undone: parity protects from a disk that fails, not from this.'),
      p('To keep them, move them to the other disks first: ', el('strong', {}, 'Empty This Disk'), ', below on this page.'),
      p('The disk stays in the array, protected as before. It can be formatted anew after that, on Storage › Array.'),
      el('p', { className: 'muted' }, STAYS),
    );
  }

  $('erase-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    const word = $('erase-word').value.trim();
    if (word !== target) {
      $('erase-error').textContent = `Type ${target} to confirm.`;
      return;
    }
    $('erase-submit').disabled = true;
    $('erase-submit').textContent = 'Erasing…';
    const [ok, body] = await post('/api/disk/erase', { disk: target, confirm: word, ...(serial ? { serial } : {}) });
    $('erase-submit').disabled = false;
    $('erase-submit').textContent = 'Erase';
    if (!ok) {
      $('erase-error').textContent = capitalise(body.error || 'It was not erased.');
      return;
    }
    $('erase-dialog').close();
    if (target.startsWith('/')) setStepResult('unassigned-result', 'ok', `${capitalise(body.done)}.`);
    else showNotice('ok', `${capitalise(body.done)}.`);
    refreshUnassigned(true);
    await refresh();
  });

  window.paritasErase = { disk, filesystem };
})();

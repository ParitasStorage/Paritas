// Text written as Markdown, such as a release's notes, made into nodes: the
// parts of Markdown such notes use, and no HTML, which is shown as it was
// written. Loaded after app.js, whose `el` it uses.
'use strict';

(() => {
  // `code`, **bold**, *italic*, [words](address) and bare addresses.
  const INLINE = /(`+)([^`]|[^`][^]*?[^`])\1(?!`)|\*\*([^\s*](?:[^]*?[^\s])?)\*\*|(?<![\w*])\*([^\s*](?:[^*]*[^\s*])?)\*(?![\w*])|(?<!\w)_([^\s_](?:[^_]*[^\s_])?)_(?!\w)|!?\[([^\]]*)\]\(([^()\s]+)\)|(https?:\/\/[^\s<>()]*[^\s<>().,;:!?'"])/g;

  // A link, to web pages only: anything else stays words.
  function link(address, ...words) {
    if (!/^https?:\/\//i.test(address)) return el('span', {}, ...words);
    return el('a', { href: address, target: '_blank', rel: 'noopener noreferrer' }, ...words);
  }

  function inline(text) {
    const out = [];
    let at = 0;
    for (const m of text.matchAll(INLINE)) {
      if (m.index > at) out.push(text.slice(at, m.index));
      at = m.index + m[0].length;
      if (m[2] !== undefined) out.push(el('code', {}, m[2].trim()));
      else if (m[3] !== undefined) out.push(el('strong', {}, ...inline(m[3])));
      else if (m[4] !== undefined) out.push(el('em', {}, ...inline(m[4])));
      else if (m[5] !== undefined) out.push(el('em', {}, ...inline(m[5])));
      else if (m[7] !== undefined) out.push(link(m[7], ...inline(m[6])));
      else out.push(link(m[8], m[8]));
    }
    if (at < text.length) out.push(text.slice(at));
    return out;
  }

  const ITEM = /^(\s*)([-*+]|\d{1,9}[.)])\s+(.*)$/;
  const indent = (line) => line.match(/^\s*/)[0].length;

  function blocks(lines) {
    const out = [];
    let i = 0;
    while (i < lines.length) {
      const line = lines[i];
      const heading = line.match(/^\s{0,3}(#{1,6})\s+(.*?)\s*#*$/);
      const item = line.match(ITEM);
      if (!line.trim()) {
        i += 1;
      } else if (/^\s*```/.test(line)) {
        const code = [];
        for (i += 1; i < lines.length && !/^\s*```/.test(lines[i]); i += 1) code.push(lines[i]);
        i += 1;
        out.push(el('pre', {}, el('code', {}, code.join('\n'))));
      } else if (heading) {
        // Under the dialog's own heading, whatever its level was.
        out.push(el(heading[1].length <= 2 ? 'h3' : 'h4', {}, ...inline(heading[2])));
        i += 1;
      } else if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) {
        out.push(el('hr', {}));
        i += 1;
      } else if (/^\s*>/.test(line)) {
        const quoted = [];
        for (; i < lines.length && /^\s*>/.test(lines[i]); i += 1) quoted.push(lines[i].replace(/^\s*> ?/, ''));
        out.push(el('blockquote', {}, ...blocks(quoted)));
      } else if (item) {
        const depth = item[1].length;
        const ordered = /\d/.test(item[2]);
        const list = el(ordered ? 'ol' : 'ul', {});
        while (i < lines.length) {
          const m = lines[i].match(ITEM);
          if (!m || m[1].length !== depth || /\d/.test(m[2]) !== ordered) break;
          const words = [m[3]];
          const under = [];
          for (i += 1; i < lines.length; i += 1) {
            const next = lines[i];
            const blank = !next.trim();
            if (!blank && next.match(ITEM) && indent(next) <= depth) break;
            if (!blank && indent(next) <= depth && (under.length || /^\s{0,3}(#|>|```)/.test(next))) break;
            if (blank && !(lines[i + 1] && indent(lines[i + 1]) > depth)) break;
            if (blank || under.length || next.match(ITEM)) under.push(next);
            else words.push(next.trim());
          }
          list.append(el('li', {}, ...inline(words.join(' ')), ...blocks(under)));
          // One empty line between two of them does not end the list.
          if (i < lines.length && !lines[i].trim() && lines[i + 1] && lines[i + 1].match(ITEM)) i += 1;
        }
        out.push(list);
      } else {
        const words = [];
        for (; i < lines.length && lines[i].trim() && !lines[i].match(ITEM) && !/^\s{0,3}(#{1,6}\s|>|```)/.test(lines[i]); i += 1) words.push(lines[i].trim());
        out.push(el('p', {}, ...inline(words.join(' '))));
      }
    }
    return out;
  }

  window.paritasMarkdown = (text) => blocks(String(text || '').replace(/\r\n?/g, '\n').replace(/<!--[^]*?-->/g, '').split('\n'));
})();

// The Console page: root's shell in the browser, or (#/console/<name>) a
// shell in a Docker container. `Screen` is a terminal
// (xterm's escape codes, as far as shells and full-screen programs such as
// nano, less, top and htop use them); below it, the shell's output is
// streamed from the server and what is typed sent to it. The shell goes on
// while the page is left or reloaded, and ends with the login. Loaded after
// app.js, whose helpers ($, el, capitalise, post, session, route, pageArg) it
// uses.
// What the shell writes is only ever inserted as text.
'use strict';

(() => {
  const SCROLLBACK = 3000;

  // ----- The terminal's screen -----

  const PLAIN = { key: '', fg: null, bg: null };
  const styles = new Map([['', PLAIN]]);

  // A style with some of its properties changed; equal ones are the same
  // object, so runs of a style are found by comparing it.
  function styled(style, change) {
    const s = { ...style, ...change };
    s.key = '';
    s.key = [s.fg, s.bg, s.bold, s.dim, s.italic, s.underline, s.inverse, s.hidden, s.strike].map((v) => (v === null || v === undefined || v === false ? '' : String(v))).join('|');
    if (!s.key.replace(/\|/g, '')) return PLAIN;
    if (!styles.has(s.key)) {
      if (styles.size > 5000) styles.clear();
      styles.set(s.key, s);
    }
    return styles.get(s.key);
  }

  // A colour's CSS: one of the terminal's 16, the 6×6×6 cube, a grey, or as
  // given (#rrggbb).
  function colour(c) {
    if (typeof c === 'string') return c;
    if (c < 16) return `var(--term-${c})`;
    if (c >= 232) {
      const g = 8 + (c - 232) * 10;
      return `rgb(${g}, ${g}, ${g})`;
    }
    const level = (n) => (n ? 55 + n * 40 : 0);
    const n = c - 16;
    return `rgb(${level(Math.floor(n / 36))}, ${level(Math.floor(n / 6) % 6)}, ${level(n % 6)})`;
  }

  // Characters two cells wide: East Asian ones and emoji.
  function isWide(cp) {
    return (
      cp >= 0x1100 &&
      (cp <= 0x115f || (cp >= 0x2e80 && cp <= 0xa4cf && cp !== 0x303f) || (cp >= 0xac00 && cp <= 0xd7a3) || (cp >= 0xf900 && cp <= 0xfaff) || (cp >= 0xfe30 && cp <= 0xfe6f) || (cp >= 0xff00 && cp <= 0xff60) || (cp >= 0xffe0 && cp <= 0xffe6) || (cp >= 0x1f300 && cp <= 0x1f64f) || (cp >= 0x1f680 && cp <= 0x1f6ff) || (cp >= 0x1f900 && cp <= 0x1f9ff) || (cp >= 0x20000 && cp <= 0x3fffd))
    );
  }
  const COMBINING = /^[\p{M}\u200d\ufe0e\ufe0f]$/u;

  // The line-drawing set (ESC ( 0), which older programs draw boxes with.
  const LINES = { j: '┘', k: '┐', l: '┌', m: '└', n: '┼', q: '─', t: '├', u: '┤', v: '┴', w: '┬', x: '│', a: '▒', '`': '◆', f: '°', g: '±', '~': '·', o: '⎺', s: '⎽', y: '≤', z: '≥' };

  class Screen {
    // Draws into `box`; `reply` sends an answer to what a program asked.
    constructor(box, reply) {
      this.reply = reply;
      this.history = el('div', { className: 'term-history' });
      this.view = el('div', { className: 'term-screen' });
      box.replaceChildren(this.history, this.view);
      this.box = box;
      this.cols = 80;
      this.rows = 24;
      this.focused = false;
      this.reset();
    }

    reset() {
      this.style = PLAIN;
      this.main = this.blank();
      this.alt = null;
      this.lines = this.main;
      this.x = 0;
      this.y = 0;
      this.wrapNext = false;
      this.top = 0;
      this.bottom = this.rows - 1;
      this.saved = null;
      this.cursorShown = true;
      this.autowrap = true;
      this.insert = false;
      this.origin = false;
      this.appCursor = false;
      this.bracketed = false;
      this.charsets = [false, false];
      this.shift = 0;
      this.tabs = null;
      this.last = '';
      this.state = 'text';
      this.args = '';
      this.gone = [];
      this.dirty = new Set();
      this.nodes = [];
      this.view.replaceChildren();
      this.history.replaceChildren();
      this.touchAll();
    }

    blankLine(style) {
      const bg = style && style.bg !== null ? styled(PLAIN, { bg: style.bg }) : PLAIN;
      return { ch: new Array(this.cols).fill(' '), st: new Array(this.cols).fill(bg) };
    }

    blank() {
      return Array.from({ length: this.rows }, () => this.blankLine());
    }

    touch(y) {
      this.dirty.add(y);
    }

    touchAll() {
      for (let y = 0; y < this.rows; y++) this.dirty.add(y);
    }

    resize(cols, rows) {
      if (cols === this.cols && rows === this.rows) return;
      this.cols = cols;
      for (const [buffer, isMain] of [[this.main, true], [this.alt, false]]) {
        if (!buffer) continue;
        for (const l of buffer) {
          while (l.ch.length < cols) {
            l.ch.push(' ');
            l.st.push(PLAIN);
          }
        }
        const current = buffer === this.lines;
        while (buffer.length > rows) {
          // Lines under the cursor go first, then the top ones, which are
          // kept above.
          if (current && this.y >= buffer.length - 1) {
            const l = buffer.shift();
            if (isMain) this.gone.push(l);
            this.y -= 1;
          } else buffer.pop();
        }
        while (buffer.length < rows) buffer.push(this.blankLine());
      }
      this.rows = rows;
      this.x = Math.min(this.x, cols - 1);
      this.y = Math.max(0, Math.min(this.y, rows - 1));
      this.top = 0;
      this.bottom = rows - 1;
      this.wrapNext = false;
      this.touchAll();
    }

    // --- Moving and scrolling ---

    scrollUp(n) {
      for (let i = 0; i < Math.min(n, this.rows); i++) {
        const [l] = this.lines.splice(this.top, 1);
        if (this.top === 0 && this.lines === this.main) this.gone.push(l);
        this.lines.splice(this.bottom, 0, this.blankLine(this.style));
      }
      for (let y = this.top; y <= this.bottom; y++) this.touch(y);
    }

    scrollDown(n) {
      for (let i = 0; i < Math.min(n, this.rows); i++) {
        this.lines.splice(this.bottom, 1);
        this.lines.splice(this.top, 0, this.blankLine(this.style));
      }
      for (let y = this.top; y <= this.bottom; y++) this.touch(y);
    }

    lineFeed() {
      if (this.y === this.bottom) this.scrollUp(1);
      else if (this.y < this.rows - 1) this.moveTo(this.x, this.y + 1);
    }

    reverseFeed() {
      if (this.y === this.top) this.scrollDown(1);
      else if (this.y > 0) this.moveTo(this.x, this.y - 1);
    }

    moveTo(x, y) {
      this.touch(this.y);
      this.x = Math.max(0, Math.min(x, this.cols - 1));
      this.y = Math.max(0, Math.min(y, this.rows - 1));
      this.wrapNext = false;
      this.touch(this.y);
    }

    // Inserts (n > 0) or deletes lines at the cursor.
    shiftLines(n) {
      if (this.y < this.top || this.y > this.bottom) return;
      for (let i = 0; i < Math.min(Math.abs(n), this.bottom - this.y + 1); i++) {
        if (n > 0) {
          this.lines.splice(this.bottom, 1);
          this.lines.splice(this.y, 0, this.blankLine(this.style));
        } else {
          this.lines.splice(this.y, 1);
          this.lines.splice(this.bottom, 0, this.blankLine(this.style));
        }
      }
      for (let y = this.y; y <= this.bottom; y++) this.touch(y);
    }

    erase(y, from, to) {
      const l = this.lines[y];
      const blank = this.blankLine(this.style).st[0];
      for (let x = Math.max(0, from); x < Math.min(to, this.cols); x++) {
        l.ch[x] = ' ';
        l.st[x] = blank;
      }
      this.touch(y);
    }

    put(c) {
      const cp = c.codePointAt(0);
      if (cp > 0x2ff && COMBINING.test(c)) {
        const at = this.wrapNext ? this.x : this.x - 1;
        const l = this.lines[this.y];
        const x = at > 0 && l.ch[at] === '' ? at - 1 : at;
        if (x >= 0 && l.ch[x].length < 16) l.ch[x] += c;
        this.touch(this.y);
        return;
      }
      if (this.charsets[this.shift]) c = LINES[c] || c;
      const width = isWide(cp) ? 2 : 1;
      if (this.autowrap && (this.wrapNext || this.x + width > this.cols)) {
        this.x = 0;
        this.wrapNext = false;
        this.lineFeed();
      }
      const l = this.lines[this.y];
      if (this.insert) {
        l.ch.splice(this.x, 0, ...new Array(width).fill(' '));
        l.st.splice(this.x, 0, ...new Array(width).fill(this.style));
        l.ch.length = l.st.length = this.cols;
      }
      l.ch[this.x] = c;
      l.st[this.x] = this.style;
      if (width === 2 && this.x + 1 < this.cols) {
        l.ch[this.x + 1] = '';
        l.st[this.x + 1] = this.style;
      }
      this.last = c;
      if (this.x + width >= this.cols) {
        this.x = this.cols - 1;
        this.wrapNext = true;
      } else this.x += width;
      this.touch(this.y);
    }

    // --- Reading what the shell writes ---

    write(text) {
      for (const c of text) this.take(c);
    }

    take(c) {
      const code = c.codePointAt(0);
      switch (this.state) {
        case 'text':
          if (code >= 0x20 && code !== 0x7f) this.put(c);
          else this.control(code);
          return;
        case 'escape':
          this.escape(c, code);
          return;
        case 'csi':
          if (code < 0x20) this.control(code);
          else if (code >= 0x40 && code <= 0x7e) {
            this.state = 'text';
            this.csi(c, this.args);
          } else if (this.args.length < 256) this.args += c;
          return;
        case 'charset0':
        case 'charset1':
          this.charsets[this.state === 'charset0' ? 0 : 1] = c === '0';
          this.state = 'text';
          return;
        case 'skip':
          this.state = 'text';
          return;
        default:
          // A title or other string: passed over, up to its end (BEL, or
          // ESC \).
          if (code === 0x07) this.state = 'text';
          else if (code === 0x1b) this.state = 'skip';
      }
    }

    control(code) {
      if (code === 0x1b) {
        this.state = 'escape';
        this.args = '';
      } else if (code === 0x0d) this.moveTo(0, this.y);
      else if (code >= 0x0a && code <= 0x0c) this.lineFeed();
      else if (code === 0x08) this.moveTo(this.x - 1, this.y);
      else if (code === 0x09) this.moveTo(this.nextTab(), this.y);
      else if (code === 0x0e) this.shift = 1;
      else if (code === 0x0f) this.shift = 0;
    }

    nextTab() {
      if (!this.tabs) return (Math.floor(this.x / 8) + 1) * 8;
      const next = [...this.tabs].filter((t) => t > this.x);
      return next.length ? Math.min(...next) : this.cols - 1;
    }

    escape(c, code) {
      this.state = 'text';
      if (code < 0x20) {
        this.control(code);
        return;
      }
      if (c === '[') {
        this.state = 'csi';
        this.args = '';
      } else if (c === ']' || c === 'P' || c === '_' || c === '^' || c === 'X') this.state = 'string';
      else if (c === '(') this.state = 'charset0';
      else if (c === ')') this.state = 'charset1';
      else if (c === '#' || c === '%' || c === ' ' || c === '*' || c === '+') this.state = 'skip';
      else if (c === '7') this.save();
      else if (c === '8') this.restore();
      else if (c === 'D') this.lineFeed();
      else if (c === 'E') {
        this.moveTo(0, this.y);
        this.lineFeed();
      } else if (c === 'M') this.reverseFeed();
      else if (c === 'H') {
        if (!this.tabs) this.tabs = new Set(Array.from({ length: 63 }, (_, i) => (i + 1) * 8));
        this.tabs.add(this.x);
      } else if (c === 'c') {
        const { cols, rows } = this;
        this.reset();
        this.resize(cols, rows);
      }
    }

    save() {
      this.saved = { x: this.x, y: this.y, style: this.style, charsets: [...this.charsets], shift: this.shift, origin: this.origin };
    }

    restore() {
      const s = this.saved || { x: 0, y: 0, style: PLAIN, charsets: [false, false], shift: 0, origin: false };
      this.style = s.style;
      this.charsets = [...s.charsets];
      this.shift = s.shift;
      this.origin = s.origin;
      this.moveTo(s.x, s.y);
    }

    csi(c, args) {
      const marker = /^[?>=<]/.test(args) ? args[0] : '';
      const body = marker ? args.slice(1) : args;
      const between = body.match(/[ !"#$%&'()*+,\-./]+$/);
      const nums = (between ? body.slice(0, -between[0].length) : body).split(';').map((n) => parseInt(n, 10));
      const n = Math.max(1, nums[0] || 1);
      if (between) {
        if (between[0] === '!' && c === 'p') {
          this.style = PLAIN;
          this.insert = this.origin = this.appCursor = false;
          this.cursorShown = true;
          this.top = 0;
          this.bottom = this.rows - 1;
        }
        return;
      }
      if (marker) {
        if (marker === '?' && (c === 'h' || c === 'l')) for (const m of nums) this.privateMode(m, c === 'h');
        else if (marker === '>' && c === 'c') this.reply('\x1b[>0;0;0c');
        return;
      }
      const line = this.lines[this.y];
      const up = this.y >= this.top ? this.top : 0;
      const down = this.y <= this.bottom ? this.bottom : this.rows - 1;
      switch (c) {
        case 'A':
          return this.moveTo(this.x, Math.max(up, this.y - n));
        case 'B':
        case 'e':
          return this.moveTo(this.x, Math.min(down, this.y + n));
        case 'C':
        case 'a':
          return this.moveTo(this.x + n, this.y);
        case 'D':
          return this.moveTo(this.x - n, this.y);
        case 'E':
          return this.moveTo(0, Math.min(down, this.y + n));
        case 'F':
          return this.moveTo(0, Math.max(up, this.y - n));
        case 'G':
        case '`':
          return this.moveTo(n - 1, this.y);
        case 'd':
          return this.moveTo(this.x, n - 1 + (this.origin ? this.top : 0));
        case 'H':
        case 'f':
          return this.moveTo((nums[1] || 1) - 1, n - 1 + (this.origin ? this.top : 0));
        case 'I':
          for (let i = 0; i < Math.min(n, this.cols); i++) this.moveTo(this.nextTab(), this.y);
          return undefined;
        case 'Z':
          return this.moveTo(Math.max(0, Math.ceil(this.x / 8) - n) * 8, this.y);
        case 'J': {
          const what = nums[0] || 0;
          if (what === 0) this.erase(this.y, this.x, this.cols);
          if (what === 1) this.erase(this.y, 0, this.x + 1);
          const [from, to] = what === 0 ? [this.y + 1, this.rows] : what === 1 ? [0, this.y] : what === 2 ? [0, this.rows] : [0, 0];
          for (let y = from; y < to; y++) this.erase(y, 0, this.cols);
          if (what === 3) {
            this.gone = [];
            this.history.replaceChildren();
          }
          return undefined;
        }
        case 'K': {
          const what = nums[0] || 0;
          return this.erase(this.y, what === 0 ? this.x : 0, what === 1 ? this.x + 1 : this.cols);
        }
        case 'X':
          return this.erase(this.y, this.x, this.x + n);
        case '@':
        case 'P': {
          const count = Math.min(n, this.cols - this.x);
          const blank = this.blankLine(this.style);
          const [ch, st] = [blank.ch.slice(0, count), blank.st.slice(0, count)];
          line.ch.length = line.st.length = this.cols;
          const [cut, add] = c === 'P' ? [this.x, this.cols - count] : [this.cols - count, this.x];
          line.ch.splice(cut, count);
          line.st.splice(cut, count);
          line.ch.splice(add, 0, ...ch);
          line.st.splice(add, 0, ...st);
          return this.touch(this.y);
        }
        case 'L':
          return this.shiftLines(n);
        case 'M':
          return this.shiftLines(-n);
        case 'S':
          return this.scrollUp(n);
        case 'T':
          return this.scrollDown(n);
        case 'b':
          for (let i = 0; i < Math.min(n, this.cols * this.rows) && this.last; i++) this.put(this.last);
          return undefined;
        case 'r': {
          const top = n - 1;
          const bottom = Math.min(nums[1] || this.rows, this.rows) - 1;
          if (top < bottom) {
            this.top = top;
            this.bottom = bottom;
            this.moveTo(0, this.origin ? top : 0);
          }
          return undefined;
        }
        case 'm':
          return this.graphics(body);
        case 'h':
        case 'l':
          if (nums.includes(4)) this.insert = c === 'h';
          return undefined;
        case 'g':
          if (nums[0] === 3) this.tabs = new Set();
          else if (this.tabs) this.tabs.delete(this.x);
          return undefined;
        case 's':
          return this.save();
        case 'u':
          return this.restore();
        case 'n':
          if (nums[0] === 6) this.reply(`\x1b[${this.y + 1};${this.x + 1}R`);
          else if (nums[0] === 5) this.reply('\x1b[0n');
          return undefined;
        case 'c':
          return this.reply('\x1b[?6c');
        default:
          return undefined;
      }
    }

    privateMode(mode, on) {
      if (mode === 1) this.appCursor = on;
      else if (mode === 6) {
        this.origin = on;
        this.moveTo(0, on ? this.top : 0);
      } else if (mode === 7) this.autowrap = on;
      else if (mode === 25) {
        this.cursorShown = on;
        this.touch(this.y);
      } else if (mode === 2004) this.bracketed = on;
      else if (mode === 1048) {
        if (on) this.save();
        else this.restore();
      } else if (mode === 47 || mode === 1047 || mode === 1049) {
        if (on === Boolean(this.alt)) return;
        if (on) {
          if (mode === 1049) this.save();
          this.alt = this.blank();
          this.lines = this.alt;
        } else {
          this.alt = null;
          this.lines = this.main;
          if (mode === 1049) this.restore();
        }
        this.top = 0;
        this.bottom = this.rows - 1;
        this.history.hidden = on;
        this.touchAll();
      }
    }

    graphics(body) {
      // Parts may have parts of their own: "4:3", "38:2::1:2:3".
      const list = body.split(';');
      let s = this.style;
      const set = (change) => {
        s = styled(s, change);
      };
      for (let i = 0; i < list.length; i++) {
        const parts = list[i].split(':');
        const n = parseInt(parts[0], 10) || 0;
        if (n === 38 || n === 48) {
          let args = parts.slice(1);
          if (!args.length) {
            const count = list[i + 1] === '5' ? 2 : list[i + 1] === '2' ? 4 : 0;
            args = list.slice(i + 1, i + 1 + count);
            i += count;
          }
          const nums = args.map((a) => Math.max(0, Math.min(255, parseInt(a, 10) || 0)));
          const c = nums[0] === 5 ? nums[1] : nums[0] === 2 && nums.length >= 4 ? `rgb(${nums.slice(-3).join(', ')})` : null;
          set(n === 38 ? { fg: c ?? null } : { bg: c ?? null });
        } else if (n === 0) s = PLAIN;
        else if (n === 1) set({ bold: true });
        else if (n === 2) set({ dim: true });
        else if (n === 3) set({ italic: true });
        else if (n === 4) set({ underline: parts[1] !== '0' });
        else if (n === 7) set({ inverse: true });
        else if (n === 8) set({ hidden: true });
        else if (n === 9) set({ strike: true });
        else if (n === 21) set({ underline: true });
        else if (n === 22) set({ bold: false, dim: false });
        else if (n === 23) set({ italic: false });
        else if (n === 24) set({ underline: false });
        else if (n === 27) set({ inverse: false });
        else if (n === 28) set({ hidden: false });
        else if (n === 29) set({ strike: false });
        else if (n >= 30 && n <= 37) set({ fg: n - 30 });
        else if (n === 39) set({ fg: null });
        else if (n >= 40 && n <= 47) set({ bg: n - 40 });
        else if (n === 49) set({ bg: null });
        else if (n >= 90 && n <= 97) set({ fg: n - 82 });
        else if (n >= 100 && n <= 107) set({ bg: n - 92 });
      }
      this.style = s;
    }

    // --- Drawing ---

    span(text, style, cursor, wide) {
      if (style === PLAIN && !cursor && !wide) return text;
      const node = el('span', {}, text);
      const names = ['bold', 'dim', 'italic', 'underline', 'strike', 'hidden'].filter((k) => style[k]).map((k) => `t-${k}`);
      if (cursor) names.push('t-cursor');
      if (wide) names.push('t-wide');
      node.className = names.join(' ');
      let [fg, bg] = [style.fg, style.bg];
      // Bold makes the first eight colours bright, as terminals do.
      if (style.bold && typeof fg === 'number' && fg < 8) fg += 8;
      let [f, b] = [fg === null ? null : colour(fg), bg === null ? null : colour(bg)];
      if (style.inverse) [f, b] = [b || 'var(--term-bg)', f || 'var(--term-fg)'];
      if (f) node.style.color = f;
      if (b) node.style.backgroundColor = b;
      return node;
    }

    drawLine(l, cursor) {
      const cells = Math.min(this.cols, l.ch.length);
      // Blanks at the end are left out, so that copying a line does not
      // take them.
      let end = cells;
      while (end > 0 && l.ch[end - 1] === ' ' && l.st[end - 1] === PLAIN) end -= 1;
      if (cursor >= 0) end = Math.max(end, cursor + 1);
      const out = [];
      let from = 0;
      const flush = (to) => {
        if (to > from) out.push(this.span(l.ch.slice(from, to).join(''), l.st[from]));
        from = to;
      };
      for (let x = 0; x < end; x++) {
        const wide = l.ch[x + 1] === '' && x + 1 < cells;
        if (x === cursor || wide) {
          flush(x);
          out.push(this.span(l.ch[x] || ' ', l.st[x], x === cursor, wide));
          from = x + (wide ? 2 : 1);
          if (wide) x += 1;
        } else if (l.st[x] !== l.st[from]) flush(x);
      }
      flush(Math.max(from, end));
      return el('div', { className: 'term-line' }, ...out);
    }

    draw() {
      const atEnd = this.box.scrollTop + this.box.clientHeight >= this.box.scrollHeight - 4;
      if (this.gone.length) {
        this.history.append(...this.gone.slice(-SCROLLBACK).map((l) => this.drawLine(l, -1)));
        this.gone = [];
        while (this.history.childElementCount > SCROLLBACK) this.history.firstChild.remove();
      }
      while (this.view.childElementCount > this.rows) this.view.lastChild.remove();
      while (this.view.childElementCount < this.rows) this.view.append(el('div', {}));
      for (const y of this.dirty) {
        if (y >= this.rows) continue;
        const cursor = this.cursorShown && y === this.y ? this.x : -1;
        this.view.children[y].replaceWith(this.drawLine(this.lines[y], cursor));
      }
      this.dirty.clear();
      if (atEnd) this.box.scrollTop = this.box.scrollHeight;
    }
  }

  // ----- Keys -----

  const FINAL = { ArrowUp: 'A', ArrowDown: 'B', ArrowRight: 'C', ArrowLeft: 'D', Home: 'H', End: 'F' };
  const TILDE = { Insert: 2, Delete: 3, PageUp: 5, PageDown: 6, F5: 15, F7: 18, F8: 19, F9: 20, F10: 21, F11: 23, F12: 24 };
  const FUNCTION = { F1: 'P', F2: 'Q', F3: 'R', F4: 'S' };

  // What a key sends; null for one left to the browser (letters come as
  // input, so that dead keys, IMEs and phones' keyboards work).
  function keyBytes(e, screen) {
    const mod = 1 + (e.shiftKey ? 1 : 0) + (e.altKey ? 2 : 0) + (e.ctrlKey ? 4 : 0);
    if (FINAL[e.key]) return mod > 1 ? `\x1b[1;${mod}${FINAL[e.key]}` : `\x1b${screen.appCursor ? 'O' : '['}${FINAL[e.key]}`;
    if (FUNCTION[e.key]) return mod > 1 ? `\x1b[1;${mod}${FUNCTION[e.key]}` : `\x1bO${FUNCTION[e.key]}`;
    if (TILDE[e.key]) return `\x1b[${TILDE[e.key]}${mod > 1 ? `;${mod}` : ''}~`;
    const alt = e.altKey ? '\x1b' : '';
    if (e.key === 'Enter') return `${alt}\r`;
    if (e.key === 'Backspace') return `${alt}${e.ctrlKey ? '\x08' : '\x7f'}`;
    if (e.key === 'Tab') return e.shiftKey ? '\x1b[Z' : '\t';
    if (e.key === 'Escape') return '\x1b';
    if (e.metaKey || e.getModifierState('AltGraph') || e.key.length !== 1) return null;
    if (e.ctrlKey) {
      if (e.key === ' ' || e.key === '2') return `${alt}\0`;
      const code = e.key.toUpperCase().charCodeAt(0);
      return code >= 0x40 && code <= 0x5f ? alt + String.fromCharCode(code & 0x1f) : null;
    }
    return e.altKey ? `\x1b${e.key}` : null;
  }

  // ----- The page -----

  const box = $('console-screen');
  const input = $('console-input');
  let screen = null;
  // The container the shell is in; none for the server's own.
  let target = null;
  // The shell shown, how much of its output was read, and the request
  // reading it.
  let id = null;
  let at = 0;
  let reading = null;
  let decoder = null;
  let replaying = false;
  let starting = false;
  let queue = '';
  let sending = false;
  let drawing = false;
  let sizeTimer = null;
  let fontSize = 14;
  try {
    fontSize = Math.max(9, Math.min(28, Number(localStorage.getItem('paritas.consoleFont')) || 14));
  } catch (e) {}

  function say(text, button, action) {
    const m = $('console-message');
    m.hidden = !text;
    if (!text) return;
    const b = el('button', { type: 'button', className: 'button small primary' }, button);
    b.addEventListener('click', action);
    m.replaceChildren(el('span', {}, text), b);
  }

  function draw() {
    if (drawing) return;
    drawing = true;
    requestAnimationFrame(() => {
      drawing = false;
      if (!screen) return;
      screen.draw();
      // Where an IME or a phone shows what is being typed.
      const cursor = box.querySelector('.t-cursor');
      if (cursor) {
        input.style.top = `${cursor.offsetTop}px`;
        input.style.left = `${cursor.offsetLeft}px`;
      }
    });
  }

  // How many characters and lines fit.
  function measure() {
    box.style.fontSize = `${fontSize}px`;
    const probe = el('span', { className: 'term-probe' }, 'M'.repeat(50));
    box.append(probe);
    const r = probe.getBoundingClientRect();
    probe.remove();
    const style = getComputedStyle(box);
    const w = box.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    const h = box.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
    return { cols: Math.max(20, Math.min(500, Math.floor(w / (r.width / 50)))), rows: Math.max(5, Math.min(300, Math.floor(h / r.height))) };
  }

  function fit() {
    if (!screen || route !== 'console' || !box.clientWidth) return;
    const { cols, rows } = measure();
    $('console-size').textContent = `${cols} × ${rows}`;
    if (cols === screen.cols && rows === screen.rows) return;
    screen.resize(cols, rows);
    draw();
    box.scrollTop = box.scrollHeight;
    if (id) post('/api/console/resize', { id, cols, rows });
  }

  function send(text) {
    if (!id || !text) return;
    queue += text;
    pump();
  }

  // Sends what was typed, in order: one request at a time, with all typed
  // since.
  async function pump() {
    if (sending) return;
    sending = true;
    while (queue && id) {
      let n = Math.min(queue.length, 2000);
      if (/[\ud800-\udbff]/.test(queue[n - 1])) n -= 1;
      const data = queue.slice(0, n || 1);
      queue = queue.slice(data.length);
      const [ok, body] = await post('/api/console/input', { id, data });
      if (!ok) {
        queue = '';
        if (id) showNotice('crit', capitalise(body.error || 'What was typed was not sent.'));
      }
    }
    sending = false;
  }

  function newScreen() {
    screen = new Screen(box, (answer) => {
      if (!replaying) send(answer);
    });
    decoder = new TextDecoder();
    at = 0;
    box.append(input);
  }

  // The shells this login has open: the server's, or those in the container.
  async function openShells() {
    const of = target;
    const response = await fetch('/api/console', { cache: 'no-store', headers: { 'X-Paritas-Background': '1' } });
    if (!response.ok) throw new Error('refused');
    const body = await response.json();
    return of === null ? body.consoles : (body.containers || []).filter((c) => c.name === of).map((c) => c.id);
  }

  // Shows the shell left open, or starts one.
  async function start(fresh) {
    if (starting) return;
    starting = true;
    const of = target;
    say('');
    try {
      const open = fresh ? [] : await openShells();
      if (of !== target) return;
      if (id && open.includes(id) && screen) {
        read();
        input.focus({ preventScroll: true });
        return;
      }
      stop();
      newScreen();
      fit();
      if (open.length) {
        id = open[open.length - 1];
        replaying = true;
      } else {
        const asked = { cols: screen.cols, rows: screen.rows };
        if (of !== null) Object.assign(asked, { container: of, root: $('console-root').checked });
        const [ok, body] = await post('/api/console/open', asked);
        if (of !== target) {
          // Another console was gone to meanwhile.
          if (ok) post('/api/console/close', { id: body.id });
          return;
        }
        if (!ok) {
          say(capitalise(body.error || 'The console did not open.'), 'Try again', () => start(true));
          return;
        }
        id = body.id;
        replaying = false;
      }
      read();
      input.focus({ preventScroll: true });
    } catch (e) {
      say('Cannot reach the server.', 'Try again', () => start(false));
    } finally {
      starting = false;
      if (of !== target && route === 'console' && session.logged_in) start(false);
    }
  }

  function stop() {
    if (reading) reading.abort();
    reading = null;
    id = null;
    queue = '';
  }

  // Draws the shell's output as it comes, until it ends.
  async function read() {
    if (reading) reading.abort();
    const mine = (reading = new AbortController());
    const shell = id;
    const target = screen;
    let whole = false;
    try {
      const response = await fetch(`/api/console/output?id=${shell}&from=${at}`, { cache: 'no-store', signal: mine.signal });
      if (response.ok) {
        const [from, end] = (response.headers.get('X-Paritas-At') || '0 0').split(' ').map(Number);
        at = from;
        const reader = response.body.getReader();
        for (;;) {
          if (at >= end) replaying = false;
          const { done, value } = await reader.read();
          if (done) break;
          if (reading !== mine) return;
          at += value.length;
          target.write(decoder.decode(value, { stream: true }));
          draw();
        }
      }
      whole = true;
    } catch (e) {
      // Left, or cut off.
    }
    if (reading !== mine) return;
    reading = null;
    ended(shell, whole);
  }

  // The output stopped: the shell ended, another window took it over, or
  // the connection was cut.
  async function ended(shell, whole) {
    if (!session.logged_in || route !== 'console') return;
    let open;
    try {
      open = await openShells();
    } catch (e) {
      say('The connection was lost.', 'Reconnect', () => start(false));
      return;
    }
    if (id !== shell || reading) return;
    if (!open.includes(shell)) {
      id = null;
      say('The session has ended.', 'Start a new one', () => start(true));
    } else if (whole) say('This session is shown in another window.', 'Show it here', () => start(false));
    else read();
  }

  function show() {
    if (route !== 'console') {
      // The shell goes on; its output is read again on coming back.
      if (reading) {
        const r = reading;
        reading = null;
        r.abort();
      }
      return;
    }
    if (target !== (pageArg || null)) {
      stop();
      screen = null;
      target = pageArg || null;
      box.replaceChildren(input);
      $('console-root').checked = false;
    }
    const inside = target !== null;
    $('console-crumbs').hidden = !inside;
    $('console-tools-crumbs').hidden = inside;
    $('console-container').textContent = target || '';
    $('console-container').href = `#/docker/containers/${encodeURIComponent(target || '')}`;
    $('console-root-label').hidden = !inside;
    $('console-container-note').hidden = !inside;
    $('console-server-note').hidden = inside;
    if (inside) document.title = `${target} · Console · Paritas`;
    $('console-panel').hidden = !session.logged_in;
    $('console-tools').hidden = !session.logged_in;
    if (!session.logged_in || reading) return;
    start(false);
  }

  function clear() {
    stop();
    screen = null;
    box.replaceChildren(input);
    $('console-panel').hidden = true;
    $('console-tools').hidden = true;
    say('');
  }

  // ----- Typing, pasting, copying -----

  const selection = () => {
    const s = window.getSelection();
    return s && !s.isCollapsed && box.contains(s.anchorNode) ? s.toString() : '';
  };

  input.addEventListener('keydown', (e) => {
    if (!screen || e.isComposing) return;
    // F6 leaves the console, which takes Tab for itself.
    if (e.key === 'F6') {
      e.preventDefault();
      $('console-new').focus();
      return;
    }
    const letter = e.key.toLowerCase();
    if ((e.ctrlKey || e.metaKey) && letter === 'c' && (e.shiftKey || e.metaKey || selection())) {
      const text = selection();
      if (text && navigator.clipboard) navigator.clipboard.writeText(text).catch(() => {});
      if (text) window.getSelection().removeAllRanges();
      e.preventDefault();
      return;
    }
    // Pasting comes as a paste.
    if ((e.ctrlKey || e.metaKey) && letter === 'v') return;
    if (e.shiftKey && !e.ctrlKey && (e.key === 'PageUp' || e.key === 'PageDown')) {
      box.scrollTop += (e.key === 'PageUp' ? -1 : 1) * box.clientHeight * 0.9;
      e.preventDefault();
      return;
    }
    const bytes = keyBytes(e, screen);
    if (bytes === null) return;
    e.preventDefault();
    box.scrollTop = box.scrollHeight;
    send(bytes);
  });
  const takeInput = () => {
    if (!input.value) return;
    send(input.value.replace(/\r?\n/g, '\r'));
    input.value = '';
    box.scrollTop = box.scrollHeight;
  };
  input.addEventListener('input', (e) => {
    if (!e.isComposing) takeInput();
  });
  input.addEventListener('compositionend', takeInput);
  input.addEventListener('paste', (e) => {
    e.preventDefault();
    if (!screen) return;
    const text = e.clipboardData
      .getData('text')
      .replace(/\r?\n/g, '\r')
      .replace(/\x1b/g, '');
    send(screen.bracketed ? `\x1b[200~${text}\x1b[201~` : text);
  });
  input.addEventListener('focus', () => box.classList.add('focused'));
  input.addEventListener('blur', () => box.classList.remove('focused'));
  box.addEventListener('mouseup', () => {
    if (!selection()) input.focus({ preventScroll: true });
  });

  // ----- The tools above it -----

  function setFont(size) {
    fontSize = Math.max(9, Math.min(28, size));
    try {
      localStorage.setItem('paritas.consoleFont', String(fontSize));
    } catch (e) {}
    fit();
    input.focus({ preventScroll: true });
  }
  $('console-smaller').addEventListener('click', () => setFont(fontSize - 1));
  $('console-larger').addEventListener('click', () => setFont(fontSize + 1));
  $('console-full').addEventListener('click', () => {
    if (document.fullscreenElement) document.exitFullscreen();
    else $('console-panel').requestFullscreen().catch(() => {});
    input.focus({ preventScroll: true });
  });
  async function anew() {
    const old = id;
    stop();
    if (old) await post('/api/console/close', { id: old });
    start(true);
  }
  $('console-new').addEventListener('click', anew);
  $('console-root').addEventListener('change', anew);
  new ResizeObserver(() => {
    clearTimeout(sizeTimer);
    sizeTimer = setTimeout(fit, 80);
  }).observe(box);

  window.paritasConsole = { show, clear };
})();

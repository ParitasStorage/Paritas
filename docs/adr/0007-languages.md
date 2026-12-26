# ADR 0007: The web page in other languages, with the English text as the key

- **Status:** Proposed (nothing is built yet)
- **Date:** 2026-12-25

## Context

The web page is in English only. That was never decided: it was built that way. Every page that is added
makes a change of it larger, so the way has to be there before the next ones.

What there is to translate (counted 2026-12-25): about 1,500 pieces of text in `index.html` (8,400 words), 2,500 in
the scripts (13,800 words), and 1,400 sentences of the server that may reach the page. No build step makes the page,
no library is used, and scripts insert text, never HTML: all three stay so.

## Options

1. **A name for each text** (`mirror.send.now`), and English as one language of several. Usual, but every one of
   4,000 places has to be changed at once, the code can no longer be read or searched by what is on the screen, and
   a text that is missing shows its name.
2. **The English text is the key**, as gettext does it. What is not translated appears in English. A page can be
   done after the other, and nobody who writes one has to know of any of this.
3. **The browser's own translation.** Costs nothing, and is there today. It translates names of shares and disks as
   well, sends what the page shows to a company, and is wrong where it matters: *parity*, *share*, *pool*.

## Proposal

Option 2.

1. **The page.** When a language other than English is chosen, the texts of `index.html` are looked up as they are
   and replaced once, at the start. Nothing in the file changes for that. A sentence with something in it, such as a
   link or a word in bold, is one text with numbered places, `Open <1>Settings</1> first`, and the elements that
   are there are put back in those places: no HTML is made of a translation.
2. **The scripts.** ``tr`Stop sending ${share} to ${server}?` `` has the key `Stop sending {0} to {1}?`, so that the
   order can be another one. Numbers choose their form with the browser's own rules (`Intl.PluralRules`), as some
   languages have more than two. The scripts are changed one by one; one that is not appears in English.
3. **The server's sentences** stay English on the way, in the log and on the command line, where people search the
   internet for them. The page recognises them by their pattern (`share {} is not sent any more`), which a tool reads from
   the source, and shows the translation. Notifications by mail and push are sent in the language of the server: later.
4. **Files:** `assets/lang/<code>.json`, the English text and its translation. Only the one that is chosen is loaded. With
   the program, as everything else: no server elsewhere is asked.
5. **Choosing:** as the browser asks for it, and in *Settings › System* for this browser. Names, dates and numbers follow the
   browser already.
6. **Keeping it right:** `tools/lang/` lists every text, what is not translated, and what is translated but no longer
   there. A test language with longer words and marks around each text runs through the browser tests: what has no
   marks was forgotten, and what does not fit is seen.
7. **Who translates:** a language is offered once someone who speaks it has read it on the screen, page by page. Until
   then it can be chosen as *not checked*. Words that carry risk (erase, format, replace, parity) get a list of their own
   first, with what they mean here.

Right-to-left languages need the layout mirrored: not in the first step, though nothing in it stands in the way.

## What It Costs

- 4,000 texts for each language. The first one shows which English sentences cannot be translated well.
- Each new page needs `tr` in its script. A test finds texts that were not marked.
- About 250 KB for a language in the program, 60 KB when it is sent to the browser.

## To Be Decided by the Maintainer

1. Which language first, and who reads it on the screen?
2. Is a language offered that no one has checked, marked as such?
3. The command line, the log and the guide stay in English: is that right?

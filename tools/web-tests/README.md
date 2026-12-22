# The web page's tests

They drive the web interface's demo in a real browser, headless: every page
at the size of a computer and of a phone, and what the pages do.

    cargo build -p paritas-cli
    node --test tools/web-tests/web.test.mjs

Needs Node 22 or later and Chrome, Chromium or Edge; no packages.

- `BROWSER_PATH` names another browser, `PARITAS_BIN` another build.
- `SHOTS=<folder>` keeps a picture of the page where a test failed.

A script error on any page fails the test it happened in. Add a test for
what a new page does; that it opens and fits is tested as soon as it is in
the menu. The scripts are checked in the demo only: what the server does is
tested in Rust, and in the OS's boot test.

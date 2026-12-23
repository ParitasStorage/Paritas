# Contributing to the Paritas runtime

This is what runs inside [ParitasOS](https://github.com/ParitasStorage/ParitasOS): the array, the
server, the web page and the `paritas` command. Issues are kept
[there](https://github.com/ParitasStorage/ParitasOS/issues).

## Before you write code

Open an issue first for anything larger than a fix, so that nobody works in vain. The
[roadmap](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/roadmap.md) says what comes
when, and [docs/improvements.md](docs/improvements.md) what is left to do, with the reasons.

A bug that can lose files goes before everything else. If you found one, please
[report it](https://github.com/ParitasStorage/ParitasOS/issues/new/choose) even without a fix. A
weakness in security goes to the private form in [SECURITY.md](SECURITY.md), not into an issue.

## Building and testing

With [Rust](https://rustup.rs), on Linux, Windows or macOS. The parts that serve disks compile on
Linux only, so a change there has to be built there.

```sh
cargo run -p paritas-cli -- web --demo    # the web page with a made-up array; password: demo
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
node --test tools/web-tests/web.test.mjs  # the web page in a browser (Chrome, Chromium or Edge)
```

`tools/vm-tests/` has tests with disks, on a virtual machine: they erase the disks they are given.
How the array lies on the disks is in the [design](docs/design/parity-array.md); a change to that
needs a new version of the format, and a discussion first.

## A pull request

- One thing at a time, with a test for it. What touches the disks is tested on real or virtual
  disks, not only read through.
- Say in it what you ran, and what you could not try.
- No personal information in files, logs, pictures or commit messages: addresses, names of
  machines, serial numbers. Commit with an e-mail address you want to be public, such as GitHub's
  `noreply` one.
- [AGENTS.md](AGENTS.md) has the rules in full: which documents go with which change, and how the
  code is laid out. They hold for people and for AI tools alike. If a tool wrote part of your
  change, say so, and be sure that you understand it: you answer for it.

Your contribution is under the project's license, [GPL-3.0](LICENSE).

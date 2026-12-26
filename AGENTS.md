# Working on the Paritas runtime

Instructions for anyone, person or AI agent, changing this repository: the
`paritas` program (the parity array, the server, the command line and the
web interface). The OS image that ships it is
[ParitasOS](https://github.com/ParitasStorage/ParitasOS), which has this
repository as its `runtime` submodule and an `AGENTS.md` of its own.

## Layout

- `crates/paritas-core`: the parity engine (no I/O policy).
- `crates/paritasd`: the array, the server (`paritas serve`), shares,
  users, notifications, updates, the file browser's work.
- `crates/paritas-cli`: the `paritas` command.
- `crates/paritas-web`: the web interface (`paritas web`); its page is
  `assets/` (plain HTML, CSS and JavaScript, no libraries).
- `contrib/`: systemd units and udev rules the OS installs.
- `docs/cli.md` (the manual), `docs/design/`, `docs/adr/` (decisions),
  `docs/improvements.md` (what is left to do).
- `tools/vm-tests/` (integration tests on a Linux VM),
  `tools/hw-tests/` (on real hardware), `tools/deps/`.

## Privacy and secrets: on every commit

- **No personal information** in the repository, its history or commit
  metadata: no names, personal email addresses, local paths (home
  folders, drive letters), host names or IP addresses of anyone's
  machines or networks, serial numbers of personal hardware, passwords.
  Use placeholders in docs and tests (`example.com`, `192.0.2.x`,
  `paritas.lan`, made-up serials).
- **Commit as the project's GitHub noreply identity**, set per command or
  in the repository's config; never a personal address.
- **The pre-commit hooks scan for personal information.** Never bypass
  them (`--no-verify`) and never edit their allowlist to get a commit
  through: remove the information instead.
- Before each commit, also read the staged diff (`git diff --cached`) for
  secrets: private keys, passwords (including test passwords for real
  machines), tokens, and local or link-local addresses.
- The release signing key's **private** half never enters any repository;
  only the public keys (`crates/paritasd/release-key.pub`) do. The same file
  is in Paritas-Installer; when they change is in ParitasOS, `docs/os.md`,
  "The release keys".

## Keep these up to date with every change

- **`docs/cli.md`** with every change to the `paritas` command (commands,
  options, output, behaviour) and to what the web interface does.
- **`docs/improvements.md`**: add an entry for every area for improvement
  found while working (what was seen, why it matters), and remove an entry
  when it is done (the commit doing it says so). Keep its *Priorities*
  section consistent with the entries. OS-image items go in ParitasOS's
  list instead.
- **`DEPENDENCIES.md`**: run `python3 tools/deps/update-deps.py` after any
  change to a `Cargo.toml` or `Cargo.lock`, and commit the result with the
  change; `--check` fails when it is stale. It is used to track
  vulnerabilities, so it must match what ships.
- Tests for what changed: unit tests beside the code, web tests in
  `crates/paritas-web/src/tests.rs`, VM tests in `tools/vm-tests/` for
  anything touching disks, mounts, Samba or the control socket.

## The web interface

- Navigation is a **collapsible side menu with groups** (chosen over a
  top bar) and **hierarchical pages** (`#/storage/check`,
  `#/settings/system`): new pages go in the right group, with keywords for
  *Find a page*.
- Everything from the server is inserted as text, never as HTML.
- No JavaScript or CSS libraries or external resources (the
  Content-Security-Policy allows only the page's own files).
- Check changes in a browser with the demo (`paritas web --demo`,
  password `demo`, any OS): light and dark themes, a wide window and a
  phone-sized one, with the browser console free of errors. The page's
  tests do part of that (`tools/web-tests/README.md`): they must pass, and
  a new page gets one.
- The web server is sandboxed (no capabilities, read-only system): work
  needing root goes through `paritas serve`'s control socket.

## Building and testing

- `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings` and
  `cargo test` must pass **on Linux**: most of `paritasd` is Linux-only, so
  a build on Windows or macOS checks only part of it.
- Integration tests run as root on a disposable Linux VM:
  `tools/vm-tests/setup-dm-array.sh`, then the `*-test.sh` scripts (see
  `tools/vm-tests/README.md`).
- The OS image's boot test (ParitasOS, `os/test/boot-test.sh`) runs the
  whole system in QEMU: run it for changes to the server, the web
  interface, Samba/NFS or the systemd units.

## Safety when testing

- Never run destructive tests (formatting, `wipefs`, writing parity) on a
  machine's system disk or boot stick; use disks set aside for tests, and
  look at what a device is before writing to it.
- Never mount a running array's member disks directly, nor write to them
  except through `paritas`.
- On test hardware, do not resize the boot stick's partition, and do not
  load kernel modules (filesystems such as ntfs3 or exfat, drivers)
  without asking the maintainer first.
- Power cuts, unplugging USB devices and stress tests on the test
  hardware are fine.

## Commits, pushes and releases

- Commit and push **only when asked**. Before pushing, check the authors
  and committers of every commit to be pushed
  (`git log --format='%h %ae | %ce | %s' origin/main..main`) and scan
  their diff for personal information again.
- When the OS repository needs a runtime change, commit here first, then
  move ParitasOS's `runtime` submodule to that commit.
- Never publish a release, run the release script, or create tags or
  GitHub releases without the maintainer asking.

# Security

Paritas keeps people's files, and its server is often reachable from their
whole network. Thank you for taking the time to report a weakness in it.

## Reporting a vulnerability

Please **do not open a public issue** for a security problem. Report it
privately instead, on GitHub: the repository's **Security** tab, then
**Report a vulnerability**. Only the maintainers see the report, and the
fix can be prepared with you in a private fork.

Please include, as far as you can:

- the release (`paritas --version`, or Settings › Update on the web page)
  and the hardware, if it matters;
- what an attacker needs first (a network connection to the server, a
  user's password, the web password, a shell on the server);
- the steps to show it, and what it leads to.

Leave out anything personal from the diagnostics report or logs you
attach. Settings › Diagnostics removes serial numbers and addresses, but
check it.

## What to expect

- An answer within 7 days saying whether we can reproduce it.
- A fix in a release as soon as it can be made safely, with you told
  beforehand. Coordinated disclosure: please give us 90 days, or until a
  release with the fix is out if that is sooner, before you publish.
- Credit in the release notes and the advisory, unless you would rather
  not be named.

This is a small project without a bug bounty.

## Which versions

Only the newest release is fixed, and only on the `main` branch here.
Please reproduce on it when you can.

## What is in scope

This repository is the array and the programs around it:

- the parity array: anything that loses, corrupts or exposes data, or
  leaves parity wrong without saying so;
- `paritas serve` and its control socket;
- the web page (`paritas web`): logging in, sessions, CSRF, the file
  manager, uploads, and anything reachable without the web password;
- shares and users (the Samba and NFS settings Paritas writes);
- the updater's checks of a release, and the command line tool.

The operating system image (its services, default settings, the boot
stick, the release workflow) is in the
[ParitasOS repository](https://github.com/ParitasStorage/ParitasOS), with
its own [security policy](https://github.com/ParitasStorage/ParitasOS/blob/main/SECURITY.md);
report there, or here if unsure.

A vulnerability in a crate Paritas uses belongs with that crate (see
[DEPENDENCIES.md](DEPENDENCIES.md)). Tell us as well if Paritas is
affected, and we will make a release with the fix.

## Checking a release

Releases are signed with [minisign](https://jedisct1.github.io/minisign/),
with a key in [`crates/paritasd/release-key.pub`](crates/paritasd/release-key.pub).
There are two: ID `36277244B9519B1D` signs the releases, and `B7CCB2093F518870` is kept offline
in case the first is lost or leaks. The updater refuses a release whose
files do not match a signature by one of them. See the ParitasOS
[security policy](https://github.com/ParitasStorage/ParitasOS/blob/main/SECURITY.md#checking-a-release)
for checking a download by hand, and for what changes about the keys.

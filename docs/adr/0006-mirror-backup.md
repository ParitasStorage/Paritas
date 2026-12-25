# ADR 0006: Mirror Backup keeps restic repositories on another Paritas server

- **Status:** Accepted: restic (2026-12-25, by the maintainer). Receiving, sending, restoring and the web page are built;
  removing old versions (point 5) is not, nor has it been tried between two homes
- **Date:** 2026-12-25

## Context

An array survives failed disks, not a lost server. *Mirror Backup* (docs/improvements.md) keeps shares on
another Paritas server, one's own at another place or a friend's. It has to encrypt what leaves the house, send
only what changed, keep versions, survive lines that drop, and be trusted with the only copy left after a fire.
A home's upload is slow, so the first copy can take weeks.

There are snapshots of shares now, a private network between homes (Tailscale), and `rclone` as a package.

## Options

1. **Our own format:** files encrypted one by one, copied over SSH. Everything is ours to get right: encryption
   of contents, names and sizes, versions, what a cut line leaves, reading it back in ten years.
2. **BorgBackup.** Good, and in Debian. It needs its own program with shell access on the other side.
3. **restic.** Encrypted and deduplicated, with versions, in a documented format. BSD licence, in Debian, one
   program of 21 MB. It goes on after a cut line, and checks what it kept. It speaks plain HTTPS to a simple server,
   restic's own (`restic-rest-server`, 12 MB, in Debian too), with an append-only mode, a folder for each user and
   a limit of its size.

## Proposal

restic (option 3), with its own server, as a package like rclone. Nobody has to trust encryption that was made for Paritas, and a
backup can be read without Paritas, with any restic and the key.

1. **Pairing.** The receiving server makes an *invitation*, a text to paste on the sending one. It has the
   addresses, the whole certificate, so that nothing has to be fetched and believed, and a login for that pair alone. No SSH, no shell, never the web
   password, and no new way into the web page: the login opens one folder of the receiving program. An invitation
   nobody used is forgotten after a day. (A short code typed in within minutes was the first idea. It would have
   needed something on the web page that answers without a login.)
2. **The receiver** runs `restic-rest-server --append-only --private-repos` in a unit of its own, which sees
   its share's folder and nothing else. It listens on the home network and Tailscale, never on the internet.
3. **The key** is made on the sending server and shown once, to print or to keep in a password manager. The page
   does not start the first copy before it was typed back. It is also kept on the boot drive, so that copies run by
   themselves. The receiver never has it: it sees sizes and times, not names or contents.
4. **Each run** takes a snapshot of the share, or uses one that is minutes old, and copies from that, so files are not
   changing under it. It runs in the hours chosen, at the speed chosen, and goes on the next night.
5. **Versions** follow the share's rule for snapshots: so many days, weeks and months. Because the sender can only
   add, a break-in there cannot delete the copies. Old ones are removed by the receiver's owner, or with a second
   password that is not kept on the sender.
6. **Restoring:** a file, a folder or the share, to this server or a new one with the key. It is mounted read-only
   beside the snapshots, so the File Explorer's *Put Back* works on it.
7. **Being sure:** a small part is read back after each run, all of it over some months. A run that failed twice, or a
   copy older than chosen, is told of on both servers.
8. **The first copy** can go to a USB drive, which is carried over.

## What Trying It Showed

On the development VM, 2026-12-25, with restic 0.18.0 and restic-rest-server 0.13.0:

- **Not rclone as the server.** `rclone serve restic` (1.60.1) keeps the half of a file whose upload was cut, under its
  final name, and refuses the whole one afterwards when it may only add: the run failed. restic's own server took the
  same cut of 15 seconds, and the run ended well.
- **A sender that is killed** begins again without help, but sends once more what it had not listed yet: 600 MB of 1 GB
  in a short run. What it does with a run that is stopped politely each morning has to be tried.
- **The sender cannot remove anything:** neither versions nor data (403). A lock that a killed run left is in the way of
  removing versions later (`unlock` first), not of the next copy.
- **The receiver sees** folders named by hashes, sizes and times. Another pair's login does not open them.
- **A certificate that is not the right one, or no room left, is not an error to restic:** it tries again for many
  minutes and says little. Paritas checks the certificate and the login before each run, and the room during it.
- **Memory:** 166 MiB at most for the first copy of 200,000 small files, 104 for the next; the receiver 18.
- A version was mounted, and a file read from it was the same.

## What It Costs

- A package of about 12 MB more in the release; each package takes room three times on the boot drive.
- restic keeps an index in memory: about 1 GB for 10 TB in small files. An 8 GB server manages that, with little to
  spare. This has to be measured first, on the ZimaBoard.
- Removing old versions rewrites files on the receiver, and needs the key: point 5 is the part to try first.

## To Be Decided by the Maintainer

1. Who removes old versions: the sender with a second password (typed in now and then), or nobody until the
   receiver's room runs out?
2. Is a server that is no Paritas server (any restic server, or a cloud's storage) allowed as the other side? It
   costs little then.

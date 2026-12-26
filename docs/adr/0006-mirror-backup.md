# ADR 0006: Mirror Backup keeps restic repositories on another Paritas server

- **Status:** Accepted: restic (2026-12-25, by the maintainer). It is built, but for what [As Built](#as-built) says, and
  not tried between two homes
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
   add, a break-in there cannot delete the copies. How old ones are removed: see
   [Removing Old Versions](#removing-old-versions).
6. **Restoring:** a file, a folder or the share, to this server or a new one with the key. It is mounted read-only
   beside the snapshots, so the File Explorer's *Put Back* works on it.
7. **Being sure:** a small part is read back after each run, all of it over some months. A run that failed twice, or a
   copy older than chosen, is told of on both servers.
8. **The first copy** can go to a USB drive, which is carried over.

## As Built

Where the program is not as proposed (2026-12-25):

- **Point 2:** the program itself listens on every address the server has. The allowlists (`paritas allowlist`) drop what
  comes from elsewhere than the server's own networks, private ones and Tailscale before it gets there, unless
  the user allows a network, opens it to everyone, or turns them off.
- **Point 4:** each run takes a snapshot of its own, and removes it afterwards. It begins at a time chosen; there is no
  end to the hours.
- **Point 5:** a share has a rule of its own for its versions there, apart from the one for its snapshots.
- **Point 6:** what is got back is copied into a new folder of a share, not mounted beside the snapshots.
- **Point 7:** nothing is read back yet. A failed run is told of on the server that sends, the first time and each seventh
  after that; on the other one, only that much was removed.
- **Point 8:** the first copy cannot go to a USB drive yet.

## What Trying It Showed

On the development VM, 2026-12-25, with restic 0.18.0 and restic-rest-server 0.13.0:

- **Not rclone as the server.** `rclone serve restic` (1.60.1) keeps the half of a file whose upload was cut, under its
  final name, and refuses the whole one afterwards when it may only add: the run failed. restic's own server took the
  same cut of 15 seconds, and the run ended well.
- **A run that is stopped or killed** sends once more whatever is in no list yet. restic writes a list about ten minutes
  after its first whole pack, and not when it is stopped, however politely: after 13 minutes at 500 KiB/s, 334 of 334 MiB
  were sent again, after 23 minutes 286 of 646. Smaller packs help little. `repair index` before the next run does: it reads
  a few KB, and 1 MiB was sent twice in three nights that were cut short. Where there is a list already, it ends with an
  error (403), as it cannot remove that; the new one is written all the same.
- **A run that was killed leaves its lock,** and `repair index` is refused while it is there (exit code 11). `unlock` takes
  it away, also for a sender that may only add. To see whether the other run still lives, it sends SIGHUP to
  whatever process has its number now: its unit forbids that.
- **Two runs to one server at a time** are in each other's way for the same reason: Paritas sends one after the other.
- **A run that is stopped while the other server is away** does not end for minutes, as it tries to renew its lock. Its unit
  is given ten seconds.
- **Which copy it compares with:** the last one of the same host and path, not of the same tag. All shares have the same path,
  so two of them read each other's files again each time. `--group-by=tags` puts that right, and a new host name does no harm.
- **A first copy of many nights** reads everything again each night, as a run that was stopped leaves no version to compare
  with: slow above 2 to 3 TB. A run that was frozen for 35 minutes ended well with nothing sent twice, but does not
  outlive a restart. Parts, each a version of its own, do. They are cut by `--exclude-file`, with what comes after the cut in
  each folder: nothing of the patterns is kept, and the next part finds the last one, also when that was made under another
  `--host`. Each pattern is tried on each file: for 200,000 files, 1,099 took 2 seconds and 10,000 took 46. With a list
  of files (`--files-from-raw`), every path is kept in the version: 15.6 MB of JSON for two parts of 100,000 and 150,000 files.
  In a line of such a file `\`, `[`, `]`, `*` and `?` take a backslash before them, `$` is written twice, and a space or a tab at the end
  in brackets (`[ ]`); a line break in a name can only be a `?`.
- **Files made anew by each snapshot** are not read again with `--ignore-inode`, which includes the time of the last change of
  the inode: 0.2 MB read of 355. The lists of folders are sent each time, about 50 bytes for a file.
- **The sender cannot remove anything:** neither versions nor data (403). **`forget` ends with 0 all the same**: only what is
  there afterwards counts. `forget --prune` ends with 1, and leaves more there than before (366 MiB of 299).
- **The receiver sees** folders named by hashes, sizes and times. Another pair's login does not open them.
- **A certificate that is not the right one, or no room left, is not an error to restic:** it tries again for many
  minutes (14 or 15, with any option) and says little. No room is a mix of 507 and 500. Paritas reads what it
  says meanwhile, and ends such a run.
- **A new login** is known to the server after up to half a minute, and one that ended is good for as long; at once if it
  is sent SIGHUP.
- **Rights:** a unit with `CAP_DAC_READ_SEARCH` alone reads files of any owner and mode. To put them back as they were, owner,
  mode, time and access lists too, takes `CAP_CHOWN`, `CAP_FOWNER`, `CAP_DAC_OVERRIDE` and `CAP_FSETID`. Device files are left out.
- **Memory:** 166 MiB at most for the first copy of 200,000 small files, 104 for the next; the receiver 18.
- A version was mounted, and a file read from it was the same.

## What It Costs

- A package of about 12 MB more in the release; each package takes room three times on the boot drive.
- restic keeps an index in memory: about 1 GB for 10 TB in small files. An 8 GB server manages that, with little to
  spare. This has to be measured first, on the ZimaBoard.
- Removing old versions needs the key, and a server that lets the sender delete: see below. 100,000 small files in 30
  versions: 4 seconds, 150 MB of memory, and at most 47 of 320 MiB sent again.

## Removing Old Versions

Tried on 2026-12-25. A second key for the repository protects nothing, as each key can do everything; what
counts is what the server lets a login do. A second `restic-rest-server` without `--append-only` on the same folder works beside the
first. While it is there, the sender can delete everything: the versions, the data and the key's file, after which nobody
opens the copies. It cannot do that with `cp -al` of its folder, made before: that took 9 ms and no room, and all of it was read
back after everything else was deleted. (The server never changes a file in place.)

| Way | For it | Against it |
| --- | --- | --- |
| **A.** The receiver opens such a server for a short time, and keeps the state of before for 30 days | No key there; what a break-in deletes can be put back | What is removed takes room for 30 days more |
| **B.** The receiver removes them, with the key | Simple | It can read the copies then |
| **C.** A new repository each year; the old one is deleted whole | No server that deletes, no key | All is sent again, and takes the room twice meanwhile |

**A was chosen** (2026-12-25, by the maintainer), and is built so:

1. The receiver's owner allows it for each server, as it is invited or later. Once a month, right after a copy of that server has
   come, the receiver opens the second server on port 8481, for this one login and at most an hour. Nobody has to ask: a sender
   looks for it after each copy, once its last removal is a month old.
2. Before that, each file gets a second name in the folder `.before`, on each disk of the share. It stays for 31 days. With
   terabytes that takes minutes: the second server runs meanwhile with no login at all, so that the sender sees that it is worth
   waiting, and waits for an hour at most.
3. The sender runs `unlock`, then `forget --group-by=tags` with `--keep-within-daily`, `-weekly` and `-monthly` for each share
   that has a rule, and `prune`. Not with `--keep-daily`: ten versions with false dates to come pushed all the true ones out of
   that. The last version stays whatever its age.
4. The receiver closes it once nothing happened for two minutes, or the hour is over, and starts the first server again, which
   would not see the new room otherwise. It compares without the key: if more than half is gone, all versions are, or
   the key's file or the settings have changed, its owner is told, and nothing more is removed until they said that it is
   right, or had all of it brought back. What came since stays as well.

Killed at seven moments, a removal did no damage. It has not been tried with terabytes, over a slow line, or on a share of
several disks.

## To Be Decided by the Maintainer

1. Is a server that is no Paritas server (any restic server, or a cloud's storage) allowed as the other side? It
   costs little then.

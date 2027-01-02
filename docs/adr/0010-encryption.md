# ADR 0010: Encrypted Disks

- **Status:** Accepted (2027-01-01): a passphrase by default, a key on the stick for whoever chooses it; being built, and not in a
  release. What is there is under [How It Is Built](#how-it-is-built), what is not under [Not Built Yet](#not-built-yet)
- **Date:** 2027-01-01

## Context

Whoever gets hold of a disk can read it: one that is sent back under warranty, sold, or stolen. That each data disk can be read
by itself in any Linux, which is a promise of the array, makes it easy.

What is wanted is in [improvements.md](../improvements.md): *No encrypted array* and *No encrypted shares*. This is about the first. It
protects disks that are **off or locked**. It does not protect files from someone who is logged in, from a program in a container that
may see them, or from someone who takes the server while it runs and is unlocked.

## Decision

1. **LUKS2, the kernel's own, under the filesystem.** Each data disk of an array, each disk of a pool and the cache has a LUKS header
   of its own. Nothing is invented here, and a disk can still be read elsewhere: `cryptsetup open`, the passphrase, then mount it.
   The cipher is AES-256 in XTS mode (`aes-xts-plain64`, a key of 512 bits, as XTS takes two), set by name and not left to the default. Each
   disk has a random key of its own; the passphrase opens that key, by way of Argon2id, and can so be changed without writing the disk anew. Weak
   passphrases are refused, and random words are offered. XTS keeps files secret and does not notice that someone changed what is encrypted.
2. **Above parity, not under it.** An array's disk is encrypted on the device that Paritas serves (`/dev/ublkb0`), so parity is made of
   what is encrypted already. Parity disks give nothing away, and checks, rebuilds and changing a disk work while all is locked.
   The format of the array stays as it is.
3. **A whole array or pool is encrypted, or none of it.** With some disks only, nobody would know where a file ends up.
4. **The cache goes with it.** A share of an encrypted array is not written to a cache that is not encrypted, and Docker's data and virtual
   machines say where they are kept in the clear. Otherwise copies would lie there, also after they were moved.
5. **One passphrase for the server,** put into the header of each disk, and **a recovery key** that is made here, shown once, and has to be typed in
   again before anything is encrypted. Neither is kept or logged. Without both, the files are gone, and the page says so in these words.
6. **A copy of each header** is kept on the stick and in the settings' backup: a header that is damaged loses the disk, and parity cannot help if
   the damage was written through it. A copy opens nothing without the passphrase, but an *old* one still opens with an *old* passphrase, so copies are made anew when it changes.
7. **Existing disks are not encrypted in place.** One at a time is emptied onto the others, as *Empty a Disk* does now, formatted encrypted, and used again. Encrypting
   in place would write a whole disk over while a power cut can come.
8. **While locked,** the web page, the array and its health run. Shares, Docker and virtual machines wait, and it is told (*The server waits
   for its passphrase*).

## How It Is Built

- What is opened is `/dev/mapper/paritas-disk1`. Whatever asks where a disk's filesystem is or where it is mounted (`fs.rs`, `serve/locking.rs`) gets that
  for an encrypted disk, so the mover, snapshots, checks of a filesystem and deleted files need not know of it.
- The stick has a folder `encryption` beside the list of shares: a copy of each header, and `recovery.luks`, a header of its own whose *key is the recovery
  key*. The passphrase opens it, or the recovery key. So a disk that is added later gets both, and one that was away while the passphrase changed is opened with the
  recovery key. Nothing in that folder is readable without one of the two, and guessing is as slow as on a disk.
- The cache's and the pools' partitions have a header each too, and are opened as `/dev/mapper/paritas-fast-` with the partition's UUID. Btrfs sees what is opened,
  so a pool goes on without a disk, and is filled again, as it was. The settings keep those UUIDs: until they are opened, nothing else tells that such
  disks are the server's, and the lists of free disks leave them out by that. What was opened of a disk that is pulled out stays as long as Btrfs holds it; the
  disk gets a name with a number at the end if it comes back before.
- The key on the stick (way B below) is a file `start.key` beside `recovery.luks`. It opens only that, which has the recovery key, and that opens the disks: the disks' own
  headers know nothing of it, and taking it away is done in one place. It is left out of the backups of the settings.
- TRIM goes through to those (not to data disks, whose parity needs every block): a stolen one shows how much of it is in use. Without it, solid-state disks get
  slower with time.
- A data disk whose header is gone, with a copy on the stick, is said to be damaged, and is not formatted until it was erased: it would look empty otherwise.
- The passphrase stays in the server's memory until the array stops, as a disk that comes back or is added needs it. Whoever can read the memory of a program of
  root's has the disks' own keys anyway.
- A server that crashes leaves the disks open, and the next one goes on with them. It asks for the passphrase only before it formats a disk.
- The filesystem begins 3 MiB into the device, and files on lost places are looked up with that. What parity gives back of a damaged file is encrypted: the server decrypts
  it itself (`xts.rs`), compares it with the file's checksum, and writes only what was right.

- An array that has files is encrypted by a thread of its own (`serve/converting.rs`), which has one disk after the other emptied by the code that *Empty a Disk*
  uses. What it is doing is kept in `encryption/converting.json` before each step: emptying, encrypting, overwriting (with how far it is), formatting. So it goes on after a power cut. The
  disk is taken out of the shares and looked through once more before it gets its keys: any file but the disk's own (snapshots, the File Explorer's trash, backups of the settings) keeps it
  from being encrypted. Meanwhile the array has disks of both kinds, as it has if this is ended early: the exception to *a whole array, or none of it*.

### Not Built Yet

- The key in the board's TPM (way C below).

The rest is in [improvements.md](../improvements.md), *No encrypted array*.

## How Disks Are Unlocked at the Start

| | How | After a power cut at night | A disk sent in or stolen | Disks and stick stolen together | The whole server stolen |
| --- | --- | --- | --- | --- | --- |
| A | The passphrase is typed in on the web page, or with `paritas unlock` | Waits for someone | Safe | Safe | Safe |
| B | A key on the stick | Starts by itself | Safe | **Open** | **Open** |
| C | A key in the board's TPM | Starts by itself | Safe | Safe | **Open** |
| D | A key from another device at home (Tang) | Starts by itself if that one runs | Safe | Safe | Safe, unless that one goes too |

About C: the key could be tied to what was started, so that another system cannot ask for it. That needs Secure Boot with the
image signed for it, which Paritas does not have, and without it an update could lock the server out. Until then, whoever has the board has
the key. A board that fails takes the key along, and the passphrase is needed then.

**Decided by the maintainer: A by default, and B for whoever chooses it,** with what it does not protect said beside the switch. B is enough for the most
common case, a disk that is sent in, and needs no hardware. C and D can come later without changing anything on the disks: each is one more key in the same headers.

## What It Costs

| Step | What | Size |
| --- | --- | --- |
| 1 | `cryptsetup` in the image; the speed measured on the test server, with and without it | S |
| 2 | An array's disks: formatting, unlocking, locking, the state, the copies of the headers | L |
| 3 | The cache, mirrored too, and pools; the rule that nothing is written in the clear | M |
| 4 | Docker, virtual machines, snapshots, deleted files: each on what is unlocked | M |
| 5 | Changing the passphrase, also with a disk that is away; the recovery key; a key on the stick | M |
| 6 | Encrypting an array that has files, one disk after the other | M |
| 7 | The page, the wiki, the full-system test: power cuts at each step, a damaged header, a lost disk | M |

## Measured

2027-01-01, on a test server with a processor of 2012 (Intel i5-3470, four cores, AES-NI), from memory to memory, one program with blocks
of 1 MiB: 2.1 GB/s written and 2.4 GB/s read, where the same without encryption gave 3.3 and 5.6 GB/s or more. With `no_read_workqueue` and
`no_write_workqueue`, which have one core do all of it, 1.1 and 0.5 to 0.8 GB/s: they are not used. So hard disks and SATA solid-state disks are not held
up by it there; fast NVMe disks can be, and so can a processor without AES of its own. What an encrypted array does with parity is still to be measured.

## Left for Later

- **Encrypted shares,** each with a passphrase of its own, locked while the rest is in use. They need a layer above the filesystem, and something to
  measure first. They add to this, and do not replace it.
- C and D above.

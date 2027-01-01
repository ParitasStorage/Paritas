# ADR 0010: Encrypted Disks

- **Status:** Proposed (2027-01-01); nothing is built. How disks are unlocked at the start is for the maintainer to decide
- **Date:** 2027-01-01

## Context

Whoever gets hold of a disk can read it: one that is sent back under warranty, sold, or stolen. That each data disk can be read
by itself in any Linux, which is a promise of the array, makes it easy.

What is wanted is in [improvements.md](../improvements.md): *No encrypted array* and *No encrypted shares*. This is about the first. It
protects disks that are **off or locked**. It does not protect files from someone who is logged in, from a program in a container that
may see them, or from someone who takes the server while it runs and is unlocked.

## Proposed

1. **LUKS2, the kernel's own, under the filesystem.** Each data disk of an array, each disk of a pool and the cache has a LUKS header
   of its own. Nothing is invented here, and a disk can still be read elsewhere: `cryptsetup open`, the passphrase, then mount it.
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

## To Decide: How Disks Are Unlocked at the Start

| | How | After a power cut at night | A disk sent in or stolen | Disks and stick stolen together | The whole server stolen |
| --- | --- | --- | --- | --- | --- |
| A | The passphrase is typed in on the web page, or with `paritas unlock` | Waits for someone | Safe | Safe | Safe |
| B | A key on the stick | Starts by itself | Safe | **Open** | **Open** |
| C | A key in the board's TPM | Starts by itself | Safe | Safe | **Open** |
| D | A key from another device at home (Tang) | Starts by itself if that one runs | Safe | Safe | Safe, unless that one goes too |

About C: the key could be tied to what was started, so that another system cannot ask for it. That needs Secure Boot with the
image signed for it, which Paritas does not have, and without it an update could lock the server out. Until then, whoever has the board has
the key. A board that fails takes the key along, and the passphrase is needed then.

**Proposed: A for everyone, and B for whoever chooses it,** with what it does not protect said beside the switch. B is enough for the most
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

## Left for Later

- **Encrypted shares,** each with a passphrase of its own, locked while the rest is in use. They need a layer above the filesystem, and something to
  measure first. They add to this, and do not replace it.
- C and D above.

# Security review, December 2026

Scope: everything that touches the contents of an archive. The attacker supplies the archive; the user lists, tests, extracts or browses it.

## Memory safety

All parsers and decoders of r7z itself are safe Rust. `unsafe` appears in eight places of its code, none of which handles archive data beyond passing it to a system call: local time and memory size queries, file attributes and code page conversion on Windows, a cache prefetch, and one allocation of zeroed counters in the encoder. Some of the libraries it uses (zstd, brotli, hashes, the window toolkit) contain `unsafe` code of their own, which was not reviewed.

## Going online

Only the file manager does, to look for updates, over HTTPS with the system's certificates (WinHTTP on Windows, `curl` elsewhere). An installer is run only on a click, only from this project's own releases, only with the size and SHA-256 that GitHub gives, and not if either is missing. That guards against damage and a tampered copy on the way, not against somebody who takes over the GitHub account: releases are not signed.

## Found and fixed

| Problem | Effect | Now |
|---|---|---|
| Link target such as `a/..`, where `a` is itself a link | A link pointing outside the output folder | `..` is only accepted at the start of a target |
| Hard link to a file that was already there | Existing private file exposed under a new name | Only files made in the same run can be linked |
| "Anti-items" in 7z | Deleted existing files without asking | Follow the overwrite setting |
| 7zAES properties shorter than expected | 145 byte file asking for 2^50 hash rounds (hang) | Limit checked first |
| LZH header of length zero | Endless loop, all memory used | Every header must advance |
| Declared dictionary sizes (LZMA, RAR) | Gigabytes reserved for a tiny file | Windows grow with the data actually unpacked |
| `ruzstd` 0.8 (RUSTSEC-2026-0344) | Memory exhaustion | Upgraded to 0.9.1 |
| Zip items sharing the same bytes | Zip bombs with extreme ratios | Overlapping items are refused |
| Many hard links in a tar | Quadratic run time | Resolved in one pass |
| Escape codes and direction marks in names | Terminal control, disguised extensions | Shown as a replacement character |
| Predictable temporary file for `.tar.gz` | Could be prepared by another local user | Private folder with a random name |
| Updating an archive reset its permissions | A private archive became readable | Permissions are kept |
| Archive modes ignored the umask | Files writable by everybody | umask applies, set-uid is dropped |
| Disk images naming any sibling file as parent | Neighbouring documents shown as contents | Only disk image files qualify |
| Damaged-file panics: cramfs, xz, tar, ext4, filters after a read error, RAR PPMd | Program ended | Reported as errors; a last line of defence also catches any panic |
| CHD header with an invented number of blocks | Gigabytes reserved for a 12 KB file | Counts are checked against the file |
| HA data followed by nothing | Decoded zeros until memory ran out | Stops at the announced size |
| Places past the end of the file (BA2, PyInstaller and others) | Memory reserved for data that is not there | The end is read first |
| LZ4 blocks with invented sizes (BSA) | 1.6 GB reserved | No more than LZ4 can produce |
| ZPAQ programs that never end | Hang | Each byte of data buys a limited number of steps |
| Panics inside libraries | Rest of the archive lost | Confined to the file they happen in |
| GTA VI tables sharing one list of pieces | Gigabytes for a small archive | Lists together cannot outgrow the table |
| Unreal pak names sharing one long record, or invented sizes | The same | A budget for the whole index; sizes are checked against the file |
| Oodle data with an invented size | Up to 4 GB reserved for a few KB | Room is made only as far as the data goes on |
| Hundreds of thousands of files that share one name (games, Inno Setup, InstallShield) | Minutes of work from a small file | Numbering goes on from the last one |
| LZX and Quantum (cab, chm): short matches copied 16 bytes at a time in a full window | Damaged the oldest bytes, so some valid files came out wrong, unnoticed as cabinets have no checksums of files | Copied to the byte |
| FreeArc matches gigabytes long (Tornado, REP) | 3 GB from a 300 KB file | Handed on in pieces of 1 MB |
| Cue sheets and the like naming any neighbour | Its contents shown as a track | Only names of disc images are followed |

Already in place: names are stripped of roots, drives, `..`, stream names and reserved device names; links are created after all files; nothing is ever written through a link; existing files are unlinked rather than overwritten; new files are created exclusively; the file manager asks before running programs from an archive and passes the "downloaded from the internet" mark on.

## How it was tested

- `crates/core/tests/attacks.rs`: archives that try to escape the output folder in the ways above.
- `crates/core/examples/fuzz.rs`: mutates archives of every format, with header checksums disabled so the damage reaches the parsers, and reports panics, hangs and memory use. About 2.7 million cases over some 570 files were run; the last 1.1 million, after these fixes, found nothing new.
- For the formats added later, another 440,000 cases or so over 525 files of the new formats, and 220,000 more on the old ones; the last 450,000, after the fixes, found nothing new.
- For the Rockstar and Unreal formats and Oodle, another 1.5 million cases over some 155 files. Since the last fixes only bounds checks inside the Oodle decoder came up, which end that one file.
- For the Unity, Larian, CD Projekt, RE Engine, Blizzard, Fallout, Ren'Py, RPG Maker and GameMaker formats, over 670,000 cases over 67 files, without a crash, a hang or a memory bomb. Ren'Py's index is a Python pickle, which can run programs when Python loads it; r7z reads the few plain values it needs and runs nothing.
- For writing game archives, the fuzzer's `R7Z_FUZZ_WRITE=1` mode adds to, renames in, replaces in and deletes from damaged archives, then compares every untouched file. Over a million cases; some 300,000 went through to a new archive. Found and fixed: an mpq header that made the new archive 2.8 GB, and one that ended in a division error (caught). An archive that cannot be read back never replaces the old one.
- For CASC and SqPack: 109,000 game folders with a damaged file, the last run without a crash, hang or memory bomb. Found before that and fixed: a texture's stated size could ask for 4 GB.
- For Btrfs and XFS: 88,000 damaged disks, with no crash, hang or memory bomb.
- For FreeArc, PAR2, LUKS, BitLocker and the console, disc and game formats added last: over 30,000 cases of reading and 430,000 of editing in the final run, after the fixes, without a crash, a hang or a memory bomb. Found before that and fixed: match lengths in FreeArc's REP and Tornado decoders and the stated size in a dcx header, which could ask for far too much output, and an unchecked index in Unity's object table (caught).
- `cargo audit`: no known vulnerabilities in the dependencies. One, `chrono`, is reported as no longer maintained.

Fuzzer: `RUSTFLAGS="--cfg r7z_fuzz" cargo run --release --example fuzz -- <seconds> <seed> <out folder> <corpus folder>`

## Remaining risks

- A file that really unpacks to a huge size will do so until the disk is full or it is cancelled. Sizes are shown beforehand.
- PPMd archives may ask for up to 4 GB; requests above three quarters of the computer's memory are refused.
- If another program changes the output folder during extraction, for instance by swapping a folder for a link, the checks can be raced.
- Passwords stay in memory while the program runs, and a password given on the command line is visible to other programs of the same user.
- This was a review by the author of the code with a mutation fuzzer, not an independent audit or coverage guided fuzzing.

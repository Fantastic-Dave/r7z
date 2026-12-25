# Security review, December 2026

Scope: everything that touches the contents of an archive. The attacker supplies the archive; the user lists, tests, extracts or browses it.

## Memory safety

All parsers and decoders are safe Rust. `unsafe` appears in eight places, none of which handles archive data beyond passing it to a system call: local time and memory size queries, file attributes and code page conversion on Windows, a cache prefetch, and one allocation of zeroed counters in the encoder.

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

Already in place: names are stripped of roots, drives, `..`, stream names and reserved device names; links are created after all files; nothing is ever written through a link; existing files are unlinked rather than overwritten; new files are created exclusively; the file manager asks before running programs from an archive and passes the "downloaded from the internet" mark on.

## How it was tested

- `crates/core/tests/attacks.rs`: archives that try to escape the output folder in the ways above.
- `crates/core/examples/fuzz.rs`: mutates archives of every format, with header checksums disabled so the damage reaches the parsers, and reports panics, hangs and memory use. About 2.7 million cases over some 570 files were run; the last 1.1 million, after these fixes, found nothing new.
- `cargo audit`: no known vulnerabilities in the dependencies.

Fuzzer: `RUSTFLAGS="--cfg r7z_fuzz" cargo run --release --example fuzz -- <seconds> <seed> <out folder> <corpus folder>`

## Remaining risks

- A file that really unpacks to a huge size will do so until the disk is full or it is cancelled. Sizes are shown beforehand.
- PPMd archives may ask for up to 4 GB; requests above three quarters of the computer's memory are refused.
- If another program changes the output folder during extraction, for instance by swapping a folder for a link, the checks can be raced.
- Passwords stay in memory while the program runs, and a password given on the command line is visible to other programs of the same user.
- This was a review by the author of the code with a mutation fuzzer, not an independent audit or coverage guided fuzzing.

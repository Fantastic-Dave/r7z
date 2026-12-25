# r7z

7-Zip rewritten in Rust: a command line compatible with `7z`, a file manager and self-extracting archives. No C or C++ code is used.

Based on the behaviour, formats and parts of the algorithms of [7-Zip](https://www.7-zip.org) by Igor Pavlov. This project is not made or endorsed by the 7-Zip project.

## Programs

| File | What it is |
|---|---|
| `r7z` | Command line, same commands and switches as `7z` (`a b d e h i l rn t u x`) |
| `r7zfm` | File manager: browse, add, extract, test, delete, rename, checksums, benchmark |
| `r7z-sfx` | Stub for self-extracting archives (`r7z a -sfx`). Keep it next to the other two |

Explorer's right-click menu: in `r7zfm`, Tools > Explorer right-click menu (or `r7zfm --register` / `--unregister`). It only writes registry keys for the current user. On Windows 11 the entries are under "Show more options".

## Formats

- Create and extract: 7z, zip, tar, wim, gzip, bzip2, xz, lzma
- Extract only: rar (2.0 to 7), cab, iso, udf, msi and other compound files, chm, arj, lzh, cpio, rpm, deb/ar, dmg, xar/pkg, nsis, zst, lz4, Z, squashfs, cramfs, ext2-4, fat, ntfs, hfs+, vhd, vhdx, vmdk, vdi, qcow, mbr, gpt, apm, exe/dll, elf, mach-o, Intel hex, base64

### Not there yet

- APFS, LVM, UEFI firmware, swf, flv, vhdx disks with a parent, 7z's PE-specific extras
- RAR 1.5 compression, RAR 2.0 encryption, custom RAR 3 filter programs
- The uninstaller that NSIS builds on the user's machine is not reconstructed
- Compressed wim output (wim is written uncompressed)
- Updating multi-volume archives
- A shell extension DLL and drag-and-drop out of the file manager window
- `7z.dll` for use by other programs

## Building

    cargo build --release

Needs a current stable Rust. `cargo test --release` runs the round trips and the attack tests. `tests/interop.sh` and `tests/rar.sh` check both directions against real 7-Zip and RAR, `tests/bench.py` compares speed and memory. See `SECURITY.md` for the audit and the fuzzer.

## Licence

GNU LGPL 2.1 or later (`LICENSE-LGPL.txt`). The RAR decoder additionally follows the unRAR restriction (`LICENSE-unRAR.txt`): it may not be used to develop a RAR compatible compressor.

# r7z

7-Zip rewritten in Rust: a command line compatible with `7z`, a file manager and self-extracting archives. No C or C++ code is used.

Based on the behaviour, formats and parts of the algorithms of [7-Zip](https://www.7-zip.org) by Igor Pavlov. This project is not made or endorsed by the 7-Zip project.

## Programs

| File | What it is |
|---|---|
| `r7z` | Command line, same commands and switches as `7z` (`a b d e h i l rn t u x`) |
| `r7zfm` | File manager after Windows 11's Explorer: tabs, address bar, commands, details pane; browse, add, extract, test, delete, rename, copy and paste, checksums, benchmark |
| `r7z-sfx` | Stub for self-extracting archives (`r7z a -sfx`). Keep it next to the other two |

Explorer's right-click menu: in `r7zfm`, the ... button > Show in Explorer's right-click menu (or `r7zfm --register` / `--unregister`). It only writes registry keys for the current user. On Windows 11 the entries are under "Show more options".

Files copied in `r7zfm` can be pasted in Explorer and the other way round; what is copied inside an archive is extracted where it is pasted (within `r7zfm`). Keys are Explorer's: Ctrl+T and Ctrl+W for tabs, Alt+arrows to move about, Alt+D for the address, Ctrl+F to search, F2 to rename, Ctrl+Shift+N for a new folder. Settings and recent archives are kept in `r7zfm.txt` in the settings folder. The look follows File Explorer, with [WinRust](https://github.com/HuhDept/WinRust)'s explorer as a reference; none of its code or pictures are used.

## Formats

- **Create and extract:** 7z (LZMA2, LZMA, PPMd, BZip2, Deflate, zstd, Brotli, LZ4, LZ5, Lizard), zip, tar, wim, gzip, bzip2, xz, lzma, zstd, brotli, lz4, lz5, lizard, lzip
- **Archives:** rar (1.5 to 7), cab, arj, lzh, zpaq, ace, uha, arc/pak, zoo, ha, jar (ARJ's), uc2, sqz, hyp, alz, egg, lzx, dms, cpio, ar/deb, rpm, xar/pkg, asar, mar, warc, lzop, lrzip, rzip, Z, LZFSE, pbzx, PowerPacker, Squeeze, Crunch, lbr
- **Classic Macintosh:** StuffIt, StuffIt 5, StuffIt X, Compact Pro, PackIt, BinHex, MacBinary, AppleSingle
- **Installers and programs:** Inno Setup (4.2.5 on, with file names), NSIS, InstallShield cabinets, msi, PyInstaller, AppImage, .NET single files, AutoIt, exe/dll, 16-bit exe and vxd, elf, mach-o, wasm, coff
- **Discs:** iso, udf, bin/cue, img/ccd, mdf/mds, nrg, cdi, gdi, chd, cso, zso, isz, ecm
- **Disks and images:** dmg, vhd, vhdx (also with a parent), vmdk, vdi, qcow, E01, adf, hdf, d64, t64, atr; mbr, gpt, apm, lvm, Android super and vbmeta, UEFI firmware
- **File systems:** ntfs (also files packed by `compact /exe`), fat, exfat, ext2-4, hfs+, apfs, zfs, ufs, squashfs, cramfs, erofs, romfs, littlefs, zealfs
- **Games:** Rockstar rpf (GTA IV, V and VI, Red Dead Redemption 1 and 2, Max Payne 3, Midnight Club) and img, Unreal Engine pak and utoc/ucas, Unity (asset bundles, `.assets`, web builds), Fallout and Elder Scrolls (Fallout 1 and 2 dat, bsa, ba2 up to Starfield), Blizzard mpq and maps, Larian pak and lsv (Divinity: Original Sin 1 and 2, Baldur's Gate 3), The Witcher 3 bundle, Cyberpunk 2077 archive, Capcom RE Engine pak, Ren'Py rpa, RPG Maker (XP, VX, VX Ace), GameMaker data files, Quake pak, wad, grp, vpk, Godot pck
- **Mail, documents, data:** eml, mht, mbox, winmail.dat, pdf (embedded streams), chm, hxs, OneNote, swf, flv, registry hives, pri, gguf, safetensors, uuencode, xxencode, yEnc, base64, Intel hex

### Encrypted game archives

r7z has no keys of these games in it. It looks for them in your own copy of the game.

| Archive | Where the key comes from |
|---|---|
| GTA V, GTA IV, Red Dead Redemption, Max Payne 3 | The game's program (`GTA5.exe`, `GTAIV.exe`, `RDR.exe` ...). FiveM's and other open archives need none |
| GTA VI | `game_scarlett_master.exe` (Xbox Series) or a decrypted `eboot.bin` (PS5) |
| Red Dead Redemption 2 | A key file made by another tool, such as rage-cli or Swage: most keys exist only while the game runs. Only the PC version |
| Unreal Engine | The game's AES key, 64 hexadecimal digits or Base64, given as the password |

The program is found by itself if it is in the archive's folder or one above it. Its place is then kept in `games.txt`, so archives elsewhere open too. Otherwise enter its path where the password is asked for (`-p<path>` on the command line). Key files can also go into a `keys` folder, and Unreal keys into `keys/unreal.txt`, one a line. `keys` and `names` folders are looked for beside r7z and in its settings folder (`%APPDATA%\r7z`, `~/.config/r7z`).

GTA VI and Red Dead Redemption 2 archives hold no file names, only hashes of them. `names/gta6.txt.zst` beside r7z has the 787,000 that vicerpf found (about 80% of the files); a list of your own can be put there as `rdr2.txt`. A list made by vicerpf on the same computer is used too.

Mpq, RE Engine, Ren'Py and RPG Maker archives need no key from you: theirs is in the archive, or the same in every game and built into r7z (RE Engine's, from ree-pak-rs).

RE Engine and Cyberpunk 2077 archives know their files by hashes too, as do some mpq archives. Put a list of paths, one a line, into the `names` folder as `re.txt`, `cyberpunk.txt` or `mpq.txt`; modding tools for these games come with such lists. Without one the files have their hash for a name (Cyberpunk mods bring their own names). An encrypted mpq file that was stored without packing cannot be read without its name.

### What comes out of game archives

Unity files hold objects of the engine rather than files. Textures come out as `.dds`, `.ktx`, `.astc` or `.crn` (upside down, as Unity keeps them), sounds as `.fsb`, texts, fonts and videos as they are, and all else (meshes, materials, scripts' data ...) as the raw object, `.dat`. `-tUnityFS` shows a bundle's inner files instead. Bundles that a game encrypted itself do not open.

GameMaker's textures, sounds and strings come out as files, the rest as raw blocks. Files of Cyberpunk 2077 with buffers keep those packed, as the modding tools do.

GTA V resources come out as RSC7 files, those of GTA VI and Red Dead Redemption 2 as unpacked RSC8 files. Unreal assets come out as they are stored; IoStore's are not converted back to the older kind.

### Writing game archives

Files can be added, replaced, renamed and deleted with the usual commands (`a u d rn`) or in the file manager. Whatever you do not touch keeps its stored bytes, and the archive keeps its version, order and flags. The new archive is written beside the old one and read back before it takes its place, but **keep a copy of the game's original anyway**.

| Archive | Create | Change | `-mver=` for a new one (first is the default) |
|---|---|---|---|
| bsa | yes | yes | 105 Skyrim SE, 104 Skyrim, Fallout 3 and New Vegas, 103 Oblivion, 100 Morrowind |
| ba2 | yes | yes | 1 Fallout 4 and 76, 2 and 3 Starfield, 7, 8. `-mkind=dx10` makes a texture archive from `.dds` files |
| Fallout dat | yes | yes | 2, 1 |
| Unreal pak | yes | yes | 11 (4.26 on), 1 to 10. `-mmount=` sets the mount point, `-p<key>` encrypts |
| rpf | yes | yes | 7 GTA V, 6 Red Dead Redemption, 4 Max Payne 3, 3, 2 and `img3` GTA IV, 0 |
| San Andreas img | yes | yes | |
| Larian pak | yes | yes | 18 Baldur's Gate 3, 16, 15, 13 Divinity: Original Sin 2, 10, 9, 7 |
| Witcher 3 bundle, Cyberpunk 2077 archive, RE Engine pak | yes | yes | |
| mpq | yes | yes | 1, 2 |
| vpk; Godot pck | yes | yes | 1, 2; 2 (Godot 4), 1 (Godot 3), 3 |
| Quake pak, grp; wad | yes | yes | wad: PWAD, IWAD, WAD2, WAD3 |
| Ren'Py rpa; RPG Maker | yes | yes | 3.0, 2.0; 3 (VX Ace), 1 (XP and VX) |
| Unity web data | yes | yes | |
| Unity bundles and `.assets` | no | replace objects | textures need the size and pixel format they had |
| GameMaker | no | replace textures and sounds | |

Several kinds share the extension `.pak`, `.dat` or `.img`: name the one you want, as in `r7z a -tUnrealPak -mver=8 mod_P.pak Content`. The file manager's Compress window lists them by game.

To know before you use them:

- Oodle cannot be compressed. Files added to a Cyberpunk 2077 archive are stored, those of an Unreal pak use zlib. What was Oodle and was not touched stays so.
- A changed rpf, RE Engine pak or mpq is written without encryption. GTA V only loads such an rpf with a mod loader such as OpenIV's, OpenRPF or FiveM.
- Red Dead Redemption 2 and GTA VI archives are signed by Rockstar and are not written.
- The Witcher 3 also checks `metadata.store`, which r7z does not rebuild. Unity games that check their bundles against a catalog refuse changed ones.
- Not written: Unreal's utoc/ucas, img files with a separate `.dir`, GameMaker's strings.
- The archives were tested by reading them back with r7z, and Unity's with UnityPy. None was tried in a game, and the other formats were not checked with the games' own or other people's tools.

`r7z i` lists all names and extensions; `-t<name>` forces one.

Checksums: 31 kinds for `r7z h -scrc<name>`, among them CRC32, SHA-2, SHA-3, BLAKE2sp, BLAKE3, XXH3, MD5, Whirlpool, Tiger and TTH.

### Tested only with files made for the purpose

No original file was at hand for these, so expect the odd surprise: Inno Setup before 5.5 and after 6.4, InstallShield cabinets, zfs, apfs, exfat, StuffIt, Compact Pro, PackIt, alz, egg, isz, nrg, cdi, ccd, mds, gdi, registry hives, pri, 16-bit programs, bsa, ba2, Fallout dat, Larian, The Witcher 3, Cyberpunk 2077, RE Engine, GameMaker, vpk, pck, warc, all rpf and Rockstar img, Unreal utoc/ucas. (Unreal pak was tested with files from Epic's own tool, Oodle with real samples, mpq with StormLib, Unity with four bundles from games and made-up files of every version since 5.1, Ren'Py and RPG Maker with one sample of each kind.) Not tried on any file at all: StuffIt X, StuffIt's strongest method, compressed PackIt, PowerPacker, Crunch and winmail.dat with long names, Xbox 360 rpf files with LZX, and a real key from any Rockstar game.

### Not there

- UHA 0.4 and older; `.sq2` and `.ue2`; encrypted ARJ; lrzip 0.12 and encrypted lrzip
- ZFS RAID-Z and pools of several disks; Windows' delta packages (dcm, dcn, dcd); GameCube and Wii rvz/wia
- 7-Zip ZS's chained ciphers; DiskDoubler; NowCompress; Wise and VISE installers; encrypted StuffIt before version 5
- Custom RAR 3 filter programs
- The uninstaller that NSIS builds on the user's machine is not reconstructed
- Compressed wim output (wim is written uncompressed); creating most of the formats above
- Updating multi-volume archives
- Unity before 5 beyond raw objects, Unity Switch and console textures; ba2 textures for PS4; mpq's patch chains; Unreal paks with a frozen index; RDR2 for consoles; GTA V for PS4
- A shell extension DLL and drag-and-drop out of the file manager window; `7z.dll` for use by other programs

## Building

    cargo build --release

Needs a current stable Rust. `cargo test --release` runs the round trips and the attack tests. `tests/interop.sh` and `tests/rar.sh` check both directions against real 7-Zip and RAR, `tests/forks.sh` does the same with 7-Zip ZS. The `tests/mk_*.py` scripts write samples of the other formats and `tests/samples.sh` unpacks and compares them. `tests/bench.py` compares speed and memory. See `SECURITY.md` for the audit and the fuzzer.

## Licence

The source code of r7z is under the GNU LGPL 2.1 or later (`LICENSE-LGPL.txt`). The RAR decoder additionally follows the unRAR restriction (`LICENSE-unRAR.txt`): it may not be used to develop a RAR compatible compressor.

The programs contain libraries by others, listed with their licences in `THIRD-PARTY.txt`. Those for StuffIt and similar formats (newtua) are LGPL 3 or later, so the finished programs are too (`LICENSE-LGPL3.txt`, `LICENSE-GPL3.txt`).

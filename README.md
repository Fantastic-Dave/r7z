# r7z

7-Zip rewritten in Rust: a command line compatible with `7z`, a file manager and self-extracting archives. No C or C++ code is used.

Based on the behaviour, formats and parts of the algorithms of [7-Zip](https://www.7-zip.org) by Igor Pavlov. This project is not made or endorsed by the 7-Zip project.

![The file manager](docs/r7zfm.png)

**[Download](https://github.com/Fantastic-Dave/r7z/releases/latest)** for Windows (`r7z-setup-x64.exe`, or the zip without installing), macOS 11 or later (`r7z-macos.dmg`), Linux (`.deb` or `.tar.gz`, x64 and ARM) and Android 8 or later (`r7z-android.apk`). What comes next is in [TODO.md](TODO.md).

## Programs

| File | What it is |
|---|---|
| `r7z` | Command line, same commands and switches as `7z` (`a b d e h i l rn t u x`) |
| `r7zfm` | File manager after Windows 11's Explorer: tabs, address bar, commands, details pane; browse, add, extract, test, delete, rename, copy and paste, checksums, benchmark |
| `r7z-sfx` | Stub for self-extracting archives (`r7z a -sfx`). Keep it next to the other two |

### Installing on Windows

`r7z-setup-x64.exe` installs all of it for the current user, by default in `%LOCALAPPDATA%\Programs\r7z`, without administrator rights. It can add shortcuts, the right-click menu, file types and the PATH, and updates an older version in place. Remove r7z under Windows' Installed apps; files of your own in its folder and your settings are kept. `/S` installs without a window, `/D=folder` chooses where, `--bare` leaves out shortcuts and the rest. The programs also work from any folder without installing. None of them are signed, so SmartScreen may warn about them.

### macOS and Linux

On a Mac, drag r7z to Applications. It is not signed by Apple, so allow it once in System Settings under Privacy & Security. The command line is inside: `sudo ln -s /Applications/r7z.app/Contents/MacOS/r7z /usr/local/bin/r7z`. A double click in Finder on a type no other program opens starts r7z; choose the others in its settings.

On Linux, `sudo apt install ./r7z-linux-x64.deb` puts r7z in the menu and offers it for the usual archives. The right-click menu, the choice of file types in r7z's settings, system icons and copying files to and from other programs are for Windows only; so is updating from inside the program, elsewhere it shows the download page.

### Android

The same file manager, laid out for phones: a tap opens, a long press (or a tap on the picture) selects, and what can be done is at the bottom of the screen. It asks for access to all files, as file managers must. Archives open from other apps too, with "Open with" or "Share"; those are copies, so they can be unpacked but not changed. To move or copy files, select them, choose Move or Copy, go to the other folder and press "Put here". Deleted files are gone, as Android has no recycle bin for apps. Install newer versions over the old one: the app shows the download page. Typing takes plain letters only: swiping, suggestions and accents do not reach r7z yet. Two small classes are Java, because Android takes them in no other form.

### Updates

Once a day, when it starts, `r7zfm` asks GitHub whether there is a newer version, and says so above the files. **Update and restart** downloads the installer, checks it against the SHA-256 that GitHub gives for it, and puts it in place with the choices you made before. Nothing is installed without asking. The question goes to `api.github.com` and holds nothing but r7z's version. Turn it off under Settings > Updates, where you can also ask by hand. A copy that was only unpacked shows the download page instead. The command line never goes online.

### Settings

Settings are under the ... button (Ctrl+,): theme, size, start folder, updates, what the Extract and Compress windows start with, Explorer's right-click menu and file types.

**File associations** (Settings > File types) cover every format r7z opens, close to 400 types in six groups.

*Linux:* the package signs r7z up for all but the shared types and teaches the desktop the ones it does not know. In the settings, r7z becomes the default for the types you tick, for your account only: it writes `~/.local/share/applications/r7z.desktop`, `~/.local/share/mime/packages/r7z.xml` and its lines in `~/.config/mimeapps.list`. Unticked, a type goes back to the program it had. Installing programs from deb and rpm files is left to the system unless you tick those. This also works from the unpacked `.tar.gz`; `r7zfm --register-types` and `--unregister-types` do it without the window.

*macOS:* the same, through Launch Services. r7z has to be in Applications. dmg, iso, cdr, toast and img stay with the Mac unless you tick them.

*Android:* a switch for each group sets when Android offers r7z. Shared types are off at first. Rarer types often come without a name for what they are; those are a switch of their own.

*Windows:* A type that no other program opens goes to r7z at once. For the others r7z signs up as an app that can open them, then opens Windows' Default apps page, where you confirm: Windows does not let a program take a type from another one, and r7z does not try to get round that. There, press "Set default" at the top for all of them, or pick single types; on Windows 10 choose "Set defaults by app", then r7z; on Windows 11 before its April 2023 update, pick r7z from the list of apps. *Shared types* are those Windows and other programs use too, such as docx, pdf, jar, msi and dat. They are never ticked by themselves. `exe`, `dll`, `sys`, `ocx`, `scr` and `efi` are not offered, as Windows needs them for itself; open those inside r7z or from the right-click menu. If r7zfm is moved to another folder, choose the types again.

`r7zfm --register` adds the right-click menu and signs up for the usual types, `--unregister` removes both. Only registry keys of the current user are written. On Windows 11 the menu entries are under "Show more options".

Files copied in `r7zfm` can be pasted in Explorer and the other way round; what is copied inside an archive is extracted where it is pasted (within `r7zfm`). Keys are Explorer's: Ctrl+T and Ctrl+W for tabs, Alt+arrows to move about, Alt+D for the address, Ctrl+F to search, F2 to rename, Ctrl+Shift+N for a new folder. Settings and recent archives are kept in `r7zfm.txt` in the settings folder. The look follows File Explorer, with [WinRust](https://github.com/HuhDept/WinRust)'s explorer as a reference; none of its code or pictures are used.

## Formats

- **Create and extract:** 7z (LZMA2, LZMA, PPMd, BZip2, Deflate, zstd, Brotli, LZ4, LZ5, Lizard), zip, tar, wim, gzip, bzip2, xz, lzma, zstd, brotli, lz4, lz5, lizard, lzip, bzip3, snappy; cab, lzh, arj, zoo, alz, egg, cpio, ar/deb, xar, asar, mar, Z, lzop, pmd, SZDD, uuencode, yEnc, base64; iso discs (also bootable), cso, zso, dax, gcz, wux, isz, ecm; vhd, vhdx, vdi, vmdk, qcow2, QED, Parallels, dmg, Android simg, DiskCopy; FAT, squashfs, cramfs, romfs; PAR2 recovery data; and the game archives below
- **Archives:** rar (1.5 to 7), FreeArc, cab, arj, lzh, zpaq, ace, uha, arc/pak, zoo, ha, jar (ARJ's), uc2, sqz, hyp, alz, egg, lzx, dms, cpio, ar/deb, rpm, xar/pkg, asar, mar, warc, lzop, lrzip, rzip, Z, LZFSE, pbzx, PowerPacker, Squeeze, Crunch, lbr
- **Classic Macintosh:** StuffIt, StuffIt 5, StuffIt X, Compact Pro, PackIt, BinHex, MacBinary, AppleSingle
- **Installers and programs:** Inno Setup (4.2.5 on, with file names), NSIS, InstallShield cabinets, msi, PyInstaller, AppImage, .NET single files, AutoIt, exe/dll, 16-bit exe and vxd, elf, mach-o, wasm, coff
- **Discs:** iso, udf, bin/cue, img/ccd, mdf/mds, nrg, cdi, gdi, chd, cso, zso, dax, isz, ecm, daa, gbi, uif, cif, c2d, cdrdao toc, BlindWrite (b5t, b6t, bwt)
- **Consoles:** GameCube and Wii (iso, gcz, wbfs, wia, rvz, tgc), Wii U wux, Xbox and Xbox 360 discs, Xbox 360 STFS packages, Switch nsp and xci, 3DS and cia, DS nds, PSP pbp
- **Disks and images:** dmg, vhd, vhdx (also with a parent), vmdk, vdi, qcow, E01, adf, hdf, d64, t64, atr, DiskCopy, ImageDisk, D88, Parallels, QED; mbr, gpt, apm, lvm, Android super and vbmeta, UEFI firmware
- **File systems:** ntfs (also files packed by `compact /exe`), fat, exfat, ext2-4, btrfs (all compressions, subvolumes and snapshots), xfs (versions 4 and 5), hfs+, apfs, zfs, ufs, squashfs, cramfs, erofs, romfs, littlefs, zealfs
- **Encrypted disks:** LUKS 1 and 2, BitLocker (password, recovery key)
- **Games:** Rockstar rpf (GTA IV, V and VI, Red Dead Redemption 1 and 2, Max Payne 3, Midnight Club) and img, Unreal Engine pak and utoc/ucas, Unity (asset bundles, `.assets`, web builds), Fallout and Elder Scrolls (Fallout 1 and 2 dat, bsa, ba2 up to Starfield), Blizzard mpq and maps, Command & Conquer (mix from the first game to Red Alert 2 and Renegade, big from Generals on, the Remastered Collection's meg, audio.idx/bag), Larian pak and lsv (Divinity: Original Sin 1 and 2, Baldur's Gate 3), The Witcher 3 bundle, Cyberpunk 2077 archive, Capcom RE Engine pak, Ren'Py rpa, RPG Maker (XP, VX, VX Ace), GameMaker data files, Quake pak, wad, grp, vpk, Godot pck, FromSoftware (bnd, bhd/bdt, dcx), Total War pack, The Sims and SimCity package, League of Legends wad, Minecraft regions, PlayStation psarc, Nintendo sarc, narc, u8, rarc and szs, CRI cpk, Kirikiri xp3, id Tech (Doom 2016 and Eternal), Wwise bnk and pck, FMOD fsb, CASC (World of Warcraft, Diablo, Overwatch, StarCraft, Call of Duty from Battle.net), Final Fantasy XIV's SqPack
- **Mail, documents, data:** eml, mht, mbox, winmail.dat, pdf (embedded streams), chm, hxs, OneNote, swf, flv, registry hives, pri, gguf, safetensors, uuencode, xxencode, yEnc, base64, Intel hex

### Encrypted game archives

r7z has no keys of these games in it. It looks for them in your own copy of the game.

| Archive | Where the key comes from |
|---|---|
| GTA V, GTA IV, Red Dead Redemption, Max Payne 3 | The game's program (`GTA5.exe`, `GTAIV.exe`, `RDR.exe` ...). FiveM's and other open archives need none |
| Wii | Your console's common key, 16 bytes, as `wii-common-key.bin` in the `keys` folder. GameCube discs need none |
| Switch, 3DS | Encrypted contents come out as they are |
| GTA VI | `game_scarlett_master.exe` (Xbox Series) or a decrypted `eboot.bin` (PS5) |
| Red Dead Redemption 2 | A key file made by another tool, such as rage-cli or Swage: most keys exist only while the game runs. Only the PC version |
| Unreal Engine | The game's AES key, 64 hexadecimal digits or Base64, given as the password |

The program is found by itself if it is in the archive's folder or one above it. Its place is then kept in `games.txt`, so archives elsewhere open too. Otherwise enter its path where the password is asked for (`-p<path>` on the command line). Key files can also go into a `keys` folder, and Unreal keys into `keys/unreal.txt`, one a line. `keys` and `names` folders are looked for beside r7z and in its settings folder (`%APPDATA%\r7z`, `~/.config/r7z`).

GTA VI and Red Dead Redemption 2 archives hold no file names, only hashes of them. `names/gta6.txt.zst` beside r7z has the 787,000 that vicerpf found (about 80% of the files); a list of your own can be put there as `rdr2.txt`. A list made by vicerpf on the same computer is used too.

Command & Conquer's mix files hold no names either, except Renegade's. `names/cnc.txt.zst` beside r7z has 21,000 of them, from the list that comes with XCC and OpenRA (GPL 3); more can go into `names/cnc.txt`. A mix that r7z writes also carries its own list, the way XCC's do, and is never encrypted, which the games accept. Encrypted headers are read with the public key from EA's published source. `audio.idx` needs `audio.bag` beside it: extract both from `audio.mix` first. Encrypted meg files do not open.

Mpq, RE Engine, Ren'Py and RPG Maker archives need no key from you: theirs is in the archive, or the same in every game and built into r7z (RE Engine's, from ree-pak-rs).

RE Engine and Cyberpunk 2077 archives know their files by hashes too, as do some mpq archives. Put a list of paths, one a line, into the `names` folder as `re.txt`, `cyberpunk.txt` or `mpq.txt`; modding tools for these games come with such lists. Without one the files have their hash for a name (Cyberpunk mods bring their own names). An encrypted mpq file that was stored without packing cannot be read without its name.

### What comes out of game archives

Unity files hold objects of the engine rather than files. Textures come out as `.dds`, `.ktx`, `.astc` or `.crn` (upside down, as Unity keeps them), sounds as `.fsb`, texts, fonts and videos as they are, and all else (meshes, materials, scripts' data ...) as the raw object, `.dat`. `-tUnityFS` shows a bundle's inner files instead. Bundles that a game encrypted itself do not open.

GameMaker's textures, sounds and strings come out as files, the rest as raw blocks. Files of Cyberpunk 2077 with buffers keep those packed, as the modding tools do.

GTA V resources come out as RSC7 files, those of GTA VI and Red Dead Redemption 2 as unpacked RSC8 files. Unreal assets come out as they are stored; IoStore's are not converted back to the older kind.

### Writing archives and disk images

| Format | Change later | `-m` settings |
|---|---|---|
| cab | yes | `-mkind=lzx` (default, best), `lzx:15` to `lzx:21` for the window, `mszip` (quick), `copy`. Checked with Windows' own `expand`, cabextract, gcab and 7-Zip. Files under 2 GB each; signatures are not kept |
| lzh | yes | `-mver=5` (default), 6 or 7 for the methods -lh5- to -lh7- |
| arj, zoo, alz, egg, cpio, xar, asar, mar, uue, yenc | yes | |
| ar, deb | yes | A static library with a list of symbols is left alone |
| Z, lzop, pmd, SZDD (`setup.ex_`), base64, compressed swf | one file | |
| vhd, vhdx, vdi, vmdk, qcow2, QED, hdd, simg, dmg, isz, ecm, DiskCopy | one file, the raw image | `-mkind=fixed` for a vhd of fixed size. Empty parts take no room; qcow2, dmg and isz are compressed |
| squashfs | yes | `-mkind=gzip` (default) or `zstd`. Owners and links stay; images with extended attributes or devices are refused |
| cramfs, romfs | yes | `-mlabel=` for romfs |
| FAT | no | `-msize=1440k`, `64m` ... (by itself as small as it can be), `-mlabel=`. FAT12, 16 or 32 by size. Not bootable |

Such as `r7z a drivers.cab folder`, `r7z a -tVHDX disk.vhdx disk.img`, `r7z a -tFAT floppy.img files -msize=1440k`. What is inside a disk image cannot be changed in place: extract the image, change it, pack it again.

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
| Command & Conquer mix | yes | yes | ts Tiberian Sun and Red Alert 2, ra Red Alert, td the first game, renegade |
| Command & Conquer big | yes | yes | F Generals (and The Battle for Middle-earth), 4 Command & Conquer 3, Red Alert 3 |
| Petroglyph meg | yes | yes | 3 Command & Conquer Remastered, 2, 1 Star Wars: Empire at War |
| vpk; Godot pck | yes | yes | 1, 2; 2 (Godot 4), 1 (Godot 3), 3 |
| Quake pak, grp; wad | yes | yes | wad: PWAD, IWAD, WAD2, WAD3 |
| Ren'Py rpa; RPG Maker | yes | yes | 3.0, 2.0; 3 (VX Ace), 1 (XP and VX) |
| Unity web data | yes | yes | |
| Total War pack | yes | yes | 5, 4, 3, 2, 0 |
| FromSoftware bnd | yes | yes | 4 (Dark Souls 2 on), 3 |
| The Sims and SimCity package | yes | yes | 2.1 The Sims 4, 2.0 The Sims 3, 1.1 The Sims 2, 1.0 SimCity 4. Files are named by type, group and number, as r7z shows them |
| League of Legends wad, Minecraft mca, cpk, xp3, psarc, pbp, nsp, u8, narc | yes | yes | |
| sarc | yes | yes | `-mkind=little` (Switch) or `big` (Wii U) |
| Xbox disc; ISO disc | yes | yes | see below for ISO |
| dcx, szs, cso, dax, gcz, wux | one file | no | `-mkind=zstd` for dcx, `zso` or `ciso` for cso |
| Unity bundles and `.assets` | no | replace objects | textures need the size and pixel format they had |
| GameMaker | no | replace textures and sounds | |
| DS cartridge (nds), GameCube disc (gcm), rarc, Wwise pck | no | replace files | Programs and tables stay as they are |
| Wwise bnk | no | replace, add and delete sounds | named by number, such as 123456.wem |

Several kinds share the extension `.pak`, `.dat` or `.img`: name the one you want, as in `r7z a -tUnrealPak -mver=8 mod_P.pak Content`. The file manager's Compress window lists them by game.

To know before you use them:

- Oodle cannot be compressed. Files added to a Cyberpunk 2077 archive are stored, those of an Unreal pak use zlib. What was Oodle and was not touched stays so.
- A changed rpf, RE Engine pak or mpq is written without encryption. GTA V only loads such an rpf with a mod loader such as OpenIV's, OpenRPF or FiveM.
- Red Dead Redemption 2 and GTA VI archives are signed by Rockstar and are not written.
- The Witcher 3 also checks `metadata.store`, which r7z does not rebuild. Unity games that check their bundles against a catalog refuse changed ones.
- Not written: Unreal's utoc/ucas, img files with a separate `.dir`, GameMaker's strings.
- The archives were tested by reading them back with r7z, and Unity's with UnityPy. None was tried in a game, and the other formats were not checked with the games' own or other people's tools.

### Games in many files

- **Blizzard's games (CASC):** open the `.build.info` file in the game's folder (or an `.idx` file in `Data/data`). Files that were not downloaded are left out and counted. World of Warcraft names its files by number only: save the community's list as `community-listfile.csv` in the `names` folder to see names. Encrypted files need their keys in `keys/casc.txt`, a line each: the key's name, a space, the key. Older StarCraft II and Heroes of the Storm versions are listed by key, without names.
- **Final Fantasy XIV:** open an `.index` file in `game/sqpack/ffxiv` (or `ex1` and so on). The game has no names either. r7z finds those of the tables (0a0000), and many of music, places, maps, icons, armour, weapons and monsters; a list of paths saved as `ffxiv.txt` in the `names` folder gives the rest. Archives with more than 40,000 files show no sizes, as they would have to be read one by one.

Both are read only: these are online games that check or repair their files.

### Discs and recovery data

- `r7z a disc.iso Folder/* -mlabel=NAME` makes a disc image with long names (Joliet). `-mboot=path` and `-mefi=path` name the files in it that start a computer, old way and UEFI. Changing an image keeps its boot files. Images with Unix (Rock Ridge) names are not changed, since those would be lost.
- `r7z a set.par2 files -mred=10%` makes recovery data; `-mblocks=2000` sets how finely. `r7z t set.par2` checks the files beside it, `r7z x set.par2 -ofixed` writes repaired copies. Data that has shifted within a file (bytes lost or added in the middle) counts as lost from there on.

`r7z i` lists all names and extensions; `-t<name>` forces one.

Checksums: 31 kinds for `r7z h -scrc<name>`, among them CRC32, SHA-2, SHA-3, BLAKE2sp, BLAKE3, XXH3, MD5, Whirlpool, Tiger and TTH.

### Tested only with files made for the purpose

No original file was at hand for these, so expect the odd surprise: Inno Setup before 5.5 and after 6.4, InstallShield cabinets, zfs, apfs, exfat, StuffIt, Compact Pro, PackIt, alz, egg, isz, nrg, cdi, ccd, mds, gdi, registry hives, pri, 16-bit programs, bsa, ba2, Fallout dat, Larian, The Witcher 3, Cyberpunk 2077, RE Engine, GameMaker, vpk, pck, warc, all rpf and Rockstar img, Unreal utoc/ucas, and every game, console and disc format added since: cpk, sarc, narc, u8, xp3, Sims, Total War, League of Legends, FromSoftware, Minecraft, psarc, pbp, nsp, Xbox discs, GameCube and Wii discs, daa, uif, cif, c2d, dax, wux, LUKS, BitLocker, and changed nds, gcm, rarc, bnk and Wwise pck files. (Archives r7z writes for these were read back without a difference by programs of other people: Unreal pak, BSA, BA2, Larian, The Witcher 3, RE Engine, mpq, vpk, Ren'Py, RPG Maker, rpf but for GTA VI's, cpk, xp3, sarc, narc, u8, nsp, psarc, League of Legends, Xbox discs, and Total War from Rome II on. Not so checked: Cyberpunk 2077, GameMaker, Fallout dat, FromSoftware, The Sims, Minecraft, pbp, older Total War. Btrfs and XFS were compared with what Linux itself reads. Unreal pak was tested with files from Epic's own tool, Oodle with real samples, mpq with StormLib, Unity with four bundles from games and made-up files of every version since 5.1, Ren'Py and RPG Maker with one sample of each kind.) CASC and SqPack were tested only with files made by `tests/mk_online.py`, not with a game; CascLib and ironworks read the same contents from those files (but for one SqPack file with a clashing hash, which ironworks does not handle). Not tried on any file at all: CASC's own LZ4 frames, Diablo II from Steam, STFS, rarc, xci, 3ds, cia, Wwise, FMOD, id Tech, BlindWrite, rvz with generated padding, StuffIt X, StuffIt's strongest method, compressed PackIt, PowerPacker, Crunch and winmail.dat with long names, Xbox 360 rpf files with LZX, and a real key from any Rockstar game.

### Not there

Those that are planned are in [TODO.md](TODO.md).

- Cabinets in several parts, and Quantum, when writing
- UHA 0.4 and older; `.sq2` and `.ue2`; encrypted ARJ; lrzip 0.12 and encrypted lrzip
- ZFS RAID-Z and pools of several disks; Windows' delta packages (dcm, dcn, dcd)
- btrfs spread over several disks by RAID 0, 5, 6 or 10; the log of a btrfs or XFS disk that was not shut down cleanly; F2FS, VMFS; The name tables of older StarCraft II and Heroes of the Storm versions; Call of Duty's own archives (ff, xpak); PlayStation 3 and 4 pkg; bsc, KGB, PAQ; TeleDisk, CopyQM and NDIF images
- FreeArc's srep and dispack, its CFB ciphers and outside packers; writing FreeArc
- 7-Zip ZS's chained ciphers; DiskDoubler; NowCompress; Wise and VISE installers; encrypted StuffIt before version 5
- Custom RAR 3 filter programs
- The uninstaller that NSIS builds on the user's machine is not reconstructed
- Writing rar (its licence forbids it), ace, uha and StuffIt (their makers' own), programs and installers, the big file systems (ntfs, ext4, btrfs, apfs ...), chd, rvz and wbfs, signed or encrypted packages (xci, cia, msi signatures), FreeArc and zpaq; wim with LZX or LZMS (it is written with XPRESS)
- Updating multi-volume archives
- Unity before 5 beyond raw objects, Unity Switch and console textures; ba2 textures for PS4; mpq's patch chains; Unreal paks with a frozen index; RDR2 for consoles; GTA V for PS4
- A shell extension DLL and drag-and-drop out of the file manager window; `7z.dll` for use by other programs

## Building

    cargo build --release

`tools/package-windows.sh <folder with the programs> <folder for the results>` makes the installer and the zip, `package-mac.sh` and `package-linux.sh` those for the other systems. `tools/build-android.sh` and `package-android.sh` make the app.

GitHub tests every change on Windows, macOS, Linux and an emulated Android phone (`.github/workflows`), and builds the downloads from the public source. To publish a version: raise `version` in `Cargo.toml`, write what is new in `CHANGELOG.md`, push, and press **Run workflow** under Actions > Release. `tests/windows.ps1` has Windows itself read cabinets, discs and disks made by r7z, and checks the installer and the file associations; `tests/unix.sh` does the like on macOS and Linux.

Needs a current stable Rust. `cargo test --release` runs the round trips and the attack tests. `tests/interop.sh` and `tests/rar.sh` check both directions against real 7-Zip and RAR, `tests/forks.sh` does the same with 7-Zip ZS. `tests/games_write.py` writes and changes game archives, and with `VER` set has another program read them too. `tests/linuxfs.sh` compares Btrfs and XFS images with what Linux saw in them. The `tests/mk_*.py` scripts write samples of the other formats and `tests/samples.sh` unpacks and compares them. `tests/bench.py` compares speed and memory. See `SECURITY.md` for the audit and the fuzzer.

## Licence

The source code of r7z is under the GNU LGPL 2.1 or later (`LICENSE-LGPL.txt`). The RAR decoder additionally follows the unRAR restriction (`LICENSE-unRAR.txt`): it may not be used to develop a RAR compatible compressor.

The programs contain libraries by others, listed with their licences in `THIRD-PARTY.txt`. Those for StuffIt and similar formats (newtua) are LGPL 3 or later, so the finished programs are too (`LICENSE-LGPL3.txt`, `LICENSE-GPL3.txt`).

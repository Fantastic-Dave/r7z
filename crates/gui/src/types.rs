//! Every file type r7z can be associated with, in groups, with the names
//! Explorer shows. A test compares this with the formats r7z opens, so that
//! none is forgotten.
use std::collections::HashMap;
use std::sync::OnceLock;

pub struct Group {
    pub name: &'static str,
    /// Types that Windows or other programs use as well: only offered one by
    /// one, never with all the rest.
    pub shared: bool,
    pub types: Vec<(&'static str, &'static str)>,
}
type Raw = (&'static str, bool, &'static [(&'static str, &'static str)]);
const RAW: &[Raw] = &[
    (
        "Archives",
        false,
        &[
            ("7z archive", "7z"), ("ZIP archive", "zip zipx"), ("RAR archive", "rar"), ("Split archive", "001 r00 z01"), ("TAR archive", "tar"), ("GZip archive", "gz gzip"), ("TAR.GZ archive", "tgz tpz"), ("BZip2 archive", "bz2 bzip2"), ("TAR.BZ2 archive", "tbz2 tbz"), ("XZ archive", "xz"),
            ("TAR.XZ archive", "txz"), ("LZMA archive", "lzma"), ("TAR.LZMA archive", "tlz"), ("Zstandard archive", "zst zstd"), ("TAR.ZST archive", "tzst tzstd"), ("LZ4 archive", "lz4"), ("TAR.LZ4 archive", "tlz4"), ("LZ5 archive", "lz5"), ("TAR.LZ5 archive", "tlz5"), ("Lizard archive", "liz"),
            ("TAR.LIZ archive", "tliz"), ("Brotli archive", "br brotli"), ("TAR.BR archive", "tbr"), ("LZip archive", "lz"), ("LZOP archive", "lzo"), ("TAR.LZO archive", "tzo"), ("BZip3 archive", "bz3"), ("TAR.BZ3 archive", "tbz3"), ("Snappy archive", "sz snappy"), ("TAR.SZ archive", "tsz"),
            ("Compress archive", "z"), ("TAR.Z archive", "taz"), ("RZip archive", "rz"), ("Lrzip archive", "lrz"), ("TAR.LRZ archive", "tlrz"), ("PPMd archive", "pmd"), ("LZFSE archive", "lzfse lzvn"), ("pbzx archive", "pbzx"),
            ("Cabinet archive", "cab"), ("ARJ archive", "arj"), ("LZH archive", "lzh"), ("LHA archive", "lha"), ("CPIO archive", "cpio"), ("RPM package", "rpm"), ("Debian package", "deb udeb"), ("AR archive", "ar"), ("XAR archive", "xar"), ("ACE archive", "ace"), ("UHA archive", "uha"), ("ZPAQ archive", "zpaq"),
            ("ARC archive", "arc ark"), ("ZOO archive", "zoo"), ("ALZip archive", "alz"), ("EGG archive", "egg"), ("HA archive", "ha"), ("HYPER archive", "hyp"), ("SQZ archive", "sqz"), ("UltraCompressor archive", "uc2"), ("LZX archive", "lzx"), ("LBR archive", "lbr"), ("Squeezed file", "sq sq2 qqq"), ("Crunched file", "czc zzz"), ("PackIce archive", "pi9"),
            ("StuffIt archive", "sit sea"), ("StuffIt X archive", "sitx"), ("Compact Pro archive", "cpt"), ("PackIt archive", "pit"), ("BinHex file", "hqx"), ("MacBinary file", "macbin"), ("Electron archive", "asar"), ("Mozilla archive", "mar"), ("Web archive", "warc"), ("PAR2 recovery data", "par2"),
            ("Encoded file", "uu uue xx xxe yenc ync ntx b64 base64"), ("compress.exe file", "mslz"), ("Outlook attachments", "tnef"), ("Setup data", "nsis hdr dotnet"),
        ],
    ),
    (
        "Discs",
        false,
        &[
            ("Disc image", "iso cdr dvd toast udf"), ("Raw disc image", "bin b5i b6i bwi"), ("Disc cue sheet", "cue toc"), ("Alcohol disc image", "mdf mds"), ("Nero disc image", "nrg"), ("CloneCD image", "ccd"), ("DiscJuggler image", "cdi"), ("Dreamcast image", "gdi"), ("CHD image", "chd"),
            ("Compressed ISO", "cso ciso zso dax isz"), ("ECM image", "ecm"), ("PowerISO image", "daa"), ("gBurner image", "gbi"), ("MagicISO image", "uif"), ("Easy CD Creator image", "cif"), ("WinOnCD image", "c2d"), ("BlindWrite image", "b5t b6t bwt"),
        ],
    ),
    (
        "Disks",
        false,
        &[
            ("Windows image", "wim esd"), ("Split Windows image", "swm"), ("Virtual disk", "vhd vhdx avhdx"), ("VMware disk", "vmdk"), ("VirtualBox disk", "vdi"), ("QEMU disk", "qcow qcow2 qed"), ("Parallels disk", "hdd hds"), ("Mac disk image", "dmg"), ("Disk image", "img ima gpt mbr apm lvm lpimg avb"), ("Android image", "simg"),
            ("SquashFS image", "squashfs sfs"), ("CramFS image", "cramfs"), ("ROMFS image", "romfs"), ("EROFS image", "erofs"), ("Btrfs image", "btrfs"), ("XFS image", "xfs"), ("NTFS image", "ntfs"), ("FAT image", "fat"), ("exFAT image", "exfat"), ("Linux disk", "ext ext2 ext3 ext4"), ("Mac disk", "hfs hfsx apfs"), ("UFS image", "ufs ffs"),
            ("littlefs image", "lfs littlefs"), ("ZealFS image", "zealfs"), ("ZFS image", "zfs zpool"), ("EnCase image", "e01 s01"), ("Encrypted disk", "luks bitlocker"), ("Firmware image", "scap uefif fv"), ("Floppy image", "imd d88 d77 88d dc42 diskcopy42"), ("Amiga disk", "adf hdf dms"), ("Commodore disk", "d64 t64"), ("Atari disk", "atr"),
        ],
    ),
    (
        "Consoles",
        false,
        &[
            ("GameCube or Wii image", "rvz wia wbfs gcz gcm tgc"), ("Wii U image", "wux"), ("Nintendo archive", "sarc bars szs yaz0 szp u8 rarc narc carc"), ("Nintendo DS game", "nds srl dsi"), ("3DS game", "3ds cci cxi cia"), ("Switch package", "nsp nsz pfs0"), ("Switch card", "xci"),
            ("Xbox image", "xiso"), ("Xbox 360 package", "stfs pirs"), ("PlayStation archive", "psarc"), ("PSP package", "pbp"),
        ],
    ),
    (
        "Games",
        false,
        &[
            ("Game archive", "pak"), ("Quake or Doom archive", "wad pk3 pk4 iwd resources"), ("Build engine archive", "grp"), ("Source engine archive", "vpk"), ("Godot archive", "pck"), ("Unreal archive", "utoc ucas"), ("Unity archive", "unity3d assets assetbundle"), ("Bethesda archive", "bsa ba2"), ("Rockstar archive", "rpf"),
            ("Blizzard archive", "mpq sc2mod s2ma"), ("Warcraft III map", "w3m w3x"), ("StarCraft map", "scm scx sc2map"), ("StarCraft II replay", "sc2replay"), ("Command & Conquer archive", "mix big dbs"), ("Petroglyph archive", "meg"), ("Game bundle", "bundle"), ("Cyberpunk 2077 archive", "archive"), ("Baldur's Gate 3 save", "lsv"),
            ("Ren'Py archive", "rpa"), ("RPG Maker archive", "rgssad rgss2a rgss3a"), ("GameMaker data", "unx droid"), ("CRI archive", "cpk"), ("Kirikiri archive", "xp3"), ("Sims package", "package dbpf"), ("SimCity file", "sc4lot sc4desc sc4model"), ("Total War archive", "pack"), ("League of Legends archive", "client"),
            ("FromSoftware archive", "dcx bnd anibnd chrbnd partsbnd msgbnd texbnd parambnd mapbnd ffxbnd objbnd bhd tpfbhd chrtpfbhd"), ("Minecraft region", "mca mcr"), ("Sound bank", "bnk fsb bag"), ("Winamp skin", "wsz"),
        ],
    ),
    (
        "Shared types",
        true,
        &[
            ("Java archive", "jar"), ("Android app", "apk"), ("Windows app package", "appx"), ("iPhone app", "ipa"), ("Firefox add-on", "xpi"), ("Mac package", "pkg xip"), ("Linux package", "snap"), ("Virtual machine", "ova"), ("Windows Installer package", "msi msp"), ("Provisioning package", "ppkg"),
            ("Word document", "docx doc"), ("Excel workbook", "xlsx xls"), ("PowerPoint presentation", "ppt"), ("OpenDocument file", "odt ods"), ("PDF document", "pdf"), ("OneNote section", "one"), ("E-book", "epub lit"), ("Comic book", "cbz"), ("Outlook message", "msg"),
            ("E-mail", "eml"), ("Mailbox", "mbox mbx"), ("Saved web page", "mht mhtml"), ("Help file", "chm chi chw hxs hxi hxr hxq hxw"), ("Flash film", "swf"), ("Flash video", "flv"), ("AI model", "gguf safetensors"),
            ("Library", "a lib so dylib"), ("Object file", "obj"), ("Program of another system", "elf macho wasm ne te vxd 386"), ("Firmware", "hex ihex cap"), ("Registry hive", "hiv hve"), ("Windows resources", "pri dcm dcn dcd dcs"),
            ("Atari Lynx game or archive", "lnx"), ("Archive", "j ice pp as"), ("Unity archive", "ab data"), ("GameMaker data", "win ios"), ("Xbox 360 package", "con live"), ("Game data", "dat dat0 dat1 idx index index2 info config"), ("3DS program", "app"), ("Disk image", "image"),
        ],
    ),
];
/// Windows needs these for itself. r7z opens them from its own window and
/// from the right-click menu.
pub const NEVER: &[&str] = &["exe", "dll", "sys", "ocx", "scr", "efi"];
/// Shared types that a double click opens inside r7z's own window.
const INSIDE: &[&str] = &["apk", "appx", "chm", "crx", "eml", "ipa", "j", "jar", "mbox", "mht", "mhtml", "msi", "ova", "pkg", "xpi"];
/// What was ticked at first up to version 0.2.0.
pub const OLD: &[&str] = &["7z", "zip", "rar", "001", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "lzma", "zst", "tzst", "lz4", "cab", "arj", "lzh", "lha", "z", "wim", "uha", "ace", "arc", "zpaq"];

pub fn groups() -> &'static [Group] {
    static G: OnceLock<Vec<Group>> = OnceLock::new();
    G.get_or_init(|| RAW.iter().map(|(name, shared, t)| Group { name, shared: *shared, types: t.iter().flat_map(|(n, x)| x.split(' ').map(move |x| (x, *n))).collect() }).collect())
}
pub fn all() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    groups().iter().flat_map(|g| &g.types)
}
/// All that is not shared.
pub fn own() -> impl Iterator<Item = &'static str> {
    groups().iter().filter(|g| !g.shared).flat_map(|g| g.types.iter().map(|t| t.0))
}
/// What a Mac itself opens, to install a program from it or to look inside.
pub const MAC: &[&str] = &["dmg", "iso", "cdr", "toast", "img"];
/// What Linux installs programs from.
const LINUX: &[&str] = &["deb", "udeb", "rpm"];
/// Ticked at first: all that is not shared, but for what the system needs.
pub fn usual() -> impl Iterator<Item = &'static str> {
    let not: &[&str] = if cfg!(target_os = "macos") { MAC } else if cfg!(target_os = "linux") { LINUX } else { &[] };
    own().filter(|e| !not.contains(e))
}
/// Whether a double click in r7z's window opens it there.
pub fn opens(ext: &str) -> bool {
    static M: OnceLock<HashMap<&'static str, ()>> = OnceLock::new();
    M.get_or_init(|| own().chain(INSIDE.iter().copied()).map(|e| (e, ())).collect()).contains_key(ext)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nothing_forgotten() {
        let mut seen = std::collections::HashSet::new();
        for (e, n) in all() {
            assert!(seen.insert(*e), "{e} is there twice");
            assert!(!n.is_empty() && !e.is_empty() && e.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()), "{e}");
        }
        for f in r7z_core::fmt::FORMATS {
            for e in f.exts {
                // Windows only looks at what follows the last dot.
                let e = e.rsplit('.').next().unwrap();
                assert!(seen.contains(e) != NEVER.contains(&e), "{e} of {} has no place in types.rs", f.name);
            }
        }
        assert!(OLD.iter().all(|e| usual().any(|u| u == *e)));
    }
}

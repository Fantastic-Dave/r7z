pub mod cab;
pub mod disc;
pub mod disk;
pub mod fs;
pub mod games;
pub mod write;
pub mod games3;
pub mod locked;
pub mod linuxfs;
pub mod casc;
pub mod cnc;
pub mod sqpack;
pub mod par2;
pub mod freearc;
pub mod disc2;
pub mod games2;
pub mod mpq;
pub mod unity;
pub mod keys;
pub mod rpf;
pub mod unreal;
pub mod inno;
pub mod ishield;
pub mod iso;
pub mod mail;
pub mod misc;
pub mod apfs;
pub mod erofs;
pub mod ext;
pub mod extra;
pub mod forks;
pub mod json;
pub mod fsx;
pub mod more;
pub mod old;
pub mod rar;
pub mod sevenz;
pub mod sevenz_w;
pub mod single;
pub mod small;
pub mod tar;
pub mod text;
pub mod wim;
pub mod xz;
pub mod zip;
pub mod zpaq;

use crate::arc::*;
use crate::error::*;
use crate::io::*;

type OpenFn = fn(Source, &OpenOpts) -> Result<Box<dyn Archive>>;
pub struct Format {
    pub name: &'static str,
    pub exts: &'static [&'static str],
    pub write: bool,
    /// Quick look at the first 40 KB. None: only tried by extension.
    pub sig: Option<fn(&[u8]) -> bool>,
    pub open: OpenFn,
}
fn at(h: &[u8], o: usize, m: &[u8]) -> bool {
    h.get(o..o + m.len()) == Some(m)
}
macro_rules! f {
    ($n:expr, $e:expr, $w:expr, $s:expr, $o:expr) => {
        Format { name: $n, exts: $e, write: $w, sig: $s, open: $o }
    };
}
/// The magic number behind any skippable frames; 0 if out of sight.
fn after_skip(h: &[u8]) -> u32 {
    let mut at = 0usize;
    while h.len() >= at.saturating_add(8) && le32(h, at) & 0xfffffff0 == 0x184d2a50 {
        at = at.saturating_add(8 + le32(h, at + 4) as usize);
    }
    if h.len() >= at.saturating_add(4) { le32(h, at) } else { 0 }
}
pub static FORMATS: &[Format] = &[
    f!("7z", &["7z"], true, Some(|h| at(h, 0, &sevenz::SIG)), |s, o| sevenz::SevenZ::open(s, 0, o)),
    f!("zip", &["zip", "z01", "zipx", "jar", "xpi", "odt", "ods", "docx", "xlsx", "epub", "ipa", "iwd", "pk3", "pk4", "wsz", "apk", "appx", "cbz"], true, Some(zip::Zip::is), |s, o| zip::Zip::open(s, o)),
    f!("Rar", &["rar", "r00"], false, Some(rar::is_rar), rar::RarArc::open),
    f!("gzip", &["gz", "gzip", "tgz", "tpz", "apk"], true, Some(|h| at(h, 0, &[0x1f, 0x8b, 8])), single::open_gz),
    f!("bzip2", &["bz2", "bzip2", "tbz2", "tbz"], true, Some(|h| at(h, 0, b"BZh")), single::open_bz2),
    f!("xz", &["xz", "txz"], true, Some(|h| at(h, 0, &[0xfd, b'7', b'z', b'X', b'Z', 0])), single::open_xz),
    f!("zstd", &["zst", "tzst", "zstd", "tzstd"], true, Some(|h| after_skip(h) == 0xfd2fb528 || after_skip(h) == 0 && le32(h, 0) & 0xfffffff0 == 0x184d2a50), single::open_zst),
    f!("Z", &["z", "taz"], true, Some(|h| at(h, 0, &[0x1f, 0x9d])), single::open_z),
    f!("tar", &["tar", "ova"], true, Some(tar::checksum_ok), tar::Tar::open),
    f!("wim", &["wim", "swm", "esd", "ppkg"], true, Some(wim::Wim::is), wim::Wim::open),
    f!("Cab", &["cab"], true, Some(|h| at(h, 0, b"MSCF\0\0\0\0")), cab::Cab::open),
    f!("Ar", &["a", "ar", "deb", "udeb", "lib"], true, Some(|h| at(h, 0, b"!<arch>\n") || at(h, 0, b"!<thin>\n")), small::open_ar),
    f!("Rpm", &["rpm"], false, Some(|h| at(h, 0, &[0xed, 0xab, 0xee, 0xdb])), small::open_rpm),
    f!("Cpio", &["cpio"], true, Some(small::is_cpio), small::open_cpio),
    f!("Arj", &["arj"], true, Some(small::is_arj), small::open_arj),
    f!("Lzh", &["lzh", "lha"], true, Some(small::is_lzh), small::open_lzh),
    f!("Mub", &[], false, Some(small::is_mub), small::open_mub),
    f!("IHex", &["ihex", "hex"], false, Some(small::is_ihex), small::open_ihex),
    f!("Iso", &["iso", "img", "toast", "cdr", "dvd"], true, Some(iso::is_iso), iso::open_iso),
    f!("Udf", &["udf"], false, Some(iso::is_udf), iso::open_udf),
    f!("SquashFS", &["squashfs", "sfs", "snap"], true, Some(fs::is_squash), fs::open_squash),
    f!("CramFS", &["cramfs"], true, Some(fs::is_cram), fs::open_cram),
    f!("NTFS", &["ntfs"], false, Some(fs::is_ntfs), fs::open_ntfs),
    f!("FAT", &["fat"], true, Some(fs::is_fat), fs::open_fat),
    f!("Ext", &["ext", "ext2", "ext3", "ext4"], false, Some(fs::is_ext), fs::open_ext),
    f!("HFS", &["hfs", "hfsx"], false, Some(fs::is_hfs), fs::open_hfs),
    f!("Dmg", &["dmg"], true, None, disk::open_dmg),
    f!("VHDX", &["vhdx", "avhdx"], true, Some(|h| at(h, 0, b"vhdxfile")), disk::open_vhdx),
    f!("VHD", &["vhd"], true, None, disk::open_vhd),
    f!("VDI", &["vdi"], true, Some(disk::is_vdi), disk::open_vdi),
    f!("VMDK", &["vmdk"], true, Some(disk::is_vmdk), disk::open_vmdk),
    f!("QCOW", &["qcow", "qcow2"], true, Some(|h| at(h, 0, b"QFI\xfb")), disk::open_qcow),
    f!("Sparse", &["simg"], true, Some(disk::is_sparse), disk::open_sparse),
    f!("GPT", &["gpt"], false, Some(disk::is_gpt), disk::open_gpt),
    f!("MBR", &["mbr"], false, Some(disk::is_mbr), disk::open_mbr),
    f!("APM", &["apm"], false, Some(disk::is_apm), disk::open_apm),
    f!("Xar", &["xar", "pkg", "xip"], true, Some(|h| at(h, 0, b"xar!")), misc::open_xar),
    f!("Compound", &["msi", "msp", "doc", "xls", "ppt", "msg"], false, Some(misc::is_com), misc::open_com),
    f!("Chm", &["chm", "chi", "chw"], false, Some(|h| at(h, 0, b"ITSF")), misc::open_chm),
    f!("lz4", &["lz4", "tlz4"], true, Some(|h| matches!(after_skip(h), 0x184d2204 | 0x184c2102)), single::open_lz4),
    f!("lz5", &["lz5", "tlz5"], true, Some(|h| after_skip(h) == 0x184d2205), single::open_lz4),
    f!("lizard", &["liz", "tliz"], true, Some(|h| after_skip(h) == 0x184d2206), single::open_lz4),
    f!("brotli", &["br", "tbr", "brotli"], true, None, single::open_br),
    f!("lzip", &["lz"], true, Some(|h| at(h, 0, b"LZIP\x01")), single::open_lzip),
    f!("lzop", &["lzo", "tzo"], true, Some(|h| at(h, 0, b"\x89LZO\0\r\n\x1a\n")), single::open_lzop),
    f!("PE", &["exe", "dll", "sys", "ocx", "scr", "efi"], false, Some(misc::is_pe), misc::open_pe),
    f!("Nsis", &["nsis"], false, None, misc::open_nsis),
    f!("ELF", &["elf", "so"], false, Some(misc::is_elf), misc::open_elf),
    f!("MachO", &["macho", "dylib"], false, Some(misc::is_macho), misc::open_macho),
    f!("Hxs", &["hxs", "hxi", "hxr", "hxq", "hxw", "lit"], false, Some(|h| at(h, 0, b"ITOLITLS")), misc::open_hxs),
    f!("APFS", &["apfs"], false, Some(apfs::is_apfs), apfs::open),
    f!("Asar", &["asar"], true, Some(forks::is_asar), forks::open_asar),
    f!("GGUF", &["gguf"], false, Some(|h| at(h, 0, b"GGUF")), forks::open_gguf),
    f!("SafeTensors", &["safetensors"], false, Some(forks::is_safetensors), forks::open_safetensors),
    f!("DotNet", &["dotnet"], false, None, forks::open_dotnet),
    f!("WASM", &["wasm"], false, Some(|h| at(h, 0, b"\0asm")), forks::open_wasm),
    f!("NE", &["ne"], false, Some(forks::is_ne), forks::open_ne),
    f!("LE", &["vxd", "386"], false, Some(forks::is_le), forks::open_le),
    f!("Registry", &["hiv", "hve"], false, Some(|h| at(h, 0, b"regf")), forks::open_hive),
    f!("PRI", &["pri"], false, Some(forks::is_pri), forks::open_pri),
    f!("SxS", &["dcm", "dcn", "dcd", "dcs"], false, Some(|h| at(h, 0, b"DC") && matches!(h.get(2), Some(b'M' | b'N' | b'D' | b'S')) && h.get(3) == Some(&1)), forks::open_sxs),
    f!("exFAT", &["exfat"], false, Some(|h| at(h, 3, b"EXFAT   ")), fsx::open_exfat),
    f!("ROMFS", &["romfs"], true, Some(|h| at(h, 0, b"-rom1fs-")), fsx::open_romfs),
    f!("UFS", &["ufs", "ffs"], false, Some(fsx::is_ufs), fsx::open_ufs),
    f!("littlefs", &["lfs", "littlefs"], false, Some(fsx::is_lfs), fsx::open_lfs),
    f!("ZealFS", &["zealfs"], false, None, fsx::open_zeal),
    f!("ZFS", &["zfs", "zpool"], false, Some(fsx::is_zfs), fsx::open_zfs),
    f!("Btrfs", &["btrfs"], false, Some(linuxfs::is_btrfs), linuxfs::open_btrfs),
    f!("XFS", &["xfs"], false, Some(linuxfs::is_xfs), linuxfs::open_xfs),
    f!("LVM", &["lvm"], false, Some(extra::is_lvm), extra::open_lvm),
    f!("LP", &["lpimg"], false, Some(|h| at(h, 4096, b"gDla\x34\0\0\0")), extra::open_lp),
    f!("AVB", &["avb"], false, None, extra::open_avb),
    f!("TE", &["te"], false, Some(extra::is_te), extra::open_te),
    f!("COFF", &["obj"], false, None, extra::open_coff),
    f!("SWFc", &["swf"], true, Some(|h| at(h, 0, b"CWS") || at(h, 0, b"ZWS")), extra::open_swfc),
    f!("SWF", &["swf"], false, Some(|h| at(h, 0, b"FWS") && h.len() > 8 && h[3] < 64), extra::open_swf),
    f!("FLV", &["flv"], false, Some(|h| at(h, 0, b"FLV\x01")), extra::open_flv),
    f!("UEFIc", &["scap", "cap"], false, Some(extra::is_capsule), extra::open_uefi),
    f!("UEFIf", &["uefif", "fv"], false, Some(extra::is_fv), extra::open_uefi),
    f!("Uha", &["uha"], false, Some(|h| at(h, 0, b"UHA") && h.get(3).map_or(false, |v| *v < 0x10)), old::open_uha),
    f!("Ace", &["ace"], false, Some(|h| at(h, 7, b"**ACE**")), old::open_ace),
    f!("Zoo", &["zoo"], true, Some(|h| le32(h, 20) == 0xfdc4a7dc), old::open_zoo),
    f!("Arc", &["arc", "pak", "ark"], false, Some(|h| h.len() > 29 && h[0] == 0x1a && (1..=11).contains(&h[1]) && h[2] > 32 && h[2] < 127), old::open_arc),
    f!("Ha", &["ha"], false, Some(|h| at(h, 0, b"HA") && h.len() > 20 && matches!(h[4], 0x20..=0x22 | 0x2e | 0x2f)), old::open_ha),
    f!("Jar16", &["j"], false, Some(|h| at(h, 14, b"\x1aJar\x1b")), old::open_jar),
    f!("Uc2", &["uc2"], false, Some(|h| at(h, 0, b"UC2\x1a")), old::open_uc2),
    f!("Sqz", &["sqz"], false, Some(|h| at(h, 0, b"HLSQZ")), old::open_sqz),
    f!("Hyp", &["hyp"], false, Some(|h| at(h, 0, b"\x1aHP") || at(h, 0, b"\x1aST")), old::open_hyp),
    f!("Sq", &["sq", "sq2", "qqq"], false, Some(|h| at(h, 0, &[0x76, 0xff])), old::open_sq),
    f!("Lzx", &["lzx"], false, Some(|h| at(h, 0, b"LZX")), old::open_lzx),
    f!("Dms", &["dms"], false, Some(|h| at(h, 0, b"DMS!")), old::open_dms),
    f!("Amiga", &["adf", "hdf"], false, Some(|h| at(h, 0, b"DOS") || (0..16).any(|i| at(h, i * 512, b"RDSK"))), old::open_amiga),
    f!("D64", &["d64"], false, None, old::open_d64),
    f!("T64", &["t64"], false, Some(|h| at(h, 0, b"C64")), old::open_t64),
    f!("Lynx", &["lnx"], false, None, old::open_lnx),
    f!("Atr", &["atr"], false, Some(|h| at(h, 0, &[0x96, 0x02])), old::open_atr),
    f!("PackIce", &["pi9"], false, Some(old::is_packice), old::open_packice),
    f!("Ice", &["ice"], false, None, old::open_ice),
    f!("StuffIt", &["sit", "sea"], false, Some(ext::is_sit), ext::open_sit),
    f!("StuffItX", &["sitx"], false, Some(|h| at(h, 0, b"StuffIt!") || at(h, 0, b"StuffIt?")), ext::open_sitx),
    f!("CompactPro", &["cpt"], false, Some(|h| h.len() > 8 && h[0] == 1), ext::open_cpt),
    f!("PackIt", &["pit"], false, Some(ext::is_pit), ext::open_pit),
    f!("BinHex", &["hqx"], false, Some(ext::is_hqx), ext::open_hqx),
    f!("MacBinary", &["bin", "macbin"], false, Some(ext::is_macbin), ext::open_macbin),
    f!("AppleSingle", &["as"], false, Some(|h| at(h, 0, &[0, 5, 0x16, 0]) || at(h, 0, &[0, 5, 0x16, 7])), ext::open_apple),
    f!("Alz", &["alz"], true, Some(|h| at(h, 0, b"ALZ\x01")), ext::open_alz),
    f!("Egg", &["egg"], true, Some(|h| at(h, 0, b"EGGA")), ext::open_egg),
    f!("Lbr", &["lbr"], false, Some(|h| at(h, 0, b"\0           \0\0") && h.len() >= 128), ext::open_lbr),
    f!("Crunch", &["czc", "zzz"], false, Some(|h| at(h, 0, &[0x76, 0xfe]) || at(h, 0, &[0x76, 0xfd])), ext::open_crunch),
    f!("PowerPacker", &["pp"], false, Some(|h| at(h, 0, b"PP20")), ext::open_pp20),
    f!("Inno", &[], false, None, inno::open),
    f!("InstallShieldCab", &["hdr"], false, Some(|h| at(h, 0, b"ISc(")), ishield::open),
    f!("InstallShieldZ", &[], false, Some(|h| at(h, 0, &[0x13, 0x5d, 0x65, 0x8c])), ext::open_isz),
    f!("InstallShield", &[], false, None, ext::open_ismsi),
    f!("AutoIt", &[], false, None, ext::open_autoit),
    f!("Mail", &["eml", "mht", "mhtml", "mbox", "mbx"], false, Some(mail::looks), mail::open),
    f!("Tnef", &["tnef"], false, Some(|h| at(h, 0, &[0x78, 0x9f, 0x3e, 0x22])), ext::open_tnef),
    f!("PDF", &["pdf"], false, Some(|h| at(h, 0, b"%PDF-")), ext::open_pdf),
    f!("OneNote", &["one"], false, Some(|h| at(h, 0, &[0xe4, 0x52, 0x5c, 0x7b, 0x8c, 0xd8, 0xa7, 0x4d])), ext::open_onenote),
    f!("UUencode", &["uu", "uue", "xx", "xxe"], true, Some(text::is_uu), text::open_uu),
    f!("yEnc", &["yenc", "ync", "ntx"], true, Some(text::is_yenc), text::open_yenc),
    f!("EROFS", &["erofs"], false, Some(|h| at(h, 1024, &[0xe2, 0xe1, 0xf5, 0xe0])), erofs::open),
    f!("Zpaq", &["zpaq"], false, Some(crate::codec::zpaq::is_start), zpaq::open),
    f!("Cue", &["cue"], false, None, disc::open_cue),
    f!("Gdi", &["gdi"], false, None, disc::open_gdi),
    f!("CloneCD", &["ccd"], false, None, disc::open_ccd),
    f!("Mds", &["mds"], false, Some(|h| at(h, 0, b"MEDIA DESCRIPTOR")), disc::open_mds),
    f!("Nrg", &["nrg"], false, None, disc::open_nrg),
    f!("Cdi", &["cdi"], false, None, disc::open_cdi),
    f!("RawCD", &["bin", "img", "mdf", "b5i", "b6i", "bwi"], false, Some(disc::is_raw), disc::open_raw),
    f!("Chd", &["chd"], false, Some(|h| at(h, 0, b"MComprHD")), disc::open_chd),
    f!("Cso", &["cso", "ciso", "zso"], true, Some(|h| at(h, 0, b"CISO") || at(h, 0, b"ZISO")), disc::open_cso),
    f!("Isz", &["isz"], true, Some(|h| at(h, 0, b"IsZ!")), disc::open_isz),
    f!("Ecm", &["ecm"], true, Some(|h| at(h, 0, b"ECM\0")), disc::open_ecm),
    f!("Ewf", &["e01", "s01"], false, Some(|h| at(h, 0, b"EVF\x09\x0d\x0a\xff\0")), disc::open_ewf),
    f!("rzip", &["rz"], false, Some(|h| at(h, 0, b"RZIP\x02")), more::open_rzip),
    f!("lrzip", &["lrz", "tlrz"], false, Some(|h| at(h, 0, b"LRZI")), more::open_rzip),
    f!("pbzx", &["pbzx"], false, Some(|h| at(h, 0, b"pbzx")), more::open_pbzx),
    f!("LZFSE", &["lzfse", "lzvn"], false, Some(|h| at(h, 0, b"bvx2") || at(h, 0, b"bvx1") || at(h, 0, b"bvxn") || at(h, 0, b"bvx-")), more::open_lzfse),
    f!("Mar", &["mar"], true, Some(|h| at(h, 0, b"MAR1")), more::open_mar),
    f!("Warc", &["warc"], false, Some(|h| at(h, 0, b"WARC/")), more::open_warc),
    f!("Rpf", &["rpf"], true, Some(rpf::is_rpf7), rpf::open_rpf7),
    f!("Rpf6", &["rpf"], false, Some(rpf::is_rpf6), rpf::open_rpf6),
    f!("Rpf8", &["rpf"], false, Some(rpf::is_rpf8), rpf::open_rpf8),
    f!("Rpf9", &["rpf"], false, Some(rpf::is_rpf9), rpf::open_rpf9),
    f!("RpfOld", &["rpf", "img"], false, Some(rpf::is_old), rpf::open_old),
    f!("RpfImg", &["img"], false, Some(|_| false), rpf::open_img),
    f!("IoStore", &["utoc"], false, Some(unreal::is_utoc), unreal::open_utoc),
    f!("Ucas", &["ucas"], false, None, unreal::open_ucas),
    f!("UnrealPak", &["pak"], true, Some(|_| false), unreal::open_pak),
    f!("Mpq", &["mpq", "w3m", "w3x", "scm", "scx", "sc2map", "sc2mod", "sc2replay", "s2ma"], true, Some(mpq::is_mpq), mpq::open),
    f!("Fallout", &["dat"], true, None, games2::open_fallout),
    f!("RenPy", &["rpa"], true, Some(games2::is_rpa), games2::open_rpa),
    f!("RpgMaker", &["rgssad", "rgss2a", "rgss3a"], true, Some(games2::is_rgss), games2::open_rgss),
    f!("GameMaker", &["win", "unx", "ios", "droid"], true, Some(games2::is_gamemaker), games2::open_gamemaker),
    f!("Larian", &["pak", "lsv"], true, Some(|h| at(h, 0, b"LSPK")), games2::open_lspk),
    f!("Witcher", &["bundle"], true, Some(|h| at(h, 0, b"POTATO70")), games2::open_witcher),
    f!("Cyberpunk", &["archive"], true, Some(|h| at(h, 0, b"RDAR")), games2::open_cyberpunk),
    f!("REEngine", &["pak"], true, Some(|h| at(h, 0, b"KPKA")), games2::open_re),
    f!("Unity", &["unity3d", "bundle", "ab", "assetbundle"], true, Some(unity::is_bundle), unity::open),
    f!("UnityFS", &[], true, Some(|_| false), unity::open_raw),
    f!("UnityAssets", &["assets"], true, Some(|_| false), unity::open_assets),
    f!("UnityWebData", &["data"], true, Some(|h| at(h, 0, b"UnityWebData1.0\0")), unity::open_web),
    f!("Pak", &["pak"], true, Some(|h| at(h, 0, b"PACK")), games::open_pak),
    f!("Wad", &["wad"], true, Some(games::is_wad), games::open_wad),
    f!("Grp", &["grp"], true, Some(|h| at(h, 0, b"KenSilverman")), games::open_grp),
    f!("Vpk", &["vpk"], true, Some(|h| le32(h, 0) == 0x55aa1234), games::open_vpk),
    f!("GtaImg", &["img"], true, Some(|h| at(h, 0, b"VER2")), games::open_img),
    f!("Pck", &["pck"], true, Some(|h| at(h, 0, b"GDPC")), games::open_pck),
    f!("Bsa", &["bsa"], true, Some(|h| at(h, 0, b"BSA\0") || at(h, 0, &[0, 1, 0, 0])), games::open_bsa),
    f!("Ba2", &["ba2"], true, Some(|h| at(h, 0, b"BTDX")), games::open_ba2),
    f!("Par2", &["par2"], true, Some(par2::is_par2), par2::open),
    f!("bzip3", &["bz3", "tbz3"], true, Some(|h| at(h, 0, b"BZ3v1")), single::open_bz3),
    f!("snappy", &["sz", "tsz", "snappy"], true, Some(|h| at(h, 0, b"\xff\x06\0\0sNaPpY")), single::open_snappy),
    f!("Luks", &["luks"], false, Some(locked::is_luks), locked::open_luks),
    f!("BitLocker", &["bitlocker"], false, Some(locked::is_bitlocker), locked::open_bitlocker),
    f!("FreeArc", &["arc", "bin"], false, Some(freearc::is_freearc), freearc::open),
    f!("Sarc", &["sarc", "bars"], true, Some(games3::is_sarc), games3::open_sarc),
    f!("Narc", &["narc", "carc"], true, Some(|h| at(h, 0, b"NARC")), games3::open_narc),
    f!("Nds", &["nds", "srl", "dsi"], true, Some(games3::is_nds), games3::open_nds),
    f!("U8", &["u8"], true, Some(|h| at(h, 0, &[0x55, 0xaa, 0x38, 0x2d])), games3::open_u8),
    f!("Rarc", &["rarc"], true, Some(|h| at(h, 0, b"RARC")), games3::open_rarc),
    f!("Yaz0", &["szs", "yaz0", "szp"], true, Some(games3::is_yaz), games3::open_yaz),
    f!("Cpk", &["cpk"], true, Some(|h| at(h, 0, b"CPK ")), games3::open_cpk),
    f!("Xp3", &["xp3"], true, Some(|h| at(h, 0, b"XP3\r\n \n\x1a\x8b\x67\x01")), games3::open_xp3),
    f!("Dbpf", &["package", "dbpf", "sc4lot", "sc4desc", "sc4model"], true, Some(|h| at(h, 0, b"DBPF")), games3::open_dbpf),
    f!("TotalWar", &["pack"], true, Some(games3::is_tw), games3::open_tw),
    f!("Riot", &["wad", "client", "wad.client"], true, Some(games3::is_riot), games3::open_riot),
    f!("FromSoft", &["bnd", "anibnd", "chrbnd", "partsbnd", "msgbnd", "texbnd", "parambnd", "mapbnd", "ffxbnd", "objbnd", "bhd", "tpfbhd", "chrtpfbhd"], true, Some(games3::is_bnd), games3::open_bnd),
    f!("Dcx", &["dcx"], true, Some(|h| at(h, 0, b"DCX\0") || at(h, 0, b"DCP\0")), games3::open_dcx),
    f!("Minecraft", &["mca", "mcr"], true, None, games3::open_mca),
    f!("Psarc", &["psarc"], true, Some(|h| at(h, 0, b"PSAR")), games3::open_psarc),
    f!("Pbp", &["pbp"], true, Some(|h| at(h, 0, b"\0PBP")), games3::open_pbp),
    f!("Nsp", &["nsp", "pfs0", "nsz"], true, Some(|h| at(h, 0, b"PFS0")), games3::open_nsp),
    f!("Xci", &["xci"], false, Some(games3::is_xci), games3::open_xci),
    f!("3ds", &["3ds", "cci", "cxi", "app"], false, Some(games3::is_3ds), games3::open_3ds),
    f!("Cia", &["cia"], false, Some(games3::is_cia), games3::open_cia),
    f!("Bnk", &["bnk"], true, Some(|h| at(h, 0, b"BKHD")), games3::open_bnk),
    f!("Akpk", &["pck"], true, Some(|h| at(h, 0, b"AKPK")), games3::open_akpk),
    f!("Fsb", &["fsb"], false, Some(games3::is_fsb), games3::open_fsb),
    f!("IdTech", &["resources"], false, Some(|h| at(h, 0, b"IDCL")), games3::open_idcl),
    f!("CASC", &["info", "idx", "config"], false, Some(casc::is_casc), casc::open_casc),
    f!("SqPack", &["index", "index2", "dat0", "dat1"], false, Some(sqpack::is_sqpack), sqpack::open_sqpack),
    f!("Mix", &["mix", "dbs"], true, None, cnc::open_mix),
    f!("Big", &["big"], true, Some(cnc::is_big), cnc::open_big),
    f!("Meg", &["meg"], true, None, cnc::open_meg),
    f!("AudioIdx", &["idx"], false, Some(|h| at(h, 0, b"GABA")), cnc::open_idx),
    f!("AudioBag", &["bag"], false, None, cnc::open_bag),
    f!("IdIndex", &["index"], false, Some(|h| at(h, 0, b"\x05SER")), games3::open_idindex),
    f!("GameCube", &["gcm"], true, Some(disc2::is_gc), disc2::open_gc),
    f!("Gcz", &["gcz"], true, Some(|h| le32(h, 0) == 0xb10bc001), disc2::open_gcz),
    f!("Wbfs", &["wbfs"], false, Some(|h| at(h, 0, b"WBFS")), disc2::open_wbfs),
    f!("Rvz", &["rvz", "wia"], false, Some(|h| at(h, 0, b"RVZ\x01") || at(h, 0, b"WIA\x01")), disc2::open_wia),
    f!("Tgc", &["tgc"], false, Some(|h| at(h, 0, &[0xae, 0x0f, 0x38, 0xa2])), disc2::open_tgc),
    f!("Wux", &["wux"], true, Some(|h| at(h, 0, b"WUX0\x2e\xd0\x99\x10")), disc2::open_wux),
    f!("Xiso", &["xiso"], true, Some(|h| at(h, 0x10000, b"MICROSOFT*XBOX*MEDIA")), disc2::open_xiso),
    f!("Stfs", &["stfs", "con", "live", "pirs"], false, Some(disc2::is_stfs), disc2::open_stfs),
    f!("Daa", &["daa", "gbi"], false, Some(disc2::is_daa), disc2::open_daa),
    f!("Uif", &["uif"], false, None, disc2::open_uif),
    f!("Dax", &["dax"], true, Some(|h| at(h, 0, b"DAX\0")), disc2::open_dax),
    f!("Cif", &["cif"], false, Some(|h| at(h, 0, b"RIFF") && at(h, 8, b"imag")), disc2::open_cif),
    f!("C2d", &["c2d"], false, Some(disc2::is_c2d), disc2::open_c2d),
    f!("CdrdaoToc", &["toc"], false, None, disc2::open_toc),
    f!("BlindWrite", &["bwt", "b5t", "b6t"], false, Some(disc2::is_blind), disc2::open_blind),
    f!("DiskCopy", &["dc42", "image", "diskcopy42"], true, None, disc2::open_dc42),
    f!("ImageDisk", &["imd"], false, Some(|h| at(h, 0, b"IMD ")), disc2::open_imd),
    f!("D88", &["d88", "d77", "88d"], false, None, disc2::open_d88),
    f!("Parallels", &["hdd", "hds"], true, Some(disc2::is_parallels), disc2::open_parallels),
    f!("Qed", &["qed"], true, Some(|h| at(h, 0, b"QED\0")), disc2::open_qed),
    f!("Base64", &["b64", "base64"], true, None, small::open_base64),
    f!("lzma", &["lzma", "tlz"], true, Some(single::is_lzma), single::open_lzma),
    f!("MsLZ", &["mslz"], true, Some(|h| at(h, 0, b"SZDD\x88\xf0\x27\x33")), single::open_mslz),
    f!("Ppmd", &["pmd"], true, Some(|h| le32(h, 0) == 0x84acaf8f), single::open_ppmd),
];

/// Runs a library's decoder; a panic on damaged data becomes an error.
pub fn calm<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| data("damaged data"))
}

pub fn by_name(n: &str) -> Option<&'static Format> {
    FORMATS.iter().find(|f| f.name.eq_ignore_ascii_case(n)).or_else(|| by_ext(n))
}
pub fn by_ext(e: &str) -> Option<&'static Format> {
    let e = e.to_ascii_lowercase();
    FORMATS.iter().find(|f| f.exts.contains(&&*e))
}
fn guard(f: impl FnOnce() -> Result<Box<dyn Archive>>) -> Result<Box<dyn Archive>> {
    // A parser bug on hostile input must not take the program down.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| data("damaged archive"))
}

/// `Archive::extract` that survives a decoder bug: the rest of the run is
/// reported as damaged instead of ending the program.
pub fn extract(a: &mut dyn Archive, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| a.extract(want, sink))).unwrap_or_else(|_| data("damaged archive"))
}

/// Archives glued behind an executable stub.
fn embedded(src: &Source, h: &[u8], o: &OpenOpts) -> Option<Box<dyn Archive>> {
    if !(h.starts_with(b"MZ") || h.starts_with(b"\x7fELF")) {
        return None;
    }
    if let Ok(a) = guard(|| more::pyinstaller(src).or_else(|| more::appimage(src, h, o)).ok_or(Error::NotArchive)) {
        return Some(a);
    }
    let mut pos = 0u64;
    let lim = src.len().min(64 << 20);
    while pos < lim {
        let b = src.upto(pos, (1 << 20) + 32).ok()?;
        for i in 0..b.len().saturating_sub(32) {
            let w = &b[i..];
            let p = pos + i as u64;
            let r = match w[0] {
                b'7' if w[..6] == sevenz::SIG && w[6] == 0 => guard(|| sevenz::SevenZ::open(src.clone(), p, o)),
                b'R' if rar::is_rar(w) => guard(|| rar::RarArc::open_at(src.clone(), p, o)),
                _ => continue,
            };
            match r {
                Ok(a) => return Some(a),
                Err(Error::PasswordNeeded) => return None,
                Err(_) => {}
            }
        }
        pos += 1 << 20;
    }
    if let Ok(a) = guard(|| zip::Zip::open(src.clone(), o)) {
        if !a.entries().is_empty() && a.warnings().is_empty() {
            return Some(a);
        }
    }
    None
}

/// A disk image with one file system shows the file system itself, as 7-Zip
/// does; the layers stay visible in the properties.
struct Layered {
    a: Box<dyn Archive>,
    outer: String,
}
impl Archive for Layered {
    fn kind(&self) -> &'static str {
        self.a.kind()
    }
    fn entries(&self) -> &[Entry] {
        self.a.entries()
    }
    fn info(&self) -> Vec<(String, String)> {
        let mut v = vec![("Container".into(), self.outer.clone())];
        v.extend(self.a.info());
        v
    }
    fn warnings(&self) -> Vec<String> {
        self.a.warnings()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        self.a.stream(i)
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        self.a.extract(want, sink)
    }
    fn source(&self, i: usize) -> Option<Source> {
        self.a.source(i)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self.a.as_any()
    }
}
fn descend(mut a: Box<dyn Archive>, o: &OpenOpts) -> Box<dyn Archive> {
    let mut outer = String::new();
    for _ in 0..4 {
        if !matches!(a.kind(), "VHD" | "VHDX" | "VDI" | "VMDK" | "QCOW" | "Sparse" | "MBR" | "GPT" | "APM" | "Dmg" | "LVM" | "LP" | "AVB" | "Cue" | "Gdi" | "CloneCD" | "Mds" | "Nrg" | "Cdi" | "RawCD" | "Chd" | "Cso" | "Isz" | "Ewf") {
            break;
        }
        let Some(s) = a.inner().or((a.entries().len() == 1).then_some(0)).and_then(|i| a.source(i)) else { break };
        let Ok(h) = s.upto(0, 72 << 10) else { break };
        let Some(x) = FORMATS.iter().filter(|f| f.sig.map_or(false, |s| s(&h))).find_map(|f| guard(|| (f.open)(s.clone(), o)).ok()) else { break };
        outer = format!("{outer}{}{}", if outer.is_empty() { "" } else { " -> " }, a.kind());
        a = x;
    }
    if outer.is_empty() { a } else { Box::new(Layered { a, outer }) }
}

/// Detect the format and open. `force` limits it to one format.
pub fn open(src: Source, o: &OpenOpts, force: Option<&str>) -> Result<Box<dyn Archive>> {
    if let Some(n) = force.filter(|n| !matches!(*n, "*" | "#")) {
        let mut f = by_name(n).ok_or_else(|| Error::Msg(format!("Unknown archive type: {n}")))?;
        if f.name == "Rpf" {
            // One name for all versions.
            let h = src.upto(0, 72 << 10)?;
            f = FORMATS.iter().find(|f| f.name.starts_with("Rpf") && f.sig.is_some_and(|s| s(&h))).unwrap_or(f);
        }
        return guard(|| (f.open)(src, o));
    }
    let h = src.upto(0, 72 << 10)?;
    let ext = o.name.rsplit_once('.').map_or(String::new(), |x| x.1.to_ascii_lowercase());
    if let Some(a) = embedded(&src, &h, o) {
        return Ok(a);
    }
    let mut c: Vec<&Format> = FORMATS.iter().filter(|f| f.sig.map_or(f.exts.contains(&&*ext), |s| s(&h))).collect();
    if h.starts_with(b"conectix") || (c.is_empty() || matches!(&*ext, "pak" | "lsv")) && src.len() > 512 {
        // Formats recognised by their last sector.
        let t = src.get(src.len() - 512, 512)?;
        if t[448..].starts_with(b"AVBf\0\0\0\x01") {
            c.push(by_name("AVB").unwrap());
        }
        if unreal::is_pak(&src) {
            c.push(by_name("UnrealPak").unwrap());
        }
        if t[508..] == *b"LSPK" {
            c.push(by_name("Larian").unwrap());
        }
        if c.is_empty() && unity::is_serial(&src) {
            c.push(by_name("UnityAssets").unwrap());
        }
        if c.is_empty() && ext == "pak" {
            c.push(by_name("Larian").unwrap());
        }
        if disc::nrg_at(&t[500..]).is_some() {
            c.push(by_name("Nrg").unwrap());
        }
        for (m, n) in [(&b"koly"[..], "Dmg"), (b"conectix", "VHD")] {
            if t.starts_with(m) || h.starts_with(b"conectix") && n == "VHD" {
                c.push(by_name(n).unwrap());
            }
        }
    }
    // Encrypted from the first byte: only the name tells.
    if c.is_empty() && ext == "zpaq" {
        c.push(by_name("Zpaq").unwrap());
    }
    if c.is_empty() && ext == "img" {
        c.push(by_name("RpfImg").unwrap());
    }
    // The extension breaks ties between formats that share a signature.
    c.sort_by_key(|f| !f.exts.contains(&&*ext));
    let mut err = Error::NotArchive;
    for f in c {
        match guard(|| (f.open)(src.clone(), o)) {
            Ok(a) => return Ok(descend(a, o)),
            Err(e @ (Error::PasswordNeeded | Error::WrongPassword)) => return Err(e),
            Err(Error::NotArchive) => {}
            Err(e) => {
                if matches!(err, Error::NotArchive) {
                    err = e;
                }
            }
        }
    }
    if matches!(err, Error::NotArchive) && src.len() > 22 {
        // A zip behind foreign data is found from its end.
        if let Ok(a) = guard(|| zip::Zip::open(src.clone(), o)) {
            if a.warnings().is_empty() && !a.entries().is_empty() {
                return Ok(a);
            }
        }
    }
    Err(err)
}

/// Open a file by path, joining split volumes and giving multi-volume
/// formats access to their siblings.
pub fn open_path(p: &std::path::Path, o: &OpenOpts, force: Option<&str>) -> Result<Box<dyn Archive>> {
    open_as(p, p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned()), o, force)
}
/// Opens a file as if it were called `name`.
pub(crate) fn open_as(p: &std::path::Path, name: String, o: &OpenOpts, force: Option<&str>) -> Result<Box<dyn Archive>> {
    let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let mut o = o.clone();
    o.name = name.clone();
    o.dir = Some(dir.clone());
    let d2 = dir.clone();
    o.volumes = std::sync::Arc::new(move |n| {
        // Volume names come from the archive; only siblings are allowed.
        let n = n.rsplit(['/', '\\']).next()?;
        if n.contains([':', '\0']) || n.is_empty() || n.starts_with('.') {
            return None;
        }
        FileSource::open(&d2.join(n)).ok()
    });
    let mut src = FileSource::open(p)?;
    if let Some(stem) = name.strip_suffix(".001") {
        let mut v = vec![src.clone()];
        let mut i = 2;
        while let Ok(s) = FileSource::open(&dir.join(format!("{stem}.{i:03}"))) {
            v.push(s);
            i += 1;
        }
        if v.len() > 1 {
            src = Concat::new(v);
        }
        o.name = stem.to_string();
    } else if let Some(stem) = name.strip_suffix("aa").filter(|s| dir.join(format!("{s}ab")).is_file()) {
        // Pieces from the Unix `split` command: xaa, xab ... xzz
        let mut v = vec![src.clone()];
        for n in 1..26 * 26u32 {
            let c = |k: u32| (b'a' + k as u8) as char;
            let Ok(s) = FileSource::open(&dir.join(format!("{stem}{}{}", c(n / 26), c(n % 26)))) else { break };
            v.push(s);
        }
        src = Concat::new(v);
        o.name = stem.trim_end_matches(['.', '_', '-']).to_string();
    } else if name.to_ascii_lowercase().ends_with(".zip") || name.to_ascii_lowercase().ends_with(".z01") {
        // .z01, .z02 ... with the last part named .zip
        let stem = &name[..name.len() - 4];
        let mut v = Vec::new();
        let mut i = 1;
        while let Ok(s) = FileSource::open(&dir.join(format!("{stem}.z{i:02}"))) {
            v.push(s);
            i += 1;
        }
        if !v.is_empty() {
            v.push(FileSource::open(&dir.join(format!("{stem}.zip")))?);
            src = Concat::new(v);
        }
    }
    open(src, &o, force)
}

pub fn is_single(kind: &str) -> bool {
    write::SINGLE.contains(&kind)
}
/// Whether new archives of this kind can be made.
pub fn can_create(f: &Format) -> bool {
    f.write && !write::CHANGED.contains(&f.name)
}
/// Of those written by the same code as games: does the case of names count?
pub fn is_cased(kind: &str) -> bool {
    write::CASED.contains(&kind)
}
/// Formats written by the code for games.
pub fn is_game(kind: &str) -> bool {
    write::KINDS.contains(&kind)
}
pub fn create(kind: &str, items: Vec<NewItem>, old: Option<&dyn Archive>, o: &WriteOpts, w: &mut dyn WriteSeek, p: &mut dyn Progress) -> Result<()> {
    match kind {
        "7z" => sevenz_w::create(items, old, o, w, p),
        "zip" => zip::create(items, old, o, w, p),
        "tar" => tar::create(items, old, o, w, p),
        "Par2" => par2::create(items, old, o, w, p),
        "wim" => wim::create(items, old, o, w, p),
        "gzip" | "bzip2" | "xz" | "lzma" | "zstd" | "brotli" | "lz4" | "lz5" | "lizard" | "lzip" | "bzip3" | "snappy" => single::write(kind, items, old, o, w, p),
        _ if is_game(kind) => write::create(kind, items, old, o, w, p),
        _ => unsup(format!("creating {kind} archives")),
    }
}

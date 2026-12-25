//! Post-decode filters, applied per file by the output sink (`0x4051a2` →
//! `0x404dce` in UnUHARC 0.6b) *after* decompression and *before* the CRC
//! check and the write to disk.
//!
//! Per-file setup (`0x405589..0x405675`):
//!
//! * exe filter on  iff flags2 bit0 and size >= 1024 (`[0x433dd8] = size`);
//! * media filter on iff flags2 bit1 and size >= 1024 (`[0x433db0]`);
//! * fax transpose iff flags2 bit7 and size == 513216; it switches both of
//!   the above off.
//!
//! For every chunk the exe filter runs first; once it recognises the file
//! (MZ/ELF/FBOV at offset 0) it turns the media filter off, so at most one of
//! them changes a file.
//!
//! * [`exe`] – `0x40481e`, E8/E9 + MZ relocation table
//! * [`wav`] – `0x404665`, BMP-24 / VOC / WAV-PCM delta
//! * [`fax`] – `0x405054`, 1728x2376 bit-plane transpose

pub mod exe;
pub mod fax;
pub mod wav;

/// Undo the compressor-side preprocessing of one complete file, for a
/// non-PPM archive.  Use [`unfilter_for_method`] when the method is known:
/// PPM archives (methods 0x18..=0x27) use a variant of the exe filter.
pub fn unfilter(flags2: u8, data: Vec<u8>) -> Vec<u8> {
    unfilter_ex(flags2, false, data)
}

/// Like [`unfilter`], taking the archive method byte (header byte 6) into
/// account (`0x433e36 = (0x42251f[method] == 4)`, i.e. PPM).
pub fn unfilter_for_method(flags2: u8, method: u8, data: Vec<u8>) -> Vec<u8> {
    unfilter_ex(flags2, (0x18..=0x27).contains(&method), data)
}

/// Whether [`unfilter_for_method`] could change `data` at all.
///
/// Each filter leaves a file untouched unless it carries one of its
/// signatures at offset 0 (MZ/ZM/MQ, ELF or FBOV for the exe filter;
/// BM, RIFF or "Creative Voice File" for the media filter) or is the fax
/// image size, so most files can skip filtering (and the copy it needs).
/// May return `true` for files that turn out unchanged, never `false` for a
/// file that would change.
pub fn may_change(flags2: u8, _method: u8, data: &[u8]) -> bool {
    let size = data.len();
    if flags2 & 0x80 != 0 && size == fax::IMAGE_BYTES {
        return true;
    }
    if size < 1024 {
        return false;
    }
    let exe = flags2 & 0x01 != 0
        && (data.starts_with(b"MZ")
            || data.starts_with(b"ZM")
            || data.starts_with(b"MQ")
            || data.starts_with(b"\x7fELF")
            || data.starts_with(b"FBOV"));
    let media = flags2 & 0x02 != 0 && (data.starts_with(b"BM") || data.starts_with(b"RIFF") || data.starts_with(b"Creative Voice File"));
    exe || media
}

fn unfilter_ex(flags2: u8, ppm: bool, data: Vec<u8>) -> Vec<u8> {
    let size = data.len();
    if flags2 & 0x80 != 0 && size == fax::IMAGE_BYTES {
        return fax::unfilter(data);
    }
    if size < 1024 {
        return data;
    }
    let mut data = data;
    let mut media = flags2 & 0x02 != 0;
    if flags2 & 0x01 != 0 {
        let r = exe::unfilter(data, ppm);
        data = r.data;
        if r.detected {
            media = false;
        }
    }
    if media {
        data = wav::unfilter(data);
    }
    data
}

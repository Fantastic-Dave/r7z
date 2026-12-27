//! Time, memory and text helpers.

/// 100 ns ticks since 1601 (Windows FILETIME); the unit used everywhere.
pub type FileTime = u64;
pub const UNIX_EPOCH: u64 = 116_444_736_000_000_000;

pub fn from_unix(sec: i64, nanos: u32) -> FileTime {
    (UNIX_EPOCH as i64).saturating_add(sec.saturating_mul(10_000_000)).saturating_add(nanos as i64 / 100).max(0) as u64
}
pub fn to_unix(t: FileTime) -> (i64, u32) {
    let d = t as i64 - UNIX_EPOCH as i64;
    (d.div_euclid(10_000_000), d.rem_euclid(10_000_000) as u32 * 100)
}
pub fn from_system(t: std::time::SystemTime) -> FileTime {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => from_unix(d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => UNIX_EPOCH.saturating_sub(e.duration().as_nanos() as u64 / 100),
    }
}
pub fn to_system(t: FileTime) -> std::time::SystemTime {
    let (s, n) = to_unix(t);
    if s >= 0 {
        std::time::UNIX_EPOCH + std::time::Duration::new(s as u64, n)
    } else {
        std::time::UNIX_EPOCH - std::time::Duration::from_secs((-s) as u64) + std::time::Duration::from_nanos(n as u64)
    }
}
pub fn now() -> FileTime {
    from_system(std::time::SystemTime::now())
}

/// Days since 1970 to (y, m, d); Howard Hinnant's algorithm.
pub fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}
pub fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
/// Seconds since 1970 for a calendar time, no zone applied.
pub fn unix_from_civil(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
    days(y, mo.clamp(1, 12), d.clamp(1, 31)) * 86400 + h as i64 * 3600 + mi as i64 * 60 + s as i64
}

/// Offset of local time from UTC, in seconds, at a given UTC or local time.
#[cfg(unix)]
pub fn local_offset(unix: i64, input_is_local: bool) -> i64 {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if input_is_local {
            // Two rounds settle the offset around daylight saving changes.
            let mut off = 0;
            for _ in 0..2 {
                let t = (unix - off) as libc::time_t;
                libc::localtime_r(&t, &mut tm);
                off = tm.tm_gmtoff as i64;
            }
            off
        } else {
            let t = unix as libc::time_t;
            libc::localtime_r(&t, &mut tm);
            tm.tm_gmtoff as i64
        }
    }
}
#[cfg(windows)]
pub fn local_offset(unix: i64, input_is_local: bool) -> i64 {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::SystemInformation::*;
    // Same rule as Explorer and 7-Zip: the current bias applies to all dates.
    let _ = (unix, input_is_local);
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetSystemTime(&mut st);
        let mut u: FILETIME = std::mem::zeroed();
        GetSystemTimeAsFileTime(&mut u);
        let mut l: FILETIME = std::mem::zeroed();
        FileTimeToLocalFileTime(&u, &mut l);
        let g = |f: FILETIME| (f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64;
        ((g(l) - g(u)) as f64 / 1e7).round() as i64
    }
}

pub fn from_dos(v: u32) -> FileTime {
    if v == 0 {
        return 0;
    }
    let (d, t) = (v >> 16, v & 0xffff);
    let s = unix_from_civil((d >> 9) as i64 + 1980, d >> 5 & 15, d & 31, t >> 11, t >> 5 & 63, (t & 31) * 2);
    from_unix(s - local_offset(s, true), 0)
}
/// Rounds up to the next even second, as 7-Zip does.
pub fn to_dos(t: FileTime) -> u32 {
    let (mut s, n) = to_unix(t);
    if n > 0 {
        s += 1;
    }
    s += s & 1;
    s += local_offset(s, false);
    let (y, m, d) = civil(s.div_euclid(86400));
    let r = s.rem_euclid(86400) as u32;
    if y < 1980 {
        return 0x21 << 16;
    }
    if y > 2107 {
        return 0xff9fbf7d;
    }
    ((y - 1980) as u32) << 25 | m << 21 | d << 16 | (r / 3600) << 11 | (r / 60 % 60) << 5 | r % 60 / 2
}
/// `2024-05-06 07:08:09` in local time.
pub fn fmt_time(t: FileTime) -> String {
    let (s, _) = to_unix(t);
    let s = s + local_offset(s, false);
    let (y, m, d) = civil(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", r / 3600, r / 60 % 60, r % 60)
}
pub fn fmt_time_full(t: FileTime) -> String {
    let (_, n) = to_unix(t);
    if n == 0 {
        fmt_time(t)
    } else {
        format!("{}.{:07}", fmt_time(t), n / 100)
    }
}

#[cfg(unix)]
pub fn physical_memory() -> u64 {
    unsafe {
        let p = libc::sysconf(libc::_SC_PHYS_PAGES);
        let s = libc::sysconf(libc::_SC_PAGESIZE);
        if p > 0 && s > 0 {
            p as u64 * s as u64
        } else {
            4 << 30
        }
    }
}
#[cfg(windows)]
pub fn physical_memory() -> u64 {
    use windows_sys::Win32::System::SystemInformation::*;
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            m.ullTotalPhys
        } else {
            4 << 30
        }
    }
}
/// Text from an archive made safe to print: control characters could drive the
/// terminal, and direction overrides can disguise an extension.
pub fn printable(s: &str) -> std::borrow::Cow<'_, str> {
    let odd = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    if s.chars().any(odd) { s.chars().map(|c| if odd(c) { '\u{fffd}' } else { c }).collect::<String>().into() } else { s.into() }
}
/// Checksum comparison for headers. Fuzzing builds (`--cfg r7z_fuzz`) accept
/// anything, so that damage gets past the checksum into the parsers.
#[inline]
pub fn same(a: u32, b: u32) -> bool {
    cfg!(r7z_fuzz) || a == b
}
pub fn adler32(b: &[u8]) -> u32 {
    let (mut a, mut c) = (1u32, 0u32);
    for p in b.chunks(5552) {
        for &x in p {
            a += x as u32;
            c += a;
        }
        a %= 65521;
        c %= 65521;
    }
    c << 16 | a
}
/// Refuse allocations sized by an archive that this computer cannot hold; a
/// failed allocation would end the program.
pub fn check_mem(n: u64) -> crate::error::Result<()> {
    let have = physical_memory();
    if n > have / 4 * 3 {
        return crate::error::msg(format!("This archive needs {} MB of memory; the computer has {} MB", n >> 20, have >> 20));
    }
    Ok(())
}
pub fn cpus() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

const CP437_HI: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
pub fn cp437(b: &[u8]) -> String {
    static T: std::sync::OnceLock<Vec<char>> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| CP437_HI.chars().collect());
    b.iter().map(|&c| if c < 128 { c as char } else { t[c as usize - 128] }).collect()
}
/// UTF-8 if it is valid, else the DOS code page.
pub fn text(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.into(),
        Err(_) => oem(b),
    }
}
/// Names from old DOS and Windows tools use the code page of the system.
#[cfg(windows)]
fn oem(b: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};
    let Ok(n) = i32::try_from(b.len()) else { return cp437(b) };
    // Every code page yields at most one UTF-16 unit per byte.
    let mut w = vec![0u16; b.len()];
    // SAFETY: both buffers are `n` elements long, as stated.
    let k = unsafe { MultiByteToWideChar(CP_OEMCP, 0, b.as_ptr(), n, w.as_mut_ptr(), n) };
    if k <= 0 { cp437(b) } else { String::from_utf16_lossy(&w[..k as usize]) }
}
#[cfg(not(windows))]
fn oem(b: &[u8]) -> String {
    cp437(b)
}
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Hint that `s[i]` is needed soon. Out-of-range indices are ignored.
#[inline(always)]
pub fn prefetch<T>(s: &[T], i: usize) {
    #[cfg(target_arch = "x86_64")]
    if let Some(p) = s.get(i) {
        // SAFETY: SSE is part of x86-64 and a prefetch never faults.
        unsafe { std::arch::x86_64::_mm_prefetch::<{ std::arch::x86_64::_MM_HINT_T0 }>(p as *const T as *const i8) }
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = (s, i);
}

/// Gives every file of an archive a name of its own: `a.txt`, `a~2.txt` ...
/// Case makes no difference. A million files of one name are no trouble.
#[derive(Default)]
pub struct Unique(std::collections::HashMap<u64, u32>);
impl Unique {
    pub fn name(&mut self, name: &str) -> String {
        let key = |n: &str| xxhash_rust::xxh3::xxh3_64(n.to_lowercase().as_bytes());
        let first = key(name);
        let Some(&k) = self.0.get(&first) else {
            self.0.insert(first, 2);
            return name.into();
        };
        for k in k.. {
            let n = match name.rsplit_once('.').filter(|x| !x.1.contains('/')) {
                Some((a, b)) => format!("{a}~{k}.{b}"),
                None => format!("{name}~{k}"),
            };
            if let std::collections::hash_map::Entry::Vacant(e) = self.0.entry(key(&n)) {
                e.insert(2);
                self.0.insert(first, k + 1);
                return n;
            }
        }
        name.into()
    }
}

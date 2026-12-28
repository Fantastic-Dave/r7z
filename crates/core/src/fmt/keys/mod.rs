//! Keys of game archives. None are stored here: they are recognised by
//! fingerprint in the game's own program (or a key file made from it), which
//! is looked for around the archive.
//!
//! The fingerprints are those of Swage and librdr3 (Dylan Ascencio, MIT), via
//! rage-cli (Unlicense). `ng.dat` holds GTA V's cipher tables, themselves
//! encrypted with a key only the game's program has (rpf-archive, Unlicense,
//! after CodeWalker).
use crate::arc::OpenOpts;
use crate::codec::deflate::Inflate;
use crate::error::*;
use crate::io::*;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use aes::Aes256;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

mod rdr2_ids;

pub type Id = [u8; 16];
const MUL: u32 = 0x9e37_79b1;

/// Length, rolling hash and CRC-64 of a secret.
pub fn print(b: &[u8]) -> Id {
    let h = b.iter().fold(0u32, |h, x| h.wrapping_add(*x as u32).wrapping_mul(MUL));
    let mut c = !0u64;
    for x in b {
        c ^= *x as u64;
        for _ in 0..8 {
            c = c >> 1 ^ 0xc96c_5795_d787_0f42 & 0u64.wrapping_sub(c & 1);
        }
    }
    let mut id = [0; 16];
    id[..4].copy_from_slice(&(b.len() as u32).to_le_bytes());
    id[4..8].copy_from_slice(&h.to_le_bytes());
    id[8..].copy_from_slice(&(!c).to_le_bytes());
    id
}
pub fn id(s: &str) -> Id {
    const A: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~";
    let mut o = [0; 16];
    for (c, o) in s.as_bytes().chunks(5).zip(o.chunks_mut(4)) {
        let n = c.iter().fold(0u32, |n, c| n.wrapping_mul(85).wrapping_add(A.iter().position(|a| a == c).unwrap_or(0) as u32));
        o.copy_from_slice(&n.to_be_bytes());
    }
    o
}
/// AES keys of the older games and of GTA V: IV, Midnight Club, Max Payne 3,
/// Red Dead Redemption, V (PC), V (PS3), V (360), launcher.
const RAGE: [&str; 8] = [
    "AOHXWtl`i|@X1feM%MjV",
    "AOHXW606r+x;@QZ+A|cr",
    "AOHXWm;adx2E-Xdw{0pB",
    "AOHXWQNAqEHkQ0^;=)oc",
    GTA5,
    "AOHXW_ffoV0?kI{q=88_",
    "AOHXW4B1`n4eiV>==o;n",
    "AOHXWRw-qk@gxZ~7^V<L",
];
const GTA5: &str = "AOHXWBq$eTk1<dNnZje@";
const GTA5_SHA: [u8; 20] = [0xa0, 0x79, 0x61, 0x28, 0xa7, 0x75, 0x72, 0x0a, 0xc2, 0x04, 0xd9, 0x81, 0x9f, 0x68, 0xc1, 0x72, 0xe3, 0x95, 0x2c, 0x6d];

/// The wanted secrets that are anywhere in `d`.
pub fn scan(d: &[u8], ids: &[Id]) -> HashMap<Id, Vec<u8>> {
    let mut by: HashMap<usize, HashMap<u32, Vec<Id>>> = HashMap::new();
    for i in ids {
        by.entry(le32(i, 0) as usize).or_default().entry(le32(i, 4)).or_default().push(*i);
    }
    let one = |n: usize, want: &HashMap<u32, Vec<Id>>| {
        let mut out = vec![];
        if n == 0 || n > d.len() {
            return out;
        }
        // A bit per possible value of the top bits keeps the map out of the loop.
        let mut maybe = vec![0u64; 1 << 10];
        for h in want.keys() {
            maybe[(h >> 22) as usize] |= 1 << (h >> 16 & 63);
        }
        let mut left: HashSet<Id> = want.values().flatten().copied().collect();
        let f = MUL.wrapping_pow(n as u32);
        let mut h = d[..n].iter().fold(0u32, |h, b| h.wrapping_add(*b as u32).wrapping_mul(MUL));
        for at in 0..=d.len() - n {
            if maybe[(h >> 22) as usize] >> (h >> 16 & 63) & 1 != 0 {
                if let Some(c) = want.get(&h).filter(|c| c.iter().any(|i| left.contains(i))) {
                    let i = print(&d[at..at + n]);
                    if c.contains(&i) && left.remove(&i) {
                        out.push((i, d[at..at + n].to_vec()));
                        if left.is_empty() {
                            break;
                        }
                    }
                }
            }
            if at + n < d.len() {
                h = h.wrapping_sub((d[at] as u32).wrapping_mul(f)).wrapping_add(d[at + n] as u32).wrapping_mul(MUL);
            }
        }
        out
    };
    let g: Vec<_> = by.iter().collect();
    let mut out = HashMap::new();
    for part in g.chunks(crate::util::cpus().clamp(1, 8)) {
        std::thread::scope(|s| {
            let j: Vec<_> = part.iter().map(|(n, w)| s.spawn(|| one(**n, w))).collect();
            for j in j {
                out.extend(j.join().unwrap_or_default());
            }
        });
    }
    out
}

// ------------------------------------------------------------ where to look

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Game {
    Rage,
    Rdr2,
    Gta6,
}
impl Game {
    fn programs(self) -> &'static [&'static str] {
        match self {
            Game::Rage => &["GTA5.exe", "GTA5_Enhanced.exe", "GTAIV.exe", "EFLC.exe", "MaxPayne3.exe", "RDR.exe"],
            Game::Rdr2 => &["RDR2.exe"],
            Game::Gta6 => &["game_scarlett_master.exe", "eboot.bin"],
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Game::Rage => "This archive is encrypted. Its key is in the game's own program, which was not found near the archive.\nEnter the path of the game's program (GTA5.exe, GTAIV.exe, RDR.exe ...) or of its folder instead of a password.",
            Game::Rdr2 => "This archive is encrypted. Most of Red Dead Redemption 2's keys exist only while the game runs, so a key file made by another tool (such as rage-cli or Swage) is needed.\nEnter the path of the key file, or of RDR2.exe, instead of a password.",
            Game::Gta6 => "This archive is encrypted. Its keys are in the game's own program, which was not found near the archive.\nEnter the path of game_scarlett_master.exe (Xbox) or the decrypted eboot.bin (PS5) instead of a password.",
        }
    }
}
/// Shown beside the next password prompt; programs take it when they ask.
pub static HINT: Mutex<Option<String>> = Mutex::new(None);

/// r7z's own folder of settings: `keys` and `names` in it are looked at.
pub fn home() -> Option<PathBuf> {
    if cfg!(r7z_fuzz) {
        return None;
    }
    if let Some(d) = std::env::var_os("R7Z_HOME") {
        return Some(d.into());
    }
    let b = if cfg!(windows) { std::env::var_os("APPDATA").map(PathBuf::from) } else { std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config"))) };
    Some(b?.join("r7z"))
}
/// Folders that may hold `sub` (names, keys): beside the program and in the settings.
pub fn dirs(sub: &str) -> Vec<PathBuf> {
    if cfg!(r7z_fuzz) {
        return vec![];
    }
    // The program may have been called through a link. In a Mac's app bundle
    // its files are not beside it.
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).ok().and_then(|p| Some(p.parent()?.to_path_buf()));
    let exe = exe.into_iter().flat_map(|d| [d.join(sub), d.join("../Resources").join(sub)]);
    exe.chain(home().map(|h| h.join(sub))).filter(|d| d.is_dir()).collect()
}
fn remembered() -> Vec<PathBuf> {
    home().and_then(|h| std::fs::read_to_string(h.join("games.txt")).ok()).map_or(vec![], |t| t.lines().take(100).filter(|l| !l.is_empty()).map(PathBuf::from).collect())
}
/// Keeps where a key was found, so archives moved elsewhere still open.
pub fn remember(p: &Path) {
    let Some(h) = home() else { return };
    let Ok(p) = std::path::absolute(p) else { return };
    let mut v = remembered();
    if v.contains(&p) {
        return;
    }
    v.push(p);
    let t: String = v.iter().filter(|p| p.is_file()).map(|p| format!("{}\n", p.display())).collect();
    let _ = std::fs::create_dir_all(&h).and_then(|_| std::fs::write(h.join("games.txt"), t));
}
fn inside(d: &Path, g: Game) -> Vec<PathBuf> {
    g.programs().iter().map(|n| d.join(n)).filter(|p| p.is_file()).collect()
}
/// Files a person pointed at: the file itself, or what a folder has.
fn pointed(p: &Path, g: Game) -> Vec<PathBuf> {
    if p.is_file() {
        return vec![p.into()];
    }
    let mut v = inside(p, g);
    if v.is_empty() {
        let small = |p: &PathBuf| p.is_file() && p.metadata().is_ok_and(|m| m.len() < 64 << 20);
        v = std::fs::read_dir(p).map_or(vec![], |d| d.flatten().map(|e| e.path()).filter(small).take(50).collect());
    }
    v
}
/// Everything to try without asking, nearest first.
fn places(o: &OpenOpts, g: Game) -> Vec<PathBuf> {
    if cfg!(r7z_fuzz) {
        return vec![];
    }
    let mut v = std::env::var_os("R7Z_KEYS").map_or(vec![], |p| pointed(Path::new(&p), g));
    if let Some(d) = o.dir.as_ref().and_then(|d| std::path::absolute(d).ok()) {
        for d in d.ancestors().take(12) {
            v.extend(inside(d, g));
        }
    }
    for d in dirs("keys") {
        v.extend(pointed(&d, g));
    }
    let named = |p: &PathBuf| p.file_name().is_some_and(|n| Game::Rage.programs().iter().chain(Game::Rdr2.programs()).chain(Game::Gta6.programs()).any(|x| n.eq_ignore_ascii_case(x)));
    v.extend(remembered().into_iter().filter(|p| p.is_file() && (!named(p) || g.programs().iter().any(|x| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(x))))));
    let mut seen = HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}
/// Runs `f` on each place a key may be until it says the key is right; asks
/// for a place when none is.
pub fn find<T>(o: &OpenOpts, g: Game, mut f: impl FnMut(&Path) -> Option<T>) -> Result<T> {
    for p in places(o, g) {
        if let Some(t) = f(&p) {
            remember(&p);
            return Ok(t);
        }
    }
    *HINT.lock().unwrap_or_else(|e| e.into_inner()) = Some(g.hint().into());
    let given = (o.password)();
    *HINT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let Some(p) = given else { return msg(g.hint().replace(" instead of a password", " as the password (-p)")) };
    let p = PathBuf::from(p.trim().trim_matches('"'));
    let v = pointed(&p, g);
    for p in &v {
        if let Some(t) = f(p) {
            remember(p);
            return Ok(t);
        }
    }
    msg(if v.is_empty() { format!("{} was not found", p.display()) } else { format!("{} has no key that opens this archive", p.display()) })
}

pub type Secrets = HashMap<Id, Vec<u8>>;
type Seen = HashMap<(PathBuf, Game), (u64, Option<std::time::SystemTime>, Arc<Secrets>)>;
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
/// The known secrets in a file; remembered while the program runs.
pub fn secrets(p: &Path, g: Game) -> Arc<Secrets> {
    let k = (p.to_path_buf(), g);
    let Ok(m) = p.metadata() else { return Default::default() };
    let now = (m.len(), m.modified().ok());
    let mut c = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = c.as_ref().and_then(|c| c.get(&k)).filter(|x| (x.0, x.1) == now) {
        return x.2.clone();
    }
    let s = if m.len() > 2 << 30 || crate::util::check_mem(m.len()).is_err() { Secrets::new() } else { std::fs::read(p).map_or(Secrets::new(), |d| look(&d, g)) };
    let s = Arc::new(s);
    c.get_or_insert_default().insert(k, (now.0, now.1, s.clone()));
    s
}
fn look(d: &[u8], g: Game) -> Secrets {
    if g == Game::Rdr2 {
        let ids: Vec<Id> = rdr2_ids::KEY_IDS.iter().chain(&rdr2_ids::CONTEXT_IDS).chain([&rdr2_ids::IV_ID]).map(|s| id(s)).collect();
        return scan(d, &ids);
    }
    if d.len() == 32 {
        // A key on its own, whatever game it is of.
        return HashMap::from([(print(d), d.to_vec())]);
    }
    let mut s = scan(d, &RAGE.map(id));
    if !s.contains_key(&id(GTA5)) && s.is_empty() {
        // The same key by its published SHA-1.
        if let Some(k) = d.chunks_exact(8).enumerate().filter_map(|(i, _)| d.get(i * 8..i * 8 + 32)).filter(|k| k.iter().filter(|b| **b == 0).count() < 6).find(|k| Sha1::digest(k)[..] == GTA5_SHA) {
            s.insert(id(GTA5), k.to_vec());
        }
    }
    s
}

// ------------------------------------------------------------------ ciphers

/// A cipher over single blocks. Trailing bytes that fill no block are plain.
pub trait Ecb: Send + Sync {
    fn block(&self, b: &mut [u8; 16]);
    fn all(&self, d: &mut [u8]) {
        for b in d.as_chunks_mut::<16>().0 {
            self.block(b);
        }
    }
    /// The other way. Only AES can do it.
    fn lock(&self, _d: &mut [u8]) -> Result<()> {
        Err(Error::Unsupported("writing with this encryption".into()))
    }
}
/// AES-256, repeated (16 times in games before GTA V).
pub struct Aes {
    c: Aes256,
    times: u32,
}
impl Aes {
    pub fn new(k: &[u8], times: u32) -> Result<Self> {
        Ok(Aes { c: Aes256::new_from_slice(k).map_err(|_| Error::Msg("the key is not 256 bits".into()))?, times })
    }
}
impl Ecb for Aes {
    fn lock(&self, d: &mut [u8]) -> Result<()> {
        use aes::cipher::BlockEncrypt;
        for b in d.as_chunks_mut::<16>().0 {
            for _ in 0..self.times {
                self.c.encrypt_block(GenericArray::from_mut_slice(b));
            }
        }
        Ok(())
    }
    fn block(&self, b: &mut [u8; 16]) {
        for _ in 0..self.times {
            self.c.decrypt_block(GenericArray::from_mut_slice(b));
        }
    }
    fn all(&self, d: &mut [u8]) {
        let (b, _) = d.as_chunks_mut::<16>();
        for part in b.chunks_mut(256) {
            // Many blocks at once is several times faster.
            let mut g: Vec<_> = part.iter().map(|b| GenericArray::from(*b)).collect();
            for _ in 0..self.times {
                self.c.decrypt_blocks(&mut g);
            }
            for (b, g) in part.iter_mut().zip(g) {
                *b = g.into();
            }
        }
    }
}
/// The AES keys found in `s`.
pub fn rage(s: &Secrets) -> Vec<&[u8]> {
    s.values().filter(|v| v.len() == 32).map(|v| &v[..]).collect()
}

/// Decrypts a source as it is read.
pub struct Plain {
    pub src: Source,
    pub key: Arc<dyn Ecb>,
}
impl ReadAt for Plain {
    fn read_at(&self, off: u64, b: &mut [u8]) -> std::io::Result<usize> {
        if off >= self.src.len() || b.is_empty() {
            return Ok(0);
        }
        let from = off & !15;
        let n = ((off - from) as usize + b.len().min(1 << 16) + 15 & !15) as u64;
        let mut d = self.src.get(from, n.min(self.src.len() - from) as usize)?;
        self.key.all(&mut d);
        let d = &d[(off - from) as usize..];
        let n = d.len().min(b.len());
        b[..n].copy_from_slice(&d[..n]);
        Ok(n)
    }
    fn len(&self) -> u64 {
        self.src.len()
    }
}

pub fn unmask(d: &[u8], aes: &[u8]) -> Result<Vec<u8>> {
    let mut d = d.to_vec();
    let mut r = DotNet::new(joaat(aes) as i32);
    for _ in 0..4 {
        for b in &mut d {
            *b = b.wrapping_sub(r.byte());
        }
    }
    Aes::new(aes, 1)?.all(&mut d);
    Ok(d)
}
/// GTA V's own table cipher ("NG"): 101 keys, 17 rounds.
pub struct Ng {
    keys: Vec<[u32; 68]>,
    t: Vec<[[u32; 256]; 16]>,
}
pub struct NgKey(pub Arc<Ng>, pub usize);
impl Ng {
    /// Unlocks the tables with the key from the game's program.
    pub fn new(aes: &[u8]) -> Result<Arc<Self>> {
        static ONCE: std::sync::OnceLock<Arc<Ng>> = std::sync::OnceLock::new();
        if let Some(n) = ONCE.get() {
            return Ok(n.clone());
        }
        let d = unmask(include_bytes!("ng.dat"), aes)?;
        let mut o = vec![];
        Inflate::new(ByteIn::new(Box::new(std::io::Cursor::new(d))), false).take(1 << 20).read_to_end(&mut o).ok();
        let n = Arc::new(Self::parse(&o).ok_or(Error::WrongPassword)?);
        Ok(ONCE.get_or_init(|| n).clone())
    }
    /// The keys, then the tables.
    pub fn parse(o: &[u8]) -> Option<Self> {
        const K: usize = 101 * 272;
        if o.len() < K + 17 * 16384 {
            return None;
        }
        let keys = o[..K].chunks(272).map(|k| std::array::from_fn(|i| le32(k, i * 4))).collect();
        let mut t = vec![[[0; 256]; 16]; 17];
        for (i, v) in o[K..K + 17 * 16384].chunks(4).enumerate() {
            t[i >> 12][i >> 8 & 15][i & 255] = le32(v, 0);
        }
        Some(Ng { keys, t })
    }
    pub fn index(name: &str, len: u32) -> usize {
        (joaat(name.to_lowercase().as_bytes()).wrapping_add(len).wrapping_add(61) % 101) as usize
    }
}
impl Ecb for NgKey {
    fn block(&self, b: &mut [u8; 16]) {
        let k = &self.0.keys[self.1];
        for (r, t) in self.0.t.iter().enumerate() {
            // The middle rounds pick their bytes along diagonals.
            let turn = if (2..16).contains(&r) { 1 } else { 0 };
            let x: [u32; 4] = std::array::from_fn(|w| {
                (0..4).fold(k[r * 4 + w], |x, i| {
                    let j = if turn == 0 { w * 4 + i } else { MIX[w][i] };
                    x ^ t[j][b[j] as usize]
                })
            });
            for (o, x) in b.chunks_mut(4).zip(x) {
                o.copy_from_slice(&x.to_le_bytes());
            }
        }
    }
}
const MIX: [[usize; 4]; 4] = [[0, 7, 10, 13], [1, 4, 11, 14], [2, 5, 8, 15], [3, 6, 9, 12]];

/// The one-at-a-time hash these games name everything by.
pub fn joaat(b: &[u8]) -> u32 {
    let mut h = 0u32;
    for b in b {
        h = h.wrapping_add(*b as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}
/// .NET's seeded random numbers, which mask `ng.dat`.
struct DotNet {
    s: [i32; 56],
    a: usize,
    b: usize,
}
impl DotNet {
    fn new(seed: i32) -> Self {
        let mut s = [0i32; 56];
        let mut j = 161_803_398i32.wrapping_sub(seed.checked_abs().unwrap_or(i32::MAX));
        s[55] = j;
        let mut k = 1i32;
        for i in 1..55 {
            let i = 21 * i % 55;
            s[i] = k;
            k = j.wrapping_sub(k);
            if k < 0 {
                k = k.wrapping_add(i32::MAX);
            }
            j = s[i];
        }
        for _ in 1..5 {
            for i in 1..56 {
                s[i] = s[i].wrapping_sub(s[1 + (i + 30) % 55]);
                if s[i] < 0 {
                    s[i] = s[i].wrapping_add(i32::MAX);
                }
            }
        }
        DotNet { s, a: 0, b: 21 }
    }
    fn byte(&mut self) -> u8 {
        let step = |x: usize| if x + 1 >= 56 { 1 } else { x + 1 };
        (self.a, self.b) = (step(self.a), step(self.b));
        let mut r = self.s[self.a].wrapping_sub(self.s[self.b]);
        if r == i32::MAX {
            r -= 1;
        }
        if r < 0 {
            r = r.wrapping_add(i32::MAX);
        }
        self.s[self.a] = r;
        (r % 256) as u8
    }
}

/// Red Dead Redemption 2's cipher (TFIT2): 17 rounds of bit masks and tables.
/// Follows librdr3 by Dylan Ascencio (MIT) and rage-cli (Unlicense).
pub struct Tfit {
    keys: HashMap<u8, Vec<u64>>,
    init: Vec<u64>,
    rounds: Vec<(Vec<u64>, Vec<(Vec<u64>, usize)>)>,
    masks: Vec<u64>,
    end: Vec<u8>,
    xor: Vec<u8>,
    iv: [u8; 16],
}
fn words(b: &[u8]) -> Vec<u64> {
    b.chunks_exact(8).map(|b| le64(b, 0)).collect()
}
impl Tfit {
    pub fn new(s: &Secrets) -> Option<Self> {
        let mut keys = HashMap::new();
        for (i, k) in rdr2_ids::KEY_IDS.iter().enumerate() {
            if let Some(k) = s.get(&id(k)) {
                let tag = match i {
                    163 => 0xc0,
                    164 => 0xc5,
                    165 => 0xc6,
                    i => i as u8,
                };
                keys.insert(tag, words(k));
            }
        }
        let mut c = rdr2_ids::CONTEXT_IDS.iter();
        let mut next = || s.get(&id(c.next()?));
        let init = words(next()?);
        let mut rounds = vec![];
        for _ in 0..17 {
            let t = words(next()?);
            let mut b = vec![];
            for _ in 0..16 {
                let m = words(next()?);
                b.push((m, le32(next()?, 0) as usize & 4095));
            }
            rounds.push((t, b));
        }
        let masks = words(next()?);
        let end = next()?.clone();
        let xor = next()?.clone();
        let iv = s.get(&id(rdr2_ids::IV_ID))?[..].try_into().ok()?;
        Some(Tfit { keys, init, rounds, masks, end, xor, iv })
    }
    pub fn has(&self, tag: u8) -> bool {
        self.keys.contains_key(&tag)
    }
    /// CBC that carries on from one range to the next; the rest is plain.
    pub fn decrypt(&self, tag: u8, d: &mut [u8], ranges: &[(usize, usize)]) -> Result<()> {
        let k = self.keys.get(&tag).ok_or_else(|| Error::Msg(format!("the key file does not have key {tag:02X}, which this file needs")))?;
        let mut iv = self.iv;
        for &(a, b) in ranges {
            for b in d.get_mut(a..b).ok_or_else(|| Error::Data("RPF8".into()))?.as_chunks_mut::<16>().0 {
                let c = *b;
                *b = self.block(k, &c);
                for (b, i) in b.iter_mut().zip(iv) {
                    *b ^= i;
                }
                iv = c;
            }
        }
        Ok(())
    }
    fn block(&self, k: &[u64], d: &[u8; 16]) -> [u8; 16] {
        const MIX: [usize; 16] = [0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 0];
        let spread = |s: u64| -> [u64; 8] { std::array::from_fn(|i| 0x0101_0101_0101_0101 * (s >> ((7 - i) * 8) & 255)) };
        let odd = |mut v: u64| {
            v ^= v >> 1;
            v ^= v >> 2;
            v ^= v >> 4;
            v &= 0x0101_0101_0101_0101;
            v |= v >> 7;
            v |= v >> 14;
            v | v >> 28
        };
        let mut s = [0u64; 2];
        for i in 0..16 {
            s[i / 8] ^= self.init[i * 256 + d[i] as usize];
        }
        for (r, (t, b)) in self.rounds.iter().enumerate() {
            let h = [spread(s[0]), spread(s[1])];
            s = [k[r * 2 + 2], k[r * 2 + 3]];
            for (i, (m, x)) in b.iter().enumerate() {
                let h = &h[if r < 2 || r == 16 { i / 8 } else { MIX[i] }];
                let (mut lo, mut hi) = (0, 0);
                for j in 0..8 {
                    lo ^= m[8 + j] & h[j];
                    hi ^= m[j] & h[j];
                }
                let lo = odd(lo);
                hi ^= hi << 1;
                hi ^= hi >> 2;
                hi ^= hi >> 4;
                hi &= 0x0202_0202_0202_0202;
                hi |= hi << 7;
                hi |= hi >> 14;
                s[i / 8] ^= t[(lo & 0xff ^ hi & 0xf00) as usize ^ x];
            }
        }
        let h = [spread(s[0]), spread(s[1])];
        std::array::from_fn(|i| {
            let v = (0..8).fold(0, |v, j| v ^ self.masks[i * 8 + j] & h[i / 8][j]);
            self.end[i * 256 + (odd(v) as u8 ^ self.xor[i]) as usize]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn random() -> impl FnMut() -> u64 {
        let mut s = 0x0123_4567_89ab_cdefu64;
        move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        }
    }
    /// Made-up tables and key; the result is rage-cli's reference vector.
    #[test]
    fn tfit_vector() {
        let mut n = random();
        let init = (0..4096).map(|_| n()).collect();
        let rounds = (0..17).map(|_| ((0..4096).map(|_| n()).collect(), (0..16).map(|_| ((0..16).map(|_| n()).collect(), (n() & 4095) as usize)).collect())).collect();
        let masks = (0..128).map(|_| n()).collect();
        let end = (0..4096).map(|_| n() as u8).collect();
        let xor = (0..16).map(|_| n() as u8).collect();
        let key = (0..36).map(|_| n()).collect();
        let iv = std::array::from_fn(|_| n() as u8);
        let mut d: Vec<u8> = (0..48).map(|_| n() as u8).collect();
        let t = Tfit { keys: HashMap::from([(12, key)]), init, rounds, masks, end, xor, iv };
        t.decrypt(12, &mut d, &[(0, 48)]).unwrap();
        assert_eq!(crate::util::hex(&d).to_lowercase(), "7ca4cb0e02231b1104cd124042926efa70698c6194cd1425502cd9214f30f2bb0ee415e825e3ccfa7e9522cb00c26c3d");
    }
    #[test]
    fn finds_secrets() {
        assert_eq!(le64(&print(b"123456789"), 8), 0x995d_c9bb_df19_39fa);
        let d = b"padding\0secret-one\0another-secret\0secret-one\0";
        let s = scan(d, &[print(b"secret-one"), print(b"another-secret"), print(b"not there!")]);
        assert_eq!(s.len(), 2);
        assert_eq!(le32(&id(GTA5), 0), 32);
        assert_eq!(joaat(b"data/fenceposingvalues"), 0x2625_b9cf);
    }
}

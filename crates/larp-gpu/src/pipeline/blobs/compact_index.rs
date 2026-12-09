//! Compact advisory guest-to-native mapping. Never authorizes a real draw.
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"WLIDX002";
const HEADER: usize = 16;
const RECORD: usize = 32;
const CHECKSUM: usize = 32;
const MAX_KEYS: usize = 1_000_000;
const MAX_BYTES: usize = HEADER + MAX_KEYS * RECORD + CHECKSUM;

type Key = [u8; 16];

pub(super) fn key(s: &str) -> Option<Key> {
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, v) in out.iter_mut().enumerate() {
        *v = u8::from_str_radix(&s[i*2..i*2+2], 16).ok()?;
    }
    Some(out)
}

pub(super) fn hex(key: Key) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(32);
    for b in key { let _ = write!(out, "{b:02x}"); }
    out
}

// A verified immutable snapshot; binary search directly over its packed records.
struct Snapshot(Vec<u8>);
impl Snapshot {
    fn parse(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() < HEADER + CHECKSUM || bytes.len() > MAX_BYTES || &bytes[..8] != MAGIC {
            return None;
        }
        let n = usize::try_from(u64::from_le_bytes(bytes[8..16].try_into().ok()?)).ok()?;
        if n > MAX_KEYS || bytes.len() != HEADER + n * RECORD + CHECKSUM { return None; }
        let end = bytes.len() - CHECKSUM;
        if bytes[end..] != blake3::hash(&bytes[..end]).as_bytes()[..] { return None; }
        let mut last: Option<&[u8]> = None;
        for r in bytes[HEADER..end].chunks_exact(RECORD) {
            if last.is_some_and(|v| v >= &r[..16]) { return None; }
            last = Some(&r[..16]);
        }
        Some(Self(bytes))
    }
    fn records(&self) -> impl Iterator<Item=(Key,Key)> + '_ {
        self.0[HEADER..self.0.len()-CHECKSUM].chunks_exact(RECORD).map(|r| {
            (r[..16].try_into().unwrap(), r[16..].try_into().unwrap())
        })
    }
    fn get(&self, key: &Key) -> Option<Key> {
        let mut lo = 0;
        let mut hi = (self.0.len()-HEADER-CHECKSUM)/RECORD;
        while lo < hi {
            let mid = lo + (hi-lo)/2;
            let p = HEADER + mid*RECORD;
            match self.0[p..p+16].cmp(key) {
                std::cmp::Ordering::Less => lo=mid+1,
                std::cmp::Ordering::Greater => hi=mid,
                std::cmp::Ordering::Equal => return self.0[p+16..p+32].try_into().ok(),
            }
        }
        None
    }
}
fn encode(records: &BTreeMap<Key,Key>) -> Option<Vec<u8>> {
    if records.len() > MAX_KEYS { return None; }
    let mut bytes = Vec::with_capacity(HEADER + records.len()*RECORD + CHECKSUM);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(records.len() as u64).to_le_bytes());
    for (g,n) in records { bytes.extend_from_slice(g); bytes.extend_from_slice(n); }
    let digest = blake3::hash(&bytes);
    bytes.extend_from_slice(digest.as_bytes());
    Some(bytes)
}
fn load(path: &Path) -> Option<Snapshot> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = usize::try_from(f.metadata().ok()?.len()).ok()?;
    if !(HEADER+CHECKSUM..=MAX_BYTES).contains(&len) { return None; }
    let mut bytes = Vec::with_capacity(len);
    Read::by_ref(&mut f).take((MAX_BYTES+1) as u64).read_to_end(&mut bytes).ok()?;
    Snapshot::parse(bytes)
}
fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or_else(|| io::Error::other("missing parent"))?;
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".recipe-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(tmp); }
    result
}

pub(super) struct Index {
    path: PathBuf,
    snapshot: Option<Snapshot>,
    pending: BTreeMap<Key,Key>,
}
impl Index {
    pub(super) fn open(path: PathBuf) -> Self {
        let snapshot = load(&path);
        Self { path, snapshot, pending: BTreeMap::new() }
    }
    pub(super) fn get(&self, guest: &Key) -> Option<Key> {
        self.pending.get(guest).copied().or_else(|| self.snapshot.as_ref()?.get(guest))
    }
    pub(super) fn remember(&mut self, guest: Key, native: Key) {
        if self.get(&guest) != Some(native) && self.pending.len() < MAX_KEYS {
            self.pending.insert(guest,native);
        }
    }
    pub(super) fn flush(&mut self) -> io::Result<usize> {
        if self.pending.is_empty() { return Ok(0); }
        // Re-read latest snapshot before merging. Concurrent processes may still
        // race publication; lost advisory hints only cause normal-path fallback.
        let latest = load(&self.path);
        let mut merged = BTreeMap::new();
        if let Some(s) = &self.snapshot { merged.extend(s.records()); }
        if let Some(s) = &latest { merged.extend(s.records()); }
        merged.extend(self.pending.iter().map(|(g,n)| (*g,*n)));
        let bytes = encode(&merged).ok_or_else(|| io::Error::other("recipe index limit"))?;
        publish(&self.path, &bytes)?;
        let count = self.pending.len();
        self.snapshot = Snapshot::parse(bytes);
        self.pending.clear();
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_lookup_integrity_and_order() {
        let a=[1;16]; let b=[2;16]; let c=[3;16];
        let bytes=encode(&BTreeMap::from([(a,b),(c,a)])).unwrap();
        assert_eq!(bytes.len(),112);
        let s=Snapshot::parse(bytes.clone()).unwrap();
        assert_eq!(s.get(&a),Some(b)); assert_eq!(s.get(&c),Some(a)); assert_eq!(s.get(&b),None);
        let mut bad=bytes.clone(); bad[20]^=1; assert!(Snapshot::parse(bad).is_none());
        assert!(Snapshot::parse(bytes[..bytes.len()-1].to_vec()).is_none());
        let mut bad=bytes; bad[48..64].copy_from_slice(&a);
        let end=bad.len()-32; let digest=blake3::hash(&bad[..end]);
        bad[end..].copy_from_slice(digest.as_bytes()); assert!(Snapshot::parse(bad).is_none());
        assert_eq!(key(&hex(a)),Some(a)); assert!(key("../invalid").is_none());
    }
    #[test]
    fn full_catalog_scale_lookup() {
        let count=83_506u64;
        let records=(0..count).map(|i| {
            let mut guest=[0u8;16]; guest[..8].copy_from_slice(&i.to_be_bytes());
            let mut native=[0u8;16]; native[..8].copy_from_slice(&(i+1).to_be_bytes());
            (guest,native)
        }).collect::<BTreeMap<_,_>>();
        let began=std::time::Instant::now();
        let bytes=encode(&records).unwrap();
        let size=bytes.len();
        let snapshot=Snapshot::parse(bytes).unwrap();
        let load_ms=began.elapsed().as_secs_f64()*1000.0;
        let began=std::time::Instant::now();
        for (g,n) in records.iter().rev() { assert_eq!(snapshot.get(g),Some(*n)); }
        let lookup_ms=began.elapsed().as_secs_f64()*1000.0;
        assert_eq!(size,48+count as usize*32);
        println!("compact catalog: keys={count} bytes={size} encode_validate_ms={load_ms:.3} all_lookup_ms={lookup_ms:.3}");
    }
    #[test]
    fn batched_reopen_merge_and_replace() {
        let dir=std::env::temp_dir().join(format!("wlarp-compact-test-{}",std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path=dir.join("index");
        let _=std::fs::remove_file(&path);
        let mut i=Index::open(path.clone());
        i.remember([1;16],[2;16]); i.remember([3;16],[4;16]);
        assert!(!path.exists()); assert_eq!(i.flush().unwrap(),2);
        let mut i=Index::open(path.clone()); assert_eq!(i.get(&[1;16]),Some([2;16]));
        i.remember([1;16],[5;16]); assert_eq!(i.flush().unwrap(),1);
        let i=Index::open(path); assert_eq!(i.get(&[1;16]),Some([5;16]));
        assert_eq!(i.get(&[3;16]),Some([4;16]));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

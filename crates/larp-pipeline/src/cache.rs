use std::io::Write;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::Converter;
mod writer;

/// Identifies one conversion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey(blake3::Hash);

impl CacheKey {
    pub fn new(converter: &dyn Converter, input: &[u8]) -> Self {
        Self::from_parts(converter.id(), converter.version(), &[input])
    }

    /// Same byte stream as new(), without concatenating key metadata and input.
    pub fn from_parts(id: &str, version: u32, parts: &[&[u8]]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(id.as_bytes());
        h.update(&[0]);
        h.update(&version.to_le_bytes());
        for part in parts { h.update(part); }
        CacheKey(h.finalize())
    }

    pub fn to_hex(&self) -> String {
        self.0.to_hex().to_string()
    }
}

/// Content-addressed store under the user's cache directory.
#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
    flights: Arc<Flights>,
    writer: Option<Arc<writer::Writer>>,
    lookup: Arc<LookupCounters>,
}

#[derive(Debug, Default)]
struct LookupCounters {
    disk: std::sync::atomic::AtomicU64,
    pending: std::sync::atomic::AtomicU64,
    absent: std::sync::atomic::AtomicU64,
    invalid: std::sync::atomic::AtomicU64,
    io: std::sync::atomic::AtomicU64,
}

/// Typed cache lookup outcomes (one read attempt per caller).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LookupStats {
    pub disk: u64,
    pub pending: u64,
    pub absent: u64,
    pub invalid: u64,
    pub io: u64,
}

impl Cache {
    /// Opens (creating) a cache at `root`. Refuses locations inside the repo.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        larp_core::ensure_outside_repo(&root)?;
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        Ok(Cache { root, flights: Arc::default(), writer: None, lookup: Arc::default() })
    }

    /// Configure before sharing; only typed cache entries use deferred writes.
    pub fn with_async_writes(self, bytes: usize, entries: usize) -> Result<Self> {
        self.with_writer_pool(bytes,entries,4)
    }
    pub fn with_writer_pool(mut self, bytes: usize, entries: usize, workers: usize) -> Result<Self> {
        anyhow::ensure!(Arc::strong_count(&self.flights)==1 && self.writer.is_none(),"configure before cloning");
        self.writer=Some(Arc::new(writer::Writer::new(bytes,entries,workers)?));
        Ok(self)
    }
    pub fn write_stats(&self)->(usize,usize,u64) {
        self.writer.as_ref().map_or((0,0,0),|w|w.stats())
    }
    /// Final drain requires stopping producers first.
    pub fn flush(&self, timeout: std::time::Duration)->bool {
        self.writer.as_ref().is_none_or(|w|w.flush(timeout))
    }
    pub fn lookup_stats(&self) -> LookupStats {
        use std::sync::atomic::Ordering::Relaxed;
        let c = &self.lookup;
        LookupStats { disk:c.disk.load(Relaxed), pending:c.pending.load(Relaxed),
            absent:c.absent.load(Relaxed), invalid:c.invalid.load(Relaxed), io:c.io.load(Relaxed) }
    }
    pub fn path_for(&self, key: &CacheKey) -> PathBuf {
        let hex = key.to_hex();
        self.root.join(&hex[..2]).join(&hex[2..])
    }

    /// Returns the cached output for `input`, converting it first if needed.
    pub fn get_or_convert(&self, converter: &dyn Converter, input: &[u8]) -> Result<PathBuf> {
        let looking = larp_tracy::zone!("cache: look up");
        let key = CacheKey::new(converter, input);
        let path = self.path_for(&key);
        let found = path.is_file();
        drop(looking);
        if found {
            tracing::trace!(converter = converter.id(), key = %key.to_hex(), "cache: hit");
            return Ok(path);
        }
        let flight = self.flights.enter(key);
        let _serial = flight.gate.as_ref().expect("active flight").lock().unwrap_or_else(|e| e.into_inner());
        // A different thread may have published the same entry while we waited.
        if path.is_file() { return Ok(path); }
        let output = converter
            .convert(input)
            .with_context(|| format!("converter {} v{}", converter.id(), converter.version()))?;
        Self::publish(&path, &output)?;
        Ok(path)
    }

    /// Read a validated entry, or build a typed result and its persistent bytes
    /// once per key. The producer receives its own result without reading and
    /// decoding the file it just wrote. Repair invalid entries under the gate.
    pub fn get_or_build<T>(
        &self,
        key: CacheKey,
        decode: impl Fn(&[u8]) -> Option<T>,
        build: impl FnOnce() -> Result<(T, Vec<u8>)>,
    ) -> Result<(T, bool)> {
        let path = self.path_for(&key);
        use std::sync::atomic::Ordering::Relaxed;
        // Acquire the per-key gate before the read. A miss no longer opens
        // the same path twice; concurrent producers still see publication.
        let flight = self.flights.enter(key);
        let _serial = flight.gate.as_ref().expect("active flight").lock().unwrap_or_else(|e| e.into_inner());
        let c = &self.lookup;
        if let Some(bytes)=self.writer.as_ref().and_then(|w|w.pending(key)) {
            if let Some(value)=decode(&bytes) {
                c.pending.fetch_add(1,Relaxed);
                return Ok((value,false));
            }
            c.invalid.fetch_add(1,Relaxed);
            anyhow::bail!("invalid pending typed cache entry");
        }
        match std::fs::read(&path) {
            Ok(bytes)=>match decode(&bytes) {
                Some(value)=>{c.disk.fetch_add(1,Relaxed);return Ok((value,false));}
                None=>{c.invalid.fetch_add(1,Relaxed);}
            },
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{c.absent.fetch_add(1,Relaxed);}
            Err(_)=>{c.io.fetch_add(1,Relaxed);}
        }
        let (value, bytes) = build()?;
        if let Some(w)=&self.writer {
            if let Err(bytes)=w.enqueue(key,path.clone(),bytes) { Self::publish(&path,&bytes)?; }
        } else { Self::publish(&path,&bytes)?; }
        Ok((value, true))
    }

    fn publish(path: &Path, output: &[u8]) -> Result<()> {
        let _zone = larp_tracy::zone!("cache: write");
        let dir = path.parent().expect("hashed path has a parent");
        std::fs::create_dir_all(dir)?;
        // Write-then-rename so readers never see partial output.
        let tmp = tempfile_in(dir);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let written = file.write_all(output);
        drop(file);
        let published = written.and_then(|()| std::fs::rename(&tmp, path));
        if published.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        published
            .with_context(|| format!("publishing {}", path.display()))
    }
}

/// Per-key gate registry; entries survive only while a caller holds the gate.
const FLIGHT_SHARDS: usize = 32;
type FlightMap = Mutex<HashMap<CacheKey, Weak<Mutex<()>>>>;
#[derive(Debug)]
struct Flights([FlightMap; FLIGHT_SHARDS]);

impl Default for Flights {
    fn default() -> Self {
        Self(std::array::from_fn(|_| Mutex::new(HashMap::new())))
    }
}

struct Flight<'a> {
    owner: &'a Flights,
    key: CacheKey,
    gate: Option<Arc<Mutex<()>>>,
}

impl Flights {
    fn shard(&self, key: CacheKey) -> &FlightMap {
        &self.0[usize::from(key.0.as_bytes()[0]) % FLIGHT_SHARDS]
    }
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.0.iter().all(|m| m.lock().unwrap().is_empty())
    }
    fn enter(&self, key: CacheKey) -> Flight<'_> {
        let mut map = self.shard(key).lock().unwrap_or_else(|e| e.into_inner());
        let gate = map.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
            let gate = Arc::new(Mutex::new(()));
            map.insert(key, Arc::downgrade(&gate));
            gate
        });
        Flight { owner: self, key, gate: Some(gate) }
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        let mut map = self.owner.shard(self.key).lock().unwrap_or_else(|e| e.into_inner());
        drop(self.gate.take());
        if map.get(&self.key).is_some_and(|gate| gate.strong_count() == 0) {
            map.remove(&self.key);
        }
    }
}

fn tempfile_in(dir: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".tmp-{}-{n}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, atomic::{AtomicUsize, Ordering}};
    struct Counting(AtomicUsize);
    impl Converter for Counting {
        fn id(&self) -> &'static str { "test.single-flight" }
        fn version(&self) -> u32 { 1 }
        fn convert(&self, input: &[u8]) -> Result<Vec<u8>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(15));
            Ok(input.to_vec())
        }
    }
    #[test]
    fn concurrent_cache_misses_convert_once_and_retire_gate() {
        let root = tempfile_in(&std::env::temp_dir());
        let cache = Cache::open(&root).unwrap();
        let converter = Counting(AtomicUsize::new(0));
        let start = Barrier::new(8);
        std::thread::scope(|s| {
            for _ in 0..8 {
                let cache = cache.clone();
                let converter = &converter;
                let start = &start;
                s.spawn(move || {
                    start.wait();
                    let path = cache.get_or_convert(converter, b"shader").unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), b"shader");
                });
            }
        });
        assert_eq!(converter.0.load(Ordering::Relaxed), 1);
        assert!(cache.flights.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn different_keys_have_independent_gates() {
        let flights = Flights::default();
        let c = Counting(AtomicUsize::new(0));
        let a = flights.enter(CacheKey::new(&c,b"a"));
        let b = flights.enter(CacheKey::new(&c,b"b"));
        let _a = a.gate.as_ref().unwrap().lock().unwrap();
        assert!(b.gate.as_ref().unwrap().try_lock().is_ok());
    }
    #[test]
    fn segmented_key_matches_contiguous_key() {
        let c = Counting(AtomicUsize::new(0));
        assert_eq!(CacheKey::new(&c, b"metadata shader"),
            CacheKey::from_parts(c.id(), c.version(), &[b"metadata ", b"shader"]));
    }

    #[test]
    fn typed_cache_repairs_corruption_once_and_does_not_decode_own_write() {
        let root = tempfile_in(&std::env::temp_dir());
        let cache = Cache::open(&root).unwrap();
        let key = CacheKey::from_parts("test.typed", 1, &[b"shader"]);
        let path = cache.path_for(&key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"bad").unwrap();
        let builds = AtomicUsize::new(0);
        let valid_reads = AtomicUsize::new(0);
        let start = Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let cache = &cache;
                let builds = &builds;
                let valid_reads = &valid_reads;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    let (v, _) = cache.get_or_build(key, |bytes| {
                        if bytes == b"valid" {
                            valid_reads.fetch_add(1, Ordering::Relaxed);
                            Some(42)
                        } else { None }
                    }, || {
                        builds.fetch_add(1, Ordering::Relaxed);
                        Ok((42, b"valid".to_vec()))
                    }).unwrap();
                    assert_eq!(v,42);
                });
            }
        });
        assert_eq!(builds.load(Ordering::Relaxed), 1);
        assert_eq!(valid_reads.load(Ordering::Relaxed), 7);
        assert_eq!(std::fs::read(path).unwrap(), b"valid");
        assert!(cache.flights.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn distinct_shards_do_not_share_registry_lock() {
        let flights = Flights::default();
        let c = Counting(AtomicUsize::new(0));
        let a = CacheKey::new(&c,b"a");
        let b = (0u32..1000).map(|n| CacheKey::new(&c,&n.to_le_bytes()))
            .find(|b| !std::ptr::eq(flights.shard(a), flights.shard(*b))).unwrap();
        let _held = flights.shard(a).lock().unwrap();
        assert!(flights.shard(b).try_lock().is_ok());
    }
    #[test]
    fn async_cache_concurrent_read_and_flush() {
        let root = tempfile_in(&std::env::temp_dir());
        let cache = Cache::open(&root).unwrap().with_async_writes(1024*1024,8).unwrap();
        let key = CacheKey::from_parts("async.test",1,&[b"shader"]);
        let builds = AtomicUsize::new(0);
        let start = Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let cache = &cache; let builds = &builds; let start = &start;
                scope.spawn(move || {
                    start.wait();
                    let (v,_) = cache.get_or_build(key, |b| (b == b"valid").then_some(42), || {
                        builds.fetch_add(1,Ordering::Relaxed);
                        Ok((42,b"valid".to_vec()))
                    }).unwrap();
                    assert_eq!(v,42);
                });
            }
        });
        assert_eq!(builds.load(Ordering::Relaxed),1);
        assert!(cache.flush(std::time::Duration::from_secs(5)));
        assert_eq!(cache.write_stats(),(0,0,0));
        assert_eq!(std::fs::read(cache.path_for(&key)).unwrap(),b"valid");
        let other = CacheKey::from_parts("async.test",1,&[b"oversize"]);
        let large = vec![42u8;1024*1024+1];
        cache.get_or_build(other, |_| None::<()>, || Ok(((),large.clone()))).unwrap();
        assert_eq!(std::fs::read(cache.path_for(&other)).unwrap(),large);
        let tail = CacheKey::from_parts("async.test",1,&[b"tail"]);
        let path=cache.path_for(&tail);
        cache.get_or_build(tail, |_| None::<()>, || Ok(((),b"tail".to_vec()))).unwrap();
        drop(cache);
        assert_eq!(std::fs::read(path).unwrap(),b"tail");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[ignore="synthetic local filesystem throughput measurement"]
    fn async_writer_throughput_benchmark(){
        use std::time::{Duration,Instant};
        const N:usize=512;
        const SIZE:usize=32*1024;
        let mut results:[Vec<(f64,f64)>;4]=std::array::from_fn(|_|Vec::new());
        for run in 0..6{
            for offset in 0..4{
                let mode=(offset+run)%4;
                let root=tempfile_in(&std::env::temp_dir());
                let cache=Cache::open(&root).unwrap();
                let cache=if mode!=0{cache.with_writer_pool(64<<20,4096,1<<(mode-1)).unwrap()}else{cache};
                let began=Instant::now();
                std::thread::scope(|scope|{
                    for worker in 0..4{
                        let c=&cache;
                        scope.spawn(move||{
                            for n in (worker..N).step_by(4){
                                let key=CacheKey::from_parts("writer.bench",1,&[&n.to_le_bytes()]);
                                c.get_or_build(key, |_|None::<()>,||Ok(((),vec![(n%251) as u8;SIZE]))).unwrap();
                            }
                        });
                    }
                });
                let producer=began.elapsed().as_secs_f64()*1000.;
                assert!(cache.flush(Duration::from_secs(30)));
                let total=began.elapsed().as_secs_f64()*1000.;
                assert_eq!(cache.write_stats(),(0,0,0));
                for n in 0..N{
                    let key=CacheKey::from_parts("writer.bench",1,&[&n.to_le_bytes()]);
                    assert_eq!(std::fs::read(cache.path_for(&key)).unwrap(),vec![(n%251) as u8;SIZE]);
                }
                drop(cache);
                std::fs::remove_dir_all(root).unwrap();
                if run>0{results[mode].push((producer,total));}
            }
        }
        for (mode,rows) in results.iter().enumerate(){
            let median=|i:usize|{
                let mut v:Vec<_>=rows.iter().map(|&(p,t)|if i==0{p}else{t}).collect();
                v.sort_by(f64::total_cmp);v[v.len()/2]
            };
            println!("mode={} entries={N} bytes={} producer_ms={:.3} total_ms={:.3}",["sync","async1","async2","async4"][mode],N*SIZE,median(0),median(1));
        }
    }
    #[test]
    fn typed_lookup_counts_one_read_and_repairs_invalid_payload(){
        let root=tempfile_in(&std::env::temp_dir());
        let cache=Cache::open(&root).unwrap();
        let key=CacheKey::from_parts("lookup.outcomes",1,&[b"x"]);
        let decode=|bytes:&[u8]| (bytes==b"valid").then_some(7);
        assert_eq!(cache.get_or_build(key,decode,||Ok((7,b"valid".to_vec()))).unwrap(),(7,true));
        assert_eq!(cache.lookup_stats(),LookupStats{absent:1,..Default::default()});
        assert_eq!(cache.get_or_build(key,decode,||panic!("warm hit")).unwrap(),(7,false));
        std::fs::write(cache.path_for(&key),b"invalid").unwrap();
        assert_eq!(cache.get_or_build(key,decode,||Ok((7,b"valid".to_vec()))).unwrap(),(7,true));
        assert_eq!(cache.lookup_stats(),LookupStats{absent:1,disk:1,invalid:1,..Default::default()});
        std::fs::remove_dir_all(root).unwrap();
    }
}

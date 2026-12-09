//! Advisory native blob mapping for speculative warmup only.
//! Never supplies a PSO to a draw or bypasses native descriptor validation.
use super::*;
use std::io::Read;

#[cfg(test)]
const MAGIC: &[u8; 8] = b"WLHINT01";
#[cfg(test)]
const SIZE: usize = 8 + 32 + 32 + 32;
const MAX_BLOB: u64 = 16 * 1024 * 1024;

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let enabled = std::env::var_os("LARP_EARLY_BLOB_ADMISSION").is_some_and(|v| v == "1");
        tracing::info!(enabled, "pipeline early blob admission");
        enabled
    })
}
fn key_ok(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
#[cfg(test)]
fn encode(guest: &str, native: &str) -> Option<[u8; SIZE]> {
    if !key_ok(guest) || !key_ok(native) { return None; }
    let mut bytes = [0; SIZE];
    bytes[..8].copy_from_slice(MAGIC);
    bytes[8..40].copy_from_slice(guest.as_bytes());
    bytes[40..72].copy_from_slice(native.as_bytes());
    let digest = blake3::hash(&bytes[..72]);
    bytes[72..].copy_from_slice(digest.as_bytes());
    Some(bytes)
}
#[cfg(test)]
fn decode<'a>(bytes: &'a [u8], guest: &str) -> Option<&'a str> {
    if bytes.len() != SIZE || &bytes[..8] != MAGIC || &bytes[8..40] != guest.as_bytes()
        || bytes[72..] != blake3::hash(&bytes[..72]).as_bytes()[..] { return None; }
    let native = std::str::from_utf8(&bytes[40..72]).ok()?;
    key_ok(native).then_some(native)
}
fn hint_path(store: &Store, guest: &str) -> Option<PathBuf> {
    if !key_ok(guest) { return None; }
    // Scope by adapter/driver/PIX through Store, and by translation semantics
    // and native recipe implementation. This is only an advisory hint.
    static ID: OnceLock<String> = OnceLock::new();
    let id = ID.get_or_init(|| {
        let mut h = blake3::Hasher::new();
        h.update(crate::shader_cache::semantic_identity());
        for source in [include_str!("../host.rs"), include_str!("../host/root_layout.rs"),
                       include_str!("../make.rs"), include_str!("../blobs.rs")] {
            h.update(&(source.len() as u64).to_le_bytes());
            h.update(source.as_bytes());
        }
        h.finalize().to_hex().to_string()
    });
    Some(path_of(&store.entries.as_ref()?.join("early-hints-v1").join(id), guest))
}
fn native_valid(store: &Store, native: &str) -> bool {
    let Some(dir) = &store.entries else { return false; };
    key_ok(native) && validate_disk_blob(&path_of(dir, native)).is_some()
}

// Verify the actual disk payload, independently of the pending writer map.
// Fixed scratch space prevents a full blob allocation on each warmup lookup.
fn validate_disk_blob(path: &Path) -> Option<()> {
    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let len = meta.len();
    if !meta.is_file() || len <= HEADER as u64 || len > MAX_BLOB {
        return None;
    }
    let mut header = [0u8; HEADER];
    file.read_exact(&mut header).ok()?;
    let mut remaining = u64::from_le_bytes(header[8..16].try_into().ok()?);
    if &header[..8] != TAG || remaining != len - HEADER as u64 {
        return None;
    }
    let mut hash = blake3::Hasher::new();
    let mut scratch = [0u8; 64 * 1024];
    while remaining != 0 {
        let n = remaining.min(scratch.len() as u64) as usize;
        file.read_exact(&mut scratch[..n]).ok()?;
        hash.update(&scratch[..n]);
        remaining -= n as u64;
    }
    let mut extra = [0u8; 1];
    if file.read(&mut extra).ok()? != 0 || header[16..] != hash.finalize().as_bytes()[..16] {
        return None;
    }
    Some(())
}
#[path = "compact_index.rs"]
mod compact_index;

static INDEX: OnceLock<Mutex<compact_index::Index>> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static REJECTED: AtomicU64 = AtomicU64::new(0);

fn index(store: &Store) -> Option<&'static Mutex<compact_index::Index>> {
    let path = hint_path(store, "00000000000000000000000000000000")?;
    let path = path.parent()?.parent()?.join("compact-v2.idx");
    Some(INDEX.get_or_init(|| Mutex::new(compact_index::Index::open(path))))
}
pub(super) fn lookup(guest: &str) -> bool {
    if !enabled() || crate::host::on_wine() { return false; }
    let Some(store) = store() else { return false; };
    let Some(key) = compact_index::key(guest) else { return false; };
    let Some(idx) = index(store) else { return false; };
    let native = idx.lock().unwrap_or_else(|e| e.into_inner()).get(&key);
    // Never hold the index lock during native blob I/O.
    if let Some(native) = native {
        HITS.fetch_add(1, Relaxed);
        if native_valid(store, &compact_index::hex(native)) { return true; }
        REJECTED.fetch_add(1, Relaxed);
        return false;
    }
    MISSES.fetch_add(1, Relaxed);
    false
}
pub(super) fn remember(guest: &str, native: &str) {
    if !enabled() || crate::host::on_wine() { return; }
    let Some(store) = store() else { return; };
    let (Some(g), Some(n)) = (compact_index::key(guest), compact_index::key(native)) else { return; };
    if let Some(idx) = index(store) {
        idx.lock().unwrap_or_else(|e| e.into_inner()).remember(g,n);
    }
}
pub(super) fn flush() {
    let Some(idx) = INDEX.get() else { return; };
    let began=Instant::now();
    match idx.lock().unwrap_or_else(|e| e.into_inner()).flush() {
        Ok(written) => tracing::info!(written, hits=HITS.load(Relaxed), misses=MISSES.load(Relaxed),
            rejected=REJECTED.load(Relaxed), ms=began.elapsed().as_millis() as u64, "pipeline compact recipe index: flush"),
        Err(e) => tracing::warn!(error=%e,"pipeline compact recipe index: flush failed; retained pending records"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_blob_rejects_missing_corrupt_truncated_and_oversized() {
        let dir = std::env::temp_dir().join(format!("wlarp-early-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blob");
        let _ = std::fs::remove_file(&path);
        assert!(validate_disk_blob(&path).is_none());
        let payload = b"validated native blob";
        let mut bytes = header(payload).to_vec();
        bytes.extend_from_slice(payload);
        std::fs::write(&path, &bytes).unwrap();
        assert!(validate_disk_blob(&path).is_some());
        bytes[HEADER] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert!(validate_disk_blob(&path).is_none());
        std::fs::write(&path, &bytes[..bytes.len()-1]).unwrap();
        assert!(validate_disk_blob(&path).is_none());
        let oversized = std::fs::File::create(&path).unwrap();
        oversized.set_len(MAX_BLOB + 1).unwrap();
        drop(oversized);
        assert!(validate_disk_blob(&path).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn mapping_rejects_corruption_wrong_key_and_bad_name() {
        let g = "0123456789abcdef0123456789abcdef";
        let n = "abcdef0123456789abcdef0123456789";
        let mut b = encode(g, n).unwrap();
        assert_eq!(decode(&b, g), Some(n));
        assert_eq!(decode(&b, n), None);
        assert_eq!(decode(&b[..SIZE-1], g), None);
        b[45] ^= 1;
        assert_eq!(decode(&b, g), None);
        assert!(encode(g, "../bad").is_none());
    }
}

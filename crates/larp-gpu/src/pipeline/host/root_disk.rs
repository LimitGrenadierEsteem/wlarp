//! Persistent serialized D3D12 root signatures, keyed by canonical recipe.
use std::{io::{Read, Write}, path::{Path, PathBuf}, sync::atomic::{AtomicU64, Ordering::Relaxed}};
const MAGIC: &[u8;8] = b"WLROOT01";
const HEADER: usize = 8+32+4;
const MAX: usize = 16*1024;
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0);

pub(super) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LARP_PERSISTENT_ROOT_SIGNATURES").is_some_and(|v|v=="1");
        tracing::info!(enabled=on,"persistent root signatures");
        on
    })
}
fn key(recipe: &[u32]) -> blake3::Hash {
    static PREFIX: std::sync::OnceLock<blake3::Hasher> = std::sync::OnceLock::new();
    let mut hash = PREFIX.get_or_init(|| {
        let mut hash = blake3::Hasher::new();
        hash.update(b"WLARP native root signature 1.1 recipe v1");
        hash.update(blake3::hash(include_bytes!("root_cache.rs")).as_bytes());
        hash.update(blake3::hash(include_bytes!("../host.rs")).as_bytes());
        hash
    }).clone();
    for word in recipe { hash.update(&word.to_le_bytes()); }
    hash.finalize()
}
fn path(root: &Path, key: blake3::Hash) -> PathBuf {
    let hex=key.to_hex();
    root.join("root-signatures-v1").join(&hex[..2]).join(&hex[2..])
}
fn encode(key: blake3::Hash, payload: &[u8]) -> Option<Vec<u8>> {
    if payload.is_empty() || payload.len()>MAX {return None;}
    let mut bytes=Vec::with_capacity(HEADER+payload.len()+32);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(key.as_bytes());
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(payload);
    let checksum=blake3::hash(&bytes);
    bytes.extend_from_slice(checksum.as_bytes());
    Some(bytes)
}
fn decode(bytes: &[u8], key: blake3::Hash) -> Option<Vec<u8>> {
    if bytes.len()<=HEADER+32 || bytes.len()>HEADER+MAX+32 || &bytes[..8]!=MAGIC
        || &bytes[8..40]!=key.as_bytes() {return None;}
    let count=u32::from_le_bytes(bytes[40..44].try_into().ok()?) as usize;
    let end=HEADER+count;
    if count==0 || count>MAX || bytes.len()!=end+32
        || bytes[end..]!=blake3::hash(&bytes[..end]).as_bytes()[..] {return None;}
    Some(bytes[HEADER..end].to_vec())
}
fn load_at(root:&Path, recipe:&[u32])->Option<Vec<u8>> {
    let k=key(recipe);
    let f=std::fs::File::open(path(root,k)).ok()?;
    let mut bytes=Vec::new();
    f.take((HEADER+MAX+33) as u64).read_to_end(&mut bytes).ok()?;
    decode(&bytes,k)
}
fn save_at(root:&Path, recipe:&[u32], payload:&[u8])->std::io::Result<()> {
    let k=key(recipe);
    let bytes=encode(k,payload).ok_or_else(||std::io::Error::other("root signature size"))?;
    let p=path(root,k);
    let dir=p.parent().ok_or_else(||std::io::Error::other("root signature parent"))?;
    std::fs::create_dir_all(dir)?;
    let tmp=dir.join(format!(".root-{}-{}",std::process::id(),NEXT.fetch_add(1,Relaxed)));
    let result=(|| {
        let mut f=std::fs::OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        f.write_all(&bytes)?;
        drop(f);
        std::fs::rename(&tmp,&p)
    })();
    if result.is_err(){let _=std::fs::remove_file(tmp);}
    result
}
pub(super) fn load(recipe:&[u32])->Option<Vec<u8>> {
    if !enabled(){return None;}
    let root=super::super::super::blobs::dir()?;
    let result=load_at(root,recipe);
    if result.is_some(){HITS.fetch_add(1,Relaxed);}else{MISSES.fetch_add(1,Relaxed);}
    result
}
pub(super) fn save(recipe:&[u32],payload:&[u8]) {
    if !enabled() || payload.is_empty() || payload.len()>MAX{return;}
    let Some(root)=super::super::super::blobs::dir() else{return;};
    match save_at(root,recipe,payload) {
        Ok(())=>{WRITES.fetch_add(1,Relaxed);}
        Err(_)=>{FAILED.fetch_add(1,Relaxed);}
    }
}
pub(super) fn report() {
    if enabled(){tracing::info!(hits=HITS.load(Relaxed),misses=MISSES.load(Relaxed),
        writes=WRITES.load(Relaxed),write_failed=FAILED.load(Relaxed),"persistent root signatures: counters");}
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_root_roundtrip_and_corruption() {
        let dir=std::env::temp_dir().join(format!("wlarp-root-disk-{}-{}",std::process::id(),NEXT.fetch_add(1,Relaxed)));
        let recipe=[1,2,3,4]; let other=[1,2,3,5];
        let payload=b"serialized root bytes";
        assert!(load_at(&dir,&recipe).is_none());
        save_at(&dir,&recipe,payload).unwrap();
        assert_eq!(load_at(&dir,&recipe).as_deref(),Some(payload.as_slice()));
        assert!(load_at(&dir,&other).is_none());
        let p=path(&dir,key(&recipe));
        let mut bytes=std::fs::read(&p).unwrap();
        bytes[HEADER]^=1;
        std::fs::write(&p,&bytes).unwrap();
        assert!(load_at(&dir,&recipe).is_none());
        std::fs::write(&p,&bytes[..HEADER]).unwrap();
        assert!(load_at(&dir,&recipe).is_none());
        save_at(&dir,&recipe,payload).unwrap();
        assert_eq!(load_at(&dir,&recipe).as_deref(),Some(payload.as_slice()));
        assert!(encode(key(&recipe),&vec![0;MAX+1]).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

//! Optional persistent classification of original guest program bytes.
//! Unknown/invalid instructions retain the conservative write mask.
use super::{ALL, classify_code};
use larp_pipeline::CacheKey;
use std::{collections::HashMap, sync::{Mutex, OnceLock}};
const SHARDS: usize = 32;
const PER_SHARD: usize = 512;
type Map = Mutex<HashMap<[u8;32],u8>>;
static MEMO: OnceLock<[Map; SHARDS]> = OnceLock::new();

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_SHADER_ACCESS_CACHE").is_some_and(|v| v == "1"))
}

fn fingerprint() -> &'static [u8;32] {
    static HASH: OnceLock<[u8;32]> = OnceLock::new();
    HASH.get_or_init(|| {
        let mut h = blake3::Hasher::new();
        for source in larp_shader::sources().iter().copied()
            .chain([include_str!("../shader_access.rs"),include_str!("metadata.rs")])
        {
            h.update(&(source.len() as u64).to_le_bytes());
            h.update(source.as_bytes());
        }
        *h.finalize().as_bytes()
    })
}

// Bind the checksum to the program identity so a wrong entry is rejected.
fn encode(key: &[u8;32], mask: u8) -> Vec<u8> {
    let mut h = blake3::Hasher::new();
    h.update(key);
    h.update(&[mask]);
    let mut out = vec![mask];
    out.extend_from_slice(&h.finalize().as_bytes()[..16]);
    out
}
fn decode_record(key: &[u8;32], bytes: &[u8]) -> Option<u8> {
    let mask = *bytes.first()?;
    if bytes.len() != 17 || mask & !ALL != 0 { return None; }
    (encode(key,mask) == bytes).then_some(mask)
}

pub(super) fn lookup(code: &[u8]) -> u8 {
    if !enabled() { return classify_code(code); }
    let mut h = blake3::Hasher::new();
    h.update(fingerprint());
    h.update(code);
    let id = *h.finalize().as_bytes();
    let memo = MEMO.get_or_init(|| std::array::from_fn(|_| Mutex::new(HashMap::new())));
    let shard = &memo[usize::from(id[0]) % SHARDS];
    if let Some(mask) = shard.lock().unwrap_or_else(|e| e.into_inner()).get(&id).copied() { return mask; }
    // No memo lock is held over disk IO or instruction decoding.
    let mask = match crate::shader_cache::metadata_cache() {
        Some(cache) => cache.get_or_build(CacheKey::from_parts("shader.access",1,&[&id]),
            |bytes| decode_record(&id,bytes),
            || { let mask = classify_code(code); Ok((mask,encode(&id,mask))) })
            .map(|(mask,_)| mask).unwrap_or_else(|_| classify_code(code)),
        None => classify_code(code),
    };
    let mut map = shard.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= PER_SHARD { map.clear(); }
    map.insert(id,mask);
    mask
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn record_rejects_corruption_and_wrong_program() {
        let id = [42;32];
        for mask in 0..=ALL {
            let mut bytes = encode(&id,mask);
            assert_eq!(decode_record(&id,&bytes),Some(mask));
            assert_eq!(decode_record(&[43;32],&bytes),None);
            bytes[1] ^= 1;
            assert_eq!(decode_record(&id,&bytes),None);
        }
        assert_eq!(decode_record(&id,&encode(&id,8)),None);
        assert_eq!(decode_record(&id,&[]),None);
    }
}

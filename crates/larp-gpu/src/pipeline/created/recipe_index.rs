//! Optional, content-validated index for catalog writer deduplication.
//! Never authorizes replay or skipping a driver PSO.
use super::*;
const INDEX: &str = "created-pipelines.keys-v1";
const MAGIC: &[u8;8] = b"WLPSOKE1";
const MAX_KEYS: usize = 1_000_000;
const HEADER: usize = 8+32+32+8+8;
fn semantic() -> blake3::Hash {
    let mut h=blake3::Hasher::new();
    for src in [include_str!("../created.rs"),include_str!("../make.rs"),
        include_str!("../host.rs"),include_str!("../../resource.rs"),include_str!("../host/root_layout.rs")] {
        h.update(&(src.len() as u64).to_le_bytes());
        h.update(src.as_bytes());
    }
    // GraphicsState::read maps three render-target formats according to
    // the active device. Two adapters can therefore produce different keys
    // from the exact same recipe bytes.
    for format in [86,115,67] {
        h.update(&crate::resource::target_format(format).to_le_bytes());
    }
    // The Windows bindings supply Debug implementations used by describe().
    // Track external dependency versions without workspace release numbers.
    for package in include_str!("../../../../../Cargo.lock").split("\n[[package]]")
        .filter(|p|p.lines().any(|line|line.starts_with("source = "))) {
        h.update(&(package.len() as u64).to_le_bytes());
        h.update(package.as_bytes());
    }
    h.finalize()
}
fn digest(path:&Path)->io::Result<(u64,blake3::Hash)> {
    let mut file=File::open(path)?;
    let mut h=blake3::Hasher::new();
    let n=io::copy(&mut file,&mut h)?;
    Ok((n,h.finalize()))
}
fn parse(bytes:&[u8],length:u64,content:blake3::Hash)->Option<HashSet<String>>{
    if bytes.len()<HEADER+32 || &bytes[..8]!=MAGIC || bytes[8..40]!=semantic().as_bytes()[..]
        || bytes[40..72]!=content.as_bytes()[..]
        || u64::from_le_bytes(bytes[72..80].try_into().ok()?)!=length {return None;}
    let n=usize::try_from(u64::from_le_bytes(bytes[80..88].try_into().ok()?)).ok()?;
    if n>MAX_KEYS || bytes.len()!=HEADER+n*32+32{return None;}
    let end=bytes.len()-32;
    if bytes[end..]!=blake3::hash(&bytes[..end]).as_bytes()[..]{return None;}
    let mut keys=HashSet::with_capacity(n);
    for key in bytes[HEADER..end].chunks_exact(32){
        if !key.iter().all(|b|b.is_ascii_digit()|| (b'a'..=b'f').contains(b)){return None;}
        if !keys.insert(std::str::from_utf8(key).ok()?.to_owned()){return None;}
    }
    Some(keys)
}
fn encode(keys:&HashSet<String>,length:u64,content:blake3::Hash)->Vec<u8>{
    let mut out=Vec::with_capacity(HEADER+keys.len()*32+32);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(semantic().as_bytes());
    out.extend_from_slice(content.as_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&(keys.len() as u64).to_le_bytes());
    let mut sorted:Vec<_>=keys.iter().collect();
    sorted.sort_unstable();
    for key in sorted{out.extend_from_slice(key.as_bytes());}
    let checksum=blake3::hash(&out);
    out.extend_from_slice(checksum.as_bytes());
    out
}
fn publish(dir:&Path,bytes:&[u8])->io::Result<()>{
    use std::sync::atomic::{AtomicU64,Ordering};
    static N:AtomicU64=AtomicU64::new(0);
    let tmp=dir.join(format!(".keys-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
    let result=(||{
        let mut f=OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;f.sync_data()?;drop(f);
        std::fs::rename(&tmp,dir.join(INDEX))
    })();
    if result.is_err(){let _=std::fs::remove_file(tmp);}
    result
}
pub(super) fn load_or_scan(dir:&Path)->io::Result<(HashSet<String>,u64)>{
    let path=dir.join(FILE);
    let before=match digest(&path){
        Ok(v)=>v,
        Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok((HashSet::new(),0)),
        Err(e)=>return Err(e),
    };
    let index=dir.join(INDEX);
    if std::fs::metadata(&index).is_ok_and(|m|m.len()<=(HEADER+MAX_KEYS*32+32) as u64){
        if let Ok(bytes)=std::fs::read(&index){
            if let Some(keys)=parse(&bytes,before.0,before.1){
                tracing::info!(keys=keys.len(),"pipeline recipe index: verified hit");
                return Ok((keys,before.0));
            }
        }
    }
    let mut keys=HashSet::new();
    let whole=catalog_io::visit_file(&path,|record|{keys.insert(record.key());})?;
    // Only cache a complete, stable catalog. Torn tails use the original
    // scan boundary; the writer will repair the catalog in its usual path.
    if whole==before.0 && keys.len()<=MAX_KEYS && digest(&path).is_ok_and(|v|v==before){
        if let Err(e)=publish(dir,&encode(&keys,whole,before.1)){
            tracing::debug!(%e,"pipeline recipe index: cannot publish");
        }
    }
    tracing::info!(keys=keys.len(),"pipeline recipe index: scanned");
    Ok((keys,whole))
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn index_rejects_changed_catalog_and_corruption(){
        let keys=HashSet::from(["0123456789abcdef0123456789abcdef".to_owned()]);
        let content=blake3::hash(b"catalog");
        let mut bytes=encode(&keys,7,content);
        assert_eq!(parse(&bytes,7,content),Some(keys));
        assert!(parse(&bytes,8,content).is_none());
        assert!(parse(&bytes,7,blake3::hash(b"changed")).is_none());
        bytes[HEADER]^=1;
        assert!(parse(&bytes,7,content).is_none());
    }
    #[test]
    fn persisted_index_rebuilds_and_torn_tail_uses_scan_boundary(){
        let dir=std::env::temp_dir().join(format!("wlarp-recipe-index-{}",std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut body=TAG.to_vec();
        body.extend_from_slice(&2u32.to_le_bytes());body.extend_from_slice(&[0,0]);
        std::fs::write(dir.join(FILE),&body).unwrap();
        let first=load_or_scan(&dir).unwrap();
        assert_eq!(first.1,body.len() as u64);
        assert_eq!(first.0.len(),1);
        assert!(dir.join(INDEX).is_file());
        assert_eq!(load_or_scan(&dir).unwrap(),first);
        body.extend_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(dir.join(FILE),&body).unwrap();
        assert_eq!(load_or_scan(&dir).unwrap(),first);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[ignore = "real catalog benchmark; set LARP_LIST_BENCH_DIR"]
    fn real_catalog_index_benchmark(){
        let source=std::path::PathBuf::from(std::env::var_os("LARP_LIST_BENCH_DIR").expect("catalog dir")).join(FILE);
        let dir=std::env::temp_dir().join(format!("wlarp-recipe-index-bench-{}",std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path=dir.join(FILE);
        std::fs::copy(source,&path).unwrap();
        let expected=load_or_scan(&dir).unwrap();
        assert!(expected.0.len()>0);
        let mut times=[Vec::new(),Vec::new()];
        for run in 0..6{
            for mode in [run%2,1-run%2] {
                let began=std::time::Instant::now();
                let actual=if mode==0{
                    let mut keys=HashSet::new();
                    let whole=catalog_io::visit_file(&path,|r|{keys.insert(r.key());}).unwrap();
                    (keys,whole)
                }else{load_or_scan(&dir).unwrap()};
                let ms=began.elapsed().as_secs_f64()*1000.;
                assert_eq!(actual,expected);
                if run>0{times[mode].push(ms);}
            }
        }
        for (mode,values) in times.iter_mut().enumerate(){
            values.sort_by(f64::total_cmp);
            println!("recipe index {} median_ms={:.3} min={:.3} max={:.3}",if mode==0{"scan"}else{"verified"},values[2],values[0],values[4]);
        }
        println!("keys={} catalog_bytes={} index_bytes={}",expected.0.len(),expected.1,std::fs::metadata(dir.join(INDEX)).unwrap().len());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

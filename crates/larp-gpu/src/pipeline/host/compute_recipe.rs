//! Compute root recipe replay. The shader and binding plan remain live;
//! native PSO blobs are still validated by the existing driver path.
use super::*;
use std::sync::{OnceLock,atomic::{AtomicU64,Ordering::Relaxed}};
const MAGIC:&[u8;8]=b"WLCPR001";
const MAX_ROOT:usize=16*1024;
static HITS:AtomicU64=AtomicU64::new(0);
static MISSES:AtomicU64=AtomicU64::new(0);
static FALLBACK:AtomicU64=AtomicU64::new(0);
static REJECTED:AtomicU64=AtomicU64::new(0);
fn enabled()->bool{
    static ENABLED:OnceLock<bool>=OnceLock::new();
    *ENABLED.get_or_init(||std::env::var_os("LARP_PERSISTENT_ROOT_SIGNATURES").is_some_and(|v|v=="1"))
}
fn identity()->&'static [u8;32]{
    static ID:OnceLock<[u8;32]>=OnceLock::new();
    ID.get_or_init(||{
        let mut h=blake3::Hasher::new();
        for s in [include_str!("compute_recipe.rs"),include_str!("root_layout.rs"),include_str!("../host.rs")]{
            h.update(&(s.len() as u64).to_le_bytes());h.update(s.as_bytes());
        }
        *h.finalize().as_bytes()
    })
}
fn encode(key:&[u8;32],root:&[u8])->Option<Vec<u8>>{
    if root.is_empty()||root.len()>MAX_ROOT{return None;}
    let mut b=Vec::with_capacity(44+root.len()+32);
    b.extend_from_slice(MAGIC);b.extend_from_slice(key);b.extend_from_slice(&(root.len() as u32).to_le_bytes());b.extend_from_slice(root);
    let h=blake3::hash(&b);b.extend_from_slice(h.as_bytes());Some(b)
}
fn decode(key:&[u8;32],b:&[u8])->Option<Vec<u8>>{
    if b.len()<=76||b.len()>76+MAX_ROOT||&b[..8]!=MAGIC||&b[8..40]!=key{return None;}
    let n=u32::from_le_bytes(b[40..44].try_into().ok()?) as usize;
    let end=44+n;
    if n==0||n>MAX_ROOT||b.len()!=end+32||b[end..]!=blake3::hash(&b[..end]).as_bytes()[..]{return None;}
    Some(b[44..end].to_vec())
}
// The recipe uses exactly the ordered root layout inputs, including the
// table-vs-root-descriptor decision. No raw pointers or struct padding.
fn fingerprint(t:&larp_shader::emit::HostShader)->[u8;32]{
    let mut h=blake3::Hasher::new();
    h.update(identity());h.update(&t.user_data_dwords().to_le_bytes());
    for (slots,kind) in [(&t.root_cbvs,D3D12_ROOT_PARAMETER_TYPE_CBV),(&t.root_srvs,D3D12_ROOT_PARAMETER_TYPE_SRV),(&t.root_uavs,D3D12_ROOT_PARAMETER_TYPE_UAV)]{
        h.update(&kind.0.to_le_bytes());h.update(&(slots.len() as u64).to_le_bytes());
        for &slot in slots {h.update(&[slot,u8::from(root_layout::is_tabled(kind,slot))]);}
    }
    h.update(&(t.static_samplers.len() as u64).to_le_bytes());
    for s in &t.static_samplers{
        for v in [s.filter as u32,s.address[0] as u32,s.address[1] as u32,s.address[2] as u32,s.mip_lod_bias.to_bits(),s.max_anisotropy,s.comparison as u32,s.border as u32,s.min_lod.to_bits(),s.max_lod.to_bits()]{
            h.update(&v.to_le_bytes());
        }
    }
    *h.finalize().as_bytes()
}
fn bound(shader:&Arc<Shader>,t:&Translated)->Stage{
    let mut index=0u32;
    let dwords=t.host.user_data_dwords();
    let user_data=(dwords>0).then(||{index+=1;(0,dwords)});
    let mut slots=|s:&[u8]|s.iter().map(|&slot|{let n=index;index+=1;(slot,n)}).collect();
    let root_cbvs=slots(&t.host.root_cbvs);
    let root_srvs=slots(&t.host.root_srvs);
    let root_uavs=slots(&t.host.root_uavs);
    Stage{shader:shader.clone(),user_data,root_cbvs,root_srvs,root_uavs,
        walks_listed:!t.host.root_srvs.iter().any(|&s|larp_shader::emit::sites::is_rtas_slot(s))
            &&u64::from_str_radix(&shader.hash,16).is_ok_and(larp_shader::emit::sites::listed),
        heap_structures:crate::shader_replace::heap_structures(&shader.hash),quad:false,
        plan:t.binding_plan.get_or_init(||Arc::new(Plan::of(t))).clone()}
}
pub(super) fn prepare(shader:&Arc<Shader>,device:&ID3D12Device)->Option<(ID3D12RootSignature,Vec<u8>,Vec<Stage>)>{
    if !enabled(){return None;}
    let cache=crate::shader_cache::metadata_cache()?;
    let t=shader.translated()?;
    let fingerprint=fingerprint(&t.host);
    let key=larp_pipeline::CacheKey::from_parts("pipeline.compute-root-recipe",1,&[&fingerprint]);
    // Validate the native object inside the cache's per-key gate. A disk
    // entry refused by D3D12 becomes an ordinary cache miss and is repaired.
    let result=cache.get_or_build(key,|b|{
        let bytes=decode(&fingerprint,b)?;
        match root_cache::create(device,&bytes){
            Ok(root)=>Some((root,bytes,vec![bound(shader,t)])),
            Err(_)=>{REJECTED.fetch_add(1,Relaxed);None}
        }
    },||{
        let layout=root_layout::prepare(&[(shader,D3D12_SHADER_VISIBILITY_ALL,false)]).ok_or_else(||anyhow::anyhow!("compute root layout"))?;
        let (root,bytes)=root_signature(device,&layout.params,&layout.samplers,&layout.ranges,true)?;
        let record=encode(&fingerprint,&bytes).ok_or_else(||anyhow::anyhow!("compute root size"))?;
        Ok(((root,bytes,layout.bound),record))
    });
    match result{
        Ok((value,true))=>{MISSES.fetch_add(1,Relaxed);Some(value)}
        Ok((value,false))=>{HITS.fetch_add(1,Relaxed);Some(value)}
        Err(_)=>{FALLBACK.fetch_add(1,Relaxed);None}
    }
}
pub(super) fn report(){if enabled(){tracing::info!(hits=HITS.load(Relaxed),misses=MISSES.load(Relaxed),fallback=FALLBACK.load(Relaxed),rejected=REJECTED.load(Relaxed),"compute root recipe replay");}}
#[cfg(test)]
mod tests{
    use super::*;
    fn example_shader()->larp_shader::emit::HostShader{
        larp_shader::emit::HostShader{
            stage:larp_shader::HwStage::Cs,dxil:vec![1,2,3],
            user_data:Vec::new(),samplers:Vec::new(),static_samplers:Vec::new(),
            root_cbvs:vec![1,2],root_srvs:vec![3,larp_shader::emit::SLOT_TABLES],root_uavs:vec![5],
            root_indexed_views:Vec::new(),half_views:Vec::new(),half_accesses:0,
            lds_meetings:[0;2],constant_reads:Vec::new(),slot_views:Vec::new(),
        }
    }
    #[test]
    fn compute_recipe_key_tracks_order_and_resource_kind(){
        let t=example_shader();
        let mut other=t.clone();
        other.root_cbvs.reverse();
        assert_ne!(fingerprint(&t),fingerprint(&other));
        other=t.clone();
        other.root_srvs[0]=4;
        assert_ne!(fingerprint(&t),fingerprint(&other));
        other=t.clone();
        other.dxil.push(4);
        assert_eq!(fingerprint(&t),fingerprint(&other)); // root only, not PSO key
    }
    #[test]
    fn compute_recipe_binding_parity(){
        let translated=OnceLock::new();
        let _=translated.set(Some(Translated{
            binding_plan:OnceLock::new(),host:example_shader(),used:Vec::new(),
            stores:false,stores_by_address:false,stores_images:false,threads:Some([1,1,1]),replaced:false
        }));
        let shader=Arc::new(Shader{stage:"compute",hash:"0000000000000000".into(),
            container:Vec::new(),material_bake:OnceLock::new(),translated,quad:OnceLock::new()});
        let original=root_layout::prepare(&[(&shader,D3D12_SHADER_VISIBILITY_ALL,false)]).unwrap();
        let a=&original.bound[0];
        let b=bound(&shader,shader.translated().unwrap());
        assert_eq!(a.user_data,b.user_data);
        assert_eq!(a.root_cbvs,b.root_cbvs);
        assert_eq!(a.root_srvs,b.root_srvs);
        assert_eq!(a.root_uavs,b.root_uavs);
        assert_eq!(a.walks_listed,b.walks_listed);
        assert_eq!(a.heap_structures,b.heap_structures);
        assert!(Arc::ptr_eq(&a.plan,&b.plan));
    }
    #[test]
    fn compute_recipe_rejected_entry_rebuilt(){
        let dir=std::env::temp_dir().join(format!("wlarp-compute-repair-{}-{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let cache=larp_pipeline::Cache::open(&dir).unwrap();
        let fingerprint=[42u8;32];
        let key=larp_pipeline::CacheKey::from_parts("test.compute-root-recipe",1,&[&fingerprint]);
        let bad=b"driver refuses this";
        let good=b"driver accepts this";
        let (_,built)=cache.get_or_build(key,|b|decode(&fingerprint,b),||
            Ok((bad.to_vec(),encode(&fingerprint,bad).unwrap()))).unwrap();
        assert!(built);
        let (bytes,built)=cache.get_or_build(key,|b|decode(&fingerprint,b).filter(|v|v==good),||
            Ok((good.to_vec(),encode(&fingerprint,good).unwrap()))).unwrap();
        assert!(built);assert_eq!(bytes,good);
        drop(cache);
        let cache=larp_pipeline::Cache::open(&dir).unwrap();
        let (bytes,built)=cache.get_or_build(key,|b|decode(&fingerprint,b),||
            panic!("repaired record should be persistent")).unwrap();
        assert!(!built);assert_eq!(bytes,good);
        drop(cache);std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn compute_recipe_integrity(){
        let k=[7;32];let root=b"serialized compute root";
        let mut b=encode(&k,root).unwrap();
        assert_eq!(decode(&k,&b).as_deref(),Some(root.as_slice()));
        assert!(decode(&[8;32],&b).is_none());
        assert!(decode(&k,&b[..b.len()-1]).is_none());
        b[45]^=1;assert!(decode(&k,&b).is_none());
        assert!(encode(&k,&vec![0;MAX_ROOT+1]).is_none());
    }
}

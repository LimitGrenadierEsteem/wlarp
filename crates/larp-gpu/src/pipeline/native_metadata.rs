//! Persistent guest binding metadata, independent of translated DXIL.
//! A missing or malformed entry falls back to the original native parser.
use larp_shader::{Container, FourCC, HwStage, NativeProgram, ResourceType, RootType, UsedResource};
use std::sync::{OnceLock, atomic::{AtomicU64, Ordering::Relaxed}};
const MAGIC: &[u8;8] = b"WLMD0001";
const MAX_RECORDS: usize = 65536;
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
pub(super) struct Metadata {
    pub(super) used: Vec<UsedResource>,
    pub(super) stores: bool,
    pub(super) stores_by_address: bool,
    pub(super) stores_images: bool,
    pub(super) threads: Option<[u32;3]>,
}
impl Metadata {
    pub(super) fn from_programs(programs: Vec<NativeProgram>) -> Self {
        let (stores,stores_by_address,stores_images)=super::shader_access::writes(&programs);
        let threads=programs.iter().find_map(|p| match p.io {
            larp_shader::native::StageIo::Cs(cs)=>Some(cs.threads), _=>None
        });
        let used=programs.into_iter().find(|p|matches!(p.stage,HwStage::Vs|HwStage::Ps|HwStage::Ms|HwStage::Cs))
            .map(|p|p.used).unwrap_or_default();
        Self {used,stores,stores_by_address,stores_images,threads}
    }
}
fn parse(container:&[u8])->Result<Metadata,String>{
    let c=Container::parse(container).map_err(|e|e.to_string())?;
    let programs=match c.part(FourCC::DXIL){
        Some(part)=>larp_shader::native_programs(part.data).map_err(|e|e.to_string())?,
        None=>Vec::new()
    };
    Ok(Metadata::from_programs(programs))
}
fn kind(k:ResourceType)->u32{match k{ResourceType::Srv=>0,ResourceType::Sampler=>1,ResourceType::Cbv=>2,ResourceType::Uav=>3,ResourceType::Other(x)=>4+u32::from(x)}}
fn root(r:RootType)->(u32,u32){match r{RootType::Constants=>(0,0),RootType::Descriptor=>(1,0),RootType::Table=>(2,0),RootType::ImmediateSampler=>(3,0),RootType::ResourceHeap=>(4,0),RootType::SamplerHeap=>(5,0),RootType::Other(x)=>(6,x)}}
fn encode(m:&Metadata)->Vec<u8>{
    let mut b=MAGIC.to_vec();
    let flags=u32::from(m.stores)|u32::from(m.stores_by_address)<<1|u32::from(m.stores_images)<<2|u32::from(m.threads.is_some())<<3;
    let mut word=|v:u32|b.extend_from_slice(&v.to_le_bytes());
    word(flags); for n in m.threads.unwrap_or([0;3]){word(n);}
    word(m.used.len() as u32);
    for u in &m.used{
        let (tag,arg)=root(u.root);
        for v in [kind(u.kind),tag,arg,u.table_offset_dwords,u.lower_bound,u.stride,u32::from(u.dwords),u32::from(u.user_data),u32::from(u.slot)]{word(v);}
    }
    let hash=blake3::hash(&b);b.extend_from_slice(hash.as_bytes());b
}
fn decode(b:&[u8])->Option<Metadata>{
    if b.len()<60 || &b[..8]!=MAGIC{return None;}
    let end=b.len()-32;
    if b[end..]!=blake3::hash(&b[..end]).as_bytes()[..]{return None;}
    let mut words=b[8..end].chunks_exact(4);
    let mut read=||Some(u32::from_le_bytes(words.next()?.try_into().ok()?));
    let flags=read()?;if flags&!15!=0{return None;}
    let threads=[read()?,read()?,read()?];
    let count=usize::try_from(read()?).ok()?;
    if count>MAX_RECORDS || end!=28+count*36{return None;}
    if flags&8==0 && threads!=[0;3]{return None;}
    let mut used=Vec::with_capacity(count);
    for _ in 0..count{
        let k=match read()?{0=>ResourceType::Srv,1=>ResourceType::Sampler,2=>ResourceType::Cbv,3=>ResourceType::Uav,x=>ResourceType::Other(u8::try_from(x-4).ok()?)};
        let tag=read()?;let arg=read()?;
        if tag!=6 && arg!=0{return None;}
        let root=match tag{0=>RootType::Constants,1=>RootType::Descriptor,2=>RootType::Table,3=>RootType::ImmediateSampler,4=>RootType::ResourceHeap,5=>RootType::SamplerHeap,6=>RootType::Other(arg),_=>return None};
        used.push(UsedResource{kind:k,root,table_offset_dwords:read()?,lower_bound:read()?,stride:read()?,
            dwords:u8::try_from(read()?).ok()?,user_data:u8::try_from(read()?).ok()?,slot:u8::try_from(read()?).ok()?});
    }
    Some(Metadata{used,stores:flags&1!=0,stores_by_address:flags&2!=0,stores_images:flags&4!=0,threads:(flags&8!=0).then_some(threads)})
}
fn enabled()->bool{
    static ON:OnceLock<bool>=OnceLock::new();
    *ON.get_or_init(||std::env::var_os("LARP_PERSISTENT_BINDING_METADATA").is_some_and(|v|v=="1"))
}
fn identity()->&'static [u8;32]{
    static ID:OnceLock<[u8;32]>=OnceLock::new();
    ID.get_or_init(||{
        let mut h=blake3::Hasher::new();
        h.update(crate::shader_cache::semantic_identity());
        for s in [include_str!("native_metadata.rs"),include_str!("shader_access.rs"),include_str!("shader_access/metadata.rs")]{
            h.update(&(s.len() as u64).to_le_bytes());h.update(s.as_bytes());
        }
        *h.finalize().as_bytes()
    })
}
pub(super) fn load(container:&[u8])->Result<Metadata,String>{
    if enabled(){
        if let Some(cache)=crate::shader_cache::metadata_cache(){
            let key=larp_pipeline::CacheKey::from_parts("shader.native-metadata",1,&[identity(),container]);
            match cache.get_or_build(key,decode,||{
                let m=parse(container).map_err(anyhow::Error::msg)?;
                if m.used.len()>MAX_RECORDS{return Err(anyhow::anyhow!("native metadata record limit"));}
                let bytes=encode(&m);Ok((m,bytes))
            }){
                Ok((m,built))=>{if built{MISSES.fetch_add(1,Relaxed);}else{HITS.fetch_add(1,Relaxed);}return Ok(m);}
                Err(_)=>{}
            }
        }
    }
    parse(container)
}
pub(super) fn report(){
    if enabled(){tracing::info!(hits=HITS.load(Relaxed),misses=MISSES.load(Relaxed),"native shader binding metadata");}
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn native_metadata_roundtrip(){
        let m=Metadata{used:vec![UsedResource{kind:ResourceType::Other(255),root:RootType::Other(u32::MAX),table_offset_dwords:8,lower_bound:1,stride:8,dwords:8,user_data:2,slot:3}],
            stores:true,stores_by_address:false,stores_images:true,threads:Some([8,4,1])};
        let b=encode(&m);let d=decode(&b).unwrap();assert_eq!(d.used,m.used);assert_eq!(d.threads,m.threads);
        assert_eq!((d.stores,d.stores_by_address,d.stores_images),(true,false,true));
        let mut corrupt=b.clone();corrupt[30]^=1;assert!(decode(&corrupt).is_none());
        assert!(decode(&b[..b.len()-1]).is_none());
        let empty=Metadata::from_programs(Vec::new());let e=decode(&encode(&empty)).unwrap();
        assert!(e.used.is_empty());assert!(e.stores&&e.stores_by_address&&e.stores_images);
    }
}

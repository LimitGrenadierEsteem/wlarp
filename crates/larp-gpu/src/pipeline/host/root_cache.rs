//! Optional bounded cache of serialized root signatures per D3D12 device.
use super::*;
#[path = "root_disk.rs"]
mod root_disk;
use std::sync::{Mutex,OnceLock};
use windows::core::Interface;
const SHARDS:usize=32;
const PER_SHARD:usize=64;
struct Entry { device: ID3D12Device, bytes: Vec<u8>, root: ID3D12RootSignature }
static CACHE:OnceLock<[Mutex<Vec<Entry>>;SHARDS]>=OnceLock::new();
static ENABLED:OnceLock<bool>=OnceLock::new();
pub(super) fn create(device:&ID3D12Device,bytes:&[u8])->windows::core::Result<ID3D12RootSignature> {
    if !*ENABLED.get_or_init(||std::env::var_os("LARP_ROOT_SIGNATURE_CACHE").is_some_and(|v|v=="1"))
        || bytes.len()>16*1024 { return unsafe {device.CreateRootSignature(0,bytes)}; }
    let hash=blake3::hash(bytes);
    let shard=&CACHE.get_or_init(||std::array::from_fn(|_|Mutex::new(Vec::new())))
        [usize::from(hash.as_bytes()[0])%SHARDS];
    let mut entries=shard.lock().unwrap_or_else(|e|e.into_inner());
    if let Some(entry)=entries.iter().find(|e|e.device.as_raw()==device.as_raw() && e.bytes==bytes) {
        return Ok(entry.root.clone());
    }
    let root: ID3D12RootSignature=unsafe {device.CreateRootSignature(0,bytes)}?;
    let retired=if entries.len()>=PER_SHARD {Some(entries.swap_remove(0))}else{None};
    entries.push(Entry{device:device.clone(),bytes:bytes.to_vec(),root:root.clone()});
    drop(entries);
    drop(retired);
    Ok(root)
}

// Canonicalize inline parameters, static samplers and validated owned one-range tables.
pub(super) fn enabled()->bool {
    *ENABLED.get_or_init(||std::env::var_os("LARP_ROOT_SIGNATURE_CACHE").is_some_and(|v|v=="1"))
}
#[cfg(test)]
fn recipe(params:&[D3D12_ROOT_PARAMETER1],samplers:&[D3D12_STATIC_SAMPLER_DESC],compute:bool)->Option<Vec<u32>> {
    recipe_with_ranges(params,samplers,compute,&[])
}
fn recipe_with_ranges(params:&[D3D12_ROOT_PARAMETER1],samplers:&[D3D12_STATIC_SAMPLER_DESC],compute:bool,ranges:&[D3D12_DESCRIPTOR_RANGE1])->Option<Vec<u32>> {
    if samplers.len()>64 || params.len()>64{return None;}
    let mut key=vec![u32::from(compute),params.len() as u32];
    for p in params {
        key.extend([p.ParameterType.0 as u32,p.ShaderVisibility.0 as u32]);
        // SAFETY: the root parameter tag selects the active inline union member.
        unsafe {
            match p.ParameterType {
                D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS=>{
                    let d=p.Anonymous.Constants;
                    key.extend([d.ShaderRegister,d.RegisterSpace,d.Num32BitValues]);
                }
                D3D12_ROOT_PARAMETER_TYPE_CBV|D3D12_ROOT_PARAMETER_TYPE_SRV|D3D12_ROOT_PARAMETER_TYPE_UAV=>{
                    let d=p.Anonymous.Descriptor;
                    key.extend([d.ShaderRegister,d.RegisterSpace,d.Flags.0 as u32]);
                }
                D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE=>{
                    let table=p.Anonymous.DescriptorTable;
                    // Production tables contain one owned range. Reject unknown
                    // pointers and multi-range tables; never dereference a raw pointer.
                    if table.NumDescriptorRanges!=1{return None;}
                    let range=ranges.iter().find(|r|std::ptr::eq(*r,table.pDescriptorRanges))?;
                    key.extend([1,range.RangeType.0 as u32,range.NumDescriptors,
                        range.BaseShaderRegister,range.RegisterSpace,range.Flags.0 as u32,
                        range.OffsetInDescriptorsFromTableStart]);
                }
                _=>return None,
            }
        }
    }
    key.push(samplers.len() as u32);
    for s in samplers {
        key.extend([s.Filter.0 as u32,s.AddressU.0 as u32,s.AddressV.0 as u32,s.AddressW.0 as u32,
            s.MipLODBias.to_bits(),s.MaxAnisotropy,s.ComparisonFunc.0 as u32,s.BorderColor.0 as u32,
            s.MinLOD.to_bits(),s.MaxLOD.to_bits(),s.ShaderRegister,s.RegisterSpace,s.ShaderVisibility.0 as u32]);
    }
    Some(key)
}
type Recipes=Mutex<Vec<(Vec<u32>,Vec<u8>)>>;
static RECIPES:OnceLock<[Recipes;SHARDS]>=OnceLock::new();
type Flights=Mutex<std::collections::HashMap<Vec<u32>,std::sync::Weak<Mutex<()>>>>;
static FLIGHTS:OnceLock<[Flights;SHARDS]>=OnceLock::new();
fn flight(key:&[u32], shard:usize)->std::sync::Arc<Mutex<()>> {
    let registry=&FLIGHTS.get_or_init(||std::array::from_fn(|_|Mutex::new(std::collections::HashMap::new())))[shard];
    let mut entries=registry.lock().unwrap_or_else(|e|e.into_inner());
    if let Some(existing)=entries.get(key).and_then(std::sync::Weak::upgrade){return existing;}
    if entries.len()>=PER_SHARD {entries.retain(|_,v|v.strong_count()!=0);}
    let lock=std::sync::Arc::new(Mutex::new(()));
    entries.insert(key.to_vec(),std::sync::Arc::downgrade(&lock));
    lock
}
pub(super) fn serialized(params:&[D3D12_ROOT_PARAMETER1],samplers:&[D3D12_STATIC_SAMPLER_DESC],compute:bool,ranges:&[D3D12_DESCRIPTOR_RANGE1],
    serialize:impl FnOnce()->windows::core::Result<Vec<u8>>)->windows::core::Result<Vec<u8>> {
    if !enabled() && !root_disk::enabled(){return serialize();}
    let Some(key)=recipe_with_ranges(params,samplers,compute,ranges) else{return serialize();};
    let hash=key.iter().fold(0usize,|h,&n|h.wrapping_mul(16777619)^(n as usize));
    let shard=&RECIPES.get_or_init(||std::array::from_fn(|_|Mutex::new(Vec::new())))[hash%SHARDS];
    let entries=shard.lock().unwrap_or_else(|e|e.into_inner());
    if let Some((_,bytes))=entries.iter().find(|(k,_)|*k==key){return Ok(bytes.clone());}
    drop(entries);
    let lock=flight(&key,hash%SHARDS);
    let _guard=lock.lock().unwrap_or_else(|e|e.into_inner());
    {
        let entries=shard.lock().unwrap_or_else(|e|e.into_inner());
        if let Some((_,bytes))=entries.iter().find(|(k,_)|*k==key){return Ok(bytes.clone());}
    }
    let bytes=match root_disk::load(&key) {
        Some(bytes)=>bytes,
        None=>{
            let bytes=serialize()?;
            root_disk::save(&key,&bytes);
            bytes
        }
    };
    if bytes.len()<=16*1024 {
        let mut entries=shard.lock().unwrap_or_else(|e|e.into_inner());
        if let Some((_,existing))=entries.iter().find(|(k,_)|*k==key){return Ok(existing.clone());}
        if entries.len()>=PER_SHARD{entries.swap_remove(0);}
        entries.push((key,bytes.clone()));
    }
    Ok(bytes)
}

pub(super) fn report_persistent() { root_disk::report(); }
pub(super) fn repair(params:&[D3D12_ROOT_PARAMETER1],samplers:&[D3D12_STATIC_SAMPLER_DESC],compute:bool,ranges:&[D3D12_DESCRIPTOR_RANGE1],bytes:&[u8]) {
    let Some(key)=recipe_with_ranges(params,samplers,compute,ranges) else{return;};
    let hash=key.iter().fold(0usize,|h,&n|h.wrapping_mul(16777619)^(n as usize));
    let lock=flight(&key,hash%SHARDS);
    let _guard=lock.lock().unwrap_or_else(|e|e.into_inner());
    if let Some(cache)=RECIPES.get() {
        let mut entries=cache[hash%SHARDS].lock().unwrap_or_else(|e|e.into_inner());
        entries.retain(|(k,_)|*k!=key);
        if bytes.len()<=16*1024 {
            if entries.len()>=PER_SHARD{entries.swap_remove(0);}
            entries.push((key.clone(),bytes.to_vec()));
        }
    }
    root_disk::save(&key,bytes);
    root_disk::report();
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_flight_exact_key_and_contention(){
        use std::sync::{Barrier,atomic::{AtomicUsize,Ordering}};
        let key=[0xf138_0001,0x9911];
        let a=flight(&key,0);
        assert!(std::sync::Arc::ptr_eq(&a,&flight(&key,0)));
        assert!(!std::sync::Arc::ptr_eq(&a,&flight(&[0xf138_0002],0)));
        let calls=AtomicUsize::new(0);
        let ready=Mutex::new(false);
        let start=Barrier::new(16);
        std::thread::scope(|scope|{
            for _ in 0..16 {
                let (calls,ready,start)=(&calls,&ready,&start);
                scope.spawn(move||{
                    start.wait();
                    let lock=flight(&key,0);
                    let _guard=lock.lock().unwrap();
                    let mut flag=ready.lock().unwrap();
                    if !*flag {
                        calls.fetch_add(1,Ordering::SeqCst);
                        *flag=true;
                    }
                });
            }
        });
        assert_eq!(calls.load(Ordering::SeqCst),1);
    }
    #[test]
    fn recipe_distinguishes_flags_and_registers(){
        let param=|reg,space|D3D12_ROOT_PARAMETER1{
            ParameterType:D3D12_ROOT_PARAMETER_TYPE_UAV,
            ShaderVisibility:D3D12_SHADER_VISIBILITY_ALL,
            Anonymous:D3D12_ROOT_PARAMETER1_0{Descriptor:D3D12_ROOT_DESCRIPTOR1{
                ShaderRegister:reg,RegisterSpace:space,Flags:D3D12_ROOT_DESCRIPTOR_FLAG_NONE}}
        };
        assert_eq!(recipe(&[param(1,2)],&[],true),recipe(&[param(1,2)],&[],true));
        assert_ne!(recipe(&[param(1,2)],&[],true),recipe(&[param(2,2)],&[],true));
        assert_ne!(recipe(&[param(1,2)],&[],true),recipe(&[param(1,3)],&[],true));
        assert_ne!(recipe(&[param(1,2)],&[],true),recipe(&[param(1,2)],&[],false));
    }
    #[test]
    fn static_sampler_fields_are_part_of_recipe(){
        let a=D3D12_STATIC_SAMPLER_DESC::default();
        let mut b=a;
        b.ShaderRegister=1;
        assert_ne!(recipe(&[],&[a],true),recipe(&[],&[b],true));
        b=a;
        b.MipLODBias=1.0;
        assert_ne!(recipe(&[],&[a],true),recipe(&[],&[b],true));
        assert_ne!(recipe(&[],&[],true),recipe(&[],&[a],true));
        assert_eq!(recipe(&[],&[a],true),recipe(&[],&[a],true));
    }
    #[test]
    fn owned_table_recipe_uses_content_not_address(){
        let range=|reg|D3D12_DESCRIPTOR_RANGE1{
            RangeType:D3D12_DESCRIPTOR_RANGE_TYPE_UAV,NumDescriptors:1,
            BaseShaderRegister:reg,RegisterSpace:2,Flags:D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
            OffsetInDescriptorsFromTableStart:0,
        };
        let a=vec![range(3)];let b=vec![range(3)];let c=vec![range(4)];
        let table=|r:&D3D12_DESCRIPTOR_RANGE1|D3D12_ROOT_PARAMETER1{
            ParameterType:D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            ShaderVisibility:D3D12_SHADER_VISIBILITY_ALL,
            Anonymous:D3D12_ROOT_PARAMETER1_0{DescriptorTable:D3D12_ROOT_DESCRIPTOR_TABLE1{
                NumDescriptorRanges:1,pDescriptorRanges:r}},
        };
        let ka=recipe_with_ranges(&[table(&a[0])],&[],true,&a);
        assert!(ka.is_some());
        assert_eq!(ka,recipe_with_ranges(&[table(&b[0])],&[],true,&b));
        assert_ne!(ka,recipe_with_ranges(&[table(&c[0])],&[],true,&c));
        assert!(recipe_with_ranges(&[table(&a[0])],&[],true,&b).is_none());
    }
    #[test]
    #[ignore="requires hardware D3D12 and LARP_ROOT_SIGNATURE_CACHE=1"]
    fn native_root_reuse(){
        assert!(enabled(),"enable cache in test process");
        let mut device:Option<ID3D12Device>=None;
        unsafe{D3D12CreateDevice(None,windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0,&mut device)}.unwrap();
        let device=device.unwrap();
        let (a,ab)=super::super::root_signature(&device,&[],&[],&[],true).unwrap();
        let (b,bb)=super::super::root_signature(&device,&[],&[],&[],true).unwrap();
        let (c,cb)=super::super::root_signature(&device,&[],&[],&[],false).unwrap();
        assert_eq!(ab,bb);
        assert_eq!(serialized(&[],&[],true,&[],||panic!("already serialized")).unwrap(),ab);
        assert_eq!(a.as_raw(),b.as_raw());
        assert_ne!(ab,cb);
        assert_ne!(a.as_raw(),c.as_raw());
        let make_tables=||{
            let mut ranges=Vec::with_capacity(4);
            let mut params=Vec::with_capacity(4);
            for reg in 0..4 {
                ranges.push(D3D12_DESCRIPTOR_RANGE1 {
                    RangeType:D3D12_DESCRIPTOR_RANGE_TYPE_UAV, NumDescriptors:1,
                    BaseShaderRegister:reg,RegisterSpace:2,
                    Flags:D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE,
                    OffsetInDescriptorsFromTableStart:0,
                });
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType:D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    ShaderVisibility:D3D12_SHADER_VISIBILITY_ALL,
                    Anonymous:D3D12_ROOT_PARAMETER1_0 {DescriptorTable:D3D12_ROOT_DESCRIPTOR_TABLE1{
                        NumDescriptorRanges:1,pDescriptorRanges:ranges.as_ptr().wrapping_add(ranges.len()-1),
                    }},
                });
            }
            (ranges,params)
        };
        let (r1,p1)=make_tables();
        let (r2,p2)=make_tables();
        assert_ne!(r1.as_ptr(),r2.as_ptr());
        let (a,ab)=super::super::root_signature(&device,&p1,&[],&r1,true).unwrap();
        let (b,bb)=super::super::root_signature(&device,&p2,&[],&r2,true).unwrap();
        assert_eq!(ab,bb);
        assert_eq!(a.as_raw(),b.as_raw());
    }
}

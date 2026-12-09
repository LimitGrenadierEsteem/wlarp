//! Bounded typed-cache persistence with independent disk workers.
use super::*;
use std::{collections::VecDeque,sync::Condvar,time::Duration};
const SHARDS:usize=32;
type Pending=Mutex<HashMap<CacheKey,Arc<Vec<u8>>>>;
struct Job {key:CacheKey,path:PathBuf,bytes:Arc<Vec<u8>>}
impl std::fmt::Debug for Job {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{
        f.debug_struct("Job").field("key",&self.key).field("len",&self.bytes.len()).finish()
    }
}
#[derive(Debug,Default)]
struct State {
    queue:VecDeque<Job>, entries:usize, bytes:usize, active:usize,
    failures:u64, stopping:bool,
}
#[derive(Debug)]
struct Shared {state:Mutex<State>,changed:Condvar,pending:[Pending;SHARDS]}
impl Default for Shared{
    fn default()->Self{Self{state:Mutex::default(),changed:Condvar::new(),pending:std::array::from_fn(|_|Mutex::default())}}
}
impl Shared{
    fn shard(&self,key:CacheKey)->&Pending{&self.pending[usize::from(key.0.as_bytes()[0])%SHARDS]}
}
// Backlog-driven admission, not a disk latency estimator.
fn admission(entries:usize,max:usize)->usize{entries.div_ceil(8).clamp(1,max)}
#[derive(Debug)]
pub(super) struct Writer {
    shared:Arc<Shared>, threads:Vec<std::thread::JoinHandle<()>>,
    max_bytes:usize,max_entries:usize,
}
impl Writer {
    pub(super) fn new(max_bytes:usize,max_entries:usize,count:usize)->Result<Self>{
        anyhow::ensure!(max_bytes>0 && max_entries>0 && (1..=8).contains(&count),"invalid writer budget");
        let shared=Arc::new(Shared::default());
        let mut threads=Vec::new();
        for i in 0..count {
            let worker=shared.clone();
            match std::thread::Builder::new().name(format!("larp-cache-writer-{i}")).spawn(move||{
                loop{
                    let job={
                        let mut s=worker.state.lock().unwrap_or_else(|e|e.into_inner());
                        loop{
                            if s.stopping && s.queue.is_empty(){return;}
                            if s.active<admission(s.entries,count){
                                if let Some(job)=s.queue.pop_front(){s.active+=1;break job;}
                            }
                            s=worker.changed.wait(s).unwrap_or_else(|e|e.into_inner());
                        }
                    };
                    let result=Cache::publish(&job.path,&job.bytes);
                    {
                        let mut s=worker.state.lock().unwrap_or_else(|e|e.into_inner());
                        worker.shard(job.key).lock().unwrap_or_else(|e|e.into_inner()).remove(&job.key);
                        s.bytes-=job.bytes.len();s.entries-=1;s.active-=1;
                        if result.is_err(){s.failures=s.failures.saturating_add(1);}
                        worker.changed.notify_all();
                    }
                    if let Err(error)=result{tracing::warn!(%error,"async cache write failed");}
                }
            }){
                Ok(t)=>threads.push(t),
                Err(e)=>{
                    if threads.is_empty(){return Err(e.into());}
                    tracing::warn!(%e,"cache writer pool partially started");break;
                }
            }
        }
        Ok(Self{shared,threads,max_bytes,max_entries})
    }
    pub(super) fn pending(&self,key:CacheKey)->Option<Arc<Vec<u8>>>{
        self.shared.shard(key).lock().unwrap_or_else(|e|e.into_inner()).get(&key).cloned()
    }
    pub(super) fn enqueue(&self,key:CacheKey,path:PathBuf,bytes:Vec<u8>)->std::result::Result<(),Vec<u8>>{
        let mut s=self.shared.state.lock().unwrap_or_else(|e|e.into_inner());
        if s.stopping || s.entries>=self.max_entries || bytes.len()>self.max_bytes.saturating_sub(s.bytes){return Err(bytes);}
        let mut shard=self.shared.shard(key).lock().unwrap_or_else(|e|e.into_inner());
        if shard.contains_key(&key){return Err(bytes);}
        let bytes=Arc::new(bytes);
        s.bytes+=bytes.len();s.entries+=1;
        shard.insert(key,bytes.clone());
        s.queue.push_back(Job{key,path,bytes});
        self.shared.changed.notify_all();
        Ok(())
    }
    pub(super) fn stats(&self)->(usize,usize,u64){
        let s=self.shared.state.lock().unwrap_or_else(|e|e.into_inner());
        (s.entries,s.bytes,s.failures)
    }
    pub(super) fn flush(&self,timeout:Duration)->bool{
        let s=self.shared.state.lock().unwrap_or_else(|e|e.into_inner());
        let (s,_)=self.shared.changed.wait_timeout_while(s,timeout,|s|s.entries!=0).unwrap_or_else(|e|e.into_inner());
        s.entries==0
    }
}
impl Drop for Writer{
    fn drop(&mut self){
        {let mut s=self.shared.state.lock().unwrap_or_else(|e|e.into_inner());s.stopping=true;self.shared.changed.notify_all();}
        for t in self.threads.drain(..){let _=t.join();}
    }
}
#[cfg(test)]
#[test]
fn adaptive_admission_is_bounded(){
    for max in 1..=8{
        assert_eq!(admission(0,max),1);
        assert_eq!(admission(8,max),1);
        assert_eq!(admission(9,max),2.min(max));
        assert_eq!(admission(4096,max),max);
    }
}

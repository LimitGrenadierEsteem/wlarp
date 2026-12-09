//! Speculative preparation of critical shaders; driver workers retain inline fallback.
use super::*;
use std::{collections::HashSet,sync::mpsc};
struct Pool {
    tx: Option<mpsc::SyncSender<Arc<Shader>>>,
    pending: Arc<Mutex<HashSet<usize>>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}
static POOL: Mutex<Option<Pool>>=Mutex::new(None);
static STOP: AtomicBool=AtomicBool::new(false);
static ON: OnceLock<bool>=OnceLock::new();
static DONE_COUNT:AtomicU64=AtomicU64::new(0);
static SKIPPED:AtomicU64=AtomicU64::new(0);
fn memory_available()->bool {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx,MEMORYSTATUSEX};
    let mut m=MEMORYSTATUSEX{dwLength:size_of::<MEMORYSTATUSEX>() as u32,..unsafe{std::mem::zeroed()}};
    (unsafe{GlobalMemoryStatusEx(&mut m)})!=0 && m.ullAvailPhys >= (3<<30)
        && SystemCommit::sample().is_some_and(|c|c.headroom()>=(4<<30))
}
fn create()->Option<Pool>{
    let logical=std::thread::available_parallelism().map_or(1,|n|n.get());
    if logical<8{return None;}
    let count=if logical>=16 && total_ram_gib().is_some_and(|n|n>=24){2}else{1};
    let (tx,rx)=mpsc::sync_channel::<Arc<Shader>>(64);
    let rx=Arc::new(Mutex::new(rx));
    let pending=Arc::new(Mutex::new(HashSet::<usize>::new()));
    let mut threads=Vec::new();
    for i in 0..count {
        let rx=rx.clone();let active=pending.clone();
        if let Ok(thread)=std::thread::Builder::new().name(format!("larp-translate-{i}")).spawn(move||{
            loop {
                let Ok(shader)=rx.lock().unwrap_or_else(|e|e.into_inner()).recv() else {break;};
                let key=Arc::as_ptr(&shader) as usize;
                if !STOP.load(Ordering::Acquire) && holding_input() && shader.translated.get().is_none()
                    && memory_available() && crate::host::host().is_some(){
                    let _=shader.translated();
                    DONE_COUNT.fetch_add(1,Ordering::Relaxed);
                }else{SKIPPED.fetch_add(1,Ordering::Relaxed);}
                active.lock().unwrap_or_else(|e|e.into_inner()).remove(&key);
            }
        }) {threads.push(thread);}
    }
    if threads.is_empty(){return None;}
    tracing::info!(workers=threads.len(),capacity=64,"shader translation: lookahead");
    Some(Pool{tx:Some(tx),pending,threads})
}
pub(super) fn schedule(p:&Pending){
    if !*ON.get_or_init(||std::env::var_os("LARP_TRANSLATION_PREFETCH").is_some_and(|v|v=="1"))
        || STOP.load(Ordering::Acquire) || !holding_input() || !p.lasting() || p.base.is_some()
        || left_out(&p.shaders).is_some() || p.shaders.iter().any(|s|!matches!(s.stage,"compute"|"vertex"|"pixel")){return;}
    let mut guard=POOL.lock().unwrap_or_else(|e|e.into_inner());
    if STOP.load(Ordering::Acquire){return;}
    if guard.is_none(){*guard=create();}
    let Some(pool)=guard.as_ref() else{return;};
    let Some(tx)=pool.tx.as_ref() else{return;};
    for s in &p.shaders {
        if s.translated.get().is_some(){continue;}
        let key=Arc::as_ptr(s) as usize;
        let mut pending=pool.pending.lock().unwrap_or_else(|e|e.into_inner());
        if pending.insert(key) && tx.try_send(s.clone()).is_err(){
            pending.remove(&key); SKIPPED.fetch_add(1,Ordering::Relaxed);
        }
    }
}
pub(super) fn stats()->(u64,u64){
    (DONE_COUNT.load(Ordering::Relaxed),SKIPPED.load(Ordering::Relaxed))
}
pub(super) fn stop(timeout:Duration)->bool {
    STOP.store(true,Ordering::Release);
    // Retain unfinished join handles so a later drain cannot report false success.
    let mut guard=POOL.lock().unwrap_or_else(|e|e.into_inner());
    let Some(pool)=guard.as_mut() else{return true;};
    drop(pool.tx.take());
    let start=Instant::now();
    while pool.threads.iter().any(|t|!t.is_finished()) && start.elapsed()<timeout {
        std::thread::sleep(Duration::from_millis(10));
    }
    let drained=pool.threads.iter().all(|t|t.is_finished());
    if drained {for t in pool.threads.drain(..){let _=t.join();} *guard=None;}
    tracing::info!(drained,"shader translation: lookahead stopped");
    drained
}

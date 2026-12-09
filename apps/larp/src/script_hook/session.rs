use super::abi::{Api, Integration, OK};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::time::Instant;

struct Settings { exe: PathBuf, root: PathBuf, dll: PathBuf, report: Integration }
enum Phase { Ready, Active { api: Api, last: Instant }, Stopped }
struct Session { settings: Settings, owner: Option<ThreadId>, phase: Phase }
static SESSION: OnceLock<Mutex<Session>> = OnceLock::new();

fn dll_path(root: &Path, override_path: Option<PathBuf>) -> Result<PathBuf> {
    let path = override_path.unwrap_or_else(|| root.join("ScriptHookVI.dll"));
    ensure!(path.is_absolute(), "LARP_SCRIPT_HOOK_DLL must be an absolute path");
    ensure!(path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")), "expected a .dll");
    let info = std::fs::symlink_metadata(&path).with_context(|| format!("reading {}", path.display()))?;
    use std::os::windows::fs::MetadataExt;
    ensure!(info.is_file() && info.file_attributes() & 0x400 == 0, "ScriptHookVI must be an ordinary DLL");
    Ok(path)
}
pub(super) fn prepare(exe: &Path, report: Integration) -> Result<()> {
    let exe = std::path::absolute(exe)?;
    let root = exe.parent().context("title has no parent directory")?.to_owned();
    let engine = std::env::current_exe()?;
    let engine_dir = engine.parent().context("engine has no parent directory")?;
    let dll = dll_path(engine_dir, std::env::var_os("LARP_SCRIPT_HOOK_DLL").map(PathBuf::from))?;
    let dll_display = dll.display().to_string();
    SESSION.set(Mutex::new(Session {settings: Settings{exe,root,dll,report},owner:None,phase:Phase::Ready}))
        .map_err(|_| anyhow::anyhow!("ScriptHookVI session already configured"))?;
    tracing::info!(engine_dll=%dll_display, "ScriptHookVI: configured; waiting for verified in-game update thread");
    Ok(())
}
pub(super) fn configured() -> bool { SESSION.get().is_some() }

fn delta_seconds(last: Instant, now: Instant) -> f64 {
    now.saturating_duration_since(last).as_secs_f64()
}

impl Session {
    fn own(&mut self, current: ThreadId) -> bool {
        *self.owner.get_or_insert(current) == current
    }
    fn stop(&mut self, api: Api) {
        // Owner is checked before any native call. Do not unload a DLL that
        // may have worker threads or quarantined modules.
        self.phase = Phase::Stopped;
        let result = unsafe { (api.shutdown)() };
        let _ = unsafe { super::monitor::control(0) };
        tracing::info!(status=result,"ScriptHookVI: owner-thread shutdown");
    }
    fn advance(&mut self, closing: bool) {
        if matches!(self.phase, Phase::Stopped) || !self.own(thread::current().id()) {return;}
        if closing {
            if let Phase::Active{api,..}=self.phase {self.stop(api);}
            else {self.phase=Phase::Stopped;}
            return;
        }
        match self.phase {
            Phase::Ready => {
                // A failed initialize is not retried, and accepted DLLs
                // remain mapped for process lifetime even on partial init.
                self.phase = Phase::Stopped;
                let s=&self.settings;
                match Api::load(&s.dll).and_then(|api| {api.init(&s.exe,&s.root,&s.report)?; Ok(api)}) {
                    Ok(api) => {
                        tracing::info!(version=format_args!("{:#010x}",api.version),modules=unsafe{(api.loaded_count)()},
                            "ScriptHookVI: initialized on game update thread");
                        self.phase=Phase::Active{api,last:Instant::now()};
                        self.tick(api,0.0);
                    }
                    Err(e)=>{ let _ = unsafe { super::monitor::control(0) }; tracing::warn!("ScriptHookVI: {e:#}; runtime continues without scripts"); },
                }
            }
            Phase::Active{api,last}=>{
                let now=Instant::now();
                self.phase=Phase::Active{api,last:now};
                self.tick(api,delta_seconds(last,now));
            }
            Phase::Stopped=>{}
        }
    }
    fn tick(&mut self,api:Api,dt:f64){
        let result=unsafe{(api.tick)(dt)};
        if result!=OK {
            tracing::warn!(status=result,"ScriptHookVI: Tick failed; disabling further callbacks");
            self.stop(api);
        }
    }
}
pub(super) fn advance(closing: bool) {
    let Some(session)=SESSION.get() else{return};
    // Reentrant or concurrent calls do not wait inside a guest callback.
    // No GPU / loader lock is held by the bridge.
    if let Ok(mut session)=session.try_lock(){session.advance(closing);}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delta_is_nonnegative_and_preserves_elapsed_time(){
        let t=Instant::now();
        assert_eq!(delta_seconds(t,t),0.0);
        assert_eq!(delta_seconds(t+std::time::Duration::from_secs(1),t),0.0);
        assert!((delta_seconds(t,t+std::time::Duration::from_millis(20))-0.02).abs()<1e-9);
    }
    #[test]
    fn relative_dll_override_is_rejected(){
        assert!(dll_path(Path::new("C:\\game"),Some(PathBuf::from("ScriptHookVI.dll"))).is_err());
    }
}

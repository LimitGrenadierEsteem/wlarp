//! ScriptHookVI's published C ABI 1, from sunward_script_hook.h.
//! Only fixed-width C records and function pointers cross this boundary.
use anyhow::{Context, Result, ensure};
use larp_loader::{BindReport, LoadedImage};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

const ABI: u32 = 1;
pub(super) const OK: i32 = 0;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Imports {
    pub hle: u32,
    pub host: u32,
    pub title: u32,
    pub missing: u32,
}
impl Imports {
    pub fn add(&mut self, report: &BindReport) {
        self.hle = self.hle.saturating_add(report.hle.try_into().unwrap_or(u32::MAX));
        self.host = self.host.saturating_add(report.host.try_into().unwrap_or(u32::MAX));
        self.title = self.title.saturating_add(report.title.try_into().unwrap_or(u32::MAX));
        self.missing = self.missing.saturating_add(report.missing.len().try_into().unwrap_or(u32::MAX));
    }
    fn total(self) -> u32 {
        self.hle.saturating_add(self.host).saturating_add(self.title).saturating_add(self.missing)
    }
}

/// Diagnostic snapshot, not a table of callable guest functions.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Integration {
    size: u32,
    version: u32,
    flags: u32,
    machine: u32,
    features: u64,
    image_base: u64,
    image_size: u32,
    entry_rva: u32,
    import_modules: u32,
    imports_total: u32,
    imports: Imports,
    dependency_modules: u32,
    dependency_imports_total: u32,
    dependency_imports: Imports,
    export_count: u32,
    export_flags: u32,
    delay_import_count: u32,
    tls_callback_count: u32,
    build_blake3: [u8; 65],
    codeview_key: [u8; 48],
}
const _: () = assert!(std::mem::size_of::<Integration>() == 224);
const _: () = assert!(std::mem::offset_of!(Integration, build_blake3) == 104);

impl Integration {
    pub fn new(image: &LoadedImage, hash: &str, main: &BindReport,
        dependencies: Imports, dependency_modules: usize) -> Option<Self> {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let p = image.info();
        let mut imports = Imports::default();
        imports.add(main);
        let mut build_blake3 = [0; 65];
        build_blake3[..64].copy_from_slice(hash.as_bytes());
        // REPORT_COMPLETE describes the eagerly bound initial images. We do
        // not advertise ORIGIN, native/entity/VM or input features: the game
        // update hook is distinct from the GPU's origin event.
        Some(Self {
            size: std::mem::size_of::<Self>() as u32,
            version: 1, flags: 1, machine: u32::from(p.machine),
            features: 0, image_base: image.base() as u64,
            image_size: p.size_of_image, entry_rva: p.entry_rva,
            import_modules: (p.imports.len() + p.delay_imports.len()).try_into().ok()?,
            imports_total: imports.total(), imports,
            dependency_modules: dependency_modules.try_into().ok()?,
            dependency_imports_total: dependencies.total(), dependency_imports: dependencies,
            export_count: p.exports.len().try_into().ok()?, export_flags: 0,
            delay_import_count: p.delay_imports.iter().map(|m| m.entries.len()).sum::<usize>().try_into().ok()?,
            tls_callback_count: p.tls.as_ref().map_or(0, |t| t.callback_rvas.len()).try_into().ok()?,
            build_blake3, codeview_key: [0; 48],
        })
    }
}

type Query = unsafe extern "C" fn() -> u32;
type PathCall = unsafe extern "C" fn(*const u16) -> i32;
type ConfigureIntegration = unsafe extern "C" fn(*const Integration) -> i32;
type Tick = unsafe extern "C" fn(f64) -> i32;
type MonitorControl = unsafe extern "C" fn(u32) -> i32;
type MonitorDisplay = unsafe extern "C" fn(*const super::monitor::Settings, u32) -> i32;
type ConfigureMonitor = unsafe extern "C" fn(MonitorControl) -> i32;
type ConfigureMonitorDisplay = unsafe extern "C" fn(MonitorDisplay) -> i32;
type Shutdown = unsafe extern "C" fn() -> i32;

#[derive(Clone, Copy)]
pub(super) struct Api {
    pub version: u32,
    configure_executable: PathCall,
    configure_integration: Option<ConfigureIntegration>,
    initialize: PathCall,
    configure_monitor: Option<ConfigureMonitor>,
    configure_monitor_display: Option<ConfigureMonitorDisplay>,
    pub tick: Tick,
    pub shutdown: Shutdown,
    pub loaded_count: Query,
}

// A failed ABI/symbol lookup has not initialized any scripts. Release that
// reference; once accepted, keep the library mapped until process exit.
struct Pending(HMODULE);
impl Drop for Pending {
    fn drop(&mut self) { unsafe { FreeLibrary(self.0); } }
}
fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

impl Api {
    pub fn load(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "ScriptHookVI path must be absolute");
        let p = wide(path);
        let dll = unsafe {
            LoadLibraryExW(p.as_ptr(), std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
        };
        ensure!(!dll.is_null(), "loading {}: {}", path.display(), std::io::Error::last_os_error());
        let pending = Pending(dll);
        macro_rules! optional {
            ($name:literal, $ty:ty) => {{
                let address = unsafe { GetProcAddress(dll, concat!($name, "\0").as_ptr()) };
                address.map(|f| unsafe { std::mem::transmute::<_, $ty>(f) })
            }}
        }
        macro_rules! required {
            ($name:literal, $ty:ty) => {
                optional!($name, $ty).context(concat!("missing ScriptHookVI export ", $name))?
            }
        }
        let abi = required!("SunwardHookAbi", Query);
        ensure!(unsafe { abi() } == ABI, "unsupported ScriptHookVI ABI (expected 1)");
        let version = required!("SunwardHookVersion", Query);
        let api = Self {
            version: unsafe { version() },
            configure_executable: required!("SunwardHookConfigureGameExecutable", PathCall),
            configure_integration: optional!("SunwardHookConfigureGameIntegration", ConfigureIntegration),
            initialize: required!("SunwardHookInitialize", PathCall),
            configure_monitor: optional!("SunwardHookConfigureMonitor", ConfigureMonitor),
            configure_monitor_display: optional!("SunwardHookConfigureMonitorDisplay", ConfigureMonitorDisplay),
            tick: required!("SunwardHookTick", Tick),
            shutdown: required!("SunwardHookShutdown", Shutdown),
            loaded_count: required!("SunwardHookLoadedCount", Query),
        };
        std::mem::forget(pending);
        Ok(api)
    }
    fn register_monitor(self) -> Result<()> {
        if let Some(register) = self.configure_monitor {
            let status = unsafe { register(super::monitor::control) };
            ensure!(status == OK, "ScriptHookVI ConfigureMonitor: status {status}");
            tracing::info!("ScriptHookVI: native monitor control registered");
        } else {
            tracing::warn!("ScriptHookVI: DLL does not export monitor control registration");
        }
        if let Some(register) = self.configure_monitor_display {
            let status = unsafe { register(super::monitor::configure) };
            ensure!(status == OK, "ScriptHookVI ConfigureMonitorDisplay: status {status}");
        }
        Ok(())
    }
    pub fn init(self, exe: &Path, root: &Path, report: &Integration) -> Result<()> {
        self.register_monitor()?;
        let path = wide(exe);
        let result = unsafe { (self.configure_executable)(path.as_ptr()) };
        ensure!(result == OK, "ScriptHookVI ConfigureGameExecutable: status {result}");
        if let Some(configure) = self.configure_integration {
            let result = unsafe { configure(report) };
            ensure!(result == OK, "ScriptHookVI ConfigureGameIntegration: status {result}");
        }
        let root = wide(root);
        let result = unsafe { (self.initialize)(root.as_ptr()) };
        ensure!(result == OK, "ScriptHookVI Initialize: status {result}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn abi_layout_matches_header() {
        assert_eq!(std::mem::size_of::<Imports>(),16);
        assert_eq!(std::mem::offset_of!(Integration, imports),48);
        assert_eq!(std::mem::offset_of!(Integration, dependency_imports),72);
        assert_eq!(std::mem::offset_of!(Integration, codeview_key),169);
    }
    #[test]
    #[ignore = "requires isolated fixture with ScriptHookVI.dll and trusted Performance Monitor ASI"]
    fn native_monitor_plugin_smoke() {
        let root = std::path::PathBuf::from(std::env::var_os("WLARP_HOOK_SMOKE_ROOT").expect("fixture"));
        let api = Api::load(&root.join("ScriptHookVI.dll")).unwrap();
        assert!(api.configure_monitor.is_some() && api.configure_monitor_display.is_some());
        api.register_monitor().unwrap();
        let exe = wide(&root.join("game_scarlett_master.exe"));
        assert_eq!(unsafe { (api.configure_executable)(exe.as_ptr()) }, OK);
        let previous = larp_hle::overlay::perf::size();
        let root_w = wide(&root);
        assert_eq!(unsafe { (api.initialize)(root_w.as_ptr()) }, OK);
        let count = unsafe { (api.loaded_count)() };
        let size = larp_hle::overlay::perf::size();
        let tick = unsafe { (api.tick)(0.016) };
        let shutdown = unsafe { (api.shutdown)() };
        assert_eq!(count, 1, "Performance Monitor ASI must load");
        assert_eq!(size, larp_hle::overlay::perf::Size::Medium);
        assert_eq!(tick, OK);
        assert_eq!(shutdown, OK);
        assert_eq!(larp_hle::overlay::perf::size(), previous);
    }

    #[test]
    fn report_totals_keep_provenance_separate() {
        let mut sum=Imports::default();
        sum.add(&BindReport{hle:3,host:2,title:1,missing:vec![]});
        sum.add(&BindReport{hle:4,host:1,title:2,missing:vec![]});
        assert_eq!(sum,Imports{hle:7,host:3,title:3,missing:0});
        assert_eq!(sum.total(),13);
    }
}

//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator
//! that translated it (the BLAKE3 of its sources and settings, [`build`]),
//! and by the rules by hash that apply to the container's program
//! (`larp_shader::emit::rules_for`), so a changed translator never serves
//! an old translation, one that did not change keeps its translations
//! through a rebuild, and a rule by hash edited, added or removed translates
//! again only the programs it applies to. Entries go through
//! `larp-pipeline`'s content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use larp_pipeline::{Cache, CacheKey};
use larp_shader::emit::{HostShader, StaticSampler, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();

pub(crate) fn metadata_cache() -> Option<&'static Cache> { CACHE.get() }
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    match Cache::open(&dir) {
        Ok(cache) => {
            let cache = if std::env::var_os("LARP_ASYNC_SHADER_CACHE").is_some_and(|v|v=="1") {
                let workers=std::env::var("LARP_SHADER_CACHE_WRITERS").ok().and_then(|v|v.parse::<usize>().ok()).filter(|n|(1..=8).contains(n)).unwrap_or(4);
                match cache.with_writer_pool(64<<20,4096,workers) {
                    Ok(configured)=>configured,
                    Err(_)=>match Cache::open(&dir) {
                        Ok(c)=>c,
                        Err(e)=>{tracing::warn!(error=%e,"shader cache unavailable");return;}
                    }
                }
            } else { cache };
            tracing::info!(folder=%dir.display(),async_requested=std::env::var_os("LARP_ASYNC_SHADER_CACHE").is_some_and(|v|v=="1"),"shader cache: opened");
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "shader cache: cannot be opened, every shader is translated afresh"),
    }
}

pub(crate) fn write_stats()->(usize,usize,u64) {
    CACHE.get().map_or((0,0,0),|c|c.write_stats())
}
pub(crate) fn flush(timeout: std::time::Duration) {
    if let Some(cache)=CACHE.get() {
        let drained=cache.flush(timeout);
        let (pending,bytes,failed)=cache.write_stats();
        tracing::info!(drained,pending,bytes,failed,"shader cache: flush");
        report_lookup();
    }
}

pub(crate) fn report_lookup() {
    if let Some(cache)=CACHE.get() {
        let s=cache.lookup_stats();
        tracing::info!(disk=s.disk,pending=s.pending,absent=s.absent,invalid=s.invalid,io_errors=s.io,
            "shader cache: lookup outcomes");
    }
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// What identifies this translator: the BLAKE3 of its sources
/// (`larp_shader::sources`: the rules by hash are not among them, each
/// program's key takes its own, [`cached`]), the persistent codec and compatibility epoch,
/// and the translation settings it runs with (the loop limit, the view heap's null slot and the
/// end of the title's slots there, the clean-up passes, and every
/// `LARP_` switch a translation reads, `larp_shader::SWITCHES`).
// Bump for semantic ABI changes outside the tracked translator and codec sources.
// Engine release numbers are deliberately not part of this identity.
const TRANSLATOR_ABI_EPOCH: u32 = 1;
const CACHE_KEY_VERSION: u32 = 3;

fn source_identity(sources: impl IntoIterator<Item = &'static str>, epoch: u32) -> blake3::Hasher {
    let mut hash = blake3::Hasher::new();
    hash.update(b"WLARP shader semantic ABI\0");
    hash.update(&epoch.to_le_bytes());
    for source in sources {
        hash.update(&(source.len() as u64).to_le_bytes());
        hash.update(source.as_bytes());
    }
    hash
}

// Conservatively track all locked third-party crates. Workspace package
// version changes alone must not invalidate the shader cache.
fn dependency_identity(lock: &str, manifest: &str) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(b"external dependency manifest v1");
    let lock = lock.replace("\r\n", "\n");
    for package in lock.split("\n[[package]]").filter(|p|
        p.lines().any(|line| line.starts_with("source = ")))
    {
        hash.update(&(package.len() as u64).to_le_bytes());
        hash.update(package.as_bytes());
    }
    let manifest = manifest.replace("\r\n", "\n");
    for line in manifest.lines() {
        hash.update(&(line.len() as u64).to_le_bytes());
        hash.update(line.as_bytes());
    }
    hash.finalize()
}

pub(crate) fn semantic_identity() -> &'static [u8; 32] {
    build()
}

fn build() -> &'static [u8; 32] {
    static BUILD: OnceLock<[u8; 32]> = OnceLock::new();
    BUILD.get_or_init(|| {
        let limit = larp_shader::emit::loop_limit();
        if limit != larp_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::info!(
                limit,
                "LARP_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut hash = source_identity(
            larp_shader::sources().iter().copied().chain([include_str!("shader_cache/codec.rs")]),
            TRANSLATOR_ABI_EPOCH,
        );
        let dependencies = dependency_identity(include_str!("../../../Cargo.lock"),
            include_str!("../../larp-shader/Cargo.toml"));
        hash.update(dependencies.as_bytes());
        hash.update(&limit.to_le_bytes());
        // So are the view heap's null slot (it differs by host GPU) and the
        // null slot that ends the title's slots there (it follows from the
        // host's own regions, `descriptor/host.rs`): a translation cached
        // with another clamp must not be served.
        crate::descriptor::host::probe_view_limit();
        hash.update(&larp_shader::emit::view_heap_limit().to_le_bytes());
        hash.update(&larp_shader::emit::view_title_limit().to_le_bytes());
        // And whether the host runs waves of 32 (wave64 programs are made
        // for them then): known once the host is made, as it is now.
        hash.update(&[u8::from(larp_shader::emit::host_uses_wave32())]);
        // So are the switches a translation reads: without them here a
        // run with a translator switch set is served the translations an
        // earlier run of the same executable cached with the switch unset.
        for name in larp_shader::SWITCHES {
            hash.update(name.as_bytes());
            hash.update(b"=");
            if let Some(value) = std::env::var_os(name) {
                hash.update(value.as_encoded_bytes());
            }
            hash.update(&[0]);
        }
        // And which clean-up passes ran over the translated code.
        hash.update(&larp_shader::emit::shader_opt().to_le_bytes());
        let identity=hash.finalize();
        tracing::info!(fingerprint=%identity.to_hex(),key_version=CACHE_KEY_VERSION,
            abi_epoch=TRANSLATOR_ABI_EPOCH,shader_opt=larp_shader::emit::shader_opt(),
            wave32=larp_shader::emit::host_uses_wave32(),
            view_limit=larp_shader::emit::view_heap_limit(),title_limit=larp_shader::emit::view_title_limit(),
            "shader cache: semantic identity");
        *identity.as_bytes()
    })
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| larp_shader::emit::translate(c).map_err(|e| e.to_string());
    translation(container, "shader.dxil", translate)
}

/// The quad mask variant of a pixel program's translation
/// (`larp_shader::emit::translate_quad_masked`), from the cache when there
/// is one: an entry of its own, beside the program's translation.
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| larp_shader::emit::translate_quad_masked(c).map_err(|e| e.to_string());
    translation(container, "shader-quad-mask.dxil", translate)
}

fn translation(
    container: &[u8],
    id: &'static str,
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    match CACHE.get() {
        Some(cache) => cached(
            cache,
            id,
            build(),
            larp_shader::emit::host_uses_wave32(),
            larp_shader::emit::differs_by_diagnostics(container),
            &larp_shader::emit::rules_for(container),
            container,
            translate,
        ),
        None => translate(container),
    }
}

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`larp_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`larp_shader::emit::rules_for`).
fn cached(
    cache: &Cache,
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    // Keep a stable, versioned converter key stream, without
    // copying the whole guest container into a temporary concatenation.
    let key = CacheKey::from_parts(id, CACHE_KEY_VERSION, &[build, &[u8::from(wave32)],
        &[u8::from(diagnostics)], rules, container]);
    let (shader, built) = cache.get_or_build(key, |bytes| {
        let _zone = larp_tracy::zone!("shader cache: decode");
        decode(bytes)
    }, || {
        let shader = translate(container).map_err(anyhow::Error::msg)?;
        let _zone = larp_tracy::zone!("shader cache: encode");
        let bytes = encode(&shader);
        Ok((shader, bytes))
    }).map_err(|e| format!("{e:#}"))?;
    let (counter, what) = if built { (&MISSES, "translated and cached") }
        else { (&HITS, "from the cache") };
    counter.fetch_add(1, Ordering::Relaxed);
    tracing::trace!("shader cache: {what}");
    Ok(shader)
}

mod codec;
use codec::{decode, encode};

#[cfg(test)]
#[path = "../../larp-shader/tests/page_boundaries/dispatch.rs"]
mod page_boundary;

#[cfg(test)]
#[test]
#[ignore = "requires D3D12 with shader model 6.6"]
fn page_boundary_shader_cache_replays_dispatch() {
    use larp_shader::emit::{self, host::Host};

    let host = Host::new().expect("D3D12 host");
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("larp-shader-boundary-{}-{unique}", std::process::id()));
    let cache = Cache::open(&dir).expect("create empty shader cache");
    let lookup = |cache: &Cache, container: &[u8], translate: fn(&[u8]) -> Result<HostShader, String>| {
        let build = build();
        let started = std::time::Instant::now();
        let shader = cached(
            cache,
            "shader.dxil",
            build,
            emit::host_uses_wave32(),
            emit::differs_by_diagnostics(container),
            &emit::rules_for(container),
            container,
            translate,
        )
        .expect("load shader translation");
        println!("shader cache lookup: {:.3} ms, {} DXIL bytes",
            started.elapsed().as_secs_f64() * 1000.0, shader.dxil.len());
        shader
    };

    let before = counts();
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |bytes| emit::translate(bytes).map_err(|e| e.to_string()))
    });
    assert_eq!(counts(), (before.0, before.1 + 1), "cold dispatch must translate");

    let cache = Cache::open(&dir).expect("reopen populated shader cache");
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |_| panic!("disk cache did not serve the translation"))
    });
    assert_eq!(counts(), (before.0 + 1, before.1 + 1), "warm dispatch must load from disk");
    std::fs::remove_dir_all(dir).expect("remove test shader cache");
}


#[cfg(test)]
#[test]
fn semantic_identity_tracks_sources_codec_and_epoch() {
    let identity = |sources, epoch| source_identity(sources, epoch).finalize();
    assert_eq!(identity(["translator", "codec"], 1), identity(["translator", "codec"], 1));
    assert_ne!(identity(["translator", "codec"], 1), identity(["translator2", "codec"], 1));
    assert_ne!(identity(["translator", "codec"], 1), identity(["translator", "codec2"], 1));
    assert_ne!(identity(["translator", "codec"], 1), identity(["translator", "codec"], 2));
    assert_ne!(identity(["ab", "c"], 1), identity(["a", "bc"], 1));
}


#[cfg(test)]
#[test]
fn dependency_identity_ignores_workspace_version_but_tracks_external_changes() {
    let lock = include_str!("../../../Cargo.lock");
    let manifest = include_str!("../../larp-shader/Cargo.toml");
    let updated = lock.split("\n[[package]]").map(|package| {
        if package.lines().any(|line| line.starts_with("source = ")) {
            package.to_owned()
        } else {
            package.replace(&format!("version = {:?}", env!("CARGO_PKG_VERSION")), r#"version = "999.0.0""#)
        }
    }).collect::<Vec<_>>().join("\n[[package]]");
    assert_ne!(lock,updated);
    let actual = dependency_identity(lock,manifest);
    assert_eq!(actual,dependency_identity(&updated,manifest));
    let changed = lock.replacen("checksum = \"", "checksum = \"changed-",1);
    assert_ne!(actual,dependency_identity(&changed,manifest));
    assert_ne!(actual,dependency_identity(lock,&format!("{manifest}\n# changed feature declaration")));
}

#[cfg(test)]
#[test]
fn print_semantic_cache_identity() { println!("shader_cache_identity={}",blake3::Hash::from_bytes(*build()).to_hex()); }

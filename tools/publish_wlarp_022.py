from pathlib import Path
import zipfile, io, json, hashlib, subprocess, copy, datetime, os
root=Path(__file__).resolve().parent.parent
repo=root.parent/'sunwardWeb/Repository/Engines/wlarp'
old=repo/'0.2.1'
version='0.2.2'
name=f'wlarp-{version}-windows-nvidia-full.zip'
dest=repo/version
index=repo/'index.json'
def sha(b): return hashlib.sha256(b).hexdigest()
def file_sha(p):
 h=hashlib.sha256()
 with p.open('rb') as f:
  for b in iter(lambda:f.read(1048576),b''):h.update(b)
 return h.hexdigest()
exe=root/'target/release/larp.exe'
r=subprocess.run([str(exe),'--version'],capture_output=True,text=True,timeout=10)
assert r.returncode==0 and r.stdout.strip()=='larp '+version,(r.returncode,r.stdout)
assert 'version = "0.2.2"' in (root/'Cargo.toml').read_text()
original_index=index.read_bytes()
idx=json.loads(original_index.decode('utf-8-sig'))
assert not any(v['version']==version for v in idx['versions']), 'already indexed'
assert not dest.exists(), dest
meta=json.loads((old/'metadata.json').read_text(encoding='utf-8-sig'))
assert len(meta['packages'])==1
pkg=meta['packages'][0]
prior=old/pkg['file']
assert file_sha(prior)==pkg['sha256'],'prior archive hash mismatch'
stamp=datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
# Verified SDL3 x64 dependency from the local LARP 3.0.0 archive.
sdl_repo=repo.parent/'larp/3.0.0'
sdl_pkg=json.loads((sdl_repo/'metadata.json').read_text(encoding='utf-8-sig'))['packages'][0]
sdl_archive=sdl_repo/sdl_pkg['file']
assert file_sha(sdl_archive)==sdl_pkg['sha256']
with zipfile.ZipFile(sdl_archive) as sz:
 sdl=sz.read('Larp/bin/SDL3.dll')
 notices=sz.read('Larp/THIRD-PARTY-NOTICES.txt')
assert sha(sdl)=='66844f10251cc1c10619ed5d8e4e3224f564900ee6d69ba87d63de782addae40'
stage=repo/('.stage-'+version)
stage.mkdir(exist_ok=False)
source=io.BytesIO()
with zipfile.ZipFile(prior) as z:
 with zipfile.ZipFile(io.BytesIO(z.read('Larp/source/wlarp-source-0.2.1.zip'))) as prev:
  files={n.removeprefix('wlarp/') for n in prev.namelist() if not n.endswith('/')}
  # All pre-existing replacement source files must match before reusing their compiled shader payload.
  for n in files:
   if n.startswith('shaders/replace/'):
    assert (root/n).read_bytes()==prev.read('wlarp/'+n),f'changed replacement shader: {n}'
  for base in ('apps','crates'):
   files.update(x.relative_to(root).as_posix() for x in (root/base).rglob('*.rs') if 'target' not in x.relative_to(root).parts)
  files.update(['tools/publish_wlarp_022.py','tools/compare_gpu_runs.py','tools/bench_release_ranges.rs','tools/Run-V11Acceptance.ps1','tools/profile_gpu_critical_path.py','tools/warmup-scope-option.json'])
  with zipfile.ZipFile(source,'w',zipfile.ZIP_DEFLATED,compresslevel=6) as out:
   for n in sorted(files):
    f=root/n
    assert f.is_file(),f'missing source {n}'
    out.write(f,'wlarp/'+n)
  required=['crates/larp-gpu/src/descriptor/indirection.rs','crates/larp-gpu/src/descriptor/host/dynamic_allocator.rs','crates/larp-gpu/src/host/card_clock.rs','crates/larp-gpu/src/host/release_ranges.rs','crates/larp-shader/src/emit/lower/vector_ops.rs','crates/larp-shader/src/emit/lower/memory_access.rs','crates/larp-shader/src/emit/lower/descriptor_resolution.rs','crates/larp-shader/src/emit/bitcode/schedule.rs','tools/bench_release_ranges.rs']
  required.extend(['crates/larp-shader/src/emit/lower/control_flow.rs','crates/larp-shader/src/emit/lower/buffer_ops.rs','crates/larp-shader/src/emit/lower/image_ops.rs','crates/larp-gpu/src/host/scratch_views.rs'])
  required.extend(['crates/larp-hle/src/mousehook.rs','crates/larp-hle/src/modules/gameinput/mouse.rs','crates/larp-gpu/src/host/side_recording.rs','crates/larp-gpu/src/host/submission_lists.rs','tools/profile_gpu_critical_path.py','tools/Run-V11Acceptance.ps1'])
  assert set(required).issubset(files)
  source_bytes=source.getvalue()
  source_name=f'Larp/source/wlarp-source-{version}.zip'
  output=stage/name
  with zipfile.ZipFile(output,'w',zipfile.ZIP_DEFLATED,compresslevel=3) as out:
   for item in z.infolist():
    n=item.filename
    if n in ('Larp/bin/larp.exe','Larp/README.txt','Larp/BUILD.txt','Larp/CHANGELOG-0.2.1.md','Larp/source/wlarp-source-0.2.1.zip','Larp/bin/SDL3.dll','Larp/SDL3-source-notices.txt'):continue
    out.writestr(item,z.read(n))
   out.write(exe,'Larp/bin/larp.exe')
   out.writestr('Larp/bin/SDL3.dll',sdl)
   out.writestr('Larp/SDL3-source-notices.txt',notices)
   out.writestr(source_name,source_bytes)
   out.writestr('Larp/README.txt',"WLARP 0.2.2 V12.5: parallel DXIL writers, adaptive backlog admission, semantic cache identity, historical PSO priority, optional translation lookahead and root signature caching. Experimental features opt-in. Full catalog hardware acceptance pending. No game files included.")
   out.writestr('Larp/BUILD.txt',f'WLARP 0.2.2\nRelease build exit 0; 44.67 s.\nEXE SHA256: {file_sha(exe)}\nSource SHA256: {sha(source_bytes)}\nSDL3 SHA256: {sha(sdl)}\nGPU 235, Shader 58, Pipeline 7 passed; 20 ignored.\n')
   out.writestr('Larp/CHANGELOG-0.2.2.md',"# WLARP 0.2.2 V12.5\n- Parallel DXIL writer pool (1-8, default 4), 32 registry shards; 64 MiB, 4096 entries.\n- Typed cache, persistent metadata, release-independent semantic fingerprint, root signature deduplication, bounded translation lookahead.\n- 300 regression tests passed, 20 ignored. Cross-version fingerprint matched in separate test builds. Full catalog and cross-release GPU replay pending.\n- Optional: LARP_ASYNC_SHADER_CACHE=1; LARP_SHADER_CACHE_WRITERS=4; LARP_PRELOAD_SCOPE=used; LARP_ADAPTIVE_PRELOAD=1; LARP_SHADER_ACCESS_CACHE=1; LARP_ROOT_SIGNATURE_CACHE=1; LARP_TRANSLATION_PREFETCH=1.\n- Experimental features opt-in. Prior published 0.2.1 uses older cache key scheme.\n")
  with zipfile.ZipFile(output) as out:
   assert out.testzip() is None
   assert sha(out.read('Larp/bin/larp.exe'))==file_sha(exe)
   assert sha(out.read(source_name))==sha(source_bytes)
   assert sha(out.read('Larp/bin/SDL3.dll'))==sha(sdl)
   names=[x.filename.rstrip('/') for x in out.infolist()]
   assert len({n.casefold() for n in names})==len(names)
   assert all(n.startswith('Larp/') and all(t not in ('','.','..') and ':' not in t and chr(92) not in t for t in n.split('/')) for n in names)
   assert all((x.external_attr>>16)&0o170000!=0o120000 for x in out.infolist())
   print('ZIP verified',len(out.infolist()),'entries',flush=True)
pkg.update(file=name,size=output.stat().st_size,sha256=file_sha(output))
meta.update(version=version,published_at=stamp,description="WLARP 0.2.2 V12.5: parallel DXIL writers, adaptive backlog admission, semantic cache identity, historical PSO priority, optional translation lookahead and root signature caching. Experimental features opt-in. Full catalog hardware acceptance pending. No game files included.",enabled=True)
record={k:v for k,v in meta.items() if k!='schema'}
idx['versions'].insert(0,record)
(stage/'metadata.json').write_text(json.dumps(meta,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
assert index.read_bytes()==original_index, 'index changed during packaging'
assert not dest.exists(),dest
stage.rename(dest)
backup=index.with_name('index.json.bak-before-0.2.2-'+stamp.replace(':','').replace('-',''))
backup.write_bytes(original_index)
tmp=index.with_name('index.json.tmp-0.2.2')
tmp.write_text(json.dumps(idx,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
os.replace(tmp,index)
verify=json.loads(index.read_text())
assert verify['versions'][0]['version']==version
assert file_sha(dest/name)==verify['versions'][0]['packages'][0]['sha256']
print('PUBLISHED',dest/name,pkg['size'],pkg['sha256'],flush=True)

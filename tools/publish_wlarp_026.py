from pathlib import Path
import zipfile, io, json, hashlib, subprocess, copy, datetime, os
root=Path(__file__).resolve().parent.parent
repo=root.parent/'sunwardWeb/Repository/Engines/wlarp'
old=repo/'0.2.5'
version='0.2.6'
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
assert 'version = "0.2.6"' in (root/'Cargo.toml').read_text()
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
 with zipfile.ZipFile(io.BytesIO(z.read('Larp/source/wlarp-source-0.2.5.zip'))) as prev:
  files={n.removeprefix('wlarp/') for n in prev.namelist() if not n.endswith('/')}
  # All pre-existing replacement source files must match before reusing their compiled shader payload.
  for n in files:
   if n.startswith('shaders/replace/'):
    assert (root/n).read_bytes()==prev.read('wlarp/'+n),f'changed replacement shader: {n}'
  for base in ('apps','crates'):
   files.update(x.relative_to(root).as_posix() for x in (root/base).rglob('*.rs') if 'target' not in x.relative_to(root).parts)
  files.update(['tools/publish_wlarp_026.py','tools/compare_gpu_runs.py','tools/bench_release_ranges.rs','tools/Run-V11Acceptance.ps1','tools/profile_gpu_critical_path.py','tools/warmup-scope-option.json','tools/Run-V129Capture.ps1'])
  with zipfile.ZipFile(source,'w',zipfile.ZIP_DEFLATED,compresslevel=6) as out:
   for n in sorted(files):
    f=root/n
    assert f.is_file(),f'missing source {n}'
    out.write(f,'wlarp/'+n)
  required=['crates/larp-gpu/src/descriptor/indirection.rs','crates/larp-gpu/src/descriptor/host/dynamic_allocator.rs','crates/larp-gpu/src/host/card_clock.rs','crates/larp-gpu/src/host/release_ranges.rs','crates/larp-shader/src/emit/lower/vector_ops.rs','crates/larp-shader/src/emit/lower/memory_access.rs','crates/larp-shader/src/emit/lower/descriptor_resolution.rs','crates/larp-shader/src/emit/bitcode/schedule.rs','tools/bench_release_ranges.rs']
  required.extend(['crates/larp-shader/src/emit/lower/control_flow.rs','crates/larp-shader/src/emit/lower/buffer_ops.rs','crates/larp-shader/src/emit/lower/image_ops.rs','crates/larp-gpu/src/host/scratch_views.rs'])
  required.extend(['crates/larp-hle/src/mousehook.rs','crates/larp-hle/src/modules/gameinput/mouse.rs','crates/larp-gpu/src/host/side_recording.rs','crates/larp-gpu/src/host/submission_lists.rs','tools/profile_gpu_critical_path.py','tools/Run-V11Acceptance.ps1'])
  required.extend(['crates/larp-gpu/src/host/stream_uploads.rs','crates/larp-gpu/src/pipeline/make/queue.rs'])
  required.extend(['crates/larp-gpu/src/draw/execute_indirect.rs','crates/larp-gpu/src/pipeline/created/catalog_io.rs','crates/larp-gpu/src/pipeline/created/shader_catalog.rs'])
  assert set(required).issubset(files)
  source_bytes=source.getvalue()
  source_name=f'Larp/source/wlarp-source-{version}.zip'
  output=stage/name
  with zipfile.ZipFile(output,'w',zipfile.ZIP_DEFLATED,compresslevel=3) as out:
   for item in z.infolist():
    n=item.filename
    if n in ('Larp/bin/larp.exe','Larp/README.txt','Larp/BUILD.txt','Larp/CHANGELOG-0.2.5.md','Larp/source/wlarp-source-0.2.5.zip','Larp/bin/SDL3.dll','Larp/SDL3-source-notices.txt'):continue
    out.writestr(item,z.read(n))
   out.write(exe,'Larp/bin/larp.exe')
   out.writestr('Larp/bin/SDL3.dll',sdl)
   out.writestr('Larp/SDL3-source-notices.txt',notices)
   out.writestr(source_name,source_bytes)
   out.writestr('Larp/README.txt','WLARP 0.2.6 V12.9: typed cache single lookup, explicit semantic fingerprint and cache miss reasons, controlled GPU capture runner, opt-in warmup scope. Full gameplay and full cache replay acceptance pending. No game files included.')
   out.writestr('Larp/BUILD.txt',f'WLARP 0.2.6\nRelease compile 45.99 s; incremental recheck exit 0 and version verified.\nEXE SHA256: {file_sha(exe)}\nSource SHA256: {sha(source_bytes)}\nSDL3 SHA256: {sha(sdl)}\nGPU 241, Shader 58, Pipeline 8 passed; 21 ignored.\n')
   out.writestr('Larp/CHANGELOG-0.2.6.md','# WLARP 0.2.6 V12.9\nWLARP 0.2.6 V12.9: typed cache single lookup, explicit semantic fingerprint and cache miss reasons, controlled GPU capture runner, opt-in warmup scope. Full gameplay and full cache replay acceptance pending. No game files included.\nTyped lookup takes the per-key gate before one read, counts disk/pending/absent/invalid/io outcomes. Semantic identity preserved in separate 0.2.5 and 0.2.6 test binaries. Isolated native D3D12 shader cache replay passed. Warmup scope is opt-in; other experimental features remain available via tools/Run-V129Capture.ps1. Existing launcher settings retained. FPS and full warmup acceleration not measured.\n')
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
scope=json.loads((root/'tools/warmup-scope-option.json').read_text(encoding='utf-8-sig'))
assert scope['id']=='preload-scope' and all(x['id']!=scope['id'] for x in pkg['settings'])
assert all(set(v['env'])=={'LARP_PRELOAD_SCOPE'} and v['env']['LARP_PRELOAD_SCOPE'] in ('all','used') for v in scope['choices'])
assert len(pkg['settings'])<80
pkg['settings'].append(scope)
pkg.update(file=name,size=output.stat().st_size,sha256=file_sha(output))
meta.update(version=version,published_at=stamp,description='WLARP 0.2.6 V12.9: typed cache single lookup, explicit semantic fingerprint and cache miss reasons, controlled GPU capture runner, opt-in warmup scope. Full gameplay and full cache replay acceptance pending. No game files included.',enabled=True)
record={k:v for k,v in meta.items() if k!='schema'}
idx['versions'].insert(0,record)
(stage/'metadata.json').write_text(json.dumps(meta,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
assert index.read_bytes()==original_index, 'index changed during packaging'
assert not dest.exists(),dest
stage.rename(dest)
backup=index.with_name('index.json.bak-before-0.2.6-'+stamp.replace(':','').replace('-',''))
backup.write_bytes(original_index)
tmp=index.with_name('index.json.tmp-0.2.6')
tmp.write_text(json.dumps(idx,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
os.replace(tmp,index)
verify=json.loads(index.read_text())
assert verify['versions'][0]['version']==version
assert file_sha(dest/name)==verify['versions'][0]['packages'][0]['sha256']
print('PUBLISHED',dest/name,pkg['size'],pkg['sha256'],flush=True)

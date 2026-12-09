from pathlib import Path
import zipfile, io, json, hashlib, subprocess, copy, datetime, os
root=Path(__file__).resolve().parent.parent
repo=root.parent/'sunwardWeb/Repository/Engines/wlarp'
old=repo/'0.1.9'
version='0.2.0'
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
assert 'version = "0.2.0"' in (root/'Cargo.toml').read_text()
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
stage=repo/('.stage-'+version)
stage.mkdir(exist_ok=False)
source=io.BytesIO()
with zipfile.ZipFile(prior) as z:
 with zipfile.ZipFile(io.BytesIO(z.read('Larp/source/wlarp-source-0.1.9.zip'))) as prev:
  files={n.removeprefix('wlarp/') for n in prev.namelist() if not n.endswith('/')}
  # All pre-existing replacement source files must match before reusing their compiled shader payload.
  for n in files:
   if n.startswith('shaders/replace/'):
    assert (root/n).read_bytes()==prev.read('wlarp/'+n),f'changed replacement shader: {n}'
  for base in ('apps','crates'):
   files.update(x.relative_to(root).as_posix() for x in (root/base).rglob('*.rs') if 'target' not in x.relative_to(root).parts)
  files.update(['tools/publish_wlarp_020.py','tools/compare_gpu_runs.py','tools/bench_release_ranges.rs'])
  with zipfile.ZipFile(source,'w',zipfile.ZIP_DEFLATED,compresslevel=6) as out:
   for n in sorted(files):
    f=root/n
    assert f.is_file(),f'missing source {n}'
    out.write(f,'wlarp/'+n)
  required=['crates/larp-gpu/src/descriptor/indirection.rs','crates/larp-gpu/src/descriptor/host/dynamic_allocator.rs','crates/larp-gpu/src/host/card_clock.rs','crates/larp-gpu/src/host/release_ranges.rs','crates/larp-shader/src/emit/lower/vector_ops.rs','crates/larp-shader/src/emit/lower/memory_access.rs','crates/larp-shader/src/emit/lower/descriptor_resolution.rs','crates/larp-shader/src/emit/bitcode/schedule.rs','tools/bench_release_ranges.rs']
  required.extend(['crates/larp-shader/src/emit/lower/control_flow.rs','crates/larp-shader/src/emit/lower/buffer_ops.rs','crates/larp-shader/src/emit/lower/image_ops.rs','crates/larp-gpu/src/host/scratch_views.rs'])
  assert set(required).issubset(files)
  source_bytes=source.getvalue()
  source_name=f'Larp/source/wlarp-source-{version}.zip'
  output=stage/name
  with zipfile.ZipFile(output,'w',zipfile.ZIP_DEFLATED,compresslevel=3) as out:
   for item in z.infolist():
    n=item.filename
    if n in ('Larp/bin/larp.exe','Larp/README.txt','Larp/BUILD.txt','Larp/CHANGELOG-0.1.9.md','Larp/source/wlarp-source-0.1.9.zip'):continue
    out.writestr(item,z.read(n))
   out.write(exe,'Larp/bin/larp.exe')
   out.writestr(source_name,source_bytes)
   out.writestr('Larp/README.txt','WLARP 0.2.0 - experimental Windows x64 NVIDIA. Native Architecture V11. Modular shader lowering, bounded thread-local range index and checked scratch alignment. Compatible launcher settings retained. Experimental SIMD, descriptor capture and shader optimizations are opt-in. No game files included. Hardware FPS acceptance pending.\n')
   out.writestr('Larp/BUILD.txt',f'WLARP 0.2.0\nBuild: cargo build --locked --offline --release -p larp\nThin LTO; release exit 0; no compiler warnings; version verified.\nEXE SHA256: {file_sha(exe)}\nSource SHA256: {sha(source_bytes)}\nVersion 0.2.0 regressions: GPU 224 passed, shader 58 passed, pipeline 2 passed, 18 ignored; Cargo test exit 0. Workspace check reported completion. Hardware FPS acceptance pending.\n')
   out.writestr('Larp/CHANGELOG-0.2.0.md','# WLARP 0.2.0 - Native Architecture V11\n\n- Split control flow, buffer operations and image operations from the main DXIL lowering module.\n- Extract command-list scratch upload and borrowed view methods.\n- Reuse bounded thread-local HashSet capacity for large exact-range merges, with reentrant handling and RAII cleanup.\n- Reject scratch size alignment overflow.\n- Add regressions for nested merges, retained index capacity, and overflow.\n- CPU A/B benchmark against 0.1.9: mixed 1024 ranges 41.932 to 20.674 microseconds; mixed 4096 ranges 102.317 to 85.060 microseconds. Synthetic measurements only.\n- Default shader mask 127, existing replacement shader ABI and launcher settings retained.\n- GPU descriptor indirection remains diagnostic-only. Hardware FPS acceptance pending.\n')
  with zipfile.ZipFile(output) as out:
   assert out.testzip() is None
   assert sha(out.read('Larp/bin/larp.exe'))==file_sha(exe)
   assert sha(out.read(source_name))==sha(source_bytes)
   print('ZIP verified',len(out.infolist()),'entries',flush=True)
pkg.update(file=name,size=output.stat().st_size,sha256=file_sha(output))
meta.update(version=version,published_at=stamp,description='Experimental WLARP 0.2.0: Native Architecture V11; modular shader control flow, buffer and image lowering, scratch views, bounded TLS range index reuse and checked scratch alignment. Hardware FPS acceptance pending.',enabled=True)
record={k:v for k,v in meta.items() if k!='schema'}
idx['versions'].insert(0,record)
(stage/'metadata.json').write_text(json.dumps(meta,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
assert index.read_bytes()==original_index, 'index changed during packaging'
assert not dest.exists(),dest
stage.rename(dest)
backup=index.with_name('index.json.bak-before-0.2.0-'+stamp.replace(':','').replace('-',''))
backup.write_bytes(original_index)
tmp=index.with_name('index.json.tmp-0.2.0')
tmp.write_text(json.dumps(idx,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
os.replace(tmp,index)
verify=json.loads(index.read_text())
assert verify['versions'][0]['version']==version
assert file_sha(dest/name)==verify['versions'][0]['packages'][0]['sha256']
print('PUBLISHED',dest/name,pkg['size'],pkg['sha256'],flush=True)

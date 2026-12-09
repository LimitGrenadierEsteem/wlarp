from pathlib import Path
import zipfile, io, json, hashlib, subprocess, copy, datetime, os
root=Path(__file__).resolve().parent.parent
repo=root.parent/'sunwardWeb/Repository/Engines/wlarp'
old=repo/'0.1.7'
version='0.1.8'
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
assert 'version = "0.1.8"' in (root/'Cargo.toml').read_text()
idx=json.loads(index.read_text(encoding='utf-8-sig'))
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
 with zipfile.ZipFile(io.BytesIO(z.read('Larp/source/wlarp-source-0.1.7.zip'))) as prev:
  files={n.removeprefix('wlarp/') for n in prev.namelist() if not n.endswith('/')}
  # All pre-existing replacement source files must match before reusing their compiled shader payload.
  for n in files:
   if n.startswith('shaders/replace/'):
    assert (root/n).read_bytes()==prev.read('wlarp/'+n),f'changed replacement shader: {n}'
  for base in ('apps','crates'):
   files.update(x.relative_to(root).as_posix() for x in (root/base).rglob('*.rs') if 'target' not in x.relative_to(root).parts)
  files.update(['tools/publish_wlarp_018.py','tools/compare_gpu_runs.py'])
  with zipfile.ZipFile(source,'w',zipfile.ZIP_DEFLATED,compresslevel=6) as out:
   for n in sorted(files):
    f=root/n
    assert f.is_file(),f'missing source {n}'
    out.write(f,'wlarp/'+n)
  source_bytes=source.getvalue()
  source_name=f'Larp/source/wlarp-source-{version}.zip'
  output=stage/name
  with zipfile.ZipFile(output,'w',zipfile.ZIP_DEFLATED,compresslevel=3) as out:
   for item in z.infolist():
    n=item.filename
    if n in ('Larp/bin/larp.exe','Larp/README.txt','Larp/BUILD.txt','Larp/CHANGELOG-0.1.7.md','Larp/source/wlarp-source-0.1.7.zip'):continue
    out.writestr(item,z.read(n))
   out.write(exe,'Larp/bin/larp.exe')
   out.writestr(source_name,source_bytes)
   out.writestr('Larp/README.txt','WLARP 0.1.8 - experimental Windows x64 NVIDIA. Native Async Execution V4-V7. Compatible launcher settings retained. Experimental SIMD and shader optimizations are opt-in. No game files included. Hardware FPS acceptance pending.\n')
   out.writestr('Larp/BUILD.txt',f'WLARP 0.1.8\nBuild: cargo build --locked --offline --release -p larp\nThin LTO; release exit 0; no compiler warnings; version verified.\nEXE SHA256: {file_sha(exe)}\nSource SHA256: {sha(source_bytes)}\nPre-version-bump V7 regressions: GPU 214 passed, shader 52 passed, pipeline 2 passed, 18 ignored; direct EXE exit 0 with experimental flags. Hardware FPS acceptance pending.\n')
   out.writestr('Larp/CHANGELOG-0.1.8.md','# WLARP 0.1.8 - Native Async Execution V4-V7\n\n- Immutable descriptor identity, resource validation under publication stripe, concurrent registry reads.\n- Separate DIRECT/COPY allocator pools and frame-local capacity reuse.\n- Queue-local Top-20 PSO timestamp attribution and ray tracing stage profiling.\n- Adjacent identical global barrier deduplication.\n- Opt-in AVX-512 dirty-range processing and immutable BLAS table upload reuse.\n- Fixed next-fit descriptor search across the cursor.\n- Opt-in descriptor capacity and static DXIL instruction telemetry.\n- Experimental unsigned power-of-two division strength reduction.\n\nDefault shader mask remains 127; experimental mask 255. AVX2 remains default. Existing launcher option schema retained. Hardware FPS and full gameplay acceptance pending.\n')
  with zipfile.ZipFile(output) as out:
   assert out.testzip() is None
   assert sha(out.read('Larp/bin/larp.exe'))==file_sha(exe)
   assert sha(out.read(source_name))==sha(source_bytes)
   print('ZIP verified',len(out.infolist()),'entries',flush=True)
pkg.update(file=name,size=output.stat().st_size,sha256=file_sha(output))
meta.update(version=version,published_at=stamp,description='Experimental WLARP 0.1.8: Native Async Execution V4-V7, descriptor allocator and registry improvements, GPU PSO profiling, optional AVX-512 and DXIL strength reduction, BLAS upload reuse.',enabled=True)
record={k:v for k,v in meta.items() if k!='schema'}
idx['versions'].insert(0,record)
(stage/'metadata.json').write_text(json.dumps(meta,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
assert not dest.exists(),dest
stage.rename(dest)
backup=index.with_name('index.json.bak-before-0.1.8-'+stamp.replace(':','').replace('-',''))
backup.write_bytes(index.read_bytes())
tmp=index.with_name('index.json.tmp-0.1.8')
tmp.write_text(json.dumps(idx,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
os.replace(tmp,index)
verify=json.loads(index.read_text())
assert verify['versions'][0]['version']==version
assert file_sha(dest/name)==verify['versions'][0]['packages'][0]['sha256']
print('PUBLISHED',dest/name,pkg['size'],pkg['sha256'],flush=True)

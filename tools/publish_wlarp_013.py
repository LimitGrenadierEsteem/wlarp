from pathlib import Path
import zipfile, io, json, hashlib, subprocess, copy, datetime, os
root=Path(__file__).resolve().parent.parent
repo=root.parent/'sunwardWeb/Repository/Engines/wlarp'
old=repo/'0.1.1'
version='0.1.3'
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
assert 'version = "0.1.3"' in (root/'Cargo.toml').read_text()
idx=json.loads(index.read_text(encoding='utf-8-sig'))
assert not any(v['version']==version for v in idx['versions']), 'already indexed'
meta=json.loads((old/'metadata.json').read_text(encoding='utf-8-sig'))
assert len(meta['packages'])==1
pkg=meta['packages'][0]
prior=old/pkg['file']
assert file_sha(prior)==pkg['sha256'],'prior archive hash mismatch'
stamp=datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
stage=repo/('.stage-'+version)
stage.mkdir(exist_ok=True)
source=io.BytesIO()
with zipfile.ZipFile(prior) as z:
 with zipfile.ZipFile(io.BytesIO(z.read('Larp/source/wlarp-source-0.1.1.zip'))) as prev:
  files={n.removeprefix('wlarp/') for n in prev.namelist() if not n.endswith('/')}
  # All pre-existing replacement source files must match before reusing their compiled shader payload.
  for n in files:
   if n.startswith('shaders/replace/'):
    assert (root/n).read_bytes()==prev.read('wlarp/'+n),f'changed replacement shader: {n}'
  for base in ('apps','crates'):
   files.update(x.relative_to(root).as_posix() for x in (root/base).rglob('*.rs') if 'target' not in x.relative_to(root).parts)
  files.add('tools/publish_wlarp_013.py')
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
    if n in ('Larp/bin/larp.exe','Larp/README.txt','Larp/BUILD.txt','Larp/CHANGELOG-0.1.1.md','Larp/source/wlarp-source-0.1.1.zip'):continue
    out.writestr(item,z.read(n))
   out.write(exe,'Larp/bin/larp.exe')
   out.writestr(source_name,source_bytes)
   out.writestr('Larp/README.txt','WLARP 0.1.3 - experimental Windows x64 NVIDIA package for Sunward. Includes the 0.1.2 range optimizations and 0.1.3 modularization and copy-back improvements. ScriptHookVI opt-in. Gameplay acceptance pending. No game files included.\n')
   out.writestr('Larp/BUILD.txt',f'WLARP 0.1.3\nBuild: cargo build --locked --offline --release -p larp\nCargo check --workspace --all-targets with diagnostics: PASS\nExecutable --version: PASS\nEXE SHA256: {file_sha(exe)}\nSource SHA256: {sha(source_bytes)}\nReplacement shader source unchanged versus 0.1.1; compatible compiled replacement payload retained.\nFull regression and gameplay acceptance not confirmed.\n')
   out.writestr('Larp/CHANGELOG-0.1.3.md','# WLARP 0.1.3\n\n- Extract frame meter, native window, shader type analysis, indirect signatures and RT compute kernels.\n- Share range coalescing with the draw path.\n- Stream changed runs directly to shadow memory copy-back, removing temporary allocation.\n- Stop native message pump on GetMessageW error.\n- Include 0.1.2 range handling fixes.\n- Experimental: gameplay acceptance pending.\n')
  with zipfile.ZipFile(output) as out:
   assert out.testzip() is None
   assert sha(out.read('Larp/bin/larp.exe'))==file_sha(exe)
   assert sha(out.read(source_name))==sha(source_bytes)
   print('ZIP verified',len(out.infolist()),'entries',flush=True)
pkg.update(file=name,size=output.stat().st_size,sha256=file_sha(output))
meta.update(version=version,published_at=stamp,description='Experimental WLARP 0.1.3: modular frame telemetry, native window, shader type analysis, indirect signature and RT compute kernels; shared range operations and streaming copy-back. Gameplay acceptance pending.',enabled=True)
record={k:v for k,v in meta.items() if k!='schema'}
idx['versions'].insert(0,record)
(stage/'metadata.json').write_text(json.dumps(meta,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
assert not dest.exists(),dest
stage.rename(dest)
backup=index.with_name('index.json.bak-before-0.1.3-'+stamp.replace(':','').replace('-',''))
backup.write_bytes(index.read_bytes())
tmp=index.with_name('index.json.tmp-0.1.3')
tmp.write_text(json.dumps(idx,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
os.replace(tmp,index)
verify=json.loads(index.read_text())
assert verify['versions'][0]['version']==version
assert file_sha(dest/name)==verify['versions'][0]['packages'][0]['sha256']
print('PUBLISHED',dest/name,pkg['size'],pkg['sha256'],flush=True)

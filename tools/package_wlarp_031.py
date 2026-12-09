"""Package verified WLARP 0.3.1 in the local Sunward version-directory repository."""
from pathlib import Path, PurePosixPath
import copy, datetime, hashlib, io, json, os, shutil, subprocess, tempfile, zipfile

ROOT = Path(__file__).resolve().parent.parent
REPO = ROOT.parent / "sunwardWeb/Repository/Engines/wlarp"
VERSION = "0.3.1"
PREV = "0.2.11"
EXPECTED_EXE = "d18a94ce81744aebcc9acc533c235e67b520841f365d834156f299a62877fb28"
NAME = f"wlarp-{VERSION}-windows-nvidia-full.zip"
EXE = ROOT / "target/release/larp.exe"
DEST = REPO / VERSION
DESC = ("WLARP 0.3.1 V14.1: persistent compute root recipe replay and repair of driver-rejected "
        "disk entries, persistent binding metadata, shared binding plans, root single-flight, zero-copy "
        "DXIL hashing and compact PSO index. Experimental features off by default. Full PSO direct replay "
        "and gameplay FPS improvement remain unverified. No game files included.")


def sha(data):
    return hashlib.sha256(data).hexdigest()

def file_sha(path):
    with path.open("rb") as f:
        h = hashlib.sha256()
        for chunk in iter(lambda: f.read(1024*1024), b""):
            h.update(chunk)
        return h.hexdigest()

def safe_names(z, prefix):
    seen = set()
    for item in z.infolist():
        n = item.filename.rstrip("/")
        assert n.startswith(prefix) and all(p not in ("", ".", "..") and ":" not in p and chr(92) not in p for p in n.split("/")), n
        assert n.casefold() not in seen, n
        seen.add(n.casefold())
        assert (item.external_attr >> 16) & 0o170000 != 0o120000, n

assert not DEST.exists(), DEST
assert f'version = "{VERSION}"' in (ROOT / "Cargo.toml").read_text()
assert file_sha(EXE) == EXPECTED_EXE
r = subprocess.run([str(EXE), "--version"], capture_output=True, text=True, timeout=10)
assert r.returncode == 0 and r.stdout.strip() == "larp " + VERSION, (r.returncode, r.stdout)
meta = json.loads((REPO/PREV/"metadata.json").read_text(encoding="utf-8-sig"))
assert meta["version"] == PREV and len(meta["packages"]) == 1
pkg = meta["packages"][0]
prior = REPO/PREV/pkg["file"]
assert file_sha(prior) == pkg["sha256"]
index = REPO/"index.json"
original_index = index.read_bytes()
idx = json.loads(original_index.decode("utf-8-sig"))
assert idx["id"] == "wlarp" and "versions" not in idx, "Unexpected repository index format"
stage = Path(tempfile.mkdtemp(prefix=".stage-0.3.1-", dir=REPO))
try:
    output = stage/NAME
    source_buf = io.BytesIO()
    old_source = f"Larp/source/wlarp-source-{PREV}.zip"
    source_name = f"Larp/source/wlarp-source-{VERSION}.zip"
    with zipfile.ZipFile(prior) as z:
        safe_names(z, "Larp/")
        with zipfile.ZipFile(io.BytesIO(z.read(old_source))) as prev:
            safe_names(prev,"wlarp/")
            files = {n.removeprefix("wlarp/") for n in prev.namelist() if not n.endswith("/")}
            for n in files:
                if n.startswith("shaders/replace/"):
                    assert (ROOT/n).read_bytes() == prev.read("wlarp/"+n), f"Changed replacement shader: {n}"
            for base in ("apps","crates"):
                files.update(p.relative_to(ROOT).as_posix() for p in (ROOT/base).rglob("*.rs")
                             if "target" not in p.relative_to(ROOT).parts)
            files.update(["tools/package_wlarp_031.py", "tools/Run-V129Capture.ps1"])
            required = {"crates/larp-gpu/src/pipeline/blobs/early_hint.rs",
                        "crates/larp-gpu/src/pipeline/blobs/compact_index.rs",
                        "crates/larp-gpu/src/pipeline/host/root_disk.rs",
                        "crates/larp-gpu/src/pipeline/host/compute_recipe.rs",
                        "crates/larp-gpu/src/pipeline/native_metadata.rs"}
            assert required <= files
            with zipfile.ZipFile(source_buf, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as out:
                for n in sorted(files):
                    f = ROOT/n
                    assert f.is_file(), f"Missing source {n}"
                    out.write(f, "wlarp/"+n)
        source_bytes = source_buf.getvalue()
        with zipfile.ZipFile(io.BytesIO(source_bytes)) as src:
            safe_names(src, "wlarp/")
            assert src.testzip() is None
            assert f'version = "{VERSION}"' in src.read("wlarp/Cargo.toml").decode()
            assert src.read("wlarp/Cargo.lock") == (ROOT/"Cargo.lock").read_bytes()
        excluded = {"Larp/bin/larp.exe", "Larp/README.txt", "Larp/BUILD.txt", old_source,
                    f"Larp/CHANGELOG-{PREV}.md"}
        with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED, compresslevel=3) as out:
            for item in z.infolist():
                if item.filename not in excluded:
                    out.writestr(copy.copy(item), z.read(item))
            out.write(EXE, "Larp/bin/larp.exe")
            out.writestr(source_name, source_bytes)
            out.writestr("Larp/README.txt", DESC+"\n")
            out.writestr("Larp/BUILD.txt", f"WLARP {VERSION}\nRelease build: 47.23 s; no compiler warnings; EXE version independently verified.\nEXE SHA256: {EXPECTED_EXE}\nSource SHA256: {sha(source_bytes)}\nTargeted tests on 0.2.10: four root-cache tests passed; hardware test ignored. Not rerun on 0.3.1.\n")
            out.writestr(f"Larp/CHANGELOG-{VERSION}.md", f"# WLARP {VERSION} V14.1\n\n{DESC}\n\nThis revision repairs rejected persistent compute root recipes.\n")
        with zipfile.ZipFile(output) as out:
            safe_names(out,"Larp/")
            assert out.testzip() is None
            assert sha(out.read("Larp/bin/larp.exe")) == EXPECTED_EXE
            assert sha(out.read(source_name)) == sha(source_bytes)
            for item in z.infolist():
                if item.filename not in excluded:
                    assert sha(out.read(item.filename)) == sha(z.read(item.filename)), item.filename
            print("ZIP verified",len(out.infolist()),"entries; source",len(files),"files",flush=True)
    # Preserve existing settings/defaults; expose opt-in features supported by this build.
    existing = {s["id"] for s in pkg["settings"]}
    for id_, label, env, desc in [
        ("early-blob-admission","Early PSO blob admission","LARP_EARLY_BLOB_ADMISSION",
         "Experimental. Defer eligible unused graphics PSOs via the persistent mapping. First run populates the index; later runs may benefit. Off by default."),
        ("persistent-root-signatures","Persistent root signatures","LARP_PERSISTENT_ROOT_SIGNATURES",
         "Experimental. Reuse verified serialized D3D12 root signatures across launches. Off by default."),
        ("root-signature-cache","In-memory root signature cache","LARP_ROOT_SIGNATURE_CACHE",
         "Experimental. Reuse native root signature objects within the current device. Off by default."),
        ("persistent-binding-metadata","Persistent binding metadata","LARP_PERSISTENT_BINDING_METADATA",
         "Experimental. Reuse parsed guest shader binding metadata across launches. Off by default.")]:
        if id_ not in existing:
            pkg["settings"].append(dict(id=id_,group="Performance",label=label,description=desc,
                choices=[dict(value="off",label="Off (default)",env={env:"0"}),
                         dict(value="on",label="On (experimental)",env={env:"1"})]))
    assert len(pkg["settings"]) == 70, len(pkg["settings"])
    assert len({o["id"] for o in pkg["settings"]}) == 70
    pkg.update(file=NAME,size=output.stat().st_size,sha256=file_sha(output))
    meta.update(version=VERSION,published_at=datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                description=DESC,enabled=True)
    (stage/"metadata.json").write_text(json.dumps(meta,ensure_ascii=False,indent=2)+"\n",encoding="utf-8")
    assert index.read_bytes() == original_index
    assert not DEST.exists()
    stage.rename(DEST)
    print("LOCAL RELEASE",DEST, pkg["size"],pkg["sha256"], "settings",len(pkg["settings"]),flush=True)
except BaseException:
    if stage.exists():
        shutil.rmtree(stage)
    raise

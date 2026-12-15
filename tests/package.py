"""Build a portable, offline Windows test bundle from a locked release build."""
from pathlib import Path
import hashlib
import json
import os
import shutil
import subprocess
import zipfile

ROOT = Path(__file__).resolve().parents[1]
os.chdir(ROOT)
metadata=json.loads(subprocess.check_output([
    'cargo','metadata','--format-version','1','--locked','--offline',
    '--filter-platform','x86_64-pc-windows-msvc']))
binary=Path(metadata['target_directory'])/'release'/'vesper.exe'
dist=ROOT/'dist'
dist.mkdir(exist_ok=True)
exe=dist/'Vesper.exe'
shutil.copyfile(binary,exe)
notes=['Vesper 0.3.0 | Third-party Rust packages and source notices',
    'Generated from the locked Cargo dependency graph. Build tools may also be listed.']
packages=sorted(metadata['packages'],key=lambda item:(item['name'],item['version']))
apache=next(Path(p['manifest_path']).parent/'LICENSE-APACHE' for p in packages if
            (Path(p['manifest_path']).parent/'LICENSE-APACHE').is_file())
for package in packages:
    if package['name']=='vesper': continue
    folder=Path(package['manifest_path']).parent
    head='\n'+('='*68)+'\n'+package['name']+' '+package['version']+'\n'
    notes.append(head+(package.get('license') or '')+'\nhttps://crates.io/crates/'+package['name']+'/'+package['version'])
    files=[p for p in folder.iterdir() if p.is_file() and p.name.upper().startswith(
        ('LICENSE','LICENCE','COPYING','NOTICE','COPYRIGHT','UNLICENSE'))]
    if package.get('license_file'):
        licpath=folder/package['license_file']
        if licpath.is_file() and licpath not in files: files.append(licpath)
    if not files:
        assert 'Apache-2.0' in package['license'],package['name']
        files=[apache]
    for p in sorted(files):
        notes.append(p.name+'\n'+p.read_text('utf-8',errors='replace'))
rnnoise=ROOT/'third_party'/'rnnoise'
assert hashlib.sha256((ROOT/'web'/'rnnoise.wasm').read_bytes()).hexdigest()=='677147b9248aedc0a00de79dc090d1ecead37c08c8bb773a790da16109d2c487'
for notice in ('README.md','LICENSE-jitsi-rnnoise-wasm.txt','LICENSE-rnnoise.txt'):
    notes.append('RNNoise / '+notice+'\n'+(rnnoise/notice).read_text(encoding='utf-8'))
licenses=dist/'Third party notices.txt'
licenses.write_text('\n'.join(notes),encoding='utf-8')
readme=dist/'Start here.txt'
shutil.copyfile(ROOT/'START.txt',readme)
zip_path=dist/'Vesper-Windows-x64.zip'
sha=lambda content: hashlib.sha256(content).hexdigest()
with zipfile.ZipFile(zip_path,'w',compression=zipfile.ZIP_DEFLATED,compresslevel=7) as zf:
    for item in [exe,readme,licenses]:
        zf.write(item,item.name)
with zipfile.ZipFile(zip_path) as zf:
    assert zf.testzip() is None
    assert sha(zf.read(exe.name))==sha(binary.read_bytes())
alias=dist/'Vesper-0.3.0-Windows-x64.zip'
shutil.copyfile(zip_path,alias)
lines=[]
for p in [exe,zip_path,alias]:
    lines.append(sha(p.read_bytes())+'  '+p.name)
    print(p,p.stat().st_size,lines[-1])
(dist/'SHA256SUMS.txt').write_text('\n'.join(lines)+'\n',encoding='utf8')

"""Save reproducible measurements after the packaged acceptance run."""
from pathlib import Path
import json
import hashlib
import zipfile
import shutil

root = Path(__file__).resolve().parents[1]
checks = root / 'checks'
dest = root / 'verification' / 'v0.2.2'
dest.mkdir(exist_ok=True)
read = lambda n: json.loads((checks/(n+'.json')).read_text('utf8'))
def read_log(n):
    b = (checks/n).read_bytes()
    return b.decode('utf16' if b.startswith(b'\xff\xfe') else 'utf8')
def sha(data):
    return hashlib.sha256(data).hexdigest()
exe = (checks/'package02'/'Vesper.exe').read_bytes()
zip_path = root/'dist'/'Vesper-Windows-x64.zip'
with zipfile.ZipFile(zip_path) as z:
    assert z.testzip() is None and z.read('Vesper.exe') == exe
assert (root/'dist'/'Vesper.exe').read_bytes() == exe
log = read_log('package02-accept.log')
for step in ('layouts','adaptive','friends','friends-online','invites','hangup','5k','native-tab','direct','relay'):
    assert 'PASS '+step+'\n' in log.replace('\r',''), step
assert '0 failed' in read_log('last-unit.log')
assert 'PASS over-limit' in read_log('package02-file.log')
for name in ['package02-accept.log','last-unit.log','package02-file.log','accept-hangup.log','accept-layouts.log','accept-adaptive.log']:
    content = read_log(name).replace('\r','')
    if name == 'last-unit.log':
        content = content[content.index('running 13 tests'):]
    (dest/name).write_text(content,'utf8')
names=['tab','friends-online','friends-loopback','online-canvas60','loopback-canvas5k','relay-canvas']
assert "PASS bad local key" in read_log("contacts.log")
(dest/"contacts.log").write_text(read_log("contacts.log").replace("\r",""),"utf8")
assert len(read("lens")["steps"]) >= 25
shutil.copyfile(checks/"lens.json",dest/"lens.json")
for name in [n+'.json' for n in names]+['detail-small.png','detail-sender.png','friends-wide.png','incoming-small.png','tab-view.png','tab-detail.png','home-375.png','home-1440.png']:
    shutil.copyfile(checks/name,dest/name)
rows=[]
for n in names[3:]:
    data=read(n)
    assert data['teardown'] and data['png'][0]>=3840
    readings=[str(s['width'])+'×'+str(s['height'])+' at '+str(s.get('fps','unknown')) for s in data['screen']['samples']]
    rows.append(f"| [{n}]({n}.json) | {data['route']} | "+', '.join(readings)+' |')
a,b=read('friends-loopback'),read('friends-online')
for result in (a,b):
    for key in ['savedReconnected','restartedBoth','declined','callerCancelled','repeatWithoutInvite','forgottenBlocked','mutualSave','adaptedToInjectedLoss','independentVolume']:
        assert result[key],key
tab=read('tab')
report=f"""# Vesper 0.2.2 · Windows x64 preview

Tested 15 December 2026 on one Windows machine using the executable extracted from the ZIP. [Acceptance run](package02-accept.log) · [Rust tests](last-unit.log) · [Adaptive controller](accept-adaptive.log) · [5 window layouts](accept-layouts.log).

## What worked

- [Saved call checks](contacts.log) verified that bad stored addresses do not stop the listener, ring codes stay private until acceptance, and removed or stale requests cannot be answered. The Rust tests include mismatched room and answering identities and a card replay across different calls.
- [Detail tests](lens.json) checked permission, sharpness, expiry and several window sizes using an isolated browser harness. The packaged call also exercised the full transport.

- [Loopback](friends-loopback.json) and [online](friends-online.json) each ran two Rust processes and two separate Edge contexts. The peers saved each other by agreement. After both Rust processes restarted, the same browser profiles could decline, cancel and answer without another code. A forgotten contact could no longer ring.
- The test injected a failed browser media state. The app then tore down its transport and established a fresh authenticated session. Time to connected was {a['recoveryMs']} ms locally and {b['recoveryMs']} ms online. The conversation survived. All capture was off until explicit reactivation. [21 normal hangups](accept-hangup.log) also passed, including recovery initiated from each role.
- The presenter authorized a [sharp snapshot](detail-small.png). The receiver decoded a {b['losslessDetail'][0]}×{b['losslessDetail'][1]} crop with no chat attachment. Revocation closed it. The app reacted to simulated receiver congestion. Separate volume controls were tested.
- In a [real Edge tab capture](tab.json) the receiver reported **{tab['received']['info']}** at one sample, with tab sound playing. The [viewer requested a snapshot](tab-detail.png) of {tab["crop"][0]}×{tab["crop"][1]} pixels and revocation dismissed it. Changing to 1080p produced {tab['retuned']} pixels of width. Closing the tab stopped sharing.
- Two-way synthetic Opus voice, cameras, chat, PNG transfer and file verification ran together. [File boundary check](package02-file.log) verified 64 MiB by SHA-256 and rejected one byte over the limit.

## Decoded video

Each entry gives received pixels and frames per second on a moving synthetic screen, sampled six times. The public relay was forced for the final run.

| Source | Path and RTT | Six receiver readings |
|---|---|---|
{chr(10).join(rows)}

These tests do not measure voice quality through physical microphones, gaming latency, a real Wi-Fi handoff, or calls between homes. Raw data include low frame rates. 120 fps is an experimental request. There is no guarantee of sustained 4K60, independent security audit or Discord comparison.

## Artifact SHA-256

- Windows ZIP `{sha(zip_path.read_bytes())}`
- Extracted executable `{sha(exe)}`
"""
(dest/'RESULTS.md').write_text(report,'utf8')
print(report)
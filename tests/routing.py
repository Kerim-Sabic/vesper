"""Two copies of Vesper. No microphone, personal data, or external recipient."""
import asyncio, json, os, subprocess, sys
from contextlib import asynccontextmanager
import websockets

@asynccontextmanager
async def client(exe, port, mode):
    env = dict(os.environ, VESPER_PORT=str(port), VESPER_TEST_MODE=mode)
    app = subprocess.Popen([exe,'--serve'],env=env,creationflags=getattr(subprocess,'CREATE_NO_WINDOW',0),stdout=subprocess.PIPE)
    try:
        assert b'Vesper' in await asyncio.to_thread(app.stdout.readline)
        url = f'127.0.0.1:{port}'
        async with websockets.connect('ws://'+url+'/socket',origin='http://'+url,proxy=None,max_size=64*1024*1024+8192) as ws:
            yield ws
    finally:
        app.terminate()
        app.wait(timeout=6)

async def expect(ws, what):
    async with asyncio.timeout(32):
        async for message in ws:
            m=json.loads(message)
            if m['type']=='ended':
                raise RuntimeError(m['reason'])
            if m['type']==what: return m
        raise RuntimeError("Connection closed")

async def test(exe,mode):
    async with client(exe,39280,mode) as host,client(exe,39281,mode) as friend:
        await host.send(json.dumps(dict(type='host')))
        code=(await expect(host,'invite'))['code']
        assert code.startswith("V1-")
        if mode=='loopback':
            import base64
            raw=bytearray(base64.urlsafe_b64decode(code[3:]+'=='))
            raw[33]^=1
            wrong='V1-'+base64.urlsafe_b64encode(raw).decode().rstrip('=')
            async with client(exe,39282,mode) as stranger:
                await stranger.send(json.dumps(dict(type='join',code=wrong)))
                try: await expect(stranger,'paired')
                except RuntimeError: pass
                else: raise AssertionError('wrong invite accepted')
        await friend.send(json.dumps(dict(type='join',code=code)))
        assert (await expect(host,'paired'))['initiator']
        assert not (await expect(friend,'paired'))['initiator']
        for src,dst in [(host,friend),(friend,host)]:
            p=dict(type='chat',text=os.urandom(12).hex())
            await src.send(json.dumps(p))
            assert (await expect(dst,'peer'))['event']==p
        route=await expect(host,'route')
        print(mode,route,flush=True)
        if mode=='relay': assert route['relay']
        if mode=='loopback': assert not route['relay']

async def main():
    for mode in sys.argv[2:]:
        await test(sys.argv[1],mode)

if __name__=='__main__':
    asyncio.run(main())

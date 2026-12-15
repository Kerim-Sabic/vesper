"""Local-only verification of the maximum file, over-limit rejection and recovery."""
import asyncio, hashlib, json, os, sys
from routing import client, expect

async def main(exe):
    async with client(exe,39271,'loopback') as a,client(exe,39272,'loopback') as b:
        await a.send('{"type":"host"}')
        code=(await expect(a,'invite'))['code']
        await b.send(json.dumps(dict(type='join',code=code)))
        await asyncio.gather(expect(a,'paired'),expect(b,'paired'))
        header=b'\x00\x05a.bin'
        data=os.urandom(64*1024*1024)
        digest=hashlib.sha256(data).hexdigest()
        await a.send(header+data)
        async with asyncio.timeout(60):
            async for packet in b:
                if isinstance(packet,bytes):
                    n=int.from_bytes(packet[:2],'big')
                    assert json.loads(packet[2:n+2])['digest']==digest
                    assert hashlib.sha256(memoryview(packet)[n+2:]).hexdigest()==digest
                    print('Verified',len(data),'bytes SHA-256',digest,flush=True)
                    break
            else: raise RuntimeError('Disconnected')
        await expect(a,'sent')
        await a.send(header+data+b'Z')
        await expect(a,'fileError')
        await b.send('{"type":"chat","text":"after limit"}')
        assert (await expect(a,'peer'))['event']['text']=='after limit'
        print('PASS over-limit rejected and chat still works')

asyncio.run(main(sys.argv[1]))

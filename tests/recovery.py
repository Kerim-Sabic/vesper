"""Stress normal hangups and both sides of session recovery without real devices."""
import asyncio, json, sys
from pathlib import Path
import websockets
from routing import client,expect

async def main(exe):
    async with client(exe,39623,"loopback") as first,client(exe,39624,"loopback") as second:
        async def call(a,b,n):
            await a.send('{"type":"host"}')
            code=(await expect(a,"invite"))["code"]
            await b.send(json.dumps(dict(type="join",code=code)))
            for p in (a,b): assert not (await expect(p,"paired"))["resumed"]
            if n<2:
                await (a,b)[n].send('{"type":"recover"}')
                for p in (a,b):
                    await expect(p,"recovering")
                    assert (await expect(p,"paired"))["resumed"]
                await b.send('{"type":"chat","text":"after resume"}')
                assert (await expect(a,"peer"))["event"]["text"]=="after resume"
            leaving,other=(a,b) if n%2 else (b,a)
            await leaving.close()
            async with asyncio.timeout(4):
                async for message in other:
                    event=json.loads(message)
                    assert event["type"]!="recovering", (n,event)
                    if event["type"]=="ended":return
                raise RuntimeError("no clean close")
        await call(first,second,0)
        def connect(port):
            url=f"127.0.0.1:{port}"
            return websockets.connect("ws://"+url+"/socket",origin="http://"+url,proxy=None)
        for n in range(1,21):
            async with connect(39623) as a,connect(39624) as b:
                await call(a,b,n)
        print("PASS 21 intentional hangups, session recovery initiated from both roles, chat after each recovery")
asyncio.run(main(str(Path(sys.argv[1]).resolve())))

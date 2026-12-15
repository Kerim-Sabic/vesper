"""Offline ringing protocol regression checks on new disposable identities."""
import asyncio
import json
import sys
from pathlib import Path
import websockets
from routing import client, expect


def phone(port):
    origin = f"127.0.0.1:{port}"
    return websockets.connect("ws://" + origin + "/phone", origin="http://" + origin, proxy=None)


async def send(ws, kind, **args):
    await ws.send(json.dumps(dict(type=kind, **args)))


async def check(exe):
    async with client(exe, 39530, "loopback") as host, client(exe, 39531, "loopback"):
        async with phone(39531) as bad:
            await send(bad, "init", key="invalid")
            await expect(bad, "locked")
        async with phone(39530) as a, phone(39531) as b:
            await send(a, "init", key="")
            await send(b, "init", key="")
            left, right = await asyncio.gather(expect(a, "ready"), expect(b, "ready"))
            lid, rid = [x["address"].split("@")[0] for x in (left,right)]
            await send(a, "allow", ids=[rid])
            await send(b, "allow", ids=[lid])
            await send(host, "host", saved=dict(peer=rid, key=left["key"]))
            ticket = await expect(host, "invite")
            request = dict(token="trial", code=ticket["code"], proof=ticket["proof"], address=right["address"])
            await send(a, "dial", **{**request, "address": rid + "@0"})
            assert (await expect(a, "reply"))["status"] == "unavailable"
            await send(a, "dial", **{**request,"proof": "bad"})
            assert (await expect(a, "reply"))["status"] == "unavailable"
            await send(a, "dial", **request)
            incoming = await expect(b, "ring")
            assert "code" not in incoming and incoming["id"] == lid
            await send(b, "answer", token="no-such-ring", accept=True)
            assert (await expect(b, "cancelled"))["token"] == "no-such-ring"
            await send(b, "allow", ids=[])
            assert (await expect(b, "cancelled"))["token"] == incoming["token"]
            await send(b, "answer", token=incoming["token"], accept=True)
            assert (await expect(b, "cancelled"))["token"] == incoming["token"]
            assert (await expect(a, "reply"))["status"] == "declined"
            print("PASS bad local key, invalid address, wrong signature, no invitation before acceptance, stale answer and removed contact")


asyncio.run(check(str(Path(sys.argv[1]).resolve())))

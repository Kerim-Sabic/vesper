"""Offline ringing protocol regression checks on new disposable identities."""
import asyncio
import json
import sys
import uuid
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
            letter = dict(id=str(uuid.uuid4()),text="receipt check")
            await send(a,"post",address=right["address"],letter=letter)
            item = await expect(b,"mail")
            assert item["peer"] == lid and item["letter"] == letter
            await send(b,"stored",token=str(uuid.uuid4()))
            try:
                await asyncio.wait_for(a.recv(),0.15)
                raise AssertionError("False receipt")
            except asyncio.TimeoutError:
                pass
            await send(b,"stored",token=item["token"])
            ack=await expect(a,"receipt")
            assert ack["ok"] and ack["id"] == letter["id"] and ack["peer"] == rid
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
            await send(a,"post",address=right["address"],letter=dict(id=str(uuid.uuid4()),text="after removal"))
            assert not (await expect(a,"receipt"))["ok"]
            print("PASS mail identity, receipt token, removed contact cannot deliver")
            print("PASS bad local key, invalid address, wrong signature, no invitation before acceptance, stale answer and removed contact")


asyncio.run(check(str(Path(sys.argv[1]).resolve())))

"""
Поддельная Echo: говорит с `dotvoice edge` по протоколу EchoMuse без колонки.
register -> wake (сессия 7) -> 0.6 с тона кадрами 0x07 -> тишина -> ждёт эхо 0x02 и EOS 0x03.

Запуск:  dotvoice edge --engine mock --listen 127.0.0.1:8767
         python3 tools/fake_echo.py ws://127.0.0.1:8767
Нужен пакет websockets.
"""
import asyncio
import json
import math
import struct
import sys

from websockets.asyncio.client import connect


def tone(ms, amp=0.3):
    n = 16000 * ms // 1000
    return [int(math.sin(i * 2 * math.pi * 440 / 16000) * amp * 32767) for i in range(n)]


def rms(b):
    a = struct.unpack(f"<{len(b) // 2}h", b)
    return math.sqrt(sum(x * x for x in a) / len(a)) / 32768 if a else 0.0


async def main(base):
    async with connect(base + "/control") as ctl, connect(base + "/data") as data:
        await ctl.send(json.dumps({"type": "register", "device_id": "fake-echo",
                                   "capabilities": ["oww_local_only"]}))
        seen = []

        async def control_reader():
            async for m in ctl:
                seen.append(json.loads(m).get("type"))

        reader = asyncio.create_task(control_reader())
        await asyncio.sleep(0.3)
        await ctl.send(json.dumps({"type": "oww_wake", "session": 7, "score": 0.9}))
        audio = tone(600) + [0] * 16000
        frames = loud = 0
        eos = False

        async def sender():
            for seq, i in enumerate(range(0, len(audio), 320)):
                chunk = audio[i:i + 320]
                await data.send(b"\x07" + struct.pack(">IH", 7, seq & 0xFFFF)
                                + struct.pack(f"<{len(chunk)}h", *chunk))
                await asyncio.sleep(0.02)

        send = asyncio.create_task(sender())
        try:
            async with asyncio.timeout(40):
                async for m in data:
                    if m[:1] == b"\x02":
                        frames += 1
                        loud += rms(m[1:]) > 0.05
                    elif m[:1] == b"\x03":
                        eos = True
                        break
        except TimeoutError:
            pass
        send.cancel()
        await asyncio.sleep(0.3)
        reader.cancel()
        print(f"control: {seen}")
        print(f"кадров 0x02: {frames}, громких: {loud}, EOS: {eos}")
        ok = "ack" in seen and "config" in seen and "listen_ack" in seen and loud >= 10 and eos
        print("OK" if ok else "FAIL")
        return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(asyncio.run(main(sys.argv[1] if len(sys.argv) > 1 else "ws://127.0.0.1:8767")))

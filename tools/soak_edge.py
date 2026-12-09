"""
Нагрузка на `dotvoice edge` без колонки: N звонков подряд поддельной Echo.
Меряет задержку wake -> первый звук (гудок mock) и память процесса.

Запуск:  dotvoice edge --engine mock --listen 127.0.0.1:8767   (или в qemu-arm-static)
         python3 tools/soak_edge.py ws://127.0.0.1:8767 50 PID
PID — процесс dotvoice (или qemu), для памяти (VmRSS). Нужен пакет websockets.
"""
import asyncio
import json
import math
import statistics
import struct
import sys
import time

from websockets.asyncio.client import connect


def rss_kb(pid):
    try:
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1])
    except OSError:
        return 0
    return 0


def loud(b):
    a = struct.unpack(f"<{(len(b) - 1) // 2}h", b[1:1 + (len(b) - 1) // 2 * 2])
    return max((abs(x) for x in a), default=0) > 1000


async def main(base, n, pid):
    async with connect(base + "/control") as ctl, connect(base + "/data") as data:
        await ctl.send(json.dumps({"type": "register", "device_id": "soak",
                                   "capabilities": ["oww_local_only"]}))
        ctl_q = asyncio.Queue()

        async def ctl_reader():
            async for m in ctl:
                await ctl_q.put(json.loads(m).get("type"))

        async def want(kind, timeout=10):
            end = time.monotonic() + timeout
            while True:
                left = end - time.monotonic()
                if left <= 0:
                    raise TimeoutError(kind)
                if await asyncio.wait_for(ctl_q.get(), left) == kind:
                    return

        reader = asyncio.create_task(ctl_reader())
        await want("config")
        lat, mem = [], [(0, rss_kb(pid))]
        for i in range(n):
            t0 = time.monotonic()
            await ctl.send(json.dumps({"type": "oww_wake", "session": i + 1, "score": 0.9}))
            first = None
            while first is None:
                b = await asyncio.wait_for(data.recv(), 10)
                if isinstance(b, bytes) and b[:1] == b"\x02" and loud(b):
                    first = time.monotonic() - t0
            lat.append(first)
            await ctl.send(json.dumps({"type": "button", "action": "press"}))
            await want("mic_stop")
            # Слить остаток кадров до EOS.
            while True:
                b = await asyncio.wait_for(data.recv(), 10)
                if isinstance(b, bytes) and b[:1] == b"\x03":
                    break
            if (i + 1) % 10 == 0:
                mem.append((i + 1, rss_kb(pid)))
        reader.cancel()
    lat_ms = sorted(x * 1000 for x in lat)
    print(f"звонков: {n}; wake -> первый звук: медиана {statistics.median(lat_ms):.0f} мс, "
          f"p90 {lat_ms[int(len(lat_ms) * 0.9) - 1]:.0f} мс, макс {lat_ms[-1]:.0f} мс")
    print("память VmRSS, кБ: " + ", ".join(f"{k}:{v}" for k, v in mem))


if __name__ == "__main__":
    asyncio.run(main(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 30,
                     int(sys.argv[3]) if len(sys.argv) > 3 else 0))

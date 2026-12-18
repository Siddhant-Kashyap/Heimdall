"""Glide's persistent Edge TTS worker.

stdin:  one JSON request per line: {"id": N, "text": str, "voice": str, "rate": str}
stdout: "READY\n" once, then per request either
        "AUDIO <id> <len>\n" followed by <len> bytes of MP3, or "ERR <id> <message>\n".
Requests are synthesized concurrently; replies may arrive out of order.
"""
import asyncio
import json
import sys

import edge_tts

out = sys.stdout.buffer
lock = asyncio.Lock()
tasks = set()


async def synth(req):
    rid = int(req.get("id", 0))
    try:
        buf = bytearray()
        com = edge_tts.Communicate(req["text"], req["voice"], rate=req.get("rate", "+0%"))
        async for chunk in com.stream():
            if chunk["type"] == "audio":
                buf += chunk["data"]
        async with lock:
            out.write(f"AUDIO {rid} {len(buf)}\n".encode())
            out.write(buf)
            out.flush()
    except Exception as e:  # noqa: BLE001 - report every failure to the host
        msg = str(e).replace("\n", " ")[:200]
        async with lock:
            out.write(f"ERR {rid} {msg}\n".encode())
            out.flush()


async def main():
    loop = asyncio.get_running_loop()
    reader = asyncio.StreamReader()
    await loop.connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader), sys.stdin)
    out.write(b"READY\n")
    out.flush()
    while True:
        line = await reader.readline()
        if not line:
            break
        try:
            req = json.loads(line)
        except ValueError:
            continue
        task = asyncio.create_task(synth(req))
        tasks.add(task)
        task.add_done_callback(tasks.discard)


asyncio.run(main())

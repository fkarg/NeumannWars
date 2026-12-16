import argparse
import gzip
import json
import re
import socket
import struct
import subprocess
import sys
import time
import urllib.error
import urllib.request
from contextlib import ExitStack
from pathlib import Path

from compare_bot_protocol import packet, prompt


parser = argparse.ArgumentParser(description="Exercise the original C core and Rust browser backend.")
parser.add_argument("server", type=Path, help="NeumannWars executable")
parser.add_argument("core", type=Path, help="headless NewtonWars executable")
args = parser.parse_args()

with ExitStack() as stack:
    p = subprocess.Popen(
        [args.server.resolve(), "--newtonwars-core",
         args.core.resolve(), "--bots", "127.0.0.1:0", "--web", "127.0.0.1:0", "--round-seconds", "6"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    def cleanup():
        if p.poll() is None:
            p.terminate()
        _, error = p.communicate(timeout=5)
        if p.returncode not in (-15, 0):
            print(error, file=sys.stderr)
    stack.callback(cleanup)
    line = p.stdout.readline()
    print(line.rstrip(), flush=True)
    ports = re.search(r"Bots on 127\.0\.0\.1:(\d+), watch at http://127\.0\.0\.1:(\d+)", line)
    bots, web = map(int, ports.groups())
    base = f"http://127.0.0.1:{web}"

    c8 = stack.enter_context(socket.create_connection(("127.0.0.1", bots), timeout=12))
    r8 = stack.enter_context(c8.makefile("rb"))
    prompt(r8)
    c8.sendall(b"g\n")
    assert r8.readline().split() == [b"255", b"51", b"51"]
    prompt(r8)
    c8.sendall(b"n OriginalEight\n")
    prompt(r8)
    c8.sendall(b"b 8\n")
    assert packet(r8) == (7, 0, (3,))
    assert packet(r8) == (1, 0, ())
    planets = packet(r8)
    assert planets[:2] == (9, 24)
    spawn = packet(r8)

    c9 = stack.enter_context(socket.create_connection(("127.0.0.1", bots), timeout=12))
    r9 = stack.enter_context(c9.makefile("rb"))
    prompt(r9)
    c9.sendall(b"b 9\n")
    assert packet(r9) == (1, 1, ())
    assert packet(r9) == planets
    assert packet(r9) == spawn
    assert packet(r9) == packet(r8)
    print("C bot listener passed v8/v9 handshakes and the legacy color command", flush=True)

    def scene(view, check):
        deadline = time.monotonic() + 8
        with urllib.request.urlopen(f"{base}/watch/{view}", timeout=5) as response:
            for line in response:
                if time.monotonic() >= deadline:
                    raise TimeoutError(f"{view} stream did not deliver the expected frame")
                if line.startswith(b"data: "):
                    state = json.loads(line[6:])
                    if check(state):
                        return state
        raise RuntimeError("spectator stream ended")

    full = scene("full", lambda f: len(f["scene"]["players"]) == 2)
    assert len(full["scene"]["full"]["wells"]) == 24
    assert full["scene"]["players"][0]["name"] == "OriginalEight"
    assert struct.pack("<ff", *full["scene"]["players"][0]["position"]) == struct.pack("<ff", *spawn[2])
    bot = scene("bot", lambda f: len(f["scene"]["players"]) == 2)
    assert "full" not in bot["scene"]
    print("Rust watch views received C arena state and expose the intended projections", flush=True)

    x, y = spawn[2]
    angle = min(((x, 180), (1885.6-x, 0), (y, 90), (1060.7-y, -90)))[1]
    c8.sendall(f"v 18\n{angle}\nu\n".encode())
    assert packet(r8)[:2] == (8, 0)
    assert packet(r8) == packet(r9) == (5, 0, (angle, 18))
    trace = packet(r8)
    assert trace[:2] == (6, 0)
    assert trace == packet(r9)
    watched = scene("bot", lambda f: any(t["owner"] == 0 for t in f["scene"]["traces"]))
    points = next(t["points"] for t in watched["scene"]["traces"] if t["owner"] == 0)
    assert len(points) == len(trace[2][2])
    for xy, observed in zip(trace[2][2], points):
        assert struct.pack("<ff", *xy) == struct.pack("<ff", *observed)
    print("C bots and Rust viewer saw the same completed trajectory", flush=True)

    deadline = time.monotonic() + 14
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"{base}/watch/replay/latest", timeout=5) as response:
                replay = [json.loads(row) for row in gzip.decompress(response.read()).splitlines()]
            assert replay[-1]["round"] == 1 and replay[-1]["tick"] == 360
            assert replay[-1]["scene"]["full"]["end_card"]
            print("Rust replay includes the final C simulation tick", flush=True)
            break
        except urllib.error.HTTPError as error:
            if error.code != 404:
                raise
            time.sleep(.2)
    else:
        raise TimeoutError("completed replay never appeared")

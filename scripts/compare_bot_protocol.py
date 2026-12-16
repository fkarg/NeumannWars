"""Compare bot-visible behavior on two running, otherwise empty local arenas."""

import argparse
import concurrent.futures
import json
import math
import socket
import struct
from contextlib import ExitStack


def packet(reader):
    def unpack(layout):
        codec = struct.Struct("<" + layout)
        data = reader.read(codec.size)
        if len(data) != codec.size:
            raise EOFError(f"short frame reading {layout}")
        return codec.unpack(data)

    kind, player = unpack("II")
    if kind in (1, 2):
        payload = ()
    elif kind == 3:
        payload = unpack("ff")
    elif kind == 5:
        payload = unpack("dd")
    elif kind == 6:
        angle, speed, count = unpack("ddI")
        if not 1 <= count <= 2000:
            raise ValueError(f"invalid trace size {count}")
        points = [unpack("ff") for _ in range(count)]
        payload = (angle, speed, points)
    elif kind == 7:
        payload = unpack("I")
    elif kind == 8:
        payload = unpack("d")
    elif kind == 9:
        size, = unpack("I")
        if player != 24 or size != 32:
            raise ValueError(f"invalid planet count {player} or record size {size}")
        payload = [unpack("dddd") for _ in range(player)]
        for x, y, radius, mass in payload:
            if not (20 <= radius <= 40 and mass == radius * radius * radius / 10
                    and radius <= x <= 1885.62 - radius and radius <= y <= 1060.67 - radius):
                raise ValueError("invalid planet data")
    else:
        raise ValueError(f"unexpected message {kind} for slot {player}")
    return kind, player, payload


def prompt(reader):
    previous = b""
    for _ in range(512):
        tail = reader.read(1)
        if not tail:
            raise EOFError("disconnected before prompt")
        if previous == b">" and tail == b" ":
            return
        previous = tail
    raise ValueError("missing text prompt")


def expect(condition, message):
    if not condition:
        raise ValueError(message)


def session(port):
    with ExitStack() as exits:

        def connect(name, version):
            connection = exits.enter_context(
                socket.create_connection(("127.0.0.1", port), timeout=30)
            )
            connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            reader = exits.enter_context(connection.makefile("rb"))
            prompt(reader)
            connection.sendall(f"n {name}\n".encode())
            prompt(reader)
            connection.sendall(f"b {version}\n".encode())
            return connection, reader

        v8, packets8 = connect("WireEight", 8)
        expect(packet(packets8) == (7, 0, (3,)), "v8 game mode must precede identity")
        expect(packet(packets8) == (1, 0, ()), "v8 identity mismatch")
        planets = packet(packets8)
        expect(planets[:2] == (9, 24), "v8 missing planet data")
        start = packet(packets8)
        expect(start[:2] == (3, 0), "v8 should receive own initial position")
        x, y = start[2]

        v9, packets9 = connect("WireNine", 9)
        expect(
            packet(packets9) == (1, 1, ()),
            "v9 identity must arrive without game mode first",
        )
        expect(packet(packets9) == planets, "v9 received different planets")
        expect(packet(packets9) == start, "v9 first roster position differs")
        newcomer = packet(packets9)
        expect(newcomer[:2] == (3, 1), "v9 should receive own initial position")
        expect(
            packet(packets8) == newcomer, "other clients should see the new player join"
        )

        _, angle = min(((x, 180.0), (1885.6 - x, 0.0), (y, 90.0), (1060.7 - y, -90.0)))
        v8.sendall(f"v 18\n{angle}\nu\n".encode())
        energy = packet(packets8)
        expect(
            energy[:2] == (8, 0), "energy should be reported before the queued launch"
        )
        (before,) = energy[2]
        launch = (5, 0, (angle, 18.0))
        expect(packet(packets8) == launch, "v8 launch mismatch")
        expect(packet(packets9) == launch, "v9 launch mismatch")
        v8.sendall(b"u\n")
        # A nearby planet can end a shot before the energy poll arrives.
        finish = None
        energy = packet(packets8)
        if energy[:2] == (6, 0):
            finish = energy
            energy = packet(packets8)
        expect(energy[:2] == (8, 0), "energy poll after launch mismatch")
        spent = before - energy[2][0]
        expect(
            17.5 <= spent <= 18.0, f"shot cost outside expected interval: {spent:.4f}"
        )

        finish = finish or packet(packets8)
        expect(
            finish[:2] == (6, 0), f"expected finished trace, got message {finish[:2]}"
        )
        expect(
            finish[2][:2] == (angle, 18.0), "finished trace controls differ from launch"
        )
        points = finish[2][2]
        expect(points[0] == start[2], "trace should begin at the shooter's position")
        expect(packet(packets9) == finish, "clients received different finished traces")

        # A hit can cause a position broadcast ahead of rollover. The planet
        # frame always follows its recipient's own position during rollover.
        previous = None
        victim = None
        debris = 0
        while True:
            message = packet(packets8)
            if message[0] == 9:
                expect(previous == (3, 0), "v8 planets must follow its own position")
                expect(message != planets, "round layout was not regenerated")
                break
            expect(packet(packets9) == message, "broadcast differs between bots")
            if message[0] == 5:
                if victim is None:
                    victim = message[1]
                expect(message[1] == victim and message[2][1] == 3, "invalid debris")
                debris += 1
            elif victim is not None:
                expect(debris == 10 and message[:2] == (3, victim), "invalid respawn")
                victim = None
                debris = 0
            elif message[0] == 6:
                expect(message[2][1] == 3, "unexpected non-debris trace")
            else:
                expect(message[0] == 3, "expected position broadcast")
            previous = message[:2]
        second = packet(packets8)
        expect(second[:2] == (3, 1), "second slot must follow v8 planets")
        expect(packet(packets9) == second, "v9 rollover position differs")
        expect(packet(packets9) == message, "v9 rollover planets differ")
        v8.sendall(b"q\n")
        expect(
            packet(packets9) == (2, 0, ()), "remaining bot did not receive player leave"
        )
        # A second aim beyond the 128-byte read boundary belongs to the next tick.
        v9.sendall(b"v 0\n0\n".ljust(128, b"\n") + b"90\n")
        expect(packet(packets9) == (5, 1, (0.0, 0.0)), "v9 should launch from rest")
        expect(packet(packets9) == (5, 1, (90.0, 0.0)), "second aim should launch next tick")
        return {
            "checks": [
                "v8 and v9 handshake, planets and roster",
                "energy before launch",
                "shot control and cost",
                "same finished trace for both clients",
                "round rollover",
                "player leave",
                "zero-speed launches across the 128-byte read boundary",
            ],
            "observations": {
                "angle": angle,
                "energy_spent_between_polls": round(spent, 4),
                "trace_points": len(points),
                "distance_traveled": round(
                    sum(
                        math.dist(points[i - 1], point)
                        for i, point in enumerate(points[1:], 1)
                    ),
                    2,
                ),
            },
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--reference", type=int, required=True, help="TCP port of the NewtonWars arena"
    )
    parser.add_argument(
        "--candidate", type=int, required=True, help="TCP port of the VonNeumannWars arena"
    )
    args = parser.parse_args()
    failed = False
    result = {}
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        running = {
            name: pool.submit(session, port)
            for name, port in (
                ("reference", args.reference),
                ("candidate", args.candidate),
            )
        }
        for name, future in running.items():
            try:
                result[name] = future.result()
            except (OSError, EOFError, ValueError) as error:
                result[name] = {"error": str(error)}
                failed = True
    print(json.dumps(result, indent=2))
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())

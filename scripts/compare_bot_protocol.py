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
        start = packet(packets8)
        expect(start[:2] == (3, 0), "v8 should receive own initial position")
        x, y = start[2]

        v9, packets9 = connect("WireNine", 9)
        expect(
            packet(packets9) == (1, 1, ()),
            "v9 identity must arrive without game mode first",
        )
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
        energy = packet(packets8)
        expect(energy[:2] == (8, 0), "energy poll after launch mismatch")
        spent = before - energy[2][0]
        expect(
            17.5 <= spent <= 18.0, f"shot cost outside expected interval: {spent:.4f}"
        )

        finish = packet(packets8)
        expect(
            finish[:2] == (6, 0), f"expected finished trace, got message {finish[:2]}"
        )
        expect(
            finish[2][:2] == (angle, 18.0), "finished trace controls differ from launch"
        )
        points = finish[2][2]
        expect(points[0] == start[2], "trace should begin at the shooter's position")
        expect(packet(packets9) == finish, "clients received different finished traces")

        moved = []
        while len(moved) < 2:
            message = packet(packets8)
            if message[0] == 3:
                moved.append(message[1])
            else:
                moved.clear()
        expect(
            moved == [0, 1],
            "the round rollover must move both active players in slot order",
        )
        for player in moved:
            expect(
                packet(packets9)[:2] == (3, player), "v9 received a different rollover"
            )
        v8.sendall(b"q\n")
        expect(
            packet(packets9) == (2, 0, ()), "remaining bot did not receive player leave"
        )
        v9.sendall(b"v 0\n0\n")
        expect(packet(packets9) == (5, 1, (0.0, 0.0)), "v9 should launch from rest")
        return {
            "checks": [
                "v8 and v9 handshake and roster",
                "energy before launch",
                "shot control and cost",
                "same finished trace for both clients",
                "round rollover",
                "player leave",
                "zero-speed launch",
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
        "--candidate", type=int, required=True, help="TCP port of the NeumannWars arena"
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

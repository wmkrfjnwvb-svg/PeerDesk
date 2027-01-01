"""Run with python3 scripts/test-host-access.py after cargo build -p peerdesk-server.

Only a temporary profile, synthetic credentials and loopback sockets are used.
"""
import contextlib
import http.client
import json
import random
import socket
import subprocess
import tempfile
import time
from pathlib import Path

SERVER = Path(__file__).resolve().parents[1] / "target/debug/peerdesk-server"
SEEDS = (0, 42, 443, 3478, 0x5EEDCAFE, 2**64 - 1)


def request(port, path, body, token="", expected=200):
    with contextlib.closing(http.client.HTTPConnection("127.0.0.1", port, timeout=4)) as conn:
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = "Bearer " + token
        conn.request("POST", "/api/" + path, json.dumps(body), headers)
        response = conn.getresponse()
        assert response.status == expected, (path, response.status, expected)
        assert response.getheader("Cache-Control") == "no-store"
        return json.loads(response.read())


@contextlib.contextmanager
def running(config, port):
    process = subprocess.Popen(
        [SERVER, config], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    try:
        for _ in range(100):
            assert process.poll() is None, "local server exited"
            try:
                request(port, "device/host-access", {}, expected=401)
                break
            except ConnectionRefusedError:
                time.sleep(0.05)
        else:
            raise RuntimeError("local test server not ready")
        yield
    finally:
        process.terminate()
        process.wait(timeout=5)


def exercise(directory):
    config = directory / "node.toml"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    config.write_text(
        f'node_id=1\nregion="test"\nhttp_listen="127.0.0.1:{port}"\n'
        'cluster_listen="127.0.0.1:0"\nadvertise="127.0.0.1:7946"\n'
        f'signal_listen="127.0.0.1:0"\ndata_dir="{directory}"\npeers=[]\n'
    )
    user = {"username": "fixture", "password": "synthetic login only"}
    subprocess.run(
        [SERVER, "--init-account", config],
        input=f"{user['username']}\n{user['password']}\n".encode(),
        check=True,
        stdout=subprocess.DEVNULL,
    )
    path = "device/host-access"
    saved = {}
    with running(config, port):
        writer = request(port, "login", user)["token"]
        reader = request(port, "login", user)["token"]
        for seed in SEEDS:
            rng = random.Random(seed)
            slots = [rng.randbytes(32).hex() for _ in range(2)]
            for slot in slots:
                assert request(port, path, {"host": slot}, reader) == {"record": None}
            for step in range(24):
                slot = rng.choice(slots)
                mode = rng.choice(["temporary", "both", "security"])
                value = mode if mode == "temporary" else mode + "\n" + rng.choice(
                    ["密" * 10, "🖥" * 128, f"synthetic-secret-{step}"]
                )
                invalid = rng.randrange(4) == 0
                if invalid:
                    value = rng.choice(["temporary\nabcde234", "both\nshort", "security\n" + "x" * 129,
                                        "security\nABCDEFGH23", "security\nbad\npassword"])
                context = (seed, step, mode)
                result = request(port, path, {"host": slot, "record": value}, writer,
                                 400 if invalid else 200)
                if not invalid:
                    assert result == {"ok": True}, context
                    saved[slot] = value
                for key in slots:
                    assert request(port, path, {"host": key}, reader) == {
                        "record": saved.get(key)
                    }, context
                raw = (directory / "local-users.json").read_text()
                assert all(secret not in raw for secret in
                           (user["password"], slot, "synthetic-secret-", "密", "🖥")), context
        request(port, "logout", {}, writer)
        request(port, path, {"host": slot}, writer, 401)
        assert request(port, path, {"host": slot}, reader) == {"record": saved.get(slot)}
    with running(config, port):
        request(port, path, {"host": slot}, reader, 401)
        current = request(port, "login", user)["token"]
        for key, expected in saved.items():
            assert request(port, path, {"host": key}, current) == {"record": expected}
        # A missing vault seed must not be regenerated over saved access policies.
        (directory / "vault.seed").rename(directory / "isolated.seed")
        request(port, path, {"host": slot}, current, 503)
        request(port, path, {"host": slot, "record": "temporary"}, current, 503)
        assert not (directory / "vault.seed").exists()
        (directory / "isolated.seed").rename(directory / "vault.seed")
        assert request(port, path, {"host": slot}, current) == {"record": saved[slot]}
    # Signed-out and malformed writes must never disturb a previously saved mode.
    with running(config, port):
        current = request(port, "login", user)["token"]
        for bad in (None, False, 0, [], {}, "both", "security\n" + "x" * 9,
                    "temporary\n", "both\n" + "x" * 10 + "\x00"):
            request(port, path, {"host": slot, "record": bad}, current, 400)
        request(port, path, {"host": slot, "record": "temporary", "extra": "x"}, current, 400)
        request(port, path, {"host": slot, "record": "temporary"}, expected=401)
        assert request(port, path, {"host": slot}, current) == {"record": saved[slot]}
    print(f"OK: {len(SEEDS)} seeds, {len(SEEDS)*24} changes, 2 sessions, restart, key loss, recovery, invalid writes")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as root:
        exercise(Path(root))

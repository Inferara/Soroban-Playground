"""Frames for the Docker gate (see src/gate.rs), for verify.sh and load-check.sh: they start jobs
at the gate, through `kubectl exec`, because the public routes need a signed-in user.

  gate-job.py request Build|Scout <lib.rs>   writes the request frame to stdout (run it in the
                                             repository's root)
  gate-job.py reply                          reads the gate's reply from stdin, writes the job's
                                             output to stdout; exit 1 without a job result, and
                                             "wasm: N bytes" on stderr when there is a WASM
"""
import base64
import json
import struct
import sys


def request(kind, lib):
    def read(path):
        with open(path, encoding="utf-8") as f:
            return f.read()

    cargo = read("frontend/templates/Cargo.toml").replace('name = "project"', 'name = "gate_check"')
    files = [["Cargo.toml", cargo], ["src/lib.rs", read(lib)]]
    if kind != "Scout":
        files.append(["src/test.rs", read("frontend/templates/test.rs")])
    body = json.dumps({"op": "Job", "kind": kind, "contract_name": "GateCheck", "files": files, "stream": False}).encode()
    sys.stdout.buffer.write(b"Q" + struct.pack(">I", len(body)) + body)


def reply():
    data = sys.stdin.buffer.read()
    while len(data) >= 5:
        kind, size = data[:1], struct.unpack(">I", data[1:5])[0]
        payload, data = data[5:5 + size], data[5 + size:]
        if kind != b"R" or len(payload) != size:
            continue
        result = json.loads(payload)
        if result["result"] != "Job":
            sys.exit("the gate answered: " + str(result.get("message", result["result"])))
        sys.stdout.buffer.write(base64.b64decode(result["output"]))
        if result["wasm"]:
            print("wasm: %d bytes" % len(base64.b64decode(result["wasm"])), file=sys.stderr)
        return
    sys.exit("no result from the gate")


if sys.argv[1:2] == ["request"] and len(sys.argv) == 4:
    request(sys.argv[2], sys.argv[3])
elif sys.argv[1:] == ["reply"]:
    reply()
else:
    sys.exit(__doc__)

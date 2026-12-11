import struct, sys, os, hashlib
try:
    import blake3
    h16 = lambda b: blake3.blake3(b).hexdigest()[:16]
except ImportError:
    sys.exit("pip blake3 needed")
d, out = sys.argv[1], sys.argv[2]
STAGES = ["vertex","pixel","domain","hull","geometry","compute","amplification","mesh"]
want = {}
b = open(os.path.join(d, "created-pipelines.bin"), "rb").read()
assert b[:8] == b"VICPSOS1"; i = 8
while i + 4 <= len(b):
    n = struct.unpack_from("<I", b, i)[0]; body = b[i+4:i+4+n]
    if len(body) < n: break
    i += 4 + n
    k = body[0]; j = 1
    for _ in range(k):
        st = STAGES[body[j]]; hv = struct.unpack_from("<Q", body, j+1)[0]; j += 9
        if st in ("mesh", "amplification"):
            want[f"{hv:016x}"] = st
s = open(os.path.join(d, "created-shaders.bin"), "rb").read()
assert s[:8] == b"VICPSHD1"; i = 8; os.makedirs(out, exist_ok=True); got = 0
while i + 4 <= len(s):
    n = struct.unpack_from("<I", s, i)[0]; c = s[i+4:i+4+n]
    if len(c) < n: break
    i += 4 + n
    h = h16(c)
    if h in want:
        open(os.path.join(out, f"{h}.{want[h]}.cdxil"), "wb").write(c); got += 1
print("wanted", len(want), "by stage", {v: list(want.values()).count(v) for v in set(want.values())}, "written", got)

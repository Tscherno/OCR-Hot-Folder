"""Set vanishingly small model weights (below 1e-20) to exactly zero, in place.

Training leaves millions of denormal numbers in unused parts of a network. They do not
change any result, but x86 processors calculate with them many times slower.
Run once after replacing a model:  python tests/flush_models.py models/*.onnx
"""
import array
import os
import sys

LIMIT = array.array("I", array.array("f", [1e-20]).tobytes())[0]


def varint(b, i):
    r = s = 0
    while True:
        c = b[i]
        i += 1
        r |= (c & 127) << s
        s += 7
        if c < 128:
            return r, i


def fields(b, i, end):
    """(number, start or value, end) of each protobuf field."""
    while i < end:
        key, i = varint(b, i)
        number, kind = key >> 3, key & 7
        if kind == 0:
            value, i = varint(b, i)
            yield number, value, None
            continue
        if kind == 2:
            n, i = varint(b, i)
        elif kind in (1, 5):
            n = 8 if kind == 1 else 4
        else:
            raise ValueError("not an ONNX file")
        yield number, i, i + n
        i += n


def inside(b, ranges, wanted):
    for start, end in ranges:
        for number, s, e in fields(b, start, end):
            if number == wanted and e is not None:
                yield s, e


def weights(b):
    """Byte ranges of the float tensors, from initializers and from Constant nodes."""
    graph = list(inside(b, [(0, len(b))], 7))
    nodes = inside(b, graph, 1)
    tensors = list(inside(b, graph, 5)) + list(inside(b, inside(b, nodes, 5), 5))
    for s, e in tensors:
        parts = {n: (x, y) for n, x, y in fields(b, s, e)}
        if parts.get(2, (0,))[0] == 1 and 9 in parts:
            yield parts[9]


def flush(path):
    with open(path, "rb") as f:
        data = bytearray(f.read())
    total = changed = 0
    for start, end in list(weights(data)):
        a = array.array("I")
        a.frombytes(data[start:end])
        total += len(a)
        # Single numbers may be constants on purpose (an epsilon, for example).
        if len(a) < 16:
            continue
        small = [i for i, v in enumerate(a) if 0 < v & 0x7FFFFFFF < LIMIT]
        for i in small:
            a[i] = 0
        if small:
            data[start:end] = a.tobytes()
            changed += len(small)
    if changed:
        # Never leave half a model behind.
        with open(path + ".tmp", "wb") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        os.replace(path + ".tmp", path)
    print(f"{path}: {changed} of {total} weights set to zero")


if __name__ == "__main__":
    for name in sys.argv[1:]:
        flush(name)

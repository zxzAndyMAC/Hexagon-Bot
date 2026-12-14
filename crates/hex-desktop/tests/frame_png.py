"""Independent standard-library oracle for the in-memory B1b RGB8 fixture."""
import base64
import json
import struct
import sys
import zlib


def chunk(tag, payload):
    return (struct.pack(">I", len(payload)) + tag + payload
            + struct.pack(">I", zlib.crc32(tag + payload)))


width, height = 192, 144
header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
rows = b"".join(b"\0" + bytes((x * 37 + y) % 256 for x in range(width * 3))
                for y in range(height))
png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
       + chunk(b"IDAT", zlib.compress(rows, level=0)) + chunk(b"IEND", b""))
if len(sys.argv) == 2:
    size = int(sys.argv[1])
    print(json.dumps([len(png), [base64.b64encode(png[i:i + size]).decode("ascii")
                                for i in range(0, len(png), size)]]))
else:
    result = b"".join(base64.b64decode(part, validate=True) for part in json.load(sys.stdin))
    assert result == png
    # One IDAT, no interlacing, filter 0 on every scanline.
    assert result[16:29] == header and result[37:41] == b"IDAT"
    assert zlib.decompress(result[41:-16]) == rows

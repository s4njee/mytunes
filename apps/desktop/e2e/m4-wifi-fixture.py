#!/usr/bin/env python3
"""Create the M4 physical Wi-Fi test library: 2,000 playable WAVs, about 10 GB.

The raw transfer benchmark uses opaque files. This set is real, quiet PCM
audio so the same run can verify playback and play counts on the phone.
"""

import argparse
import math
from pathlib import Path
import random
import struct

RATE = 44_100
CHANNELS = 2
FRAME_BYTES = 4
DEFAULT_BYTES = 5_000_000


def chunk(kind, body):
    return kind + struct.pack("<I", len(body)) + body + b"\0" * (len(body) % 2)


def tag(kind, value):
    return chunk(kind, value.encode("ascii") + b"\0")


def audio_planes():
    # A quiet, repeating tone. Unique low bytes give each file its own PCM
    # payload without changing playback duration or relying on tag-only hashes.
    return bytes(
        (round(780 * math.sin(2 * math.pi * 440 * n / RATE)) >> 8) & 255
        for n in range(RATE)
        for _ in range(CHANNELS)
    )


def make_library(out, files, byte_count, per_album):
    if files <= 0 or per_album <= 0:
        raise ValueError("files and tracks per album must be positive")
    if byte_count < FRAME_BYTES or byte_count % FRAME_BYTES or byte_count >= 1 << 31:
        raise ValueError("track bytes must be a positive multiple of 4 below 2 GiB")
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        raise ValueError("choose an empty directory so existing audio is never replaced")

    high = audio_planes()
    fmt = chunk(b"fmt ", struct.pack("<HHIIHH", 1, CHANNELS, RATE, RATE * FRAME_BYTES, FRAME_BYTES, 16))
    total = 0
    for track in range(files):
        album = f"M4 Album {track // per_album + 1:03d}"
        title = f"Wi-Fi Test Track {track + 1:04d}"
        info = chunk(
            b"LIST",
            b"INFO" + tag(b"INAM", title) + tag(b"IART", "MyTunes M4 Fixture") + tag(b"IPRD", album),
        )
        header = b"WAVE" + fmt + info + b"data" + struct.pack("<I", byte_count)
        folder = out / album
        folder.mkdir(exist_ok=True)
        rng = random.Random(0x4D3457494649 + track)
        with (folder / f"{title}.wav").open("xb") as file:
            file.write(b"RIFF" + struct.pack("<I", len(header) + byte_count) + header)
            left = byte_count
            while left:
                size = min(left, len(high) * 2)
                samples = bytearray(size)
                samples[::2] = rng.randbytes(size // 2)
                samples[1::2] = high[: size // 2]
                file.write(samples)
                left -= size
            total += file.tell()
    return total


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="empty destination directory")
    parser.add_argument("--files", type=int, default=2000)
    parser.add_argument("--track-bytes", type=int, default=DEFAULT_BYTES)
    parser.add_argument("--per-album", type=int, default=10)
    args = parser.parse_args()
    try:
        total = make_library(args.directory, args.files, args.track_bytes, args.per_album)
    except (ValueError, OSError) as error:
        parser.error(str(error))
    print(f"{args.files:,} playable WAV files, {total:,} bytes, at {args.directory.resolve()}")


if __name__ == "__main__":
    main()

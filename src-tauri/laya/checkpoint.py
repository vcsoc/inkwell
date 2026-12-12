"""Explicit setup only. Pin the English files from Laya v0.6.0's verify/checkpoints.json."""

import hashlib
import json
from pathlib import Path
import sys
import urllib.request

REVISION = "1c5edc17a7acd8701df6fc341c0d179f1c62c982"


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


for name, expected in json.loads(sys.argv[1]).items():
    target = Path("english", name)
    if target.is_file() and digest(target) == expected:
        continue
    target.parent.mkdir(parents=True, exist_ok=True)
    url = f"https://huggingface.co/convaiinnovations/laya/resolve/{REVISION}/{name}"
    partial = target.with_suffix(".part")
    limit = 842609210 if name == "model.safetensors" else 4 * 1024 * 1024
    try:
        with urllib.request.urlopen(url, timeout=90) as src, partial.open("wb") as out:
            while data := src.read(1024 * 1024):
                if out.tell() + len(data) > limit:
                    raise ValueError("Oversize checkpoint file")
                out.write(data)
        if digest(partial) != expected:
            raise ValueError("Invalid checkpoint digest")
        partial.replace(target)
    finally:
        partial.unlink(missing_ok=True)

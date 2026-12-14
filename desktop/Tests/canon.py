"""Offline archive variant. Only the pinned local PDF can reproduce the approved payload."""
import hashlib
import json
import sys
from pathlib import Path

from pypdf import PdfReader

SOURCE = "Koharu_Canon_v0.1_2026-11-21.pdf"
PDF_SHA = "16626572953d34c6b37c5257a27a578954ac611e01880a95c31c6ebbdec9ebd5"
PAYLOAD_SHA = "ffea21e1ce38b6335f4f56d830f0b72a0b11aab5cf6a6ef5428cd93da23696a7"
# Page, marker byte bounds, approved excerpt byte bounds (UTF-8, half-open).
SPANS = (
    (3, 36, 53, 54, 145),
    (3, 277, 305, 306, 508),
    (3, 670, 713, 714, 807),
    (4, 597, 625, 626, 750),
    (8, 174, 196, 227, 292),
    (8, 174, 196, 353, 532),
    (9, 1350, 1381, 1382, 1529),
    (10, 242, 264, 725, 836),
)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    pdf = Path(__file__).resolve().parents[3] / SOURCE
    if pdf.is_symlink() or not pdf.is_file() or digest(pdf.read_bytes()) != PDF_SHA:
        raise SystemExit("Missing or unverified local PDF")
    reader = PdfReader(pdf)
    rows = []
    for n, start, stop, a, b in SPANS:
        raw = reader.pages[n - 1].extract_text().encode()
        rows.append(dict(source_path=SOURCE, source_sha256=PDF_SHA, page=n,
                         source_range=[a, b], quote_sha256=digest(raw[a:b]),
                         approval_marker=raw[start:stop].decode(), quote=raw[a:b].decode()))
    payload = json.dumps(rows, ensure_ascii=False, separators=(",", ":")).encode() + b"\n"
    if digest(payload) != PAYLOAD_SHA:
        raise SystemExit("Unverified extraction")
    sys.stdout.buffer.write(payload)


if __name__ == "__main__":
    main()

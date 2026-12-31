"""Turns the backtrace of a crash that the relay reported into function names and lines.

    python scripts/decode_crash.py [report.txt]

The report is the `Last crash` lines of the relay's log, from a file or stdin. First build the
firmware that crashed: check out the tag of the version the report names, then
`cargo build --release --locked`. Needs `addr2line`: cargo install addr2line --features bin
"""

import hashlib
import os
import pathlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
ELF = (
    ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
    / "riscv32imac-unknown-none-elf" / "release" / "m5weatherrelay"
)


def sections(elf):
    """The section headers of a 32-bit little-endian ELF file."""
    headers = struct.unpack_from("<I", elf, 32)[0]
    size, count = struct.unpack_from("<HH", elf, 46)
    return [struct.unpack_from("<10I", elf, headers + index * size) for index in range(count)]


def code_ranges(elf):
    """The addresses of the executable sections."""
    return [
        range(address, address + length)
        for _, kind, flags, address, _, length, *_ in sections(elf)
        if flags & 0x4 and kind != 8  # executable, with contents
    ]


def without_labels(elf):
    """A copy without the names of the linker's local labels, which `addr2line` would print
    instead of function names."""
    copy = bytearray(elf)
    table = sections(elf)
    for _, kind, _, _, offset, length, link, _, _, entry in table:
        if kind == 2:  # symbol table; `link` is the section of its names
            names = table[link][4]
            for symbol in range(offset, offset + length, entry):
                if elf.startswith(b".L", names + struct.unpack_from("<I", elf, symbol)[0]):
                    struct.pack_into("<I", copy, symbol, 0)
    return copy


def decode(report):
    # Of several crashes in the text, decode the last one.
    report = report[max(report.rfind("Last crash:"), 0):]
    found = re.search(r"version (\S+), build ([0-9a-f]{16})", report)
    if not found:
        sys.exit("No version and build found: include the `Last crash` lines of the log.")
    version, build = found.groups()
    data = ELF.read_bytes() if ELF.is_file() else None
    # The relay reports the start of its ELF file's SHA-256.
    if not data or hashlib.sha256(data).hexdigest()[:16] != build:
        sys.exit(
            f"{ELF} is not the firmware that crashed. Check out tag v{version} and run "
            "`cargo build --release --locked`, with the same --features."
        )
    tools = ("riscv32-esp-elf-addr2line", "llvm-addr2line", "addr2line")
    tool = next(filter(None, map(shutil.which, tools)), None)
    if not tool:
        sys.exit("addr2line not found: cargo install addr2line --features bin")
    ranges = code_ranges(data)
    addresses = [
        address
        for address in re.findall(r"0x[0-9a-fA-F]{8}\b", report)
        if any(int(address, 16) in code for code in ranges)
    ]
    if not addresses:
        sys.exit("The report has no code addresses.")
    with tempfile.TemporaryDirectory() as folder:
        readable = pathlib.Path(folder) / ELF.name
        readable.write_bytes(without_labels(data))
        options = ["-e", str(readable), "-a", "-f", "-i", "-p", "-C"]
        return subprocess.run([tool, *options, *addresses]).returncode


def text(data):
    # Windows PowerShell saves redirected text as UTF-16.
    utf16 = data[:2] in (b"\xff\xfe", b"\xfe\xff")
    return data.decode("utf-16" if utf16 else "utf-8", errors="replace")


def main(arguments):
    match arguments:
        case []:
            return decode(text(sys.stdin.buffer.read()))
        case [path] if not path.startswith("-"):
            return decode(text(pathlib.Path(path).read_bytes()))
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

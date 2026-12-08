"""Lists the DLLs a Windows .exe imports and fails when one is not part of Windows itself (DESIGN §13).

Usage: python scripts/pe-imports.py Maatwerk.exe

Maatwerk.exe must start on a bare Windows 10/11: no Visual C++ runtime (vcruntime*, msvcp*, the UCRT's
api-ms-win-crt-*: `+crt-static` links them in) and no MinGW runtime (libstdc++, libgcc, libwinpthread: `-static`).
Only the import table is read (no third-party module, stdlib only).
"""
import re
import struct
import sys

NOT_IN_WINDOWS = re.compile(r"^(vcruntime|msvcp|api-ms-win-crt-|ucrtbase|libstdc\+\+|libgcc|libwinpthread)", re.I)


def imports(data):
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file")
    sections, opt_size = struct.unpack_from("<H12xH", data, pe + 6)
    opt = pe + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    dirs = opt + (112 if magic == 0x20B else 96)  # PE32+ or PE32: the data directories
    import_rva = struct.unpack_from("<I", data, dirs + 8)[0]  # directory 1 = import table
    table = opt + opt_size
    spans = [struct.unpack_from("<8xIIII", data, table + 40 * i) for i in range(sections)]

    def offset(rva):
        for size, addr, raw_size, raw in spans:
            if addr <= rva < addr + max(size, raw_size):
                return rva - addr + raw
        raise ValueError(f"RVA {rva:#x} outside the sections")

    names, at = [], offset(import_rva) if import_rva else None
    while at is not None:
        name_rva = struct.unpack_from("<12xI", data, at)[0]
        if name_rva == 0:
            break
        start = offset(name_rva)
        names.append(data[start:data.index(b"\0", start)].decode("ascii"))
        at += 20
    return names


def main():
    with open(sys.argv[1], "rb") as f:
        names = imports(f.read())
    bad = [n for n in names if NOT_IN_WINDOWS.match(n)]
    print("imports:", ", ".join(names))
    if bad:
        print("not part of Windows:", ", ".join(bad))
        sys.exit(1)
    print("ok: only Windows' own DLLs")


if __name__ == "__main__":
    main()

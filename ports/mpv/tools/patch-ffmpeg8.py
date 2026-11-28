import sys
from pathlib import Path

p = Path(sys.argv[1]) / "demux" / "demux_mkv.c"
s = p.read_text()
defines = """#ifndef FF_PROFILE_UNKNOWN
#define FF_PROFILE_UNKNOWN (-1)
#define FF_PROFILE_ARIB_PROFILE_A 0
#define FF_PROFILE_ARIB_PROFILE_C 1
#endif
"""
if "FF_PROFILE_ARIB_PROFILE_A" in s and "FF_PROFILE_UNKNOWN (-1)" not in s:
    marker = "#include <float.h>\n"
    if marker not in s:
        raise SystemExit("include marker not found")
    s = s.replace(marker, marker + defines, 1)
p.write_text(s)

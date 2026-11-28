import re
import sys
from pathlib import Path

src = Path(sys.argv[1])

replacements = {
    "atomic_uint": "unsigned int",
    "atomic_int": "int",
    "atomic_bool": "bool",
    "atomic_ullong": "unsigned long long",
    "atomic_ulong": "unsigned long",
}

for path in src.rglob("*"):
    if path.suffix not in (".c", ".h"):
        continue
    s = path.read_text()
    orig = s
    for old, new in replacements.items():
        s = re.sub(r"\b" + old + r"\b", new, s)
    s = re.sub(r"_Atomic\(([^)]+)\)", r"\1", s)
    s = re.sub(r"\b_Atomic\s+([A-Za-z_]\w*)", r"\1", s)
    s = re.sub(r"\b_Atomic\b", "", s)
    if s != orig:
        path.write_text(s)

p = src / "common" / "common.h"
s = p.read_text()
shim = """#ifndef MPV_SAMSARA_ATOMIC_SHIM
#define MPV_SAMSARA_ATOMIC_SHIM
#undef atomic_load
#undef atomic_load_explicit
#undef atomic_store
#undef atomic_store_explicit
#undef atomic_exchange
#undef atomic_exchange_explicit
#undef atomic_fetch_add
#undef atomic_fetch_add_explicit
#undef atomic_fetch_sub
#undef atomic_fetch_and
#undef atomic_fetch_or
#undef atomic_compare_exchange_strong
#define atomic_load(x) __atomic_load_n((x), __ATOMIC_SEQ_CST)
#define atomic_load_explicit(x, o) __atomic_load_n((x), (o))
#define atomic_store(x, v) __atomic_store_n((x), (v), __ATOMIC_SEQ_CST)
#define atomic_store_explicit(x, v, o) __atomic_store_n((x), (v), (o))
#define atomic_exchange(x, v) __atomic_exchange_n((x), (v), __ATOMIC_SEQ_CST)
#define atomic_exchange_explicit(x, v, o) __atomic_exchange_n((x), (v), (o))
#define atomic_fetch_add(x, v) __atomic_fetch_add((x), (v), __ATOMIC_SEQ_CST)
#define atomic_fetch_add_explicit(x, v, o) __atomic_fetch_add((x), (v), (o))
#define atomic_fetch_sub(x, v) __atomic_fetch_sub((x), (v), __ATOMIC_SEQ_CST)
#define atomic_fetch_and(x, v) __atomic_fetch_and((x), (v), __ATOMIC_SEQ_CST)
#define atomic_fetch_or(x, v) __atomic_fetch_or((x), (v), __ATOMIC_SEQ_CST)
#define atomic_compare_exchange_strong(x, e, d) \\
    __atomic_compare_exchange_n((x), (e), (d), 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)
#endif
"""
if "MPV_SAMSARA_ATOMIC_SHIM" not in s:
    p.write_text(s.rstrip() + "\n\n" + shim)

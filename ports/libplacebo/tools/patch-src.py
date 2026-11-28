import re
import shutil
import sys
from pathlib import Path

src = Path(sys.argv[1])
tools = Path(sys.argv[2])

shutil.copy2(tools / "convert_samsara.c", src / "src" / "convert_samsara.c")

p = src / "src" / "meson.build"
s = p.read_text()
old = "'convert.cc',"
if old in s:
    s = s.replace(old, "'convert_samsara.c',", 1)
elif "'convert_samsara.c'," not in s:
    raise SystemExit("convert.cc not found in meson.build")
p.write_text(s)

p = src / "src" / "common.h"
s = p.read_text()
shim = """#ifndef PL_SAMSARA_ATOMIC_SHIM
#define PL_SAMSARA_ATOMIC_SHIM
#undef atomic_load
#undef atomic_store
#undef atomic_init
#undef atomic_fetch_add
#undef atomic_fetch_sub
#define atomic_load(x) __atomic_load_n((x), __ATOMIC_SEQ_CST)
#define atomic_store(x, v) __atomic_store_n((x), (v), __ATOMIC_SEQ_CST)
#define atomic_init(x, v) __atomic_store_n((x), (v), __ATOMIC_RELAXED)
#define atomic_fetch_add(x, v) __atomic_fetch_add((x), (v), __ATOMIC_SEQ_CST)
#define atomic_fetch_sub(x, v) __atomic_fetch_sub((x), (v), __ATOMIC_SEQ_CST)
#endif
"""
old_rc = """typedef atomic_uint_fast32_t pl_rc_t;
#define pl_rc_init(rc)  atomic_init(rc, 1)
#define pl_rc_ref(rc)   ((void) atomic_fetch_add_explicit(rc, 1, memory_order_acquire))
#define pl_rc_deref(rc) (atomic_fetch_sub_explicit(rc, 1, memory_order_release) == 1)
#define pl_rc_count(rc)  atomic_load(rc)"""
new_rc = """typedef unsigned int pl_rc_t;
#define pl_rc_init(rc)  __atomic_store_n(rc, 1, __ATOMIC_RELAXED)
#define pl_rc_ref(rc)   ((void) __atomic_fetch_add(rc, 1, __ATOMIC_ACQUIRE))
#define pl_rc_deref(rc) (__atomic_fetch_sub(rc, 1, __ATOMIC_RELEASE) == 1)
#define pl_rc_count(rc)  __atomic_load_n(rc, __ATOMIC_RELAXED)"""
if old_rc in s:
    s = s.replace(old_rc, new_rc, 1)
elif "pl_rc_init(rc)  __atomic_store_n" not in s:
    raise SystemExit("pl_rc block not found in common.h")

s = re.sub(r"#ifndef PL_SAMSARA_ATOMIC_SHIM.*?#endif\n", "", s, flags=re.S)
s = s.rstrip() + "\n\n" + shim
p.write_text(s)

p = src / "src" / "gpu.h"
s = p.read_text()
if "_Atomic(pl_cache) cache;" in s:
    p.write_text(s.replace("_Atomic(pl_cache) cache;", "pl_cache cache;", 1))

p = src / "src" / "vulkan" / "meson.build"
if p.exists():
    s = p.read_text()
    s = s.replace("sources += 'vulkan/stubs.c'", "")
    p.write_text(s)

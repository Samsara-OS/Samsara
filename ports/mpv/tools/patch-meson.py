import sys
from pathlib import Path
p = Path(sys.argv[1])
s = p.read_text()
old = "libplacebo = dependency('libplacebo', version: '>=6.338.2',\n                default_options: ['default_library=static', 'demos=false'])"
new = "libplacebo = dependency('libplacebo', version: '>=6.338.2',\n                default_options: ['default_library=static', 'demos=false'],\n                required: false)"
if old not in s:
    raise SystemExit('libplacebo block not found')
p.write_text(s.replace(old, new))

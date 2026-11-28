#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Remove dmenu 5.4's XIM dependency for Samsara.
#
# This X server has no input-method server. XOpenIM can abort on such a
# server, and XFilterEvent can swallow every key event, leaving the menu
# unable to see typing or Enter. Plain XLookupString is enough: the server's
# own keymap already produces the KeySyms dmenu needs.

import sys
from pathlib import Path

p = Path(sys.argv[1])
s = p.read_text()

if 'XLookupString(ev, buf, sizeof buf, &ksym, NULL)' in s:
    print("dmenu: XIM already removed")
    sys.exit(0)

old_lookup = '''\tlen = XmbLookupString(xic, ev, buf, sizeof buf, &ksym, &status);
\tswitch (status) {
\tdefault: /* XLookupNone, XBufferOverflow */
\t\treturn;
\tcase XLookupChars: /* composed string from input method */
\t\tgoto insert;
\tcase XLookupKeySym:
\tcase XLookupBoth: /* a KeySym and a string are returned: use keysym */
\t\tbreak;
\t}
'''
assert old_lookup in s, "keypress lookup block not found"
s = s.replace(old_lookup,
              '\tlen = XLookupString(ev, buf, sizeof buf, &ksym, NULL);\n')

old_xim = '''\t/* input methods */
\tif ((xim = XOpenIM(dpy, NULL, NULL, NULL)) == NULL)
\t\tdie("XOpenIM failed: could not open input device");

\txic = XCreateIC(xim, XNInputStyle, XIMPreeditNothing | XIMStatusNothing,
\t                XNClientWindow, win, XNFocusWindow, win, NULL);
'''
assert old_xim in s, "XIM setup block not found"
s = s.replace(old_xim, '\t/* No input-method server on Samsara. */\n')

old_filter = '''\t\tif (XFilterEvent(&ev, win))
\t\t\tcontinue;
'''
assert old_filter in s, "XFilterEvent block not found"
s = s.replace(old_filter, '')

p.write_text(s)
print("dmenu: removed XIM dependency")

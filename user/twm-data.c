/* SPDX-License-Identifier: MIT
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * The window manager's default configuration, as one array.
 *
 * Generated from user/twmrc.samsara by user/gen-twm-data.py.
 * 4555 bytes. Do not edit by hand.
 */

#include "twm-data.h"

/* Where init writes it, and what the manager reads. */
const char twmrc_path[] = "/usr/share/X11/twm/system.twmrc";

const unsigned char twmrc_blob[] =
    "# SPDX-License-Identifier: MIT\012#\012# The window manager's defaults, as t"
    "his machine can actually render them.\012#\012# Upstream's system.twmrc name"
    "s four Adobe Helvetica sizes for the title, menu,\012# icon and icon-mana"
    "ger fonts:\012#\012#     TitleFont \042-adobe-helvetica-bold-r-normal--*-120-*-"
    "*-*-*-*-*\042\012#\012# and every one of them is an XLFD rather than a name. A "
    "font *name* is looked up\012# in fonts.alias and fonts.scale, which is a "
    "directory listing; an XLFD is not,\012# and a server that has no matching"
    " font file reports the request as unsuccessful\012# and returns no font a"
    "t all. The manager then stops with\012#\012#     twm: can't load font \042-adob"
    "e-helvetica-bold-r-normal--*-120-*-*-*-*-*-*\042\012#\012# before it opens its "
    "first window.\012#\012# So this names `fixed` instead, which is one of the t"
    "wo fonts compiled into the\012# server's font engine: no file on disk, no"
    " directory to search, and no font\012# server involved. It is the same fo"
    "nt the display server uses for the text it\012# draws itself, so the mana"
    "ger's windows and the server's own chrome agree.\012#\012# `fixed` is a sing"
    "le size, so there is no point asking for 120 or 100 twips --\012# and ask"
    "ing anyway is how this file would look convincing and fail.\012\012NoGrabSer"
    "ver\012RestartPreviousState\012DecorateTransients\012\012TitleFont \042fixed\042\012ResizeF"
    "ont \042fixed\042\012MenuFont \042fixed\042\012IconFont \042fixed\042\012IconManagerFont \042fixed\042\012"
    "\012#\012# Every colour is written `rgb:rrrr/gggg/bbbb` -- four hex digits a"
    " component --\012# and none is a name.\012#\012# A name is a lookup: the server"
    " is asked to resolve \042slategrey\042 against a colour\012# database it holds,"
    " and this one has none, because the database is a text file\012# (`rgb.tx"
    "t`) that no port here installs. So a name is answered with\012#\012#     twm"
    ": warning: invalid color name \042slategrey\042\012#\012# and the manager carries "
    "on with a default -- which means a manager that is\012# running, reportin"
    "g warnings nobody reads, drawing colours nobody chose.\012#\012# The short `"
    "rgb:2/a/9` upstream uses is not a way out either. Each component\012# the"
    "re is one digit, and the parser this server links wants four:\012#\012#     "
    "twm: warning: invalid color name \042rgb:2/a/9\042\012#\012# So: full-width compon"
    "ents, spelled out, and the shades chosen here rather than\012# inherited "
    "-- a dark grey for chrome, a lighter one for a menu title, so the\012# ti"
    "tle bar reads as a title bar.\012Color\012{\012    BorderColor		\042rgb:6a6a/8a8a/"
    "a0a0\042\012    DefaultBackground	\042rgb:2222/2222/2222\042\012    DefaultForeground"
    "	\042rgb:d8d8/d8d8/d8d8\042\012    TitleBackground	\042rgb:2222/2222/2222\042\012    Tit"
    "leForeground	\042rgb:d8d8/d8d8/d8d8\042\012    MenuBackground	\042rgb:2222/2222/22"
    "22\042\012    MenuForeground	\042rgb:d8d8/d8d8/d8d8\042\012    MenuBorderColor	\042rgb:6"
    "a6a/8a8a/a0a0\042\012    MenuTitleBackground	\042rgb:4444/4444/4444\042\012    MenuTi"
    "tleForeground	\042rgb:d8d8/d8d8/d8d8\042\012    IconBackground	\042rgb:2222/2222/2"
    "222\042\012    IconForeground	\042rgb:d8d8/d8d8/d8d8\042\012    IconBorderColor	\042rgb:"
    "d8d8/d8d8/d8d8\042\012    IconManagerBackground	\042rgb:2222/2222/2222\042\012    Ico"
    "nManagerForeground	\042rgb:d8d8/d8d8/d8d8\042\012}\012\012# Three pixels of movement "
    "is one step of the keyboard-driven move, and with a\012# single-size font"
    " it is also the only thing that reads as \042moved\042 on a screen\012# whose p"
    "ointer reports the position in whole pixels.\012MoveDelta 3\012\012Function \042mo"
    "ve-or-lower\042	{ f.move f.deltastop f.lower }\012Function \042move-or-raise\042	{"
    " f.move f.deltastop f.raise }\012Function \042move-or-iconify\042	{ f.move f.de"
    "ltastop f.iconify }\012\012Button1 = : root : f.menu \042defops\042\012\012Button1 = m :"
    " window|icon : f.function \042move-or-lower\042\012Button2 = m : window|icon : "
    "f.iconify\012Button3 = m : window|icon : f.function \042move-or-raise\042\012\012Butt"
    "on1 = : title : f.function \042move-or-raise\042\012Button2 = : title : f.raise"
    "lower\012\012Button1 = : icon : f.function \042move-or-iconify\042\012Button2 = : ico"
    "n : f.iconify\012\012Button1 = : iconmgr : f.iconify\012Button2 = : iconmgr : f"
    ".iconify\012\012# The root menu.\012#\012# No entry runs a program. Every other it"
    "em is something the manager itself does,\012# so the menu is a complete a"
    "nd honest demonstration that the pointer reaches a\012# window manager: p"
    "icking one of these moves, resizes, iconifies or destroys a\012# window, "
    "and the reply is on the screen.\012#\012# `f.exec` is left out rather than p"
    "ointed at something absent. Upstream's menu\012# offers `Xterm` by runnin"
    "g `xterm`, and there is no xterm here; an entry that\012# cannot work is "
    "worse than an entry that is not there.\012menu \042defops\042\012{\012\042Twm\042		f.title\012"
    "\042Iconify\042	f.iconify\012\042Resize\042	f.resize\012\042Move\042		f.move\012\042Raise\042		f.raise\012"
    "\042Lower\042		f.lower\012\042\042		f.nop\012\042Focus\042		f.focus\012\042Unfocus\042	f.unfocus\012\042Show "
    "Iconmgr\042	f.showiconmgr\012\042Hide Iconmgr\042	f.hideiconmgr\012\042\042		f.nop\012\042Kill\042		"
    "f.destroy\012\042Delete\042	f.delete\012\042\042		f.nop\012\042Restart\042	f.restart\012\042Exit\042		f.qu"
    "it\012}\012";

const unsigned int twmrc_length = 4555;

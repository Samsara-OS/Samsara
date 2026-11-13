// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// TEMP curses self-check: run the real bsddialog stack exactly like the
// installer does (init, theme, backtitle, one msgbox) and mark the stream
// around each step, so the op that turns blank cells into 0x7f identifies
// itself.
#include <curses.h>
#include <unistd.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>
#include <string.h>
#include <bsddialog.h>
#include <bsddialog_theme.h>

int main(void)
{
	struct bsddialog_conf conf;
	struct bsddialog_theme t;

	if (!getenv("TERM"))
		setenv("TERM", "xterm", 1);

	if (bsddialog_init() != BSDDIALOG_OK) {
		fprintf(stderr, "STAGE bsddialog_init failed: %s\n",
		    bsddialog_geterror());
		return 1;
	}
	fprintf(stderr, "STAGE init-done\n");

	bsddialog_initconf(&conf);
	conf.title = "Samsara Installer";
	conf.ascii_lines = true;
	conf.clear = true;

	bsddialog_get_theme(&t);
	t.screen.color = bsddialog_color(BSDDIALOG_CYAN, BSDDIALOG_BLUE, 0);
	t.dialog.color = bsddialog_color(BSDDIALOG_BLACK, BSDDIALOG_WHITE, 0);
	bsddialog_set_theme(&t);
	fprintf(stderr, "STAGE theme-done\n");

	bsddialog_backtitle(&conf, "Samsara Installer");
	fprintf(stderr, "STAGE backtitle-done\n");
	napms(800);

	bsddialog_msgbox(&conf, "PROBE-MSGBOX-TEXT", 0, 0);
	fprintf(stderr, "STAGE msgbox-done\n");
	napms(400);

	bsddialog_end();
	return 0;
}

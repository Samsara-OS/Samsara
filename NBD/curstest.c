// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// TEMP curses self-check: replicate the installer's curses operations one
// stage at a time and report cell contents after each, so the stage that
// turns blank cells into 0x7f identifies itself in the pty stream.
#include <curses.h>
#include <unistd.h>
#include <stdio.h>
#include <wchar.h>
#include <string.h>

static void probe(const char *tag, int y, int x)
{
	int cy, cx;
	chtype c;
	move(y, x);
	getyx(stdscr, cy, cx);
	c = inch();
	fprintf(stderr, "STAGE %s inch(y=%d,x=%d)=0x%x\n", tag, cy, cx,
	    (unsigned)c);
	move(y, x);
}

int main(void)
{
	WINDOW *win, *pad;

	fprintf(stderr, "STAGE-0 btowc(space)=0x%x\n", (unsigned)btowc(' '));

	initscr();
	keypad(stdscr, TRUE);
	nl();
	cbreak();
	noecho();
	curs_set(0);

	int error = start_color();
	for (int i = 0, c = 1; i < 8; i++)
		for (int j = 0; j < 8; j++, c++)
			error += init_pair(c, i, j);
	fprintf(stderr, "STAGE-0 colors err=%d has=%d pairs=%d\n", error,
	    has_colors(), COLOR_PAIRS);

	/* A: blank cells right after init (no colour work on stdscr). */
	probe("A-after-init", 0, 0);

	/* B: bkgd() with a colour pair, like the bsddialog theme screen. */
	bkgd(COLOR_PAIR(39));
	probe("B-after-bkgd", 0, 0);
	wnoutrefresh(stdscr);
	doupdate();
	probe("C-after-doupdate", 0, 0);
	napms(800);

	/* D: bsddialog's widget: 1x1 newwin, wbkgd, wclear, wresize, mvwin,
	 * ASCII borders via setcchar. */
	win = newwin(1, 1, 10, 10);
	wbkgd(win, COLOR_PAIR(41));
	wclear(win);
	wresize(win, 10, 40);
	mvwin(win, 10, 10);
	{
		cchar_t hline, vline, corner;
		setcchar(&hline, L"-", 0, 0, NULL);
		setcchar(&vline, L"|", 0, 0, NULL);
		setcchar(&corner, L"+", 0, 0, NULL);
		wborder_set(win, &vline, &vline, &hline, &hline,
		    &corner, &corner, &corner, &corner);
		mvwaddstr(win, 5, 5, "HELLO");
	}
	wnoutrefresh(win);
	doupdate();
	napms(800);

	/* E: a pad, pregrown like bsddialog's textpad, pnoutrefresh'd. */
	pad = newpad(1, 1);
	wbkgd(pad, COLOR_PAIR(41));
	wresize(pad, 3, 20);
	{
		int py, px;
		getmaxyx(pad, py, px);
		fprintf(stderr, "STAGE-E pad=%dx%d\n", py, px);
		mvwaddstr(pad, 0, 0, "PADTEXT");
	}
	pnoutrefresh(pad, 0, 0, 10, 12, 12, 30);
	doupdate();
	napms(800);

	probe("F-final", 0, 0);
	napms(400);

	endwin();
	return 0;
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// TEMP curses self-check: which layer drops the characters -- libcurses or
// bsddialog? Each stage is separated by a nap so the pty log's timestamps
// split the output. Run as init's first program in setup mode (TEMP wiring).
#include <curses.h>
#include <unistd.h>

int main(void)
{
	initscr();

	printw("HELLO CURSES");
	refresh();
	napms(1500);

	move(5, 5);
	addstr("STAGE2 TEXT");
	refresh();
	napms(1500);

	move(7, 5);
	attron(A_ALTCHARSET);
	addch(ACS_ULCORNER);
	addch(ACS_HLINE);
	addch(ACS_URCORNER);
	attroff(A_ALTCHARSET);
	refresh();
	napms(1500);

	endwin();
	return 0;
}

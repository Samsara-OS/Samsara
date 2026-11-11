// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// TEMP curses self-check: which layer drops the characters -- libcurses or
// bsddialog? Each stage is separated by a nap so the pty log's timestamps
// split the output. Run as init's first program in setup mode (TEMP wiring).
#include <curses.h>
#include <unistd.h>
#include <stdio.h>
#include <wchar.h>
#include <string.h>

int main(void)
{
	/* Probes first, so they sit at the head of the captured pty stream. */
	{
		wchar_t wc = 0;
		mbstate_t st;
		memset(&st, 0, sizeof(st));
		size_t r = mbrtowc(&wc, "H", 1, &st);
		fprintf(stderr, "PROBE mbrtowc r=%d wc=%x\n", (int)r, (unsigned)wc);

		char mb[16];
		memset(&st, 0, sizeof(st));
		size_t r2 = wcrtomb(mb, L'H', &st);
		fprintf(stderr, "PROBE wcrtomb r=%d b0=%d\n", (int)r2,
			r2 > 0 ? (unsigned char)mb[0] : -1);

		fprintf(stderr, "PROBE wcwidth H=%d sp=%d nul=%d\n",
			wcwidth(L'H'), wcwidth(L' '), wcwidth(L'\0'));

		int pw = putwc(L'X', stderr);
		fprintf(stderr, "PROBE putwc=%d WEOF=%d\n", pw, (int)WEOF);
		fputc('Y', stderr);
		fputc('Z', stderr);
		fprintf(stderr, "\n");
	}

	initscr();

	printw("HELLO CURSES");
	{
		int y = 0, x = 0;
		getyx(stdscr, y, x);
		fprintf(stderr, "PROBE getyx y=%d x=%d\n", y, x);
		move(0, 0);
		fprintf(stderr, "PROBE inch0=%x\n", (unsigned)inch());
		move(0, 0);
	}
	refresh();
	napms(1500);

	/* Force a full repaint: if the cells hold the glyphs but the first
	 * refresh somehow matched curscr, this must emit them. */
	touchwin(stdscr);
	wrefresh(stdscr);
	napms(1500);

	move(5, 5);
	addstr("STAGE2 TEXT");
	{
		int y = 0, x = 0;
		getyx(stdscr, y, x);
		fprintf(stderr, "PROBE getyx2 y=%d x=%d\n", y, x);
		move(5, 5);
		fprintf(stderr, "PROBE inch5=%x\n", (unsigned)inch());
		move(5, 5);
	}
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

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
		fprintf(stderr, "PROBE btowc(space)=%x btowc(H)=%x\n",
			(unsigned)btowc(' '), (unsigned)btowc('H'));

		char mb[16];
		mbstate_t st;
		memset(&st, 0, sizeof(st));
		size_t n = wcrtomb(mb, L' ', &st);
		fprintf(stderr, "PROBE wcrtomb(space)=%d b0=%x\n", (int)n,
			n > 0 ? (unsigned char)mb[0] : 0);
	}

	initscr();

	werase(stdscr);
	move(0, 0);
	fprintf(stderr, "PROBE inch-after-werase=%x\n", (unsigned)inch());

	addch(' ');
	move(0, 1);
	fprintf(stderr, "PROBE inch-after-addch=%x\n", (unsigned)inch());
	move(0, 0);

	refresh();
	napms(800);
	move(0, 0);
	fprintf(stderr, "PROBE inch-after-refresh=%x\n", (unsigned)inch());

	endwin();
	return 0;
}

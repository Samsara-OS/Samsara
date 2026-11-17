/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Copyright (C) 2026 Harsh Nikarsa */

/* getty -- prompt for a login on a terminal, authenticate, run a shell, repeat. */

#define _GNU_SOURCE

#include <errno.h>
#include <grp.h>
#include <pwd.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/types.h>
#include <termios.h>
#include <unistd.h>

#include <crypt.h>

/* `TIOCSCTTY`, claiming the controlling terminal. Declared here because it is
 * not in POSIX and mlibc does not provide it; the value is the pty driver's. */
#ifndef TIOCSCTTY
#define TIOCSCTTY 0x540E
#endif

#define MAX_LINE 256

static const char *motd_path = "/etc/motd";

/* Read one line from the terminal, without the newline, into `buf`. */
static ssize_t read_line(char *buf, size_t size)
{
	size_t len = 0;
	ssize_t n;

	while (len + 1 < size) {
		n = read(0, &buf[len], 1);
		if (n <= 0) {
			/* End of file: whatever was read is still a usable line,
			 * because a password typed and then ^D is a real thing. */
			buf[len] = '\0';
			return len > 0 ? (ssize_t)len : -1;
		}
		if (buf[len] == '\n') {
			buf[len] = '\0';
			return (ssize_t)len;
		}
		if (buf[len] == '\r')
			continue;  /* CRLF, from a pty that echoes it back. */
		len++;
	}
	buf[len] = '\0';
	/* Discard the rest of an over-long line, so it is not read as the next */
	while ((n = read(0, &buf[0], 1)) > 0 && buf[0] != '\n')
		;
	return (ssize_t)len;
}

/* Overwrite a buffer, in a way the compiler is not allowed to skip. */
static void scrub(void *p, size_t n)
{
	volatile unsigned char *q = (volatile unsigned char *)p;
	while (n--)
		*q++ = 0;
}

static void put(const char *s)
{
	ssize_t ignored = write(1, s, strlen(s));
	(void)ignored;
}

/* Prompt for a line with the terminal in a given echo mode. */
static ssize_t prompt(const char *text, int echo, char *buf, size_t size)
{
	struct termios saved, raw;
	int changed = 0;

	put(text);
	if (!echo && tcgetattr(0, &saved) == 0) {
		raw = saved;
		/* No echo, and no line buffering: characters arrive as typed so the
		 * prompt is not left hanging until Enter. */
		raw.c_lflag &= (tcflag_t)~(ECHO | ICANON);
		raw.c_cc[VMIN] = 1;
		raw.c_cc[VTIME] = 0;
		if (tcsetattr(0, TCSANOW, &raw) == 0)
			changed = 1;
	}
	ssize_t n = read_line(buf, size);
	if (changed) {
		put("\n");
		tcsetattr(0, TCSANOW, &saved);
	}
	return n;
}

static void show_motd(void)
{
	FILE *f = fopen(motd_path, "r");
	char line[256];
	if (!f)
		return;
	while (fgets(line, sizeof line, f)) {
		size_t len = strlen(line);
		while (len > 0 && (line[len - 1] == '\n' || line[len - 1] == '\r'))
			line[--len] = '\0';
		put(line);
		put("\n");
	}
	fclose(f);
}

/* Become `pw`, then hand the terminal to its login shell. */
static int become_user(const struct passwd *pw)
{
	/* Supplementary groups first: this needs privilege, and it is the last
	 * moment at which we have any. */
	if (pw->pw_gid != 0)
		if (setgroups(0, NULL) != 0 && errno != EPERM)
			; /* best effort: not fatal on a system without groups */

	if (setgid(pw->pw_gid) != 0) {
		fprintf(stderr, "getty: setgid(%u) failed: %s\n",
		        (unsigned)pw->pw_gid, strerror(errno));
		return -1;
	}
	/* initgroups would be the usual call, but it reads /etc/group and this
	 * system has one user; setgid is sufficient and has no extra failure mode. */
	if (setuid(pw->pw_uid) != 0) {
		fprintf(stderr, "getty: setuid(%u) failed: %s\n",
		        (unsigned)pw->pw_uid, strerror(errno));
		return -1;
	}

	/* Confirm the drop actually took. */
	if (pw->pw_uid != 0 && (setuid(0) == 0)) {
		fprintf(stderr, "getty: privileges were not dropped\n");
		return -1;
	}

	if (chdir(pw->pw_dir) != 0) {
		/* Not fatal. A user with no home directory should still get a shell
		 * rather than a login that stops here; they just start in `/`. */
		if (chdir("/") != 0)
			; /* nothing useful left to try */
	}
	return 0;
}

static void export_env(const struct passwd *pw)
{
	/* An unset HOME is worse than an empty one: a program testing it for */
	if (pw->pw_dir && *pw->pw_dir)
		setenv("HOME", pw->pw_dir, 1);
	if (pw->pw_name && *pw->pw_name) {
		setenv("USER", pw->pw_name, 1);
		setenv("LOGNAME", pw->pw_name, 1);
	}
	if (pw->pw_shell && *pw->pw_shell)
		setenv("SHELL", pw->pw_shell, 1);
	if (!getenv("TERM"))
		setenv("TERM", "linux", 1);

	/* The prompt, named here rather than left to bash's default. The default
	 * is "\s-\v\$ " -- "bash-5.3# " -- which spends its characters on the
	 * shell's own name and version and none on where you are. This one says
	 * who and where: the account in bold green, the host in bold cyan, the
	 * working directory in bold blue, and the prompt character -- which is
	 * bash's own "\$": "#" for uid 0, "$" for everyone else -- in bold
	 * magenta. The \[ \] pairs mark the escape sequences as zero-width so
	 * bash does not count their bytes against the line length when it wraps
	 * an edited command line.
	 *
	 * It is exported rather than written to a profile file because this
	 * shell is started by execve(2) with the environment as given: an
	 * exported PS1 here reaches the shell no matter which binary
	 * pw_shell names, and nothing has to be sourced first.
	 */
	setenv("PS1",
	    "\\[\\e[1;32m\\]\\u\\[\\e[0m\\]@\\[\\e[1;36m\\]\\h\\[\\e[0m\\]"
	    ":\\[\\e[1;34m\\]\\w\\[\\e[0m\\]\\[\\e[1;35m\\]\\$\\[\\e[0m\\] ",
	    1);
}

/* One login attempt. Returns the shell's exit status, or -1 to ask again. */
static int login_once(void)
{
	char user[MAX_LINE], password[MAX_LINE];
	struct passwd *pw;
	char *hash;

	/* Prompt with the account field named, not the machine. */
	{
		static char label[MAX_LINE];

		/* `getpwent` is a *cursor*, not a lookup. */
		setpwent();
		struct passwd *any = getpwent();
		const char *acct = (any && any->pw_name) ? any->pw_name : "samsara";

		if (snprintf(label, sizeof label, "%s login: ", acct) >= (int)sizeof label)
			label[sizeof label - 1] = '\0';
		if (prompt(label, 1, user, sizeof user) < 0)
			return -1;
	}
	if (user[0] == '\0')
		return -1;

	pw = getpwnam(user);

	/* Name the account in the password prompt. */
	if (pw) {
		char line[128];
		snprintf(line, sizeof line, "Password (%s): ", pw->pw_name);
		if (prompt(line, 0, password, sizeof password) < 0)
			return -1;
	} else {
		/* The same message for "no such user" and "wrong password". */
		prompt("Password: ", 0, password, sizeof password);
		put("Login incorrect\n\n");
		return -1;
	}

	/* An account with no password field is refused rather than admitted. */
	if (!pw->pw_passwd || !*pw->pw_passwd) {
		put("This account has no password set.\n\n");
		return -1;
	}
	/* `!` and `*` are the conventional "locked" prefixes. */
	if (pw->pw_passwd[0] == '!' || pw->pw_passwd[0] == '*') {
		put("This account is locked.\n\n");
		return -1;
	}

	hash = crypt(password, pw->pw_passwd);

	/* Compare the whole string, and after zeroing the password buffer. A partial
	 * or early-returning compare leaks how much of a guess was correct. */
	if (!hash || strcmp(hash, pw->pw_passwd) != 0) {
		put("Login incorrect\n\n");
		scrub(password, sizeof password);
		return -1;
	}
	scrub(password, sizeof password);
	scrub(hash, strlen(hash));

	put("\n");

	/* Claim the controlling terminal, so job control works: without it, ^C */
	ioctl(0, TIOCSCTTY, 0);

	if (become_user(pw) != 0) {
		put("Login failed: could not set up the session.\n\n");
		return -1;
	}
	export_env(pw);
	show_motd();

	const char *shell = (pw->pw_shell && *pw->pw_shell) ? pw->pw_shell : "/bin/sh";
	/* `exec` rather than fork: the shell inherits the terminal and the session, */
	execl(shell, shell, (char *)NULL);
	fprintf(stderr, "getty: cannot run %s: %s\n", shell, strerror(errno));
	return 127;
}

int main(int argc, char **argv)
{
	/* A getty that dies on a signal leaves a terminal nobody owns. */
	signal(SIGHUP, SIG_IGN);
	signal(SIGINT, SIG_IGN);
	signal(SIGQUIT, SIG_IGN);

	/* Become a session of our own before touching the terminal. */
	if (setsid() < 0)
		fprintf(stderr, "getty: setsid: %s\n", strerror(errno));

	/* `-n`/`--login` is accepted and ignored: a real getty takes it to mean */
	for (int i = 1; i < argc; i++) {
		const char *a = argv[i];
		if (strcmp(a, "-n") == 0 || strcmp(a, "--login") == 0)
			continue;
		if (strcmp(a, "-f") == 0 || strcmp(a, "--issue") == 0) {
			/* `--issue FILE` is a getty that prints the banner and exits. */
			if (i + 1 < argc)
				motd_path = argv[++i];
			show_motd();
			return 0;
		}
	}

	/* The loop is the point of the program: on logout it prompts again, so the
	 * terminal returns to a login rather than to nothing. */
	for (;;) {
		int status = login_once();
		if (status < 0)
			continue;  /* a failed attempt: ask again */
		/* The shell exited, or could not be run. Either way the terminal
		 * belongs to nobody now, and the next iteration takes it back. */
	}
}

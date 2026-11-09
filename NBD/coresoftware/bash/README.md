bash on Samsara
===============

What this port is
-----------------
The system shell.

Nothing else in this tree is a shell, and everything else in this tree is run by
one. busybox's ash is the shell that shipped in `/bin/sh` before this port
existed, it is still the fallback, and it is still the fastest thing to run when
the thing being debugged is the shell itself. What this port changes is which
shell a user gets: bash is what `/bin/sh` names and what root's line in
`/etc/passwd` names.

Build and install
-----------------

From the repository root:

    ./NBD/coresoftware/bash/build.sh

The build script applies this port's build rules and installs its output into
the Samsara sysroot or target image. See the port notes for requirements and
port-specific details.

Port notes
----------

### What "porting bash" actually turned out to be

Not the source. Not the language. Not a single missing function. The C compiles
cleanly against mlibc and links on the first try once three questions have
answers.

Bash is an autoconf package with forty-eight `AC_RUN_IFELSE` tests, and every one
of them is a question that cannot be asked by running a Samsara binary on the
build machine. Under a cross build autoconf skips them and takes a default, and
a default is not neutral: five of them name a capability this system has, and the
default says it does not. Each of those is worth writing down, because each one
produces a shell that builds cleanly and is not the shell this port describes.

The port passes three answers and one macro, and then checks two of them.

### The answers

#### `bash_cv_getcwd_malloc=yes`

Bash asks whether `getcwd(0, 0)` returns a `malloc`'d buffer, and autoconf cannot
run the test when cross-compiling, so it answers no. That answer is not a
warning. `config-bot.h` treats `GETCWD_BROKEN` as a reason to undefine
`HAVE_GETCWD`:

```c
/* If we have a getcwd(3), but one that does not dynamically allocate memory,
   #undef HAVE_GETCWD so the replacement in getcwd.c will be built. */
#if defined (HAVE_GETCWD) && defined (GETCWD_BROKEN) && !defined (SOLARIS)
##  undef HAVE_GETCWD
#endif
```

Bash substitutes its own `getcwd`. And `lib/intl/dcigettext.c` -- the gettext
that bash carries because this system has no `libintl` -- answers the now
undefined `HAVE_GETCWD` the only way it can:

```c
## if !defined HAVE_GETCWD
char *getwd ();
##  define getcwd(buf, max) getwd (buf)
```

which does not build:

```
ld.lld: error: undefined symbol: getwd
>>> referenced by dcigettext.c
>>>               dcigettext.o:(libintl_dcigettext) in archive lib/intl/libintl.a
>>> did you mean: getcwd
```

`getwd(3)` was removed from glibc in 2.30, so the host cannot supply it either,
and there is no configure flag that makes bash not want it.

The answer is yes, and it is yes because it is *true*. mlibc's implementation,
in `options/posix/generic/unistd.cpp`:

```c
char *getcwd(char *buffer, size_t size) {
	if (buffer) {
		if (size == 0) {
			errno = EINVAL;
			return nullptr;
		}
	} else if (!buffer) {
		if (size == 0)
			size = PATH_MAX;
		buffer = (char *)malloc(size);
	}
	...
```

It allocates, it returns the allocation, and `getcwd(NULL, 0)` is exactly the
call the test makes. The port asserts the answer took effect rather than
trusting it, because the way it shows is indirect -- through `GETCWD_BROKEN`
being *unset*, and the build dies if it is set.

#### `ac_cv_prog_cc_c23=`

Bash asks whether the compiler needs a flag to enable C23, tries the compiler
plain, and then tries it again with `-std=gnu23`, taking whatever works:

```sh
for ac_arg in '' -std=gnu23
do
  CC="$ac_save_CC $ac_arg"
  if ac_fn_c_try_compile "$LINENO"
  then :
    ac_cv_prog_cc_c23=$ac_arg
  fi
  ...
  test "x$ac_cv_prog_cc_c23" != "xno" && break
done
```

The plain compile *fails*. It fails because bash's C23 probe expects `bool` to be
a keyword, and without the flag it is a macro from `<stdbool.h>` that the probe
never included. So `-std=gnu23` wins, gets appended to `$CC`, and twenty
thousand lines of code written for none of C23 are compiled as C23: `()`
meaning `(void)`, `bool` a reserved word, and a pile of implicit-function
declarations gone from error to silence.

Bash asking this question and being told yes is not the same as bash being
better as C23. The empty answer means "no flag is needed", and the default
standard stands.

#### `CC_FOR_BUILD`, `CFLAGS_FOR_BUILD`

Bash builds three programs that run *here*: `mkbuiltins`, `mkversion` and
`psize`. Under a cross build it already defaults their compiler to `gcc`, which
is right. Their flags are stated anyway, because a host compiler that defaults
to C23 cannot build one of them.

`mkbuiltins.c` includes `config.h` only when it is *not* cross-compiling:

```c
#if !defined (CROSS_COMPILING)
##  include <config.h>
#else	/* CROSS_COMPILING */
/* A conservative set of defines based on POSIX/SUS3/XPG6 */
##  include <buildconf.h>
#endif /* CROSS_COMPILING */
```

`buildconf.h` is that conservative set, and it says nothing about
`<stdbool.h>`. So `bashansi.h` takes its fallback branch:

```c
#if !defined (HAVE_C_BOOL)
##  if defined (HAVE_STDBOOL_H)
##    include <stdbool.h>
##  else
##    undef bool
typedef unsigned char bool;
```

and a host compiler where `bool` is a keyword refuses:

```
bashansi.h:44:23: error: 'bool' cannot be defined via 'typedef'
bashansi.h:44:23: note: 'bool' is a keyword with '-std=c23' onwards
```

`-std=gnu17` is the standard that code was written for. This is the host
compiler being constrained, not the target one -- the port's `CFLAGS` are
untouched by it.

### The macro

#### `-D__linux__`

Not a configure answer, so it is worth separating. bash's readline declares the
three termcap capability variables itself, on every system except three:

```c
/* Systems for which PC/BC/UP are defined in the curses library and need an
   extern definition here. */
#if !defined (__linux__) && !defined (__gnu_hurd__) && !defined (NCURSES_VERSION)
char PC, *BC, *UP;
#endif
```

The condition is not about which kernel is running. It is about *who is supposed
to have defined them*: on Linux it is bash's own termcap, elsewhere it is
curses. This build has bash's own termcap, and both objects reach one link:

```
ld.lld: error: duplicate symbol: PC
>>> defined at terminal.c
>>>            terminal.o:(PC) in archive ./lib/readline/libreadline.a
>>> defined at termcap.c
>>>            termcap.o:(.bss+0x8) in archive ./lib/termcap/libtermcap.a
```

The macro is a claim about which termcap provides those symbols, and it is true:
what `__linux__` selects for elsewhere in bash is the Linux syscall ABI, which is
what this kernel implements. The same macro is defined for the same reason in
ports/libpciaccess, where the consequence of being wrong is a library that
compiles an empty backend instead of a wrong one.

### The patch

`support/config.sub`, and it is the only one.

Autoconf will not accept a target triple whose operating system it does not
recognise, and `config.sub` is where that is decided:

```
$ ./configure --host=x86_64-pc-samsara
configure: error: /bin/sh ./support/config.sub x86_64-pc-samsara failed
configure: error: ...: OS 'samsara' not recognized
```

Every other autotools port in this tree gets past that by passing
`--host=x86_64-pc-linux-gnu` and letting config.sub canonicalise a triple that
is not the one being built. That is fine for a library. It is not fine here,
because bash compiles `host_os` into the shell:

```make
OS = @host_os@
SYSTEM_FLAGS = ... -DCONF_OSTYPE='"$(OS)"' ...
```

and that string is `$OSTYPE`. Told `x86_64-pc-linux-gnu`, this bash would report
`linux-gnu` to every script that asked, and asking is the only thing the value
is for. So the patch teaches config.sub the word, in both of the two tables that
have to agree about it, and the triple passes through unchanged:

```
$ sh support/config.sub x86_64-pc-samsara
x86_64-pc-samsara
$ echo $OSTYPE
samsara
```

The second table is the one that is easy to miss. A triple with no kernel
component makes the selector `-samsara-`, which falls through to the catch-all
and is reported as `Kernel '' not known to work with OS 'samsara'`. Naming no
kernel is correct here -- there is one kernel and one C library, and the triple
has no business splitting them.

### Switches

`--without-bash-malloc`. Bash ships two allocators. Its own fills freed memory
with a pattern, which is what you want under a debugger and not what you want as
the system allocator. mlibc's is used instead.

`--without-curses`. This would substitute the curses library for bash's own
termcap. There is no curses library here, and a shell's prompt is not doing
cursor addressing through termcap in any way that matters here.

Readline is deliberately *not* switched off, because bash has no
`--without-readline` -- `--enable-readline` turns it on and what it finds is
decided by whether the sysroot has the library. It does not, so bash builds the
readline it carries, which is the one this shell actually uses. Asking for the
system one instead (`--with-installed-readline`) would fail.

### Verified

On the target, through the same image the port installs:

```
$ bash -c 'echo $BASH_VERSION; for i in 1 2 3; do echo loop $i; done;
           x=$((6*7)); echo math $x; type -t echo; echo "$OSTYPE"'
5.3.20(1)-release
loop 1
loop 2
loop 3
math 42
builtin
samsara
```

Loops, arithmetic expansion, builtin resolution and the OS string all work.
`builtin` is `type -t echo`, which is worth calling out: bash's own `echo` is
reached without a fork and without an external program, which is the thing that
makes a shell a shell rather than a program runner.

The build additionally refuses to produce an image that is wrong in either of
the two ways that would otherwise succeed quietly: one carrying the build
machine's dynamic loader, and one that is not position-independent. See
`build.sh`, sections 4 and 5.

### What is not here

**Job control is untested.** It is the first thing a shell does that nothing
else in this tree does, and it is the thing most likely to be wrong: it needs
`tcsetpgrp`, `setpgid` and a working `TIOCSPTLCK`, and bash drives all three.
The kernel has the syscalls. Whether the pty layer answers them the way a job
control implementation expects is a question this port has not answered yet, and
until it is answered the honest statement is that a pipeline with `&` in it may
not behave.

**No `libreadline` from upstream, and so no line editing of the kind readline is
known for.** Bash's bundled readline is a real implementation, but it is not the
one with prompt redrawing, history search by arrow key and completion. It is
built here rather than absent.

**Locale is C.** mlibc has no locale files installed and this port installs
none, so `$LC_ALL` selects nothing and every message stays English. Bash's
own gettext is built and linked, so adding catalogues is an install step away
rather than a rebuild away.

**Loadable builtins are off.** `enable -f` needs a dynamic loader, and this
system has none. Configure says so rather than failing:

```
checking shared object configuration for loadable builtins... unsupported
```

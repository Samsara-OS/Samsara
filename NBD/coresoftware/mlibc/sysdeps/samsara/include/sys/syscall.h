#ifndef _SYS_SYSCALL_H
#define _SYS_SYSCALL_H

// <sys/syscall.h>, the header that mlibc's samsara sysdep answers.
//
// Every other sysdep in the tree ships this header -- linux's wraps its
// kernel-number headers plus <bits/syscall_aliases.h>, ironclad's and
// ethereal's wrap their own -- and the file's job everywhere is the same: put
// the raw syscall face of the kernel in front of code that asks for it by the
// name POSIX tradition gave it. The samsara sysdep kept the face in
// <bits/syscall.h> and never shipped the <sys/...> name, which made the
// directory the only one whose `thread.cpp` could not compile under its own
// include: `#include <sys/syscall.h>` was on line 30 and clang had nowhere to
// look for it. The failure shapes like a missing dependency rather than a
// missing kernel service, which is what a header restatement is for.
//
// Nothing else is re-declared here. The `syscall` arities live in
// <bits/syscall.h>, and they are the same declarations whether the reader got
// there by the canonical name or by the bits name, which is why the include is
// a rename rather than an add: a second face would drift from the first one
// the first time either changed.

#include <bits/syscall.h>

#endif /* _SYS_SYSCALL_H */

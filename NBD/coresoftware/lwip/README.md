lwip on Samsara
===============

What this port is
-----------------
#

Build and install
-----------------

From the repository root:

    ./NBD/coresoftware/lwip/build.sh

The build script applies this port's build rules and installs its output into
the Samsara sysroot or target image. See the port notes for requirements and
port-specific details.

Port notes
----------

## The userspace TCP/IP stack: the tcpip core and the netconn API layer compile
## into a static archive installed into the sysroot, exactly the way zlib (the
## other sysroot-only library here) installs itself. There is no `output` entry
## because nothing is copied into a kernel-embedded payload; the consumer is
## user/lwipd.c, built by the Makefile's C rules like the other C programs.
#
##   repo     upstream lwIP, fetched and pinned at build time
##   commit   STABLE-2_2_1_RELEASE, the newest tagged release
##   patches  none: the port compiles the tree as-is, configuring by lwipopts.h
##            and supplying the system port (arch/cc.h + arch/sys_arch.h +
##            port/sys_arch.c) through the include path
#
## What it installs:
##   build/sysroot/usr/lib/x86_64-pc-samsara/liblwip.a
##   build/sysroot/usr/include/lwip/  (all of lwip's public headers)
##   build/sysroot/usr/include/lwipopts.h, arch/{cc.h,sys_arch.h}
#
## Why lwIP sits in ip space at all: the kernel's devfs exposes the virtio-net
## interface as /dev/ethN (raw frames through read/write, see vfs::nic), so the
## whole stack driven by lwipd runs as an unprivileged user process. The POSIX
## face — socket(2)/bind(2)/list the rest — arrives through the mlibc sysdeps
## glue (netglue), which speaks a framing protocol to lwipd over unix-socket
## channels; see ports/mlibc/sysdeps/samsara/netglue.cpp.

[ports.lwip]
repo     = "https://git.savannah.gnu.org/git/lwip.git"
commit   = "77dcd25a72509eb83f72b033d219b1d40cd8eb95"
kind     = "make"
needs    = ["mlibc"]
provides = ["netstack"]

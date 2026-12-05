// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
// The PTY shell.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{self, Write};

use nutcracker_rt::println;
use nutcracker_rt::syscall::{self, poll_events, PollFd};

const MAX_LINE: usize = 512;
fn write_all(fd: usize, bytes: &[u8]) {
    let mut off = 0;
    while off < bytes.len() {
        match syscall::write(fd, &bytes[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(_) => break,
        }
    }
}

/// `core::fmt::Write` sink that pushes formatted text to the slave.
struct SlaveWriter {
    fd: usize,
}

impl Write for SlaveWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write_all(self.fd, s.as_bytes());
        Ok(())
    }
}

fn errstr(e: i64) -> &'static str {
    match e {
        -1 => "permission denied",
        -2 => "no such file or directory",
        -13 => "permission denied",
        -20 => "not a directory",
        -21 => "is a directory",
        -22 => "invalid argument",
        _ => "error",
    }
}

/// Print a `user`-style prompt with the current working directory, bash/zsh
/// fashion: `samsara:/cwd$ ` with the label green and the path blue.
fn prompt(fd: usize) {
    let cwd = syscall::getcwd().unwrap_or_else(|_| String::from("/"));
    let mut w = SlaveWriter { fd };
    let _ = write!(w, "\x1b[1;32msamsara\x1b[0m:");
    let _ = write!(w, "\x1b[1;34m{}\x1b[0m", cwd);
    if syscall::getuid() == 0 {
        let _ = write!(w, "# ");
    } else {
        let _ = write!(w, "$ ");
    }
}

/// Restore a normal interactive tty on the slave: canonical editing with echo
fn set_tty(fd: usize) {
    let mut t = syscall::Termios::default();
    if syscall::ioctl(fd, syscall::TCGETS, &mut t).is_err() {
        return;
    }
    t.c_lflag |= syscall::ISIG | syscall::ICANON | syscall::ECHO | syscall::ECHOE | syscall::ECHOK;
    t.c_iflag |= syscall::ICRNL;
    t.c_oflag |= syscall::OPOST | syscall::ONLCR;
    let _ = syscall::ioctl(fd, syscall::TCSETS, &mut t);
}

/// Split a command line into whitespace-separated words.
fn tokenize(line: &str) -> Vec<String> {
    line.split_whitespace().map(String::from).collect()
}

fn list_directory(fd: usize, path: &str) {
    let mut entries = [0u8; 4096];
    match syscall::readdir(path, &mut entries) {
        Ok(n) => {
            for entry in entries[..n]
                .split(|&byte| byte == 0)
                .filter(|entry| !entry.is_empty())
            {
                let name = core::str::from_utf8(entry).unwrap_or("<invalid name>");
                let mut w = SlaveWriter { fd };
                let _ = writeln!(w, "{}", name);
            }
        }
        Err(error) => {
            let mut w = SlaveWriter { fd };
            let _ = writeln!(w, "sh: ls: {}: {}", path, errstr(error));
        }
    }
}

fn print_file(fd: usize, path: &str) {
    let file = match syscall::open(path, syscall::O_RDONLY, 0) {
        Ok(file) => file,
        Err(error) => {
            let mut w = SlaveWriter { fd };
            let _ = writeln!(w, "sh: cat: {}: {}", path, errstr(error));
            return;
        }
    };

    let mut buffer = [0u8; 512];
    loop {
        match syscall::read(file, &mut buffer) {
            Ok(0) => break,
            Ok(n) => write_all(fd, &buffer[..n]),
            Err(error) => {
                let mut w = SlaveWriter { fd };
                let _ = writeln!(w, "sh: cat: {}: {}", path, errstr(error));
                break;
            }
        }
    }
    let _ = syscall::close(file);
}

/// Run one command line using this shell's built-in commands.
fn run_line(fd: usize, line: &[u8]) {
    let s = match core::str::from_utf8(line) {
        Ok(s) => s.trim(),
        Err(_) => return,
    };
    if s.is_empty() {
        return;
    }
    let words = tokenize(s);
    let cmd = words[0].as_str();

    match cmd {
        // Builtins: must change this process's own state.
        "cd" => {
            let target = words.get(1).map(|s| s.as_str()).unwrap_or("/");
            match syscall::chdir(target) {
                Ok(()) => {}
                Err(e) => {
                    let mut w = SlaveWriter { fd };
                    let _ = write!(w, "sh: cd: {}: {}\n", target, errstr(e));
                }
            }
        }
        "exit" | "quit" => {
            write_all(fd, b"bye\n");
            syscall::proc_exit_code(0);
        }
        "help" => write_all(fd, b"builtins: cd pwd ls cat echo help exit\n"),
        "pwd" => {
            let cwd = syscall::getcwd().unwrap_or_else(|_| String::from("/"));
            let mut w = SlaveWriter { fd };
            let _ = writeln!(w, "{}", cwd);
        }
        "ls" => {
            let path = words.get(1).map(|s| s.as_str()).unwrap_or(".");
            list_directory(fd, path);
        }
        "cat" => {
            if words.len() < 2 {
                write_all(fd, b"usage: cat FILE\n");
            } else {
                for path in &words[1..] {
                    print_file(fd, path);
                }
            }
        }
        "echo" => {
            let mut w = SlaveWriter { fd };
            for (index, word) in words.iter().skip(1).enumerate() {
                if index > 0 {
                    let _ = w.write_str(" ");
                }
                let _ = w.write_str(word);
            }
            let _ = w.write_str("\n");
        }
        _ => {
            let mut w = SlaveWriter { fd };
            let _ = writeln!(w, "sh: {}: command not found", cmd);
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    println!("[sh] shell starting");

    let fd = match syscall::open("/dev/pts/0", syscall::O_RDWR, 0) {
        Ok(fd) => fd,
        Err(e) => {
            println!("[sh] open /dev/pts/0 failed: {}", e);
            syscall::proc_exit_code(1);
        }
    };

    // Put the slave in canonical mode so the kernel discipline echoes, edits
    // and delivers whole lines.
    set_tty(fd);

    write_all(
        fd,
        b"\x1b[1;36mSamsara shell\x1b[0m - try `help`, `ls /dev` or `pwd`\n",
    );
    prompt(fd);

    let mut p = [PollFd {
        fd: fd as i32,
        events: poll_events::POLLIN,
        revents: 0,
    }];

    // Line state persists across reads: canonical mode may deliver a line in
    let mut line = [0u8; MAX_LINE];
    let mut len = 0usize;
    let mut esc = 0u8;

    loop {
        match syscall::poll(&mut p, 20) {
            Ok(_) => {}
            Err(_) => {
                syscall::yield_now();
                continue;
            }
        }
        if p[0].revents & poll_events::POLLIN == 0 {
            continue;
        }

        let mut tmp = [0u8; 64];
        let n = match syscall::read(fd, &mut tmp) {
            Ok(n) => n,
            Err(_) => continue,
        };

        // Escape-sequence filter: swallow `ESC [ X` / `ESC O X` (arrows...).
        for &b in &tmp[..n] {
            match esc {
                0 if b == 0x1b => esc = 1,
                1 => esc = if b == b'[' || b == b'O' { 2 } else { 0 },
                2 => esc = 0,
                0 => match b {
                    b'\n' | b'\r' => {
                        if len > 0 {
                            run_line(fd, &line[..len]);
                        }
                        len = 0;
                        prompt(fd);
                    }
                    b if b >= 0x20 && b < 0x7f => {
                        if len < MAX_LINE {
                            line[len] = b;
                            len += 1;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

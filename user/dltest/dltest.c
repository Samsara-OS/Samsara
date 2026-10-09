// SPDX-License-Identifier: Zlib
// Copyright (C) 2026 Harsh Nikarsa
//
// A shared object, built to be loaded at run time.
//
// Not a program: nothing links against this. `dlopen` is the only way it is
// ever reached, so every function here is one the loader has to get right
// before a single instruction of it can run, and each one is aimed at a
// different part of doing that.
//
//  plain()      -- a call across the boundary. The relocation is
//                  R_X86_64_PLT32 against a symbol the loading program has to
//                  satisfy, so it fails if symbols are not resolved against
//                  anything.
//  tls_peek()   -- reads a thread-local. A statically linked image addresses
//                  thread-local data as local-exec, a direct `mov %fs:offset`
//                  the linker resolved at build time. A dynamically loaded
//                  object cannot: the offset is not known until the object is
//                  placed, so the read goes through `__tls_get_addr`, which
//                  indexes a per-module pointer table the loader has to
//                  maintain. This is the first thing to break and the most
//                  interesting thing here.
//  tls_bump()   -- writes one and reads it back, so the two are known to be
//                  the *same* storage rather than two initialisers that happen
//                  to agree.
//  ctor_ran()   -- reads a flag set by a function in `.init_array`. The loader
//                  has to run the module's constructors on load; a module
//                  whose initialisers do not run is a module with uninitialised
//                  statics, which is silent and wrong rather than loud.
//
// `tls_counter` is initialised to 7 rather than 0 precisely so that "the
// initialiser ran" and "the memory happened to be zero" are distinguishable.
__thread int tls_counter = 7;

static int constructor_ran;

__attribute__((constructor)) static void on_load(void) {
	constructor_ran = 1;
}

int plain(int x) {
	return x * 3 + 1;
}

int tls_peek(void) {
	return tls_counter;
}

int tls_bump(void) {
	return ++tls_counter;
}

int ctor_ran(void) {
	return constructor_ran;
}
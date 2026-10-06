// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! procfs: dynamically generated kernel information files under `/proc`.
//!
//! Every file is a content closure evaluated at read time, so statistics are
//! always live.

use super::{FsError, NodeKind, Vnode, VnodeRef};
use crate::sync::Spinlock;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Content generator invoked whenever a proc file is read.
pub type Generator = Box<dyn Fn() -> Vec<u8> + Send + Sync>;

struct ProcFile {
    generate: Generator,
}

struct ProcDir {
    files: Spinlock<BTreeMap<String, Arc<ProcFile>>>,
    dirs: BTreeMap<String, VnodeRef>,
}

impl Vnode for ProcFile {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        0o444
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let content = (self.generate)();
        let start = (offset as usize).min(content.len());
        let end = (start + buf.len()).min(content.len());
        let n = end - start;
        buf[..n].copy_from_slice(&content[start..end]);
        Ok(n)
    }

    fn size_hint(&self) -> u64 {
        (self.generate)().len() as u64
    }
}

impl Vnode for ProcDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o555
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        if let Some(f) = self.files.lock().get(name) {
            return Ok(f.clone());
        }
        if let Some(d) = self.dirs.get(name) {
            return Ok(d.clone());
        }
        Err(FsError::NotFound)
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        let mut out: Vec<(String, NodeKind)> = Vec::new();
        for k in self.files.lock().keys() {
            out.push((k.clone(), NodeKind::File));
        }
        for k in self.dirs.keys() {
            out.push((k.clone(), NodeKind::Dir));
        }
        out.sort();
        Ok(out)
    }
}

static PROC_DIR: Spinlock<Option<Arc<ProcDir>>> = Spinlock::new(None);

/// Bring up procfs and return its root vnode.
pub fn new_root() -> VnodeRef {
    let dir = Arc::new(ProcDir {
        files: Spinlock::new(BTreeMap::new()),
        dirs: BTreeMap::new(),
    });
    *PROC_DIR.lock() = Some(dir.clone());
    dir
}

/// Add a generated file to the procfs root.
pub fn add_file(name: &str, gen: Generator) {
    let guard = PROC_DIR.lock();
    match guard.as_ref() {
        Some(d) => {
            d.files
                .lock()
                .insert(String::from(name), Arc::new(ProcFile { generate: gen }));
        }
        None => crate::log::kwarn!("procfs: not mounted"),
    }
}

// ---------------------------------------------------------------------------
// Standard kernel-provided files
// ---------------------------------------------------------------------------

/// Register the default set of informational files.
pub fn register_defaults() {
    add_file("version", Box::new(|| {
        crate::abi::KERNEL_VERSION_STRING.to_vec()
    }));

    // `/proc/uptime`, in the format that path is specified to have: the uptime
    // in seconds and the idle time in seconds, as two bare numbers and nothing
    // else.
    //
    // This used to print `86.00 s (806 ticks @ 100 Hz)`. The first number was
    // right and the rest was decoration, which is the worst shape for a file
    // with a specified format: a reader that takes the first field is fine, and
    // a reader that parses the pair -- which is what the format is for -- finds
    // `s` where the idle time should be and either fails or concludes the
    // machine has never been idle. The tick count also invited the reading that
    // the numbers disagreed, and they did: the tick counter does not run at
    // TIMER_HZ, so `806 ticks @ 100 Hz` claimed eight seconds beside an uptime
    // of eighty-six.
    //
    // Idle is reported as zero because the kernel does not account for it. There
    // is an idle task but nothing measures time spent in it, and inventing a
    // figure here would be worse than admitting the gap: a reader computing busy
    // time as `uptime - idle` gets the uptime, which overstates it, and that is a
    // wrong number in a documented field rather than a missing file.
    //
    // Both fields are printed from the same millisecond count, with two decimal
    // places, because that is the shape the path is specified to have. The first
    // field is `millis() / 1000`, so it is the whole second the machine has been
    // up, truncated -- which is what the format's resolution permits.
    add_file("uptime", Box::new(|| {
        alloc::format!("{}.00 0.00\n", crate::time::millis() / 1000).into_bytes()
    }));


    // `/proc/meminfo`, in the format that path is specified to have.
    //
    // This used to be a private format -- `total_kib`, `used_kib`, `free_kib`,
    // `heap_mib` -- and every reader of `/proc/meminfo` anywhere expects the
    // published one. The names here were not wrong about the numbers, they were
    // unreadable to every program that asks this file a question: each one looks
    // for `MemTotal:` and gets nothing. So the kernel was publishing a fact no
    // consumer could consume.
    //
    // Every value is in kibibytes, as the specification requires, and each is
    // either true or a zero that says why. There is no page cache and no buffer
    // pool here, so `Buffers` and `Cached` are zero rather than absent; a reader
    // that adds them up gets the right answer. There is no swap, so both swap
    // fields are zero.
    //
    // `MemAvailable` is `MemFree`. On Linux it is free plus the reclaimable page
    // cache, and the difference matters to a memory-hungry process deciding
    // whether to ask for more; with no cache to reclaim the two are the same
    // number, and reporting the free count under both names is the honest answer
    // rather than the flattering one.
    //
    // `HeapTotal` is the one Samsara-specific field, kept from the old format
    // because the number is real and useful and had nowhere else to live. There is
    // no `HeapFree`: the kernel's heap is a bump allocator with no free list, so
    // there is no such figure to report and an estimate would be a guess wearing a
    // unit.
    add_file("meminfo", Box::new(|| {
        let (total, used) = crate::memory::pmm::stats();
        let free = total - used;
        alloc::format!(
            "MemTotal:       {total_kib} kB\n\
             MemFree:        {free_kib} kB\n\
             MemAvailable:   {free_kib} kB\n\
             Buffers:             0 kB\n\
             Cached:              0 kB\n\
             SwapTotal:           0 kB\n\
             SwapFree:            0 kB\n\
             HeapTotal:      {heap_kib} kB\n",
            total_kib = total * 4,
            free_kib = free * 4,
            heap_kib = crate::memory::HEAP_SIZE >> 10,
        )
        .into_bytes()
    }));

    add_file("tasks", Box::new(|| {
        let mut out = alloc::string::String::from("id name state level\n");
        for (id, name, state, level) in crate::task::sched::snapshot() {
            out.push_str(&alloc::format!("{id} {name} {state} {level}\n"));
        }
        out.into_bytes()
    }));

    add_file("devices", Box::new(|| {
        // Served through the devfs listing.
        match crate::vfs::resolve("/dev").and_then(|d| d.list()) {
            Ok(entries) => {
                let mut out = alloc::string::String::from("path type driver\n");
                for (name, kind) in entries {
                    out.push_str(&alloc::format!("/dev/{name} {kind} -\n"));
                }
                out.into_bytes()
            }
            Err(_) => b"devfs unavailable\n".to_vec(),
        }
    }));
}

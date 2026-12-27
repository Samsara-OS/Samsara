// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! process credentials: real/effective/saved/filesystem uid+gid, supplementary groups.

use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub const ID_UNCHANGED: u32 = u32::MAX;

pub const DEFAULT_UID: u32 = 1000;
pub const DEFAULT_GID: u32 = 1000;
pub const DEFAULT_UMASK: u32 = 0o022;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub uid: u32,
    pub gid: u32,
    pub euid: u32,
    pub egid: u32,
    pub suid: u32,
    pub sgid: u32,
    pub fsuid: u32,
    pub fsgid: u32,
    pub groups: Vec<u32>,
    decoupled: bool,
}

impl Credentials {
    pub fn user(uid: u32, gid: u32) -> Self {
        Credentials {
            uid,
            gid,
            euid: uid,
            egid: gid,
            suid: uid,
            sgid: gid,
            fsuid: uid,
            fsgid: gid,
            groups: Vec::new(),
            decoupled: false,
        }
    }

    pub fn root() -> Self {
        Self::user(0, 0)
    }

    pub fn is_privileged(&self) -> bool {
        self.euid == 0
    }

    fn follow_fsuid(&mut self) {
        if !self.decoupled {
            self.fsuid = self.euid;
        }
    }

    fn follow_fsgid(&mut self) {
        if !self.decoupled {
            self.fsgid = self.egid;
        }
    }

    pub fn setuid(&mut self, uid: u32) -> Result<(), i64> {
        if self.is_privileged() {
            self.uid = uid;
            self.euid = uid;
            self.suid = uid;
            self.fsuid = uid;
            Ok(())
        } else if uid == self.uid || uid == self.suid {
            self.euid = uid;
            self.fsuid = uid;
            Ok(())
        } else {
            Err(crate::abi::errno::EPERM)
        }
    }

    pub fn setgid(&mut self, gid: u32) -> Result<(), i64> {
        if self.is_privileged() {
            self.gid = gid;
            self.egid = gid;
            self.sgid = gid;
            self.fsgid = gid;
            Ok(())
        } else if gid == self.gid || gid == self.sgid {
            self.egid = gid;
            self.fsgid = gid;
            Ok(())
        } else {
            Err(crate::abi::errno::EPERM)
        }
    }

    pub fn seteuid(&mut self, euid: u32) -> Result<(), i64> {
        if self.is_privileged() {
            self.euid = euid;
            self.follow_fsuid();
            Ok(())
        } else if euid == self.uid || euid == self.suid {
            self.euid = euid;
            self.follow_fsuid();
            Ok(())
        } else {
            Err(crate::abi::errno::EPERM)
        }
    }

    pub fn setegid(&mut self, egid: u32) -> Result<(), i64> {
        if self.is_privileged() {
            self.egid = egid;
            self.follow_fsgid();
            Ok(())
        } else if egid == self.gid || egid == self.sgid {
            self.egid = egid;
            self.follow_fsgid();
            Ok(())
        } else {
            Err(crate::abi::errno::EPERM)
        }
    }

    pub fn setreuid(&mut self, ruid: u32, euid: u32) -> Result<(), i64> {
        let (old_ruid, old_euid, old_suid) = (self.uid, self.euid, self.suid);
        let member = |v: u32| v == old_ruid || v == old_euid || v == old_suid;
        let priv_ = self.is_privileged();
        if !priv_ && ruid != ID_UNCHANGED && !member(ruid) {
            return Err(crate::abi::errno::EPERM);
        }
        if !priv_ && euid != ID_UNCHANGED && !member(euid) {
            return Err(crate::abi::errno::EPERM);
        }
        if ruid != ID_UNCHANGED {
            self.uid = ruid;
        }
        if euid != ID_UNCHANGED {
            self.euid = euid;
        }
        if (ruid != ID_UNCHANGED && ruid != old_ruid) || (euid != ID_UNCHANGED && euid != old_ruid) {
            self.suid = self.euid;
        }
        self.follow_fsuid();
        Ok(())
    }

    pub fn setregid(&mut self, rgid: u32, egid: u32) -> Result<(), i64> {
        let (old_rgid, old_egid, old_sgid) = (self.gid, self.egid, self.sgid);
        let member = |v: u32| v == old_rgid || v == old_egid || v == old_sgid;
        let priv_ = self.is_privileged();
        if !priv_ && rgid != ID_UNCHANGED && !member(rgid) {
            return Err(crate::abi::errno::EPERM);
        }
        if !priv_ && egid != ID_UNCHANGED && !member(egid) {
            return Err(crate::abi::errno::EPERM);
        }
        if rgid != ID_UNCHANGED {
            self.gid = rgid;
        }
        if egid != ID_UNCHANGED {
            self.egid = egid;
        }
        if (rgid != ID_UNCHANGED && rgid != old_rgid) || (egid != ID_UNCHANGED && egid != old_rgid)
        {
            self.sgid = self.egid;
        }
        self.follow_fsgid();
        Ok(())
    }

    pub fn setresuid(&mut self, ruid: u32, euid: u32, suid: u32) -> Result<(), i64> {
        let (old_ruid, old_euid, old_suid) = (self.uid, self.euid, self.suid);
        if !self.is_privileged() {
            let member = |v: u32| v == old_ruid || v == old_euid || v == old_suid;
            if (ruid != ID_UNCHANGED && !member(ruid))
                || (euid != ID_UNCHANGED && !member(euid))
                || (suid != ID_UNCHANGED && !member(suid))
            {
                return Err(crate::abi::errno::EPERM);
            }
        }
        if ruid != ID_UNCHANGED {
            self.uid = ruid;
        }
        if euid != ID_UNCHANGED {
            self.euid = euid;
        }
        if suid != ID_UNCHANGED {
            self.suid = suid;
        }
        self.follow_fsuid();
        Ok(())
    }

    pub fn setresgid(&mut self, rgid: u32, egid: u32, sgid: u32) -> Result<(), i64> {
        let (old_rgid, old_egid, old_sgid) = (self.gid, self.egid, self.sgid);
        if !self.is_privileged() {
            let member = |v: u32| v == old_rgid || v == old_egid || v == old_sgid;
            if (rgid != ID_UNCHANGED && !member(rgid))
                || (egid != ID_UNCHANGED && !member(egid))
                || (sgid != ID_UNCHANGED && !member(sgid))
            {
                return Err(crate::abi::errno::EPERM);
            }
        }
        if rgid != ID_UNCHANGED {
            self.gid = rgid;
        }
        if egid != ID_UNCHANGED {
            self.egid = egid;
        }
        if sgid != ID_UNCHANGED {
            self.sgid = sgid;
        }
        self.follow_fsgid();
        Ok(())
    }

    pub fn setfsuid(&mut self, fsuid: u32) -> u32 {
        let old = self.fsuid;
        let allowed =
            self.is_privileged() || fsuid == self.uid || fsuid == self.euid || fsuid == self.suid;
        if allowed {
            self.fsuid = fsuid;
            self.decoupled = true;
        }
        old
    }

    pub fn setfsgid(&mut self, fsgid: u32) -> u32 {
        let old = self.fsgid;
        let allowed =
            self.is_privileged() || fsgid == self.gid || fsgid == self.egid || fsgid == self.sgid;
        if allowed {
            self.fsgid = fsgid;
            self.decoupled = true;
        }
        old
    }

    /// Apply set-user-ID/set-group-ID bits from an executed file and reset
    /// saved IDs to the effective IDs, as execve(2) requires.
    pub fn exec_setid(&mut self, file_uid: u32, file_gid: u32, setuid: bool, setgid: bool) {
        if setuid {
            self.euid = file_uid;
        }
        if setgid {
            self.egid = file_gid;
        }
        self.follow_fsuid();
        self.follow_fsgid();
        self.suid = self.euid;
        self.sgid = self.egid;
    }

    pub fn setgroups(&mut self, groups: Vec<u32>) -> Result<(), i64> {
        if !self.is_privileged() {
            return Err(crate::abi::errno::EPERM);
        }
        self.groups = groups;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    Exec,
}

impl Access {
    pub fn bits(self) -> u32 {
        match self {
            Access::Read => 0o4,
            Access::Write => 0o2,
            Access::Exec => 0o1,
        }
    }
}

pub fn may_access(cred: &Credentials, fuid: u32, fgid: u32, mode: u32, want: Access) -> bool {
    let any_x = mode & 0o111 != 0;
    let class_bits = if cred.fsuid == fuid {
        (mode >> 6) & 0o7
    } else if cred.fsgid == fgid || cred.groups.iter().any(|&g| g == fgid) {
        (mode >> 3) & 0o7
    } else {
        mode & 0o7
    };
    if cred.is_privileged() {
        match want {
            Access::Read | Access::Write => true,
            Access::Exec => any_x,
        }
    } else {
        class_bits & want.bits() != 0
    }
}

pub fn may_signal(sender: &Credentials, target_uid: u32, target_suid: u32) -> bool {
    if sender.is_privileged() {
        return true;
    }
    sender.uid == target_uid
        || sender.euid == target_uid
        || sender.uid == target_suid
        || sender.euid == target_suid
}

#[derive(Clone)]
struct ProcState {
    cred: Credentials,
    umask: u32,
}

static STATES: Spinlock<BTreeMap<usize, ProcState>> = Spinlock::new(BTreeMap::new());

fn default_creds() -> Credentials {
    Credentials::user(DEFAULT_UID, DEFAULT_GID)
}

pub fn get(task: usize) -> Credentials {
    STATES
        .lock()
        .get(&task)
        .map(|s| s.cred.clone())
        .unwrap_or_else(default_creds)
}

pub fn update<F: FnOnce(&mut Credentials) -> Result<(), i64>>(task: usize, f: F) -> Result<(), i64> {
    let mut map = STATES.lock();
    let mut cred = map
        .get(&task)
        .map(|s| s.cred.clone())
        .unwrap_or_else(default_creds);
    f(&mut cred)?;
    map.entry(task)
        .or_insert(ProcState {
            cred: default_creds(),
            umask: DEFAULT_UMASK,
        })
        .cred = cred;
    Ok(())
}

pub fn seed(task: usize, cred: Credentials, umask: u32) {
    STATES.lock().insert(task, ProcState { cred, umask });
}

pub fn seed_root(task: usize) {
    seed(task, Credentials::root(), DEFAULT_UMASK);
}

pub fn fork_creds(src: usize, dst: usize) {
    let mut map = STATES.lock();
    let state = map
        .get(&src)
        .cloned()
        .unwrap_or_else(|| ProcState {
            cred: default_creds(),
            umask: DEFAULT_UMASK,
        });
    map.insert(dst, state);
}

pub fn drop_creds(task: usize) {
    STATES.lock().remove(&task);
}

pub fn umask_of(task: usize) -> u32 {
    STATES
        .lock()
        .get(&task)
        .map(|s| s.umask)
        .unwrap_or(DEFAULT_UMASK)
}

pub fn set_umask(task: usize, mask: u32) -> u32 {
    let old = umask_of(task);
    let mut map = STATES.lock();
    map.entry(task)
        .or_insert(ProcState {
            cred: default_creds(),
            umask: DEFAULT_UMASK,
        })
        .umask = mask & 0o777;
    old
}

pub fn current() -> Credentials {
    match crate::task::sched::current_task_id() {
        Some(t) => get(t.0),
        None => Credentials::root(),
    }
}

//! The x86-64 syscall numbers: the table that sends each number to its
//! neutral handler, with the arguments in the order this ABI passes them
//! (`clone`'s `ctid` before `tls`, `sendfile`, `dup2`...), and the sets of
//! numbers the neutral exit path asks about. The numbering is
//! `arch/x86/entry/syscalls/syscall_64.tbl`; another CPU's backend has its
//! own table over the same handlers.

use crate::ipc::credentials::Whose;
use crate::process::linux::cwd::{self, AT_FDCWD};
use crate::process::linux::errno::{self, err, EPERM};
use crate::process::linux::{
    attr, creds, dents, enosys, epoll, extra, fd, fifos, filecopy, filerw, filesys, futex, inotify,
    io, iov, libpath, links, locks, mem, memfd, memlock, misc, mmapvfs, mqueue, mremap, msgio,
    pathops, pipes, procattr, procctl, resources, robust, schedattr, schedcalls, select, sendfile,
    sig, siginfo, socket, stat, statx, sysv, time, timers, wait, xattr,
};
use crate::task;

/// Numbers a neutral handler names: `futex` reports an unknown operation
/// under its own number (`enosys`).
pub(crate) const FUTEX: u64 = 202;

/// Run syscall `nr` with the six argument registers (`rdi`, `rsi`, `rdx`,
/// `r10`, `r8`, `r9`) and return what goes back in `rax`. An unknown number
/// is noted (`enosys`) and answered `ENOSYS`.
#[inline(always)]
pub(crate) fn dispatch(nr: u64, args: [u64; 6]) -> u64 {
    let [a1, a2, a3, a4, a5, a6] = args;
    match nr {
        0 => io::sys_read(a1, a2, a3),
        1 => io::sys_write(a1, a2, a3),
        2 => libpath::sys_openat(cwd::AT_FDCWD, a1, a2, a3), // open
        3 => fd::sys_close(a1),
        4 => stat::sys_stat_path(a1, a2), // stat(path, buf)
        5 => stat::sys_fstat(a1, a2),     // fstat(fd, buf)
        6 => stat::sys_lstat(a1, a2),     // lstat(path, buf)
        7 => io::sys_poll(a1, a2, a3),    // poll
        8 => fd::sys_lseek(a1, a2, a3),   // lseek
        9 => mem::sys_mmap(a1, a2, a3, a4, a5, a6),
        10 => mem::sys_mprotect(a1, a2, a3),
        11 => mem::sys_munmap(a1, a2),
        12 => mem::sys_brk(a1),
        13 => sig::sys_rt_sigaction(a1, a2, a3, a4),
        14 => sig::sys_rt_sigprocmask(a1, a2, a3, a4),
        15 => sig::sys_rt_sigreturn(),
        16 => misc::sys_ioctl(a1, a2, a3),
        17 => filerw::sys_pread64(a1, a2, a3, a4), // pread64(fd, buf, count, offset)
        18 => filerw::sys_pwrite64(a1, a2, a3, a4), // pwrite64(fd, buf, count, offset)
        19 => iov::sys_readv(a1, a2, a3),
        20 => iov::sys_writev(a1, a2, a3),
        21 => pathops::sys_access(a1, a2), // access(path, mode)
        22 => pipes::sys_pipe(a1, 0),      // pipe(fds)
        25 => mremap::sys_mremap(a1, a2, a3, a4, a5), // mremap(old, old_size, new_size, flags, new)
        26 => mmapvfs::sys_msync(a1, a2, a3), // msync(addr, len, flags)
        29 => sysv::shm::sys_shmget(a1, a2, a3), // shmget(key, size, flags)
        30 => sysv::shm::sys_shmat(a1, a2, a3), // shmat(id, address, flags)
        31 => sysv::shm::sys_shmctl(a1, a2, a3), // shmctl(id, command, argument)
        64 => sysv::sem::sys_semget(a1, a2, a3), // semget(key, count, flags)
        65 => sysv::sem::sys_semtimedop(a1, a2, a3, 0), // semop(id, operations, count)
        66 => sysv::sem::sys_semctl(a1, a2, a3, a4), // semctl(id, semaphore, command, argument)
        67 => sysv::shm::sys_shmdt(a1),    // shmdt(address)
        68 => sysv::msg::sys_msgget(a1, a2), // msgget(key, flags)
        69 => sysv::msg::sys_msgsnd(a1, a2, a3, a4), // msgsnd(id, message, len, flags)
        70 => sysv::msg::sys_msgrcv(a1, a2, a3, a4, a5), // msgrcv(id, message, max, type, flags)
        71 => sysv::msg::sys_msgctl(a1, a2, a3), // msgctl(id, command, argument)
        220 => sysv::sem::sys_semtimedop(a1, a2, a3, a4), // semtimedop(.., timeout)
        32 => fd::sys_dup(a1),             // dup
        33 => fd::sys_dup2(a1, a2),        // dup2
        // nanosleep(req, rem) is always relative, so the clock is irrelevant.
        35 => time::sys_clock_nanosleep(time::CLOCK_MONOTONIC, 0, a1, a2),
        36 => timers::sys_getitimer(a1, a2), // getitimer(which, cur)
        37 => timers::sys_alarm(a1),         // alarm(seconds)
        38 => timers::sys_setitimer(a1, a2, a3), // setitimer(which, new, old)
        40 => sendfile::sys_sendfile(a1, a2, a3, a4), // sendfile(out, in, offset, count)
        41 => socket::sys_socket(a1, a2, a3), // socket(domain, type, protocol)
        42 => socket::sys_connect(a1, a2, a3), // connect(fd, addr, len)
        43 => socket::sys_accept(a1, a2, a3, 0), // accept(fd, addr, addrlen)
        48 => socket::sys_shutdown(a1, a2),  // shutdown(fd, how)
        49 => socket::sys_bind(a1, a2, a3),  // bind(fd, addr, len)
        50 => socket::sys_listen(a1, a2),    // listen(fd, backlog)
        51 => socket::sys_get_sockname(a1, a2, a3, false), // getsockname
        52 => socket::sys_get_sockname(a1, a2, a3, true), // getpeername
        54 => socket::sys_setsockopt(a1, a2, a3, a4, a5), // setsockopt(fd, level, name, val, len)
        55 => socket::sys_getsockopt(a1, a2, a3, a4, a5), // getsockopt(fd, level, name, val, lenp)
        53 => pipes::sys_socketpair(a1, a2, a3, a4), // socketpair(domain, type, proto, sv)
        56 => procctl::sys_clone(a1, a2, a3, a4, a5), // clone(flags, stack, ptid, ctid, tls)
        57 => procctl::sys_fork(),
        59 => procctl::sys_execve(a1, a2, a3), // execve(path, argv, envp)
        60 => procctl::sys_exit(a1),           // exit: this task (a thread)
        62 => sig::sys_kill(a1, a2),           // kill(pid, sig)
        63 => misc::sys_uname(a1),
        72 => fd::sys_fcntl(a1, a2, a3),       // fcntl(fd, cmd, arg)
        74 | 75 => filesys::sys_fsync(a1),     // fsync / fdatasync
        76 => filesys::sys_truncate(a1, a2),   // truncate(path, length)
        77 => filesys::sys_ftruncate(a1, a2),  // ftruncate(fd, length)
        78 => dents::sys_getdents(a1, a2, a3), // getdents
        79 => cwd::sys_getcwd(a1, a2),
        80 => cwd::sys_chdir(a1),                              // chdir
        81 => cwd::sys_fchdir(a1),                             // fchdir
        82 => pathops::sys_rename(a1, a2),                     // rename
        83 => pathops::sys_mkdir(a1, a2),                      // mkdir
        84 => pathops::sys_rmdir(a1),                          // rmdir
        87 => pathops::sys_unlink(a1),                         // unlink
        90 => attr::sys_chmod(a1, a2),                         // chmod(path, mode)
        91 => attr::sys_fchmod(a1, a2),                        // fchmod(fd, mode)
        92 => attr::sys_chown(a1, a2, a3),                     // chown(path, uid, gid)
        94 => attr::sys_lchown(a1, a2, a3),                    // lchown(path, uid, gid)
        93 => attr::sys_fchown(a1, a2, a3),                    // fchown(fd, uid, gid)
        95 => pathops::sys_umask(a1),                          // umask(mask)
        96 => time::sys_gettimeofday(a1),                      // gettimeofday(tv, tz)
        102 => creds::sys_getid(Whose::User, false),           // getuid
        107 => creds::sys_getid(Whose::User, true),            // geteuid
        103 => misc::sys_syslog(a1, a2, a3),                   // syslog (dmesg)
        104 => creds::sys_getid(Whose::Group, false),          // getgid
        108 => creds::sys_getid(Whose::Group, true),           // getegid
        105 => creds::sys_setid(Whose::User, a1),              // setuid
        106 => creds::sys_setid(Whose::Group, a1),             // setgid
        113 => creds::sys_setre(Whose::User, a1, a2),          // setreuid
        114 => creds::sys_setre(Whose::Group, a1, a2),         // setregid
        117 => creds::sys_setres(Whose::User, a1, a2, a3),     // setresuid
        119 => creds::sys_setres(Whose::Group, a1, a2, a3),    // setresgid
        118 => creds::sys_getres(Whose::User, a1, a2, a3),     // getresuid
        120 => creds::sys_getres(Whose::Group, a1, a2, a3),    // getresgid
        109 => procctl::sys_setpgid(a1, a2),                   // setpgid
        110 => task::ppid() as u64,                            // getppid
        111 => task::pgid() as u64,                            // getpgrp
        112 => procctl::sys_setsid(),                          // setsid
        121 => procctl::sys_getpgid(a1),                       // getpgid
        124 => procctl::sys_getsid(a1),                        // getsid
        127 => sig::sys_rt_sigpending(a1, a2),                 // rt_sigpending(set, size)
        128 => siginfo::sys_rt_sigtimedwait(a1, a2, a3, a4), // rt_sigtimedwait(set, info, timeout, size)
        129 => siginfo::sys_rt_sigqueueinfo(a1, a2, a3),     // rt_sigqueueinfo(pid, sig, info)
        297 => siginfo::sys_rt_tgsigqueueinfo(a1, a2, a3, a4), // rt_tgsigqueueinfo(tgid, tid, sig, info)
        130 => sig::sys_rt_sigsuspend(a1, a2),                 // rt_sigsuspend(mask, size)
        131 => sig::sys_sigaltstack(a1, a2),
        132 => attr::sys_utime(a1, a2),      // utime(path, times)
        133 => fifos::sys_mknod(a1, a2),     // mknod(path, mode, dev)
        137 => filesys::sys_statfs(a1, a2),  // statfs(path, buf)
        138 => filesys::sys_fstatfs(a1, a2), // fstatfs(fd, buf)
        162 => filesys::sys_sync(),
        158 => super::machine::sys_arch_prctl(a1, a2),
        188 => xattr::sys_setxattr(xattr::Node::Path(a1), a2, a3, a4, a5), // setxattr
        189 => xattr::sys_setxattr(xattr::Node::Link(a1), a2, a3, a4, a5), // lsetxattr
        190 => xattr::sys_setxattr(xattr::Node::Fd(a1), a2, a3, a4, a5),   // fsetxattr
        191 => xattr::sys_getxattr(xattr::Node::Path(a1), a2, a3, a4),     // getxattr
        192 => xattr::sys_getxattr(xattr::Node::Link(a1), a2, a3, a4),     // lgetxattr
        193 => xattr::sys_getxattr(xattr::Node::Fd(a1), a2, a3, a4),       // fgetxattr
        194 => xattr::sys_listxattr(xattr::Node::Path(a1), a2, a3),        // listxattr
        195 => xattr::sys_listxattr(xattr::Node::Link(a1), a2, a3),        // llistxattr
        196 => xattr::sys_listxattr(xattr::Node::Fd(a1), a2, a3),          // flistxattr
        197 => xattr::sys_removexattr(xattr::Node::Path(a1), a2),          // removexattr
        198 => xattr::sys_removexattr(xattr::Node::Link(a1), a2),          // lremovexattr
        199 => xattr::sys_removexattr(xattr::Node::Fd(a1), a2),            // fremovexattr
        200 => sig::sys_tkill(a1, a2),                                     // tkill(tid, sig)
        FUTEX => futex::sys_futex(futex::Args {
            uaddr: a1,
            op: a2,
            val: a3,
            timeout: a4,
            uaddr2: a5,
            val3: a6,
        }),
        204 => schedcalls::sys_sched_getaffinity(a1, a2, a3),
        217 => dents::sys_getdents64(a1, a2, a3), // getdents64
        218 => procctl::sys_set_tid_address(a1),
        222 => timers::sys_timer_create(a1, a2, a3), // timer_create(clock, sevp, timerid)
        223 => timers::sys_timer_settime(a1, a2, a3, a4), // timer_settime(id, flags, new, old)
        224 => timers::sys_timer_gettime(a1, a2),    // timer_gettime(id, cur)
        225 => timers::sys_timer_getoverrun(a1),     // timer_getoverrun(id)
        226 => timers::sys_timer_delete(a1),         // timer_delete(id)
        227 => time::sys_clock_settime(a1, a2),
        228 => time::sys_clock_gettime(a1, a2),
        229 => time::sys_clock_getres(a1, a2),
        230 => time::sys_clock_nanosleep(a1, a2, a3, a4), // clock_nanosleep(clockid, flags, req, rem)
        231 => procctl::sys_exit_group(a1),
        232 => epoll::sys_epoll_wait(a1, a2, a3, a4), // epoll_wait(epfd, events, maxevents, timeout)
        233 => epoll::sys_epoll_ctl(a1, a2, a3, a4),  // epoll_ctl(epfd, op, fd, event)
        234 => sig::sys_tgkill(a1, a2, a3),           // tgkill(tgid, tid, sig)
        235 => attr::sys_utimes(a1, a2),              // utimes(path, times)
        257 => libpath::sys_openat(a1, a2, a3, a4),   // openat
        258 => pathops::sys_mkdirat(a1, a2, a3),      // mkdirat
        259 => fifos::sys_mknodat(a1, a2, a3),        // mknodat(dirfd, path, mode, dev)
        260 => attr::sys_fchownat(a1, a2, a3, a4, a5), // fchownat(dirfd, path, uid, gid, flags)
        261 => attr::sys_futimesat(a1, a2, a3),       // futimesat(dirfd, path, times)
        262 => stat::sys_newfstatat(a1, a2, a3, a4),
        263 => pathops::sys_unlinkat(a1, a2, a3), // unlinkat
        264 => pathops::sys_renameat(a1, a2, a3, a4), // renameat
        268 => attr::sys_fchmodat(a1, a2, a3),    // fchmodat(dirfd, path, mode)
        280 => attr::sys_utimensat(a1, a2, a3, a4), // utimensat(dirfd, path, times, flags)
        285 => filesys::sys_fallocate(a1, a2, a3, a4), // fallocate(fd, mode, offset, len)
        288 => socket::sys_accept(a1, a2, a3, a4), // accept4(fd, addr, addrlen, flags)
        290 => epoll::sys_eventfd2(a1, a2),       // eventfd2(initval, flags)
        291 => epoll::sys_epoll_create1(a1),      // epoll_create1(flags)
        293 => pipes::sys_pipe(a1, a2),           // pipe2(fds, flags)
        295 => iov::sys_preadv(a1, a2, a3, a4),   // preadv(fd, iov, cnt, offset)
        296 => iov::sys_pwritev(a1, a2, a3, a4),  // pwritev(fd, iov, cnt, offset)
        306 => filesys::sys_syncfs(a1),           // syncfs(fd)
        318 => time::sys_getrandom(a1, a2),
        319 => memfd::sys_memfd_create(a1, a2), // memfd_create(name, flags)
        327 => iov::sys_preadv2(a1, a2, a3, a4, a6), // preadv2(fd, iov, cnt, offset, flags)
        328 => iov::sys_pwritev2(a1, a2, a3, a4, a6), // pwritev2
        332 => statx::sys_statx(a1, a2, a3, a4, a5), // statx(dirfd, path, flags, mask, buf)
        334 => {
            enosys::note(334, u64::MAX);
            errno::err(errno::ENOSYS) // musl falls back
        }
        _ => match dispatch_extra(nr, args) {
            Some(result) => result,
            None => {
                enosys::note(nr, u64::MAX);
                errno::err(errno::ENOSYS)
            }
        },
    }
}

/// The second half of the table: the calls added for real-world CLI
/// programs (shells, interpreters, `sqlite3`, `rg`, ...) beyond what `std`
/// and BusyBox first needed; `None` when `nr` is unknown.
fn dispatch_extra(nr: u64, args: [u64; 6]) -> Option<u64> {
    let [a1, a2, a3, a4, a5, a6] = args;
    Some(match nr {
        23 => select::sys_select(a1, a2, a3, a4, a5),
        24 => procattr::sys_sched_yield(),
        27 => memlock::sys_mincore(a1, a2, a3),
        28 => procattr::sys_madvise(a1, a2, a3),
        149 => memlock::sys_mlock(a1, a2, 0),
        150 => memlock::sys_munlock(a1, a2),
        151 => memlock::sys_mlockall(a1),
        152 => memlock::sys_munlockall(),
        325 => memlock::sys_mlock(a1, a2, a3),
        34 => extra::sys_pause(),
        39 => task::linuxstate::tgid() as u64, // getpid: the thread group
        186 => task::current() as u64,         // gettid
        44 => msgio::sys_sendto(a1, a2, a3, a4, a5, a6),
        45 => msgio::sys_recvfrom(a1, a2, a3, a4, a5, a6),
        46 => msgio::sys_sendmsg(a1, a2, a3),
        47 => msgio::sys_recvmsg(a1, a2, a3),
        58 => procctl::sys_fork(), // vfork: a copy-on-write fork is a valid vfork
        61 => wait::sys_wait4(a1, a2, a3, a4),
        73 => locks::sys_flock(a1, a2),
        86 => links::sys_link(a1, a2),
        88 => links::sys_symlink(a1, AT_FDCWD, a2),
        89 => links::sys_readlink(a1, a2, a3),
        97 => resources::sys_getrlimit(a1, a2),
        98 => resources::sys_getrusage(a1, a2),
        99 => resources::sys_sysinfo(a1),
        100 => resources::sys_times(a1),
        115 => procattr::sys_getgroups(a1, a2),
        116 => procattr::sys_setgroups(a1, a2),
        140 => schedcalls::sys_getpriority(a1, a2),
        141 => schedcalls::sys_setpriority(a1, a2, a3),
        142 => schedcalls::sys_sched_setparam(a1, a2),
        143 => schedcalls::sys_sched_getparam(a1, a2),
        144 => schedcalls::sys_sched_setscheduler(a1, a2, a3),
        145 => schedcalls::sys_sched_getscheduler(a1),
        146 => schedcalls::sys_sched_get_priority_max(a1),
        147 => schedcalls::sys_sched_get_priority_min(a1),
        148 => schedcalls::sys_sched_rr_get_interval(a1, a2),
        203 => schedcalls::sys_sched_setaffinity(a1, a2, a3),
        157 => procattr::sys_prctl(a1, a2, a3),
        160 => resources::sys_setrlimit(a1, a2),
        // reboot: only `init` stops the machine (docs/shutdown.md).
        169 => err(EPERM),
        213 => epoll::sys_epoll_create(a1),
        240 => mqueue::sys_mq_open(a1, a2, a3, a4), // mq_open(name, oflag, mode, attr)
        253 => inotify::sys_inotify_init(),
        254 => inotify::sys_inotify_add_watch(a1, a2, a3), // inotify_add_watch(fd, path, mask)
        255 => inotify::sys_inotify_rm_watch(a1, a2),      // inotify_rm_watch(fd, wd)
        294 => inotify::sys_inotify_init1(a1),             // inotify_init1(flags)
        241 => mqueue::sys_mq_unlink(a1),
        242 => mqueue::sys_mq_timedsend(a1, a2, a3, a4, a5), // (fd, data, len, priority, until)
        243 => mqueue::sys_mq_timedreceive(a1, a2, a3, a4, a5), // (fd, data, len, priority, until)
        244 => mqueue::sys_mq_notify(a1, a2),                // mq_notify(fd, sevp)
        245 => mqueue::sys_mq_getsetattr(a1, a2, a3),        // mq_getsetattr(fd, new, old)
        247 => wait::sys_waitid(a1, a2, a3, a4, a5),
        265 => links::sys_linkat(a1, a2, a3, a4, a5),
        266 => links::sys_symlink(a1, a2, a3), // symlinkat(target, dirfd, path)
        267 => links::sys_readlinkat(a1, a2, a3, a4),
        269 => pathops::sys_faccessat(a1, a2, a3),
        439 => pathops::sys_faccessat2(a1, a2, a3, a4),
        270 => select::sys_pselect6(a1, [a2, a3, a4], a5, a6),
        271 => select::sys_ppoll(a1, a2, a3, a4, a5),
        273 => robust::sys_set_robust_list(a1, a2),
        274 => robust::sys_get_robust_list(a1, a2, a3),
        281 => epoll::sys_epoll_pwait(a1, a2, a3, a4, (a5, a6)),
        284 => epoll::sys_eventfd2(a1, 0), // eventfd(initval)
        292 => fd::sys_dup3(a1, a2, a3),
        302 => resources::sys_prlimit64(a1, a2, a3, a4),
        309 => extra::sys_getcpu(a1, a2),
        314 => schedattr::sys_sched_setattr(a1, a2, a3),
        315 => schedattr::sys_sched_getattr(a1, a2, a3, a4),
        316 => pathops::sys_renameat2(a1, a2, a3, a4, a5),
        326 => filecopy::sys_copy_file_range(a1, a2, a3, a4, a5, a6),
        _ => return None,
    })
}

/// Whether an interrupted `nr` is re-issued after an `SA_RESTART` handler:
/// the transfers, waits and lock calls Linux restarts. The sleeps and the
/// readiness waits (`poll`, `select`, `epoll_wait`, `nanosleep`,
/// `sigsuspend`) are never restarted with a handler; they return `EINTR`.
pub(crate) fn restartable(nr: u64) -> bool {
    matches!(
        nr,
        0..=2 | 16..=20 | 42..=47 | 61 | 72 | 73 | 85 | 202 | 242 | 243 | 247 | 257 | 288 | 295 | 296 | 327 | 328
    )
}

/// The `flags` of a call that writes to a pipe or socket and so may raise
/// `SIGPIPE`: none for `write`, `writev` and `sendfile`, the argument for
/// `sendto` and `sendmsg`. `None` for every other call.
pub(crate) fn send_flags(nr: u64, args: [u64; 6]) -> Option<u64> {
    match nr {
        1 | 20 | 40 => Some(0),
        44 => Some(args[3]),
        46 => Some(args[2]),
        _ => None,
    }
}

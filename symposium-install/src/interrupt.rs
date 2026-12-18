//! What Ctrl-C or SIGTERM does while a git source is being refreshed.
//!
//! An automatic refresh runs git in a session of its own, where neither the
//! terminal's Ctrl-C nor Symposium's death reaches it, and every refresh
//! replaces a cache entry with two renames. While an [`Interruptible`] guard lives, SIGINT and SIGTERM
//! wait for any [`Critical`] section to end, then kill every command
//! [`crate::process_tree::output`] is running and terminate Symposium the way
//! the signal would have. Outside Unix the guards do nothing.

pub(crate) use imp::{Critical, Interruptible, Tracked};

#[cfg(unix)]
mod imp {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering::SeqCst};

    const SIGNALS: [libc::c_int; 2] = [libc::SIGINT, libc::SIGTERM];

    static CHILDREN: [AtomicI32; 32] = [const { AtomicI32::new(0) }; 32];
    // The critical sections in progress, and whether a signal came: one word,
    // so a section starting and a signal arriving are ordered one way or the
    // other, and exactly one of them terminates.
    static STATE: AtomicUsize = AtomicUsize::new(0);
    const SIGNALED: usize = 1 << (usize::BITS - 1);
    static SIGNAL: AtomicI32 = AtomicI32::new(0);
    static INSTALLED: Mutex<Installed> = Mutex::new(Installed {
        guards: 0,
        replaced: Vec::new(),
    });

    struct Installed {
        guards: usize,
        replaced: Vec<(libc::c_int, libc::sigaction)>,
    }

    /// While one lives, SIGINT and SIGTERM stop the tracked commands before
    /// Symposium terminates.
    pub(crate) struct Interruptible(());

    impl Interruptible {
        pub(crate) fn start() -> Self {
            let mut installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner());
            if installed.guards == 0 {
                installed.replaced = SIGNALS.into_iter().filter_map(install).collect();
            }
            installed.guards += 1;
            Self(())
        }
    }

    impl Drop for Interruptible {
        fn drop(&mut self) {
            let mut installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner());
            installed.guards -= 1;
            if installed.guards == 0 {
                for (signal, previous) in installed.replaced.drain(..) {
                    unsafe { libc::sigaction(signal, &previous, std::ptr::null_mut()) };
                }
            }
        }
    }

    // A signal whose disposition is not the default belongs to someone else:
    // an ignored SIGINT, as in a background job, stays ignored.
    fn install(signal: libc::c_int) -> Option<(libc::c_int, libc::sigaction)> {
        unsafe {
            let mut previous: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &mut previous);
            if previous.sa_sigaction != libc::SIG_DFL {
                return None;
            }
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = interrupted as extern "C" fn(libc::c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            (libc::sigaction(signal, &action, &mut previous) == 0).then_some((signal, previous))
        }
    }

    extern "C" fn interrupted(signal: libc::c_int) {
        SIGNAL.store(signal, SeqCst);
        if STATE.fetch_or(SIGNALED, SeqCst) & !SIGNALED == 0 {
            terminate(signal);
        }
    }

    fn terminate(signal: libc::c_int) {
        for child in &CHILDREN {
            let pid = child.load(SeqCst);
            if pid > 0 {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        unsafe {
            let mut default: libc::sigaction = std::mem::zeroed();
            default.sa_sigaction = libc::SIG_DFL;
            libc::sigaction(signal, &default, std::ptr::null_mut());
            libc::raise(signal);
        }
    }

    /// A step SIGINT and SIGTERM wait for, so they never land between two
    /// renames that must both happen, or between starting a command and
    /// tracking it.
    pub(crate) struct Critical(Interruptible);

    impl Critical {
        pub(crate) fn start() -> Self {
            let guard = Interruptible::start();
            if STATE.fetch_add(1, SeqCst) & SIGNALED != 0 {
                terminate(SIGNAL.load(SeqCst));
            }
            Self(guard)
        }
    }

    impl Drop for Critical {
        fn drop(&mut self) {
            if STATE.fetch_sub(1, SeqCst) == SIGNALED | 1 {
                terminate(SIGNAL.load(SeqCst));
            }
        }
    }

    /// A running command SIGINT and SIGTERM kill, with its process group.
    pub(crate) struct Tracked(Option<&'static AtomicI32>);

    impl Tracked {
        pub(crate) fn start(pid: u32) -> Self {
            let pid = pid as i32;
            Self(
                CHILDREN
                    .iter()
                    .find(|slot| slot.compare_exchange(0, pid, SeqCst, SeqCst).is_ok()),
            )
        }
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            if let Some(slot) = self.0 {
                slot.store(0, SeqCst);
            }
        }
    }
}

#[cfg(not(unix))]
mod imp {
    pub(crate) struct Interruptible;

    impl Interruptible {
        pub(crate) fn start() -> Self {
            Self
        }
    }

    pub(crate) struct Critical;

    impl Critical {
        pub(crate) fn start() -> Self {
            Self
        }
    }

    pub(crate) struct Tracked;

    impl Tracked {
        pub(crate) fn start(_pid: u32) -> Self {
            Self
        }
    }
}

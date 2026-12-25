//! Quitting: give the keyboard its own lighting back without blocking the UI thread, then
//! exit. A child module of `state`, so it works on the app's private state directly.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use tauri::Manager;

use super::App;
use crate::lighting::{self, Command};

/// How long quitting waits for the lighting worker: its own overall bound plus a margin.
const RESTORE_TIMEOUT: Duration = lighting::END_BUDGET.saturating_add(Duration::from_millis(500));

/// Whether this quit request starts quitting (`true`) or one is already under way (`false`).
fn begin_quit(quitting: &AtomicBool) -> bool {
    !quitting.swap(true, Ordering::SeqCst)
}

impl App {
    /// Ends any test, gives the keyboard its own lighting back, then exits. Returns at once:
    /// the window is hidden and the waiting happens on a worker thread, so the UI thread never
    /// blocks.
    ///
    /// Further requests while that runs do nothing: a window close followed by SIGTERM, or an
    /// exit combo plus the compositor's Alt+F4, must not cut the restore short. The restore is
    /// bounded anyway; the one way to skip it is a second signal at least a second later (see
    /// `main.rs`), which exits the process directly.
    pub fn quit(&self) {
        if !begin_quit(&self.quitting) {
            tracing::info!("quit requested again: already restoring, ignored");
            return;
        }
        if let Some(window) = self.handle.get_webview_window("main")
            && let Err(e) = window.hide()
        {
            tracing::debug!("hiding the window on quit failed: {e}");
        }
        let me = self.me.upgrade();
        let spawned = me.map(|me| {
            std::thread::Builder::new()
                .name("quit".into())
                .spawn(move || me.finish_quit())
        });
        if !matches!(spawned, Some(Ok(_))) {
            tracing::warn!("no quit thread; restoring on this thread");
            self.finish_quit();
        }
    }

    /// The blocking part of [`Self::quit`].
    fn finish_quit(&self) {
        let (tx, rx) = mpsc::channel();
        // Release first: ending a test must not re-arm the lock while exiting.
        {
            let mut inner = self.lock();
            inner.locked = false;
            if let Some(hook) = &inner.hook {
                hook.disarm();
            }
        }
        self.end_test();
        let restore = self.lock().settings.lighting.restore_on_exit;
        self.send(Command::End {
            restore,
            done: Some(tx),
        });
        // No reply within the timeout (or no test running) still exits.
        let _ = rx.recv_timeout(RESTORE_TIMEOUT);
        self.handle.exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_quit_request_starts_quitting() {
        let quitting = AtomicBool::new(false);
        assert!(begin_quit(&quitting), "the first request quits");
        assert!(!begin_quit(&quitting), "window close, then SIGTERM: no-op");
        assert!(!begin_quit(&quitting), "and again");
    }
}

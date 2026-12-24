//! Placeholder backend for platforms without a system-wide hook yet (macOS, BSDs).

use crate::InputError;

pub(crate) const NAME: &str = "unsupported";

pub(crate) struct Hook;

impl Hook {
    pub(crate) fn start() -> Result<Self, InputError> {
        Err(InputError::Unsupported)
    }

    #[expect(clippy::unused_self, reason = "same signature as the real backends")]
    pub(crate) fn blocking_changed(&self) {}

    #[expect(clippy::unused_self, reason = "same signature as the real backends")]
    pub(crate) fn reinstall(&self) {}

    #[expect(clippy::unused_self, reason = "same signature as the real backends")]
    pub(crate) fn notifier(&self) -> Box<dyn Fn() + Send> {
        Box::new(|| {})
    }

    #[expect(clippy::unused_self, reason = "same signature as the real backends")]
    pub(crate) fn stop(&mut self) {}
}

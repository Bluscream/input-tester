//! Placeholder backend for platforms without a system-wide hook yet (Linux, macOS).

use crate::InputError;

pub(crate) const NAME: &str = "unsupported";

pub(crate) struct Hook;

impl Hook {
    pub(crate) fn start() -> Result<Self, InputError> {
        Err(InputError::Unsupported)
    }

    #[expect(clippy::unused_self, reason = "same signature as the real backends")]
    pub(crate) fn stop(&mut self) {}
}

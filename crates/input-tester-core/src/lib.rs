//! Platform-independent logic for Input Tester.
//!
//! Keys are identified by their W3C `KeyboardEvent.code` name ([`KeyCode`]), which names a
//! physical position independent of the active keyboard layout. Every OS backend translates
//! its native codes into a [`KeyCode`] via [`keys`].

pub mod color;
pub mod combo;
pub mod device;
pub mod keys;
pub mod layout;
pub mod minesweeper;
pub mod session;
pub mod settings;

pub use color::Rgb;
pub use keys::{KeyCode, KeyDef};
pub use layout::{Layout, LayoutKey, LedMapping};
pub use session::Session;
pub use settings::Settings;

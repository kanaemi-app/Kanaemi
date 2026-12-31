//! What every platform's input method does alike: opening the dictionaries
//! and the ranking model, reading the settings and reading them again when
//! they change, writing the log, and keeping each field's state on the
//! profile every field shares. A platform's input method keeps only what
//! talks to its own input method framework.

#[cfg(test)]
mod captured;
mod control;
mod dictionaries;
mod erase;
mod field;
mod functions;
mod hint;
mod logging;
mod masked;
mod profile;
mod settings;
mod shared;

pub use control::*;
pub use erase::*;
pub use field::*;
pub use hint::*;
pub use logging::*;
pub use masked::*;
pub use profile::*;
// A sandboxed profile takes one, so a platform needs no other crate to make it.
pub use kanaemi_engine::LineSink;
// How far back a conversion looks, so a platform reads no more of the text
// before the caret than that.
pub use kanaemi_engine::CONTEXT_CHARS;

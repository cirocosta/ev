//! ev-protocol integration tests, one module per topic in one binary:
//! each test binary links the whole crate, so one per file costs link
//! time and disk.

mod admission;
mod assistants;
mod companion;
mod delegation;
mod directory;
mod file;
mod fork_provenance;
mod goals;
mod mail;
mod message_decode;
mod mode_transitions;
mod model_invariants;
mod planning;
mod prompt;
mod question;
mod session_labels;
mod setup;
mod shells;
mod streamed;
mod touched;
mod transcript;

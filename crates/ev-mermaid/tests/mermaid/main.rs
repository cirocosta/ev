//! ev-mermaid integration tests, one module per topic in one binary: each
//! test binary links the whole crate, so one per file costs link time and
//! disk. Fixtures stay in tests/edson, tests/examples and tests/pele.

mod common;

mod cli;
mod edson;
mod eventmodeling;
mod gallery;
mod gantt;
mod pele;
mod pele_class;
mod pele_er;
mod pele_state;
mod svg;
mod swimlane;

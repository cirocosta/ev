//! optional macOS telemetry has no measurement on other platforms.
// methods match the supported platform interface.
#![allow(clippy::unused_self)]

pub(super) mod gpu {
    pub struct Gpu;

    impl Gpu {
        pub fn new() -> Self {
            Self
        }

        pub fn busy_ns(&mut self) -> Option<u64> {
            None
        }
    }
}

pub(super) mod signpost {
    use std::ffi::CStr;

    pub struct Signposts;

    impl Signposts {
        pub fn new() -> Option<Self> {
            None
        }

        pub fn begin(&mut self, _: &'static CStr) -> u64 {
            0
        }

        pub fn end(&self, _: &'static CStr, _: u64) {}
    }
}

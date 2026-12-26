#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OutputEncoding {
    #[default]
    Utf8,
    Lossy,
}
fn main() {
    use std::mem::{size_of, align_of};
    println!("bool size={} align={} encoding size={} align={}", size_of::<bool>(), align_of::<bool>(), size_of::<OutputEncoding>(), align_of::<OutputEncoding>());
    assert_eq!(size_of::<bool>(), size_of::<OutputEncoding>());
    assert_eq!(align_of::<bool>(), align_of::<OutputEncoding>());
}

mod derive_into_element;
mod derive_refineable;
mod test;

use proc_macro::TokenStream;

/// #[derive(IntoElement)] is used to create a Component out of anything that implements
/// the `RenderOnce` trait.
#[proc_macro_derive(IntoElement)]
pub fn derive_into_element(input: TokenStream) -> TokenStream {
    derive_into_element::derive_into_element(input)
}

/// `#[derive(Refineable)]` generates a companion refinement type and implements
/// `Refineable` for a struct. For `Style` it creates `StyleRefinement`, where:
///
/// - Fields marked `#[refineable]` become their refinement type (`Bar` becomes `BarRefinement`)
/// - `Option<T>` fields stay `Option<T>`
/// - Other fields become `Option<T>`
///
/// On the struct, `#[refineable(Debug)]` implements `Debug` for the refinement type and
/// `#[refineable(OtherTrait)]` derives another trait on it.
#[proc_macro_derive(Refineable, attributes(refineable))]
pub fn derive_refineable(input: TokenStream) -> TokenStream {
    derive_refineable::derive_refineable(input)
}

/// `#[ev_gui::test]` can be used to annotate test functions that run with ev-gui support.
///
/// It supports both synchronous and asynchronous tests, and can provide you with
/// as many `TestAppContext` instances as you need.
/// The output contains a `#[test]` annotation so this can be used with any existing
/// test harness (`cargo test` or `cargo-nextest`).
///
/// # Environment Variables
///
/// - `SEED`: the seed of the first run, 0 by default
/// - `ITERATIONS`: how many seeds to run from there, 1 by default
#[proc_macro_attribute]
pub fn test(args: TokenStream, function: TokenStream) -> TokenStream {
    test::test(args, function)
}

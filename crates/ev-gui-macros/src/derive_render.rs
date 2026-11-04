use proc_macro::TokenStream;
use quote::quote;
use syn::{DeriveInput, parse_macro_input};

pub fn derive_render(input: TokenStream) -> TokenStream {
    let ast = parse_macro_input!(input as DeriveInput);
    let type_name = &ast.ident;
    let (impl_generics, type_generics, where_clause) = ast.generics.split_for_impl();

    let r#gen = quote! {
        impl #impl_generics ev_gui::Render for #type_name #type_generics
        #where_clause
        {
            fn render(&mut self, _window: &mut ev_gui::Window, _cx: &mut ev_gui::Context<Self>) -> impl ev_gui::Element {
                ev_gui::Empty
            }
        }
    };

    r#gen.into()
}

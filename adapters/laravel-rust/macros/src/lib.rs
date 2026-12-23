//! The `#[report]` attribute of `astrolab-laravel`, which re-exports it.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use proc_macro::TokenStream;
use quote::quote;
use syn::{Fields, ItemStruct, LitStr, parse_macro_input};

/// Names a report: `#[report("daily-revenue")]` on a unit struct that implements `Report`.
///
/// It implements `ReportName`. With the `auto-discover` feature it also registers the report, so
/// the provider finds it without a list. The name is checked when the application boots.
#[proc_macro_attribute]
pub fn report(name: TokenStream, item: TokenStream) -> TokenStream {
    let name = parse_macro_input!(name as LitStr);
    let item = parse_macro_input!(item as ItemStruct);
    if !matches!(item.fields, Fields::Unit) || !item.generics.params.is_empty() {
        return syn::Error::new_spanned(&item.ident, "#[report] goes on a unit struct")
            .to_compile_error()
            .into();
    }
    let ident = &item.ident;
    quote! {
        #item

        impl ::astrolab_laravel::ReportName for #ident {
            fn name(&self) -> &'static str {
                #name
            }
        }

        ::astrolab_laravel::__discover_report!(#ident);
    }
    .into()
}

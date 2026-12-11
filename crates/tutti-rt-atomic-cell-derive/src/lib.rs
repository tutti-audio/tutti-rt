//! `#[derive(AtomicWord)]` for `tutti-rt-atomic-cell`, which re-exports it.
//!
//! The code it writes names `::tutti_rt_atomic_cell` and `::core` only.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Data, DeriveInput, Fields, spanned::Spanned};

/// Implements `tutti_rt_atomic_cell::AtomicWord` for a fieldless enum.
///
/// The word is the variant's discriminant, so explicit discriminants are kept and a word
/// that is no variant's discriminant decodes to `None`. The enum must be `Copy`. The
/// variant list is read from the enum, so it is written once.
///
/// A struct, a union, a generic enum, an empty enum and a variant with fields are
/// compile errors that name the type and the reason.
#[proc_macro_derive(AtomicWord)]
pub fn derive_atomic_word(input: TokenStream) -> TokenStream {
    expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand(input: TokenStream2) -> syn::Result<TokenStream2> {
    let input: DeriveInput = syn::parse2(input)?;
    let ty = &input.ident;
    let names: Vec<&syn::Ident> = fieldless_variants(&input, "AtomicWord", "word")?
        .into_iter()
        .map(|v| &v.ident)
        .collect();
    Ok(quote! {
        impl ::tutti_rt_atomic_cell::AtomicWord for #ty {
            fn to_word(self) -> u64 {
                match self {
                    #(#ty::#names => #ty::#names as u64,)*
                }
            }

            fn from_word(word: u64) -> ::core::option::Option<Self> {
                #(
                    if word == #ty::#names as u64 {
                        return ::core::option::Option::Some(#ty::#names);
                    }
                )*
                ::core::option::Option::None
            }
        }
    })
}

/// The variants of a fieldless, non-generic, non-empty enum, in declaration order; else an
/// error naming the type, `derive` and what `noun` the derive writes for it.
fn fieldless_variants<'a>(
    input: &'a DeriveInput,
    derive: &str,
    noun: &str,
) -> syn::Result<Vec<&'a syn::Variant>> {
    let ty = &input.ident;
    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new(
            ty.span(),
            format!("`{ty}` cannot derive {derive}: only a fieldless enum has a {noun}"),
        ));
    };
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new(
            input.generics.span(),
            format!("`{ty}` cannot derive {derive}: a generic enum has no one {noun} encoding"),
        ));
    }
    if data.variants.is_empty() {
        return Err(syn::Error::new(
            ty.span(),
            format!("`{ty}` cannot derive {derive}: an enum with no variant has no {noun}"),
        ));
    }
    if let Some(variant) = data
        .variants
        .iter()
        .find(|v| !matches!(v.fields, Fields::Unit))
    {
        let name = &variant.ident;
        return Err(syn::Error::new(
            variant.span(),
            format!("`{ty}` cannot derive {derive}: variant `{name}` has fields"),
        ));
    }
    Ok(data.variants.iter().collect())
}

#[cfg(test)]
mod tests;

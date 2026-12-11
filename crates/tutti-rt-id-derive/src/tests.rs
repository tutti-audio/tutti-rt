use quote::quote;

use crate::id;

fn id_refusal(input: proc_macro2::TokenStream) -> String {
    id::expand(input).expect_err("refused").to_string()
}

/// An opaque id's constructors are crate-private; `named` gives them the struct's visibility.
#[test]
fn an_id_is_opaque_unless_named() {
    let opaque = id::expand(quote!(
        pub struct T(NonZeroU64);
    ))
    .expect("expands")
    .to_string();
    let named = id::expand(quote!(
        #[id(named)]
        pub struct T(NonZeroU64);
    ))
    .expect("expands")
    .to_string();
    assert_eq!(opaque.matches("pub (crate) fn mint").count(), 1, "{opaque}");
    assert_eq!(opaque.matches("pub (crate) const fn of").count(), 1);
    assert_eq!(named.matches("pub (crate)").count(), 0, "{named}");
    assert!(named.contains("pub fn mint") && named.contains("pub const fn get"));
}

/// Each shape that is not a one-field `NonZeroU64` tuple struct is refused, naming the type.
#[test]
fn an_id_derive_refuses_what_it_cannot_write_naming_the_type() {
    let cases = [
        (
            quote!(
                enum T {
                    A,
                }
            ),
            "only a struct",
        ),
        (quote!(union T { a: u8 }), "only a struct"),
        (
            quote!(
                struct T {
                    a: NonZeroU64,
                }
            ),
            "tuple struct",
        ),
        (
            quote!(
                struct T;
            ),
            "tuple struct",
        ),
        (
            quote!(
                struct T(NonZeroU64, NonZeroU64);
            ),
            "tuple struct",
        ),
        (
            quote!(
                struct T<A>(NonZeroU64, A);
            ),
            "generic",
        ),
        (
            quote!(
                struct T(u64);
            ),
            "NonZeroU64",
        ),
        (
            quote!(
                #[id(open)]
                struct T(NonZeroU64);
            ),
            "only argument is `named`",
        ),
    ];
    for (input, reason) in cases {
        let msg = id_refusal(input);
        assert!(
            msg.contains(reason) && msg.contains("`T`"),
            "{reason}: {msg}"
        );
    }
}

use quote::quote;
use syn::{ItemImpl, parse_quote};

mod util;

#[test]
fn basic_service() {
    let item: ItemImpl = parse_quote! {
        #[ffi]
        impl Service {
            fn new() -> ffi::Result<Self, Error> { }
        }
    };

    insta::assert_snapshot!(expand_ffi!(item));
}

#[test]
fn consuming_service_method_is_explicit_and_strips_method_annotation() {
    let item: ItemImpl = parse_quote! {
        #[ffi]
        impl Service {
            #[ffi(consume = "owner")]
            fn from_owner(owner: &mut Other) -> ffi::Result<Self, Error> { todo!() }
        }
    };
    let output = expand_ffi!(item);
    assert!(output.contains("#[::interoptopus::ffi(consume = \"owner\")]"), "{output}");
    assert!(!output.contains("#[ffi(consume"), "{output}");
}

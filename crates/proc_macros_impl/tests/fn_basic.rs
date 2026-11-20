use quote::quote;
use syn::{ItemFn, parse_quote};

mod util;

#[test]
fn basic_expansion() {
    let item: ItemFn = parse_quote! {
        #[ffi]
        fn foo() {}
    };

    insta::assert_snapshot!(expand_ffi!(item));
}

#[test]
fn consuming_service_parameter_is_explicit_in_metadata() {
    let item: ItemFn = parse_quote! {
        #[ffi(consume = "owner")]
        fn transfer(owner: &mut Service) {}
    };
    let output = expand_ffi!(item);
    assert!(output.contains(".consuming()") || output.contains(".consuming ()"), "{output}");
}

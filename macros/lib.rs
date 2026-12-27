use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::quote;
use syn::parse::Nothing;
use syn::parse_macro_input;
use syn::parse_quote;
use syn::GenericParam;
use syn::Generics;
use syn::Ident;
use syn::ItemTrait;
use syn::TypeParam;

/// Automatically implements a trait for any type that implements all of its
/// supertraits.
///
/// ```compile_fail
/// #[sys_traits_macros::auto_impl(unexpected)]
/// pub trait BadArgs: Clone {}
/// ```
///
/// ```compile_fail
/// #[sys_traits_macros::auto_impl]
/// pub unsafe trait UnsafeTrait: Clone {}
/// ```
#[proc_macro_attribute]
pub fn auto_impl(attr: TokenStream, item: TokenStream) -> TokenStream {
  parse_macro_input!(attr as Nothing);
  let input = parse_macro_input!(item as ItemTrait);

  if let Some(unsafety) = input.unsafety {
    return syn::Error::new(
      unsafety.span,
      "auto_impl cannot be applied to an unsafe trait",
    )
    .to_compile_error()
    .into();
  }

  let trait_ident = &input.ident;
  let supertraits = &input.supertraits;
  let impl_type_ident = pick_impl_type_ident(&input.generics);

  let (_, ty_generics, _) = input.generics.split_for_impl();
  let mut impl_generics_source = input.generics.clone();
  impl_generics_source
    .params
    .push(GenericParam::Type(TypeParam::from(impl_type_ident.clone())));
  if !supertraits.is_empty() {
    impl_generics_source
      .make_where_clause()
      .predicates
      .push(parse_quote!(#impl_type_ident: #supertraits));
  }
  let (impl_generics, _, where_clause) = impl_generics_source.split_for_impl();

  let cfg_attrs = input
    .attrs
    .iter()
    .filter(|attr| attr.path().is_ident("cfg"));
  let allow_deprecated = input
    .attrs
    .iter()
    .any(|attr| attr.path().is_ident("deprecated"))
    .then(|| quote!(#[allow(deprecated)]));

  let expanded = quote! {
    #input

    #(#cfg_attrs)*
    #allow_deprecated
    #[automatically_derived]
    impl #impl_generics #trait_ident #ty_generics for #impl_type_ident #where_clause {}
  };

  TokenStream::from(expanded)
}

fn pick_impl_type_ident(generics: &Generics) -> Ident {
  let is_taken = |candidate: &str| {
    generics.params.iter().any(|param| match param {
      GenericParam::Type(tp) => tp.ident == candidate,
      GenericParam::Const(cp) => cp.ident == candidate,
      GenericParam::Lifetime(_) => false,
    })
  };

  if !is_taken("T") {
    return Ident::new("T", Span::call_site());
  }

  let mut suffix = 0usize;
  loop {
    let candidate = if suffix == 0 {
      "__SysTraitsAutoImplT".to_string()
    } else {
      format!("__SysTraitsAutoImplT{suffix}")
    };
    if !is_taken(&candidate) {
      return Ident::new(&candidate, Span::call_site());
    }
    suffix += 1;
  }
}

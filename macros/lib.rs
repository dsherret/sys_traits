use std::collections::HashSet;

use proc_macro::TokenStream;
use proc_macro2::Span;
use proc_macro2::TokenStream as TokenStream2;
use proc_macro2::TokenTree;
use quote::ToTokens;
use quote::quote;
use syn::GenericParam;
use syn::Ident;
use syn::ItemTrait;
use syn::Meta;
use syn::Token;
use syn::TypeParam;
use syn::parse::Nothing;
use syn::parse_quote;
use syn::punctuated::Punctuated;

/// Automatically implements a trait for any type that implements all of its
/// supertraits.
///
/// ```ignore
/// #[sys_traits::auto_impl]
/// pub trait MySys: sys_traits::FsRead + sys_traits::SystemRandom {}
/// ```
#[proc_macro_attribute]
pub fn auto_impl(attr: TokenStream, item: TokenStream) -> TokenStream {
  match expand(attr.into(), item.into()) {
    Ok(tokens) => tokens.into(),
    Err(err) => err.to_compile_error().into(),
  }
}

fn expand(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
  syn::parse2::<Nothing>(attr)?;
  let input = syn::parse2::<ItemTrait>(item)?;

  if let Some(unsafety) = input.unsafety {
    return Err(syn::Error::new(
      unsafety.span,
      "auto_impl cannot be applied to an unsafe trait",
    ));
  }

  let trait_ident = &input.ident;
  let supertraits = &input.supertraits;
  let impl_type_ident = pick_impl_type_ident(&input);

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

  let impl_attrs: Vec<_> = input
    .attrs
    .iter()
    .filter_map(|attr| map_impl_meta(&attr.meta))
    .map(|meta| quote!(#[#meta]))
    .collect();

  Ok(quote! {
    #input

    #(#impl_attrs)*
    #[automatically_derived]
    impl #impl_generics #trait_ident #ty_generics for #impl_type_ident
      #where_clause
    {}
  })
}

fn map_impl_meta(meta: &Meta) -> Option<TokenStream2> {
  if meta.path().is_ident("cfg") || meta.path().is_ident("allow") {
    return Some(quote!(#meta));
  }
  if meta.path().is_ident("deprecated") {
    return Some(quote!(allow(deprecated)));
  }
  if meta.path().is_ident("cfg_attr") {
    if let Meta::List(list) = meta {
      let parsed =
        list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated);
      if let Ok(items) = parsed {
        let mut iter = items.iter();
        let predicate = iter.next()?;
        let mapped: Vec<_> = iter.filter_map(map_impl_meta).collect();
        if !mapped.is_empty() {
          return Some(quote!(cfg_attr(#predicate, #(#mapped),*)));
        }
      }
    }
  }
  None
}

fn pick_impl_type_ident(input: &ItemTrait) -> Ident {
  let mut used = HashSet::new();
  collect_idents(input.ident.to_token_stream(), &mut used);
  collect_idents(input.generics.to_token_stream(), &mut used);
  collect_idents(input.supertraits.to_token_stream(), &mut used);

  if !used.contains("T") {
    return Ident::new("T", Span::call_site());
  }

  let mut suffix = 0usize;
  loop {
    let candidate = if suffix == 0 {
      "__SysTraitsAutoImplT".to_string()
    } else {
      format!("__SysTraitsAutoImplT{suffix}")
    };
    if !used.contains(&candidate) {
      return Ident::new(&candidate, Span::call_site());
    }
    suffix += 1;
  }
}

fn collect_idents(tokens: TokenStream2, out: &mut HashSet<String>) {
  for tt in tokens {
    match tt {
      TokenTree::Ident(ident) => {
        let name = ident.to_string();
        let normalized = name.strip_prefix("r#").unwrap_or(&name);
        out.insert(normalized.to_string());
      }
      TokenTree::Group(group) => collect_idents(group.stream(), out),
      TokenTree::Punct(_) | TokenTree::Literal(_) => {}
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn rejects_unexpected_attribute_args() {
    let err = expand(
      quote!(unexpected),
      quote!(
        pub trait Foo: Clone {}
      ),
    )
    .unwrap_err();
    assert!(err.to_string().contains("unexpected token"), "{err}");
  }

  #[test]
  fn rejects_unsafe_trait() {
    let err = expand(
      quote!(),
      quote!(
        pub unsafe trait Foo: Clone {}
      ),
    )
    .unwrap_err();
    assert!(
      err
        .to_string()
        .contains("auto_impl cannot be applied to an unsafe trait"),
      "{err}"
    );
  }

  #[test]
  fn avoids_t_collision_with_trait_and_bounds() {
    let output = expand(
      quote!(),
      quote!(
        pub trait T: Clone {}
      ),
    )
    .unwrap();
    let text = output.to_string();
    assert!(
      text.contains("impl < __SysTraitsAutoImplT > T for __SysTraitsAutoImplT"),
      "{text}"
    );
  }
}

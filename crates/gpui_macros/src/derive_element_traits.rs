use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Data, DeriveInput, Member, Meta, parse_macro_input};

pub(crate) enum ElementTrait {
    Styled,
    ParentElement,
    InteractiveElement,
    StatefulInteractiveElement,
}

pub(crate) fn derive(input: TokenStream, element_trait: ElementTrait) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(&input, element_trait)
        .unwrap_or_else(|error| error.into_compile_error())
        .into()
}

fn expand(input: &DeriveInput, element_trait: ElementTrait) -> syn::Result<TokenStream2> {
    let (trait_path, body) = match element_trait {
        ElementTrait::Styled => {
            let member = marked_member(input, "style")?;
            (
                quote!(::hgpui::Styled),
                quote! {
                    fn style(&mut self) -> &mut ::hgpui::StyleRefinement {
                        &mut self.#member
                    }
                },
            )
        }
        ElementTrait::ParentElement => {
            let member = marked_member(input, "children")?;
            (
                quote!(::hgpui::ParentElement),
                quote! {
                    fn extend(&mut self, elements: impl ::core::iter::IntoIterator<Item = ::hgpui::AnyElement>) {
                        self.#member.extend(elements);
                    }
                },
            )
        }
        ElementTrait::InteractiveElement => {
            let member = marked_member(input, "interactivity")?;
            (
                quote!(::hgpui::InteractiveElement),
                quote! {
                    fn interactivity(&mut self) -> &mut ::hgpui::Interactivity {
                        &mut self.#member
                    }
                },
            )
        }
        ElementTrait::StatefulInteractiveElement => {
            (quote!(::hgpui::StatefulInteractiveElement), quote!())
        }
    };

    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics #trait_path for #name #type_generics #where_clause {
            #body
        }
    })
}

fn marked_member(input: &DeriveInput, marker: &str) -> syn::Result<Member> {
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "element trait derives with field markers require a struct",
        ));
    };

    let mut marked = None;
    for (member, field) in data.fields.members().zip(data.fields.iter()) {
        for attr in field
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident(marker))
        {
            if !matches!(attr.meta, Meta::Path(_)) {
                return Err(syn::Error::new_spanned(
                    attr,
                    format!("expected #[{marker}]"),
                ));
            }
            if marked.is_some() {
                return Err(syn::Error::new_spanned(
                    attr,
                    format!("only one #[{marker}] field is allowed"),
                ));
            }
            marked = Some(member.clone());
        }
    }

    marked.ok_or_else(|| {
        syn::Error::new_spanned(&input.ident, format!("derive requires a #[{marker}] field"))
    })
}

#[cfg(test)]
mod tests {
    use super::{ElementTrait, expand};
    use syn::parse_quote;

    #[test]
    fn reports_missing_member() {
        let cases = [
            (ElementTrait::Styled, "style"),
            (ElementTrait::ParentElement, "children"),
            (ElementTrait::InteractiveElement, "interactivity"),
        ];
        for (element_trait, marker) in cases {
            let input = parse_quote!(
                struct MissingMarker(());
            );
            let error = expand(&input, element_trait).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("derive requires a #[{marker}] field")
            );
        }
    }

    #[test]
    fn reports_ambiguous_members() {
        let input = parse_quote! {
            struct Ambiguous {
                #[children]
                primary: Vec<AnyElement>,
                #[children]
                secondary: Vec<AnyElement>,
            }
        };
        let error = expand(&input, ElementTrait::ParentElement).unwrap_err();
        assert_eq!(error.to_string(), "only one #[children] field is allowed");
    }

    #[test]
    fn rejects_malformed_marker_and_non_struct_input() {
        let input = parse_quote!(
            struct Malformed(#[style(unexpected)] StyleRefinement);
        );
        let error = expand(&input, ElementTrait::Styled).unwrap_err();
        assert_eq!(error.to_string(), "expected #[style]");

        let input = parse_quote! { enum NotAStruct { A } };
        let error = expand(&input, ElementTrait::InteractiveElement).unwrap_err();
        assert_eq!(
            error.to_string(),
            "element trait derives with field markers require a struct"
        );
    }
}

//! `#[derive(Keys)]` for a settings group, or a table inside one, and
//! `#[derive(Choices)]` for a choice among words. Each key is named as
//! serde names it, described by the first paragraph of its doc comment,
//! and limited by `#[key(...)]`:
//!
//! - `#[key(range = Self::SPEED)]`: a number within a range;
//! - `#[key(items = Self::MOST_DOCK_APPS)]`: a list of at most so many;
//! - `#[key(one_of = Self::HOME_GRIDS)]`: text among these.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::{
    Attribute, Data, DeriveInput, Expr, Fields, LitStr, Meta, parse_macro_input, spanned::Spanned,
};

#[proc_macro_derive(Keys, attributes(key))]
pub fn derive_keys(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    keys(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[proc_macro_derive(Choices)]
pub fn derive_choices(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    choices(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn keys(input: &DeriveInput) -> syn::Result<Tokens> {
    let root = root();
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(
            input.span(),
            "Keys is derived for a struct",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new(input.span(), "Keys needs named fields"));
    };
    let renamed = serde_value(&input.attrs, "rename_all")?;
    let mut keys = Vec::new();
    for field in &fields.named {
        if serde_flag(&field.attrs, "skip")? {
            continue;
        }
        let ident = field.ident.as_ref().expect("a named field");
        let name = match serde_value(&field.attrs, "rename")? {
            Some(name) => name,
            None => renamed_as(&ident.to_string(), renamed.as_deref()),
        };
        let description = description(&field.attrs);
        let limit = limit(&field.attrs, &root)?;
        let ty = &field.ty;
        keys.push(quote! {
            #root::Key {
                name: #name,
                description: #description,
                shape: <#ty as #root::Described>::shape(),
                limit: #limit,
            }
        });
    }
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics #root::Keys for #name #ty_generics #where_clause {
            fn keys() -> ::std::vec::Vec<#root::Key> {
                ::std::vec![#(#keys),*]
            }
        }

        impl #impl_generics #root::Described for #name #ty_generics #where_clause {
            fn shape() -> #root::Shape {
                #root::Shape::Table
            }
        }
    })
}

fn choices(input: &DeriveInput) -> syn::Result<Tokens> {
    let root = root();
    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new(
            input.span(),
            "Choices is derived for an enum",
        ));
    };
    let name = &input.ident;
    let words = (!serde_flag(&input.attrs, "untagged")?)
        .then(|| {
            let renamed = serde_value(&input.attrs, "rename_all")?;
            data.variants
                .iter()
                .map(|variant| {
                    if !matches!(variant.fields, Fields::Unit) {
                        return Ok(None);
                    }
                    Ok(Some(match serde_value(&variant.attrs, "rename")? {
                        Some(word) => word,
                        None => renamed_as(&variant.ident.to_string(), renamed.as_deref()),
                    }))
                })
                .collect::<syn::Result<Option<Vec<String>>>>()
        })
        .transpose()?
        .flatten();
    let shape = if let Some(words) = words {
        quote! { #root::Shape::Choice(&[#(#words),*]) }
    } else {
        quote! { #root::Shape::Value }
    };
    Ok(quote! {
        impl #root::Described for #name {
            fn shape() -> #root::Shape {
                #shape
            }
        }
    })
}

fn root() -> Tokens {
    use proc_macro_crate::{FoundCrate, crate_name};
    let found = crate_name("meridian-config")
        .map(|found| (found, None))
        .or_else(|_| {
            crate_name("meridian-toolkit").map(|found| (found, Some(quote! { ::settings })))
        });
    match found {
        Ok((FoundCrate::Itself, _)) => quote! { crate },
        Ok((FoundCrate::Name(name), inner)) => {
            let name = syn::Ident::new(&name, proc_macro2::Span::call_site());
            quote! { ::#name #inner }
        }
        Err(_) => quote! { ::meridian_config },
    }
}

fn description(attrs: &[Attribute]) -> String {
    let mut lines = Vec::new();
    for attr in attrs {
        let Meta::NameValue(pair) = &attr.meta else {
            continue;
        };
        if !pair.path.is_ident("doc") {
            continue;
        }
        let Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(line),
            ..
        }) = &pair.value
        else {
            continue;
        };
        let line = line.value();
        let line = line.trim();
        if line.is_empty() {
            if lines.is_empty() {
                continue;
            }
            break;
        }
        lines.push(line.to_owned());
    }
    // Intra-doc links read as their code alone.
    lines.join(" ").replace("[`", "`").replace("`]", "`")
}

fn limit(attrs: &[Attribute], root: &Tokens) -> syn::Result<Tokens> {
    let mut limit = quote! { #root::Limit::None };
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("key")) {
        attr.parse_nested_meta(|meta| {
            let value: Expr = meta.value()?.parse()?;
            limit = if meta.path.is_ident("range") {
                quote! { #root::Limit::range(#value) }
            } else if meta.path.is_ident("items") {
                quote! { #root::Limit::Items(#value as usize) }
            } else if meta.path.is_ident("one_of") {
                quote! { #root::Limit::OneOf(&#value) }
            } else {
                return Err(meta.error("a key takes range, items or one_of"));
            };
            Ok(())
        })?;
    }
    Ok(limit)
}

fn serde_value(attrs: &[Attribute], name: &str) -> syn::Result<Option<String>> {
    let mut found = None;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident(name) {
                let value: LitStr = meta.value()?.parse()?;
                found = Some(value.value());
            } else if let Ok(value) = meta.value() {
                // Skip what another argument holds.
                let _: Expr = value.parse()?;
            }
            Ok(())
        })?;
    }
    Ok(found)
}

fn serde_flag(attrs: &[Attribute], name: &str) -> syn::Result<bool> {
    let mut found = false;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident(name) {
                found = true;
            } else if let Ok(value) = meta.value() {
                let _: Expr = value.parse()?;
            }
            Ok(())
        })?;
    }
    Ok(found)
}

fn renamed_as(ident: &str, rule: Option<&str>) -> String {
    let words = words_of(ident);
    match rule {
        Some("kebab-case") => words.join("-"),
        Some("snake_case") => words.join("_"),
        Some("lowercase") => words.concat(),
        Some("SCREAMING_SNAKE_CASE") => words.join("_").to_uppercase(),
        _ => ident.to_owned(),
    }
}

fn words_of(ident: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for part in ident.split('_').filter(|part| !part.is_empty()) {
        let mut word = String::new();
        for character in part.chars() {
            if character.is_uppercase() && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            word.extend(character.to_lowercase());
        }
        if !word.is_empty() {
            words.push(word);
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::renamed_as;

    #[test]
    fn names_are_written_as_serde_writes_them() {
        assert_eq!(renamed_as("icon_size", Some("kebab-case")), "icon-size");
        assert_eq!(renamed_as("NightLight", Some("kebab-case")), "night-light");
        assert_eq!(renamed_as("PowerOff", Some("lowercase")), "poweroff");
        assert_eq!(renamed_as("icon_size", None), "icon_size");
    }
}

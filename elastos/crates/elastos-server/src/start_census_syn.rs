//! Syn visitors for the start census and the no-TCP tripwire.
//!
//! Production files are parsed as Rust. Test-only items are found from
//! `#[cfg(test)]` attributes, module files from `mod` and `include!`, and
//! macro bodies from their token streams. A parse or include the visitor
//! cannot read panics.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use proc_macro2::{TokenStream, TokenTree};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Arm, Attribute, Expr, Field, FieldPat, FieldValue, File, FnArg, ForeignItem, ImplItem, Item,
    ItemMod, Lit, Local, Macro, Meta, Pat, Stmt, TraitItem, UseTree, Variant,
};

use super::{resolve_module_files, unparsed_module, unresolved_include, CensusUseItem, ModDir};

pub(crate) type CensusBindings = BTreeMap<String, BTreeSet<String>>;

/// Alias passes before resolution must have settled. Each pass doubles the
/// chain length it follows, so a real tree settles in a handful.
const ALIAS_PASSES: usize = 64;

/// Targets one name may resolve to before resolution counts as runaway.
const ALIAS_TARGETS: usize = 1024;

const INCLUDE_TARGETS: &[&str] = &[
    "include",
    "std::include",
    "core::include",
    "std::prelude::v1::include",
    "std::prelude::rust_2015::include",
    "std::prelude::rust_2018::include",
    "std::prelude::rust_2021::include",
    "std::prelude::rust_2024::include",
    "core::prelude::v1::include",
    "core::prelude::rust_2015::include",
    "core::prelude::rust_2018::include",
    "core::prelude::rust_2021::include",
    "core::prelude::rust_2024::include",
];

/// Parse a Rust source file and return the byte offset of the slice that `syn`
/// parsed, so every `Span::byte_range()` maps back to exact byte offsets in
/// `text`. `syn::parse_file` strips a leading UTF-8 BOM and shebang line
/// before tokenizing, which otherwise shifts byte spans backward. Deleting
/// this offset adjustment fails
/// `test_item_filter_preserves_byte_offsets_with_bom_and_shebang`.
fn parse_census_file_with_offset(text: &str) -> (usize, File) {
    let mut offset = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let rest = &text[offset..];
    let file = syn::parse_file(rest).unwrap_or_else(|err| panic!("unmatched delimiter: {err}"));
    if let Some(shebang) = &file.shebang {
        assert!(
            rest.starts_with(shebang.as_str()),
            "syn shebang prefix did not match source"
        );
        offset += shebang.len();
        let reparsed = syn::parse_file(&text[offset..])
            .unwrap_or_else(|err| panic!("unmatched delimiter: {err}"));
        assert!(
            reparsed.shebang.is_none(),
            "stripped source unexpectedly retained a shebang"
        );
        return (offset, reparsed);
    }
    (offset, file)
}

pub(super) fn parse_census_file(text: &str) -> File {
    syn::parse_file(text).unwrap_or_else(|err| panic!("unmatched delimiter: {err}"))
}

/// Mask comments and string/byte/C-string/char literals to spaces using
/// `proc_macro2`'s Rust tokenizer, keeping exact byte offsets and newlines.
/// Returns `None` only when `text` has unbalanced delimiters (such as a
/// synthetic mutation test that comments out an opening `(`).
pub(super) fn code_only_tokens(text: &str) -> Option<String> {
    let mut offset = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    if text[offset..].starts_with("#!") {
        if let Ok(file) = syn::parse_file(&text[offset..]) {
            if let Some(shebang) = &file.shebang {
                if text[offset..].starts_with(shebang.as_str()) {
                    offset += shebang.len();
                }
            }
        }
    }
    let stream: TokenStream = text[offset..].parse().ok()?;
    let mut out: Vec<u8> = text
        .bytes()
        .map(|byte| if byte == b'\n' { b'\n' } else { b' ' })
        .collect();
    copy_code_tokens(text, offset, stream, &mut out);
    Some(String::from_utf8(out).expect("mask keeps UTF-8 positions"))
}

fn starts_at_comment(text: &str, range: &std::ops::Range<usize>) -> bool {
    text.get(range.start..)
        .is_some_and(|rest| rest.starts_with("//") || rest.starts_with("/*"))
}

fn copy_code_slice(text: &str, range: &std::ops::Range<usize>, out: &mut [u8]) {
    if range.start < range.end {
        if let Some(slice) = text.as_bytes().get(range.clone()) {
            out[range.clone()].copy_from_slice(slice);
        }
    }
}

fn is_masked_literal(lit: &proc_macro2::Literal) -> bool {
    match syn::parse_str::<Lit>(&lit.to_string()) {
        Ok(Lit::Int(_) | Lit::Float(_) | Lit::Bool(_)) => false,
        Ok(Lit::Str(_) | Lit::ByteStr(_) | Lit::CStr(_) | Lit::Char(_) | Lit::Byte(_)) => true,
        _ => {
            let text = lit.to_string();
            text.starts_with('"')
                || text.starts_with('\'')
                || text.starts_with("b\"")
                || text.starts_with("b'")
                || text.starts_with("c\"")
                || text.starts_with("r\"")
                || text.starts_with("r#")
                || text.starts_with("br\"")
                || text.starts_with("br#")
                || text.starts_with("cr\"")
                || text.starts_with("cr#")
        }
    }
}

fn copy_code_tokens(text: &str, offset: usize, stream: TokenStream, out: &mut [u8]) {
    for tree in stream {
        match tree {
            TokenTree::Group(group) => {
                let whole = shift_range(group.span().byte_range(), offset);
                if starts_at_comment(text, &whole) {
                    continue;
                }
                let open = shift_range(group.span_open().byte_range(), offset);
                let close = shift_range(group.span_close().byte_range(), offset);
                if !starts_at_comment(text, &open) {
                    copy_code_slice(text, &open, out);
                }
                if !starts_at_comment(text, &close) {
                    copy_code_slice(text, &close, out);
                }
                copy_code_tokens(text, offset, group.stream(), out);
            }
            TokenTree::Ident(ident) => {
                let range = shift_range(ident.span().byte_range(), offset);
                if !starts_at_comment(text, &range) {
                    copy_code_slice(text, &range, out);
                }
            }
            TokenTree::Punct(punct) => {
                let range = shift_range(punct.span().byte_range(), offset);
                if !starts_at_comment(text, &range) {
                    copy_code_slice(text, &range, out);
                }
            }
            TokenTree::Literal(lit) => {
                let range = shift_range(lit.span().byte_range(), offset);
                if !starts_at_comment(text, &range) && !is_masked_literal(&lit) {
                    copy_code_slice(text, &range, out);
                }
            }
        }
    }
}

pub(super) fn decoded_strings(text: &str) -> Vec<String> {
    let file = parse_census_file(text);
    let mut found = Vec::new();
    LitWalk { found: &mut found }.visit_file(&file);
    found
}

struct LitWalk<'a> {
    found: &'a mut Vec<String>,
}

impl Visit<'_> for LitWalk<'_> {
    fn visit_attribute(&mut self, attr: &Attribute) {
        if path_is(attr.path(), "doc") {
            return;
        }
        visit::visit_attribute(self, attr);
    }

    fn visit_meta(&mut self, meta: &Meta) {
        if path_is(meta.path(), "doc") {
            return;
        }
        visit::visit_meta(self, meta);
    }

    fn visit_meta_list(&mut self, list: &syn::MetaList) {
        if path_is(&list.path, "doc") {
            return;
        }
        if path_is(&list.path, "cfg_attr") {
            let parser = Punctuated::<Meta, syn::Token![,]>::parse_terminated;
            if let Ok(parts) = parser.parse2(list.tokens.clone()) {
                for part in &parts {
                    self.visit_meta(part);
                }
                return;
            }
        }
        collect_lits_in_tokens(list.tokens.clone(), self.found);
        visit::visit_meta_list(self, list);
    }

    fn visit_lit_str(&mut self, lit: &syn::LitStr) {
        self.found.push(lit.value());
        visit::visit_lit_str(self, lit);
    }

    fn visit_lit_byte_str(&mut self, lit: &syn::LitByteStr) {
        self.found
            .push(String::from_utf8_lossy(&lit.value()).into_owned());
        visit::visit_lit_byte_str(self, lit);
    }

    fn visit_lit_cstr(&mut self, lit: &syn::LitCStr) {
        self.found.push(lit.value().to_string_lossy().into_owned());
        visit::visit_lit_cstr(self, lit);
    }

    fn visit_lit(&mut self, lit: &Lit) {
        if let Lit::Verbatim(raw) = lit {
            collect_lit_token(raw, self.found);
        }
        visit::visit_lit(self, lit);
    }

    fn visit_macro(&mut self, mac: &Macro) {
        collect_lits_in_tokens(mac.tokens.clone(), self.found);
        visit::visit_macro(self, mac);
    }

    fn visit_item(&mut self, item: &Item) {
        if let Item::Verbatim(tokens) = item {
            collect_lits_in_tokens(tokens.clone(), self.found);
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        if let ImplItem::Verbatim(tokens) = item {
            collect_lits_in_tokens(tokens.clone(), self.found);
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        if let TraitItem::Verbatim(tokens) = item {
            collect_lits_in_tokens(tokens.clone(), self.found);
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        if let ForeignItem::Verbatim(tokens) = item {
            collect_lits_in_tokens(tokens.clone(), self.found);
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Verbatim(tokens) = expr {
            collect_lits_in_tokens(tokens.clone(), self.found);
        }
        visit::visit_expr(self, expr);
    }

    fn visit_pat(&mut self, pat: &Pat) {
        if let Pat::Verbatim(tokens) = pat {
            collect_lits_in_tokens(tokens.clone(), self.found);
        }
        visit::visit_pat(self, pat);
    }

    fn visit_type(&mut self, ty: &syn::Type) {
        if let syn::Type::Verbatim(tokens) = ty {
            collect_lits_in_tokens(tokens.clone(), self.found);
        }
        visit::visit_type(self, ty);
    }

    fn visit_type_param_bound(&mut self, bound: &syn::TypeParamBound) {
        if let syn::TypeParamBound::Verbatim(tokens) = bound {
            collect_lits_in_tokens(tokens.clone(), self.found);
        }
        visit::visit_type_param_bound(self, bound);
    }
}

fn collect_lit_token(lit: &proc_macro2::Literal, found: &mut Vec<String>) {
    let Ok(parsed) = syn::parse_str::<Lit>(&lit.to_string()) else {
        return;
    };
    match parsed {
        Lit::Str(value) => found.push(value.value()),
        Lit::ByteStr(value) => {
            found.push(String::from_utf8_lossy(&value.value()).into_owned());
        }
        Lit::CStr(value) => {
            found.push(value.value().to_string_lossy().into_owned());
        }
        _ => {}
    }
}

fn attr_group_at(trees: &[TokenTree], i: usize) -> Option<(TokenStream, usize)> {
    let TokenTree::Punct(hash) = &trees[i] else {
        return None;
    };
    if hash.as_char() != '#' {
        return None;
    }
    let (group_idx, next_i) = match trees.get(i + 1) {
        Some(TokenTree::Punct(bang)) if bang.as_char() == '!' => (i + 2, i + 3),
        _ => (i + 1, i + 2),
    };
    let TokenTree::Group(group) = trees.get(group_idx)? else {
        return None;
    };
    (group.delimiter() == proc_macro2::Delimiter::Bracket).then(|| (group.stream(), next_i))
}

fn collect_lits_in_tokens(tokens: TokenStream, found: &mut Vec<String>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let Some((group_stream, next_i)) = attr_group_at(&trees, i) {
            if let Ok(meta) = syn::parse2::<Meta>(group_stream.clone()) {
                LitWalk { found }.visit_meta(&meta);
                i = next_i;
                continue;
            }
            let is_doc = matches!(
                group_stream.clone().into_iter().next(),
                Some(TokenTree::Ident(ident)) if ident_is(&ident, "doc")
            );
            if is_doc {
                i = next_i;
                continue;
            }
            collect_lits_in_tokens(group_stream, found);
            i = next_i;
            continue;
        }
        match &trees[i] {
            TokenTree::Group(group) => collect_lits_in_tokens(group.stream(), found),
            TokenTree::Literal(lit) => collect_lit_token(lit, found),
            _ => {}
        }
        i += 1;
    }
}

pub(super) fn test_item_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let (offset, file) = parse_census_file_with_offset(text);
    if attrs_are_test_only(&file.attrs) {
        return std::iter::once(0..text.len()).collect();
    }
    let mut ranges = TestRanges {
        offset,
        ranges: Vec::new(),
    };
    ranges.visit_file(&file);
    ranges.ranges.sort_by_key(|range| range.start);
    ranges.ranges
}

pub(super) fn without_test_items(text: &str) -> String {
    let ranges = test_item_ranges(text);
    // Blank test ranges and keep newlines so the remaining production text
    // still parses. Deleting the bytes fails
    // `test_item_filter_uses_field_and_module_boundaries`.
    let mut bytes = text.as_bytes().to_vec();
    for range in ranges {
        let start = range.start.min(bytes.len());
        let end = range.end.min(bytes.len());
        if start >= end {
            continue;
        }
        for byte in &mut bytes[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(bytes).expect("blanking test items keeps UTF-8")
}

struct TestRanges {
    offset: usize,
    ranges: Vec<std::ops::Range<usize>>,
}

impl TestRanges {
    fn take(&mut self, span: proc_macro2::Span, attrs: &[Attribute]) {
        self.ranges
            .push(shift_range(span_with_attrs(span, attrs), self.offset));
    }

    /// Extend a removed test-only element through its parsed trailing
    /// punctuation token so comments between the element and `,` or `;`
    /// never leave an orphan token behind. Deleting this fails
    /// `test_item_filter_reparses_after_comment_before_trailing_comma`.
    fn take_with_punct<P: Spanned>(
        &mut self,
        span: proc_macro2::Span,
        attrs: &[Attribute],
        punct: Option<&P>,
    ) {
        let mut range = span_with_attrs(span, attrs);
        if let Some(punct) = punct {
            extend_range(&mut range, punct.span());
        }
        self.ranges.push(shift_range(range, self.offset));
    }

    fn visit_punctuated<'ast, T, A, FAttrs, FVisit>(
        &mut self,
        list: &'ast Punctuated<T, syn::Token![,]>,
        get_attrs: FAttrs,
        mut visit_elem: FVisit,
    ) where
        T: Spanned,
        A: AsRef<[Attribute]>,
        FAttrs: Fn(&'ast T) -> A,
        FVisit: FnMut(&mut Self, &'ast T),
    {
        for pair in list.pairs() {
            let (elem, comma) = match pair {
                syn::punctuated::Pair::Punctuated(elem, comma) => (elem, Some(comma)),
                syn::punctuated::Pair::End(elem) => (elem, None),
            };
            let attrs = get_attrs(elem);
            let attrs = attrs.as_ref();
            if attrs_are_test_only(attrs) {
                self.take_with_punct(elem.span(), attrs, comma);
            } else {
                visit_elem(self, elem);
            }
        }
    }
}

impl Visit<'_> for TestRanges {
    fn visit_item(&mut self, item: &Item) {
        let attrs = item_attrs(item);
        if attrs_are_test_only(&attrs) {
            self.take(item.span(), &attrs);
            return;
        }
        visit::visit_item(self, item);
    }

    /// Strip `#[cfg(test)]` generic parameters (type, lifetime, and const)
    /// along with any trailing comma so test-only bounds/defaults stay out of
    /// production text while adjacent parameters reparse cleanly. Deleting
    /// this fails `test_item_filter_strips_cfg_test_generics_and_verbatim_items`
    /// and `census_excludes_test_only_generics_and_verbatim_items`.
    fn visit_generics(&mut self, generics: &syn::Generics) {
        self.visit_punctuated(
            &generics.params,
            generic_param_attrs,
            visit::visit_generic_param,
        );
        if let Some(where_clause) = &generics.where_clause {
            self.visit_where_clause(where_clause);
        }
    }

    fn visit_bound_lifetimes(&mut self, lifetimes: &syn::BoundLifetimes) {
        self.visit_punctuated(
            &lifetimes.lifetimes,
            generic_param_attrs,
            visit::visit_generic_param,
        );
    }

    fn visit_generic_param(&mut self, param: &syn::GenericParam) {
        let attrs = generic_param_attrs(param);
        if attrs_are_test_only(attrs) {
            self.take(param.span(), attrs);
            return;
        }
        visit::visit_generic_param(self, param);
    }

    fn visit_item_enum(&mut self, item: &syn::ItemEnum) {
        for attr in &item.attrs {
            self.visit_attribute(attr);
        }
        self.visit_visibility(&item.vis);
        self.visit_ident(&item.ident);
        self.visit_generics(&item.generics);
        self.visit_punctuated(
            &item.variants,
            |variant| &variant.attrs,
            visit::visit_variant,
        );
    }

    fn visit_fields_named(&mut self, fields: &syn::FieldsNamed) {
        self.visit_punctuated(&fields.named, |field| &field.attrs, visit::visit_field);
    }

    fn visit_fields_unnamed(&mut self, fields: &syn::FieldsUnnamed) {
        self.visit_punctuated(&fields.unnamed, |field| &field.attrs, visit::visit_field);
    }

    fn visit_signature(&mut self, sig: &syn::Signature) {
        self.visit_generics(&sig.generics);
        self.visit_punctuated(&sig.inputs, fn_arg_attrs, visit::visit_fn_arg);
        if let Some(variadic) = &sig.variadic {
            if attrs_are_test_only(&variadic.attrs) {
                self.take_with_punct(variadic.span(), &variadic.attrs, variadic.comma.as_ref());
            } else {
                self.visit_variadic(variadic);
            }
        }
        self.visit_return_type(&sig.output);
    }

    fn visit_type_bare_fn(&mut self, ty: &syn::TypeBareFn) {
        if let Some(lifetimes) = &ty.lifetimes {
            self.visit_bound_lifetimes(lifetimes);
        }
        self.visit_punctuated(&ty.inputs, |arg| &arg.attrs, visit::visit_bare_fn_arg);
        if let Some(variadic) = &ty.variadic {
            if attrs_are_test_only(&variadic.attrs) {
                self.take_with_punct(variadic.span(), &variadic.attrs, variadic.comma.as_ref());
            } else {
                self.visit_bare_variadic(variadic);
            }
        }
        self.visit_return_type(&ty.output);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        let attrs = impl_item_attrs(item);
        if attrs_are_test_only(&attrs) {
            self.take(item.span(), &attrs);
            return;
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        let attrs = trait_item_attrs(item);
        if attrs_are_test_only(&attrs) {
            self.take(item.span(), &attrs);
            return;
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        let attrs = foreign_item_attrs(item);
        if attrs_are_test_only(&attrs) {
            self.take(item.span(), &attrs);
            return;
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_field(&mut self, field: &Field) {
        if attrs_are_test_only(&field.attrs) {
            self.take(field.span(), &field.attrs);
            return;
        }
        visit::visit_field(self, field);
    }

    fn visit_variant(&mut self, variant: &Variant) {
        if attrs_are_test_only(&variant.attrs) {
            self.take(variant.span(), &variant.attrs);
            return;
        }
        visit::visit_variant(self, variant);
    }

    fn visit_fn_arg(&mut self, arg: &FnArg) {
        let attrs = fn_arg_attrs(arg);
        if attrs_are_test_only(attrs) {
            self.take(arg.span(), attrs);
            return;
        }
        visit::visit_fn_arg(self, arg);
    }

    fn visit_local(&mut self, local: &Local) {
        if attrs_are_test_only(&local.attrs) {
            self.take(local.span(), &local.attrs);
            return;
        }
        visit::visit_local(self, local);
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Macro(mac) if attrs_are_test_only(&mac.attrs) => {
                self.take_with_punct(stmt.span(), &mac.attrs, mac.semi_token.as_ref());
                return;
            }
            Stmt::Expr(expr, semi) => {
                let attrs = expr_attrs(expr);
                if attrs_are_test_only(&attrs) {
                    self.take_with_punct(expr.span(), &attrs, semi.as_ref());
                    return;
                }
            }
            _ => {}
        }
        visit::visit_stmt(self, stmt);
    }

    fn visit_arm(&mut self, arm: &Arm) {
        if attrs_are_test_only(&arm.attrs) {
            self.take_with_punct(arm.span(), &arm.attrs, arm.comma.as_ref());
            return;
        }
        visit::visit_arm(self, arm);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        let attrs = expr_attrs(expr);
        if attrs_are_test_only(&attrs) {
            self.take(expr.span(), &attrs);
            return;
        }
        visit::visit_expr(self, expr);
    }

    fn visit_expr_array(&mut self, expr: &syn::ExprArray) {
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        self.visit_punctuated(&expr.elems, expr_attrs, visit::visit_expr);
    }

    fn visit_expr_call(&mut self, expr: &syn::ExprCall) {
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        self.visit_expr(&expr.func);
        self.visit_punctuated(&expr.args, expr_attrs, visit::visit_expr);
    }

    fn visit_expr_method_call(&mut self, expr: &syn::ExprMethodCall) {
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        self.visit_expr(&expr.receiver);
        if let Some(turbofish) = &expr.turbofish {
            self.visit_angle_bracketed_generic_arguments(turbofish);
        }
        self.visit_punctuated(&expr.args, expr_attrs, visit::visit_expr);
    }

    fn visit_expr_tuple(&mut self, expr: &syn::ExprTuple) {
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        self.visit_punctuated(&expr.elems, expr_attrs, visit::visit_expr);
    }

    fn visit_expr_struct(&mut self, expr: &syn::ExprStruct) {
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        if let Some(qself) = &expr.qself {
            self.visit_qself(qself);
        }
        self.visit_path(&expr.path);
        self.visit_punctuated(&expr.fields, |field| &field.attrs, visit::visit_field_value);
        if let Some(rest) = &expr.rest {
            self.visit_expr(rest);
        }
    }

    fn visit_expr_closure(&mut self, expr: &syn::ExprClosure) {
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        if let Some(lifetimes) = &expr.lifetimes {
            self.visit_bound_lifetimes(lifetimes);
        }
        self.visit_punctuated(&expr.inputs, pat_attrs, visit::visit_pat);
        self.visit_return_type(&expr.output);
        self.visit_expr(&expr.body);
    }

    fn visit_pat(&mut self, pat: &Pat) {
        let attrs = pat_attrs(pat);
        if attrs_are_test_only(&attrs) {
            self.take(pat.span(), &attrs);
            return;
        }
        visit::visit_pat(self, pat);
    }

    fn visit_pat_slice(&mut self, pat: &syn::PatSlice) {
        for attr in &pat.attrs {
            self.visit_attribute(attr);
        }
        self.visit_punctuated(&pat.elems, pat_attrs, visit::visit_pat);
    }

    fn visit_pat_tuple(&mut self, pat: &syn::PatTuple) {
        for attr in &pat.attrs {
            self.visit_attribute(attr);
        }
        self.visit_punctuated(&pat.elems, pat_attrs, visit::visit_pat);
    }

    fn visit_pat_tuple_struct(&mut self, pat: &syn::PatTupleStruct) {
        for attr in &pat.attrs {
            self.visit_attribute(attr);
        }
        if let Some(qself) = &pat.qself {
            self.visit_qself(qself);
        }
        self.visit_path(&pat.path);
        self.visit_punctuated(&pat.elems, pat_attrs, visit::visit_pat);
    }

    fn visit_pat_struct(&mut self, pat: &syn::PatStruct) {
        for attr in &pat.attrs {
            self.visit_attribute(attr);
        }
        if let Some(qself) = &pat.qself {
            self.visit_qself(qself);
        }
        self.visit_path(&pat.path);
        self.visit_punctuated(&pat.fields, |field| &field.attrs, visit::visit_field_pat);
        if let Some(rest) = &pat.rest {
            self.visit_pat_rest(rest);
        }
    }

    fn visit_field_value(&mut self, field: &FieldValue) {
        if attrs_are_test_only(&field.attrs) {
            self.take(field.span(), &field.attrs);
            return;
        }
        visit::visit_field_value(self, field);
    }

    fn visit_field_pat(&mut self, field: &FieldPat) {
        if attrs_are_test_only(&field.attrs) {
            self.take(field.span(), &field.attrs);
            return;
        }
        visit::visit_field_pat(self, field);
    }
}

fn generic_param_attrs(param: &syn::GenericParam) -> &[Attribute] {
    match param {
        syn::GenericParam::Lifetime(param) => param.attrs.as_slice(),
        syn::GenericParam::Type(param) => param.attrs.as_slice(),
        syn::GenericParam::Const(param) => param.attrs.as_slice(),
    }
}

fn fn_arg_attrs(arg: &FnArg) -> &[Attribute] {
    match arg {
        FnArg::Receiver(recv) => recv.attrs.as_slice(),
        FnArg::Typed(pat) => pat.attrs.as_slice(),
    }
}

fn unraw(ident: &proc_macro2::Ident) -> String {
    let text = ident.to_string();
    text.strip_prefix("r#").unwrap_or(&text).to_string()
}

fn ident_is(ident: &proc_macro2::Ident, name: &str) -> bool {
    unraw(ident) == name
}

fn path_is(path: &syn::Path, name: &str) -> bool {
    path.leading_colon.is_none()
        && path.segments.len() == 1
        && ident_is(&path.segments[0].ident, name)
        && matches!(path.segments[0].arguments, syn::PathArguments::None)
}

fn span_with_attrs(span: proc_macro2::Span, attrs: &[Attribute]) -> std::ops::Range<usize> {
    let mut range = span.byte_range();
    for attr in attrs {
        extend_range(&mut range, attr.span());
    }
    range
}

fn shift_range(range: std::ops::Range<usize>, offset: usize) -> std::ops::Range<usize> {
    (range.start + offset)..(range.end + offset)
}

fn extend_range(range: &mut std::ops::Range<usize>, span: proc_macro2::Span) {
    let extra = span.byte_range();
    if extra.start < range.start {
        range.start = extra.start;
    }
    if extra.end > range.end {
        range.end = extra.end;
    }
}

fn attrs_are_test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(attr_is_test_only)
}

fn attr_is_test_only(attr: &Attribute) -> bool {
    if !path_is(attr.path(), "cfg") {
        return false;
    }
    match &attr.meta {
        Meta::List(list) => cfg_meta_is_test_only(&list.tokens),
        _ => false,
    }
}

fn cfg_meta_is_test_only(tokens: &TokenStream) -> bool {
    let parser = Punctuated::<Meta, syn::Token![,]>::parse_terminated;
    let Ok(items) = parser.parse2(tokens.clone()) else {
        return false;
    };
    if items.len() != 1 {
        return false;
    }
    cfg_pred_is_test_only(&items[0])
}

fn cfg_pred_is_test_only(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path_is(path, "test"),
        Meta::List(list) if path_is(&list.path, "all") => {
            let parser = Punctuated::<Meta, syn::Token![,]>::parse_terminated;
            parser
                .parse2(list.tokens.clone())
                .ok()
                .is_some_and(|items| items.iter().any(cfg_pred_is_test_only))
        }
        Meta::List(list) if path_is(&list.path, "any") => {
            let parser = Punctuated::<Meta, syn::Token![,]>::parse_terminated;
            parser
                .parse2(list.tokens.clone())
                .ok()
                .is_some_and(|items| !items.is_empty() && items.iter().all(cfg_pred_is_test_only))
        }
        Meta::List(list) if path_is(&list.path, "not") => {
            let parser = Punctuated::<Meta, syn::Token![,]>::parse_terminated;
            parser.parse2(list.tokens.clone()).ok().is_some_and(|items| {
                items.len() == 1
                    && matches!(&items[0], Meta::List(inner) if path_is(&inner.path, "not") && cfg_meta_is_test_only(&inner.tokens))
            })
        }
        _ => false,
    }
}

pub(super) fn mod_children(path: &Path, kind: ModDir, file: &File) -> Vec<(PathBuf, ModDir)> {
    let mut found = Vec::new();
    collect_mod_children(path, kind, &file.items, &[], &mut found);
    found
}

/// True when a `use` imports an item with the same name as its own leading
/// crate/module (`use anyhow::anyhow;`, `use log::log;`,
/// `pub use model_provider_config::model_provider_config;`). That names a
/// value/macro inside `name`, not a module alias rewriting `name::*`.
fn is_self_item_import(name: &str, path: &str) -> bool {
    path == name || (path.starts_with(&format!("{name}::")) && path.ends_with(&format!("::{name}")))
}

pub(super) fn collect_file_bindings(
    file: &File,
    bindings: &mut CensusBindings,
    globs: &mut BTreeSet<String>,
) {
    for item in census_use_items_from_file(file) {
        if item.glob {
            globs.insert(item.path);
        } else if let Some(name) = item.binding {
            if !is_self_item_import(&name, &item.path) {
                bindings.entry(name).or_default().insert(item.path);
            }
        }
    }
    for (alias, target) in census_extern_crates_from_file(file) {
        if !is_self_item_import(&alias, &target) {
            bindings.entry(alias).or_default().insert(target);
        }
    }
}

fn joined_path(head: &str, tail: &[&str]) -> String {
    std::iter::once(head)
        .chain(tail.iter().copied())
        .collect::<Vec<_>>()
        .join("::")
}

/// `segments` joined, plus each rewrite of a resolved binding in it.
pub(crate) fn resolved_paths(segments: &[String], bindings: &CensusBindings) -> Vec<String> {
    let mut out = vec![segments.join("::")];
    for (k, segment) in segments.iter().enumerate() {
        for head in bindings.get(segment).into_iter().flatten() {
            let tail: Vec<&str> = segments[k + 1..].iter().map(String::as_str).collect();
            out.push(joined_path(head, &tail));
        }
    }
    out
}

fn resolved_paths_with_filter(
    segments: &[String],
    bindings: &CensusBindings,
    matching: &BTreeSet<String>,
) -> Vec<String> {
    let mut out = vec![segments.join("::")];
    for (k, segment) in segments.iter().enumerate() {
        if k > 0 && !matching.contains(segment) {
            continue;
        }
        for head in bindings.get(segment).into_iter().flatten() {
            let tail: Vec<&str> = segments[k + 1..].iter().map(String::as_str).collect();
            out.push(joined_path(head, &tail));
        }
    }
    out
}

/// The bindings that can name a target path: their target, after alias chains
/// such as `use tokio as t; use t::net as n;` or `use std as s; use s::include
/// as pull;` are followed to a fixed point, is a prefix of a target path. Both
/// the networking tripwire and the module/include walker use this single
/// fixed-point resolver. Stopping early fails
/// `census_follows_long_alias_chains_to_a_fixed_point`,
/// `census_panics_on_cyclic_aliases`, and
/// `production_sources_from_follows_qualified_and_reexported_include_aliases`.
pub(crate) fn resolve_target_bindings(
    bindings: &CensusBindings,
    globs: &BTreeSet<String>,
    targets: &[String],
) -> CensusBindings {
    let names_a_target = |target: &String| {
        targets.iter().any(|t| {
            !t.starts_with("wasi:") && (t == target || t.starts_with(&format!("{target}::")))
        })
    };
    let mut resolved: CensusBindings = bindings
        .iter()
        .map(|(name, target_set)| {
            let filtered: BTreeSet<String> = target_set
                .iter()
                .filter(|target| !is_self_item_import(name, target))
                .cloned()
                .collect();
            (name.clone(), filtered)
        })
        .filter(|(_, target_set)| !target_set.is_empty())
        .collect();
    let mut changing = Vec::new();
    for _ in 0..ALIAS_PASSES {
        let matching: BTreeSet<String> = resolved
            .iter()
            .filter(|(_, target_set)| target_set.iter().any(names_a_target))
            .map(|(name, _)| name.clone())
            .collect();
        let mut next = resolved.clone();
        for (name, target_set) in next.iter_mut() {
            let mut grown = target_set.clone();
            for target in target_set.iter() {
                let segments: Vec<&str> = target.split("::").collect();
                for (k, segment) in segments.iter().enumerate() {
                    if *segment == name.as_str() || (k > 0 && !matching.contains(*segment)) {
                        continue;
                    }
                    for head in resolved.get(*segment).into_iter().flatten() {
                        grown.insert(joined_path(head, &segments[k + 1..]));
                    }
                }
            }
            *target_set = grown;
        }
        for glob in globs {
            let segments: Vec<String> = glob.split("::").map(str::to_string).collect();
            for path in resolved_paths_with_filter(&segments, &resolved, &matching) {
                let prefix = format!("{path}::");
                for t in targets {
                    if let Some(rest) = t.strip_prefix(&prefix) {
                        if let Some(child) = rest.split("::").next() {
                            if !child.is_empty() {
                                next.entry(child.to_string())
                                    .or_default()
                                    .insert(format!("{path}::{child}"));
                            }
                        }
                    }
                }
            }
        }
        changing = next
            .iter()
            .filter(|(name, target_set)| resolved.get(*name) != Some(*target_set))
            .map(|(name, _)| name.clone())
            .collect();
        resolved = next;
        if changing.is_empty() {
            break;
        }
        let runaway = resolved.values().any(|target_set| {
            target_set.len() > ALIAS_TARGETS
                || target_set
                    .iter()
                    .any(|t| t.matches("::").count() >= ALIAS_PASSES)
        });
        if runaway {
            break;
        }
    }
    if !changing.is_empty() {
        panic!(
            "alias resolution did not settle within {ALIAS_PASSES} passes and {ALIAS_TARGETS} targets: {changing:?}"
        );
    }
    resolved
        .into_iter()
        .filter_map(|(name, target_set)| {
            let kept: BTreeSet<String> = target_set.into_iter().filter(names_a_target).collect();
            (!kept.is_empty()).then_some((name, kept))
        })
        .collect()
}

pub(super) fn resolve_include_bindings(
    bindings: &CensusBindings,
    globs: &BTreeSet<String>,
) -> CensusBindings {
    let targets: Vec<String> = INCLUDE_TARGETS.iter().map(|s| (*s).to_string()).collect();
    resolve_target_bindings(bindings, globs, &targets)
}

pub(super) fn include_children(
    path: &Path,
    file: &File,
    include_bindings: &CensusBindings,
) -> Vec<(PathBuf, ModDir)> {
    refuse_macro_include_or_mod(path, file, include_bindings);
    let mut found = Vec::new();
    collect_includes(path, file, include_bindings, &mut found);
    found
}

/// Scan only `#[cfg(test)]`-gated subtrees of a production file for `include!`
/// and macro-generated `mod`/`include!` declarations, using `include_bindings`
/// (which may include test-only aliases). Production items outside `#[cfg(test)]`
/// are skipped so a test-only include alias cannot misinterpret an unrelated
/// production macro with the same name. Deleting this isolation fails
/// `census_excludes_test_only_generics_and_verbatim_items`.
pub(super) fn test_only_include_children(
    path: &Path,
    file: &File,
    include_bindings: &CensusBindings,
) -> Vec<(PathBuf, ModDir)> {
    if attrs_are_test_only(&file.attrs) {
        return include_children(path, file, include_bindings);
    }
    let mut found = Vec::new();
    TestOnlyIncludeWalk {
        path,
        bindings: include_bindings,
        found: &mut found,
    }
    .visit_file(file);
    found
}

struct TestOnlyIncludeWalk<'a> {
    path: &'a Path,
    bindings: &'a CensusBindings,
    found: &'a mut Vec<(PathBuf, ModDir)>,
}

impl TestOnlyIncludeWalk<'_> {
    fn scan_with<F>(&mut self, visit_refuse: impl FnOnce(&mut MacroRefuse<'_>), visit_inc: F)
    where
        F: FnOnce(&mut IncludeWalk<'_>),
    {
        let mut refuse = MacroRefuse {
            path: self.path,
            bindings: self.bindings,
        };
        visit_refuse(&mut refuse);
        let mut inc = IncludeWalk {
            path: self.path,
            bindings: self.bindings,
            found: self.found,
        };
        visit_inc(&mut inc);
    }
}

impl Visit<'_> for TestOnlyIncludeWalk<'_> {
    fn visit_item(&mut self, item: &Item) {
        if attrs_are_test_only(&item_attrs(item)) {
            self.scan_with(|r| r.visit_item(item), |i| i.visit_item(item));
            return;
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        if attrs_are_test_only(&impl_item_attrs(item)) {
            self.scan_with(|r| r.visit_impl_item(item), |i| i.visit_impl_item(item));
            return;
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        if attrs_are_test_only(&trait_item_attrs(item)) {
            self.scan_with(|r| r.visit_trait_item(item), |i| i.visit_trait_item(item));
            return;
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        if attrs_are_test_only(&foreign_item_attrs(item)) {
            self.scan_with(
                |r| r.visit_foreign_item(item),
                |i| i.visit_foreign_item(item),
            );
            return;
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_generic_param(&mut self, param: &syn::GenericParam) {
        if attrs_are_test_only(generic_param_attrs(param)) {
            self.scan_with(
                |r| r.visit_generic_param(param),
                |i| i.visit_generic_param(param),
            );
            return;
        }
        visit::visit_generic_param(self, param);
    }

    fn visit_field(&mut self, field: &Field) {
        if attrs_are_test_only(&field.attrs) {
            self.scan_with(|r| r.visit_field(field), |i| i.visit_field(field));
            return;
        }
        visit::visit_field(self, field);
    }

    fn visit_variant(&mut self, variant: &Variant) {
        if attrs_are_test_only(&variant.attrs) {
            self.scan_with(|r| r.visit_variant(variant), |i| i.visit_variant(variant));
            return;
        }
        visit::visit_variant(self, variant);
    }

    fn visit_fn_arg(&mut self, arg: &FnArg) {
        if attrs_are_test_only(fn_arg_attrs(arg)) {
            self.scan_with(|r| r.visit_fn_arg(arg), |i| i.visit_fn_arg(arg));
            return;
        }
        visit::visit_fn_arg(self, arg);
    }

    fn visit_local(&mut self, local: &Local) {
        if attrs_are_test_only(&local.attrs) {
            self.scan_with(|r| r.visit_local(local), |i| i.visit_local(local));
            return;
        }
        visit::visit_local(self, local);
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        let is_test = match stmt {
            Stmt::Macro(mac) => attrs_are_test_only(&mac.attrs),
            Stmt::Expr(expr, _) => attrs_are_test_only(&expr_attrs(expr)),
            _ => false,
        };
        if is_test {
            self.scan_with(|r| r.visit_stmt(stmt), |i| i.visit_stmt(stmt));
            return;
        }
        visit::visit_stmt(self, stmt);
    }

    fn visit_arm(&mut self, arm: &Arm) {
        if attrs_are_test_only(&arm.attrs) {
            self.scan_with(|r| r.visit_arm(arm), |i| i.visit_arm(arm));
            return;
        }
        visit::visit_arm(self, arm);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if attrs_are_test_only(&expr_attrs(expr)) {
            self.scan_with(|r| r.visit_expr(expr), |i| i.visit_expr(expr));
            return;
        }
        visit::visit_expr(self, expr);
    }

    fn visit_pat(&mut self, pat: &Pat) {
        if attrs_are_test_only(&pat_attrs(pat)) {
            self.scan_with(|r| r.visit_pat(pat), |i| i.visit_pat(pat));
            return;
        }
        visit::visit_pat(self, pat);
    }

    fn visit_field_value(&mut self, field: &FieldValue) {
        if attrs_are_test_only(&field.attrs) {
            self.scan_with(
                |r| r.visit_field_value(field),
                |i| i.visit_field_value(field),
            );
            return;
        }
        visit::visit_field_value(self, field);
    }

    fn visit_field_pat(&mut self, field: &FieldPat) {
        if attrs_are_test_only(&field.attrs) {
            self.scan_with(|r| r.visit_field_pat(field), |i| i.visit_field_pat(field));
            return;
        }
        visit::visit_field_pat(self, field);
    }
}

fn refuse_macro_include_or_mod(path: &Path, file: &File, bindings: &CensusBindings) {
    MacroRefuse { path, bindings }.visit_file(file);
}

struct MacroRefuse<'a> {
    path: &'a Path,
    bindings: &'a CensusBindings,
}

impl Visit<'_> for MacroRefuse<'_> {
    fn visit_item_macro(&mut self, item: &syn::ItemMacro) {
        if path_is(&item.mac.path, "macro_rules")
            && tokens_have_mod_or_include(item.mac.tokens.clone(), self.bindings)
        {
            unparsed_module(self.path, 0);
        }
        visit::visit_item_macro(self, item);
    }

    fn visit_item(&mut self, item: &Item) {
        if let Item::Verbatim(tokens) = item {
            if tokens_define_macro2(tokens.clone())
                && tokens_have_mod_or_include(tokens.clone(), self.bindings)
            {
                unparsed_module(self.path, 0);
            }
        }
        visit::visit_item(self, item);
    }
}

fn tokens_define_macro2(tokens: TokenStream) -> bool {
    tokens
        .into_iter()
        .any(|tree| matches!(tree, TokenTree::Ident(ident) if ident == "macro"))
}

fn macro_path_at(trees: &[TokenTree], i: usize) -> Option<(Vec<String>, usize)> {
    let TokenTree::Ident(first) = &trees[i] else {
        return None;
    };
    let mut segments = vec![unraw(first)];
    let mut j = i + 1;
    while matches!(trees.get(j), Some(TokenTree::Punct(p)) if p.as_char() == ':')
        && matches!(trees.get(j + 1), Some(TokenTree::Punct(p)) if p.as_char() == ':')
    {
        let TokenTree::Ident(next) = trees.get(j + 2)? else {
            return None;
        };
        segments.push(unraw(next));
        j += 3;
    }
    if matches!(trees.get(j), Some(TokenTree::Punct(p)) if p.as_char() == '!')
        && !matches!(trees.get(j + 1), Some(TokenTree::Punct(p)) if p.as_char() == '=')
    {
        Some((segments, j))
    } else {
        None
    }
}

fn path_is_include(segments: &[String], bindings: &CensusBindings) -> bool {
    resolved_paths(segments, bindings)
        .iter()
        .any(|path| INCLUDE_TARGETS.contains(&path.as_str()))
}

fn tokens_have_mod_or_include(tokens: TokenStream, bindings: &CensusBindings) -> bool {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Group(group) if tokens_have_mod_or_include(group.stream(), bindings) => {
                return true;
            }
            TokenTree::Ident(ident) => {
                if ident_is(ident, "mod") {
                    return true;
                }
                if let Some((segments, _)) = macro_path_at(&trees, i) {
                    if path_is_include(&segments, bindings) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn collect_mod_children(
    path: &Path,
    kind: ModDir,
    items: &[Item],
    inline: &[String],
    found: &mut Vec<(PathBuf, ModDir)>,
) {
    for item in items {
        match item {
            Item::Mod(module) => collect_one_mod(path, kind, module, inline, found),
            Item::Macro(mac) if !path_is(&mac.mac.path, "macro_rules") => {
                collect_mods_in_tokens(path, kind, mac.mac.tokens.clone(), inline, found);
            }
            _ => {}
        }
    }
}

fn collect_one_mod(
    path: &Path,
    kind: ModDir,
    module: &ItemMod,
    inline: &[String],
    found: &mut Vec<(PathBuf, ModDir)>,
) {
    let name = unraw(&module.ident);
    let (path_attr, cfg_paths) = module_path_attributes(path, &module.attrs);
    if let Some((_, items)) = &module.content {
        if path_attr.is_some() || !cfg_paths.is_empty() {
            unparsed_module(path, 0);
        }
        let mut nested = inline.to_vec();
        nested.push(name);
        collect_mod_children(path, kind, items, &nested, found);
        return;
    }
    if module.semi.is_none() {
        unparsed_module(path, 0);
    }
    let inline_refs: Vec<&str> = inline.iter().map(String::as_str).collect();
    found.extend(resolve_module_files(
        path,
        kind,
        &inline_refs,
        &unraw(&module.ident),
        path_attr.as_deref(),
        &cfg_paths,
    ));
}

fn collect_mods_in_tokens(
    path: &Path,
    kind: ModDir,
    tokens: TokenStream,
    inline: &[String],
    found: &mut Vec<(PathBuf, ModDir)>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_mods_in_tokens(path, kind, group.stream(), inline, found);
        }
        if let TokenTree::Ident(ident) = &trees[i] {
            if ident_is(ident, "mod") {
                let Some(TokenTree::Ident(name)) = trees.get(i + 1) else {
                    unparsed_module(path, 0);
                };
                match trees.get(i + 2) {
                    Some(TokenTree::Punct(punct)) if punct.as_char() == ';' => {
                        let inline_refs: Vec<&str> = inline.iter().map(String::as_str).collect();
                        found.extend(resolve_module_files(
                            path,
                            kind,
                            &inline_refs,
                            &unraw(name),
                            None,
                            &[],
                        ));
                    }
                    Some(TokenTree::Group(_)) => {}
                    _ => unparsed_module(path, 0),
                }
            }
        }
        i += 1;
    }
}

fn module_path_attributes(path: &Path, attrs: &[Attribute]) -> (Option<String>, Vec<String>) {
    let mut path_attr = None;
    let mut cfg_paths = Vec::new();
    for attr in attrs {
        attribute_paths(path, &attr.meta, false, &mut path_attr, &mut cfg_paths);
    }
    (path_attr, cfg_paths)
}

fn attribute_paths(
    path: &Path,
    meta: &Meta,
    conditional: bool,
    path_attr: &mut Option<String>,
    cfg_paths: &mut Vec<String>,
) {
    if path_is(meta.path(), "path") {
        let Meta::NameValue(value) = meta else {
            panic!("unresolved module path attribute in {}", path.display());
        };
        let syn::Expr::Lit(expr) = &value.value else {
            panic!("unresolved module path attribute in {}", path.display());
        };
        let Lit::Str(lit) = &expr.lit else {
            panic!("unresolved module path attribute in {}", path.display());
        };
        if conditional {
            cfg_paths.push(lit.value());
        } else {
            *path_attr = Some(lit.value());
        }
        return;
    }
    if !path_is(meta.path(), "cfg_attr") {
        return;
    }
    let Meta::List(list) = meta else {
        panic!("unparsed cfg_attr in {}", path.display());
    };
    let parser = Punctuated::<Meta, syn::Token![,]>::parse_terminated;
    let parts = parser
        .parse2(list.tokens.clone())
        .unwrap_or_else(|_| panic!("unparsed cfg_attr in {}", path.display()));
    for part in parts.iter().skip(1) {
        attribute_paths(path, part, true, path_attr, cfg_paths);
    }
}

fn collect_includes(
    path: &Path,
    file: &File,
    bindings: &CensusBindings,
    found: &mut Vec<(PathBuf, ModDir)>,
) {
    IncludeWalk {
        path,
        bindings,
        found,
    }
    .visit_file(file);
}

struct IncludeWalk<'a> {
    path: &'a Path,
    bindings: &'a CensusBindings,
    found: &'a mut Vec<(PathBuf, ModDir)>,
}

impl Visit<'_> for IncludeWalk<'_> {
    fn visit_macro(&mut self, mac: &Macro) {
        if macro_is_include(mac, self.bindings) {
            self.found
                .push((resolve_include(self.path, mac), ModDir::Either));
        } else {
            collect_includes_in_tokens(self.path, mac.tokens.clone(), self.bindings, self.found);
        }
        visit::visit_macro(self, mac);
    }

    fn visit_item(&mut self, item: &Item) {
        if let Item::Verbatim(tokens) = item {
            collect_includes_in_tokens(self.path, tokens.clone(), self.bindings, self.found);
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        if let ImplItem::Verbatim(tokens) = item {
            collect_includes_in_tokens(self.path, tokens.clone(), self.bindings, self.found);
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        if let TraitItem::Verbatim(tokens) = item {
            collect_includes_in_tokens(self.path, tokens.clone(), self.bindings, self.found);
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        if let ForeignItem::Verbatim(tokens) = item {
            collect_includes_in_tokens(self.path, tokens.clone(), self.bindings, self.found);
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Verbatim(tokens) = expr {
            collect_includes_in_tokens(self.path, tokens.clone(), self.bindings, self.found);
        }
        visit::visit_expr(self, expr);
    }
}

fn collect_includes_in_tokens(
    path: &Path,
    tokens: TokenStream,
    bindings: &CensusBindings,
    found: &mut Vec<(PathBuf, ModDir)>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let Some((segments, bang)) = macro_path_at(&trees, i) {
            if path_is_include(&segments, bindings) {
                let relative = match trees.get(bang + 1) {
                    Some(TokenTree::Group(group)) => literal_include_arg(group.stream(), path),
                    _ => unresolved_include(path, 0),
                };
                found.push((existing_include(path, &relative), ModDir::Either));
                i = bang + 2;
                continue;
            }
        }
        if let TokenTree::Group(group) = &trees[i] {
            collect_includes_in_tokens(path, group.stream(), bindings, found);
        }
        i += 1;
    }
}

fn macro_is_include(mac: &Macro, bindings: &CensusBindings) -> bool {
    let segs: Vec<String> = mac
        .path
        .segments
        .iter()
        .map(|seg| unraw(&seg.ident))
        .collect();
    path_is_include(&segs, bindings)
}

fn resolve_include(path: &Path, mac: &Macro) -> PathBuf {
    existing_include(path, &literal_include_arg(mac.tokens.clone(), path))
}

fn literal_include_arg(tokens: TokenStream, path: &Path) -> String {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    match trees.as_slice() {
        [TokenTree::Literal(lit)] => syn::parse_str::<syn::LitStr>(&lit.to_string())
            .map(|value| value.value())
            .unwrap_or_else(|_| unresolved_include(path, 0)),
        _ => unresolved_include(path, 0),
    }
}

fn existing_include(path: &Path, relative: &str) -> PathBuf {
    let dir = path.parent().expect("a parent directory");
    let candidate = dir.join(relative);
    if !candidate.is_file() {
        panic!(
            "missing include {} from {}",
            candidate.display(),
            path.display()
        );
    }
    candidate
}

pub(super) fn census_use_items(text: &str) -> Vec<CensusUseItem> {
    census_use_items_from_file(&parse_census_file(text))
}

fn census_use_items_from_file(file: &File) -> Vec<CensusUseItem> {
    let mut out = Vec::new();
    UseWalk { out: &mut out }.visit_file(file);
    out
}

struct UseWalk<'a> {
    out: &'a mut Vec<CensusUseItem>,
}

impl Visit<'_> for UseWalk<'_> {
    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        collect_use_tree(&item.tree, "", self.out);
        visit::visit_item_use(self, item);
    }

    fn visit_macro(&mut self, mac: &Macro) {
        collect_uses_in_tokens(mac.tokens.clone(), self.out);
        visit::visit_macro(self, mac);
    }

    fn visit_item(&mut self, item: &Item) {
        if let Item::Verbatim(tokens) = item {
            collect_uses_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        if let ImplItem::Verbatim(tokens) = item {
            collect_uses_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        if let TraitItem::Verbatim(tokens) = item {
            collect_uses_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        if let ForeignItem::Verbatim(tokens) = item {
            collect_uses_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Verbatim(tokens) = expr {
            collect_uses_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_expr(self, expr);
    }
}

fn collect_use_tree(tree: &UseTree, prefix: &str, out: &mut Vec<CensusUseItem>) {
    match tree {
        UseTree::Path(path) => {
            let next = join_use_path(prefix, &unraw(&path.ident));
            collect_use_tree(&path.tree, &next, out);
        }
        UseTree::Name(name) => {
            let ident = unraw(&name.ident);
            let path = join_use_path(prefix, &ident);
            let binding = if ident == "self" && !prefix.is_empty() {
                prefix.rsplit("::").next().map(str::to_string)
            } else {
                Some(ident)
            };
            out.push(CensusUseItem {
                path,
                binding,
                glob: false,
            });
        }
        UseTree::Rename(rename) => {
            let ident = unraw(&rename.ident);
            let path = join_use_path(prefix, &ident);
            let alias = unraw(&rename.rename);
            out.push(CensusUseItem {
                path,
                binding: (alias != "_").then_some(alias),
                glob: false,
            });
        }
        UseTree::Glob(_) => {
            if !prefix.is_empty() {
                out.push(CensusUseItem {
                    path: prefix.to_string(),
                    binding: None,
                    glob: true,
                });
            }
        }
        UseTree::Group(group) => {
            for item in &group.items {
                collect_use_tree(item, prefix, out);
            }
        }
    }
}

fn join_use_path(prefix: &str, name: &str) -> String {
    let name = name.trim_start_matches("r#");
    if prefix.is_empty() {
        name.to_string()
    } else if name == "self" {
        prefix.to_string()
    } else {
        format!("{prefix}::{name}")
    }
}

fn strip_leading_colons(trees: &[TokenTree]) -> (&[TokenTree], bool) {
    if matches!(trees.first(), Some(TokenTree::Punct(p)) if p.as_char() == ':')
        && matches!(trees.get(1), Some(TokenTree::Punct(p)) if p.as_char() == ':')
    {
        (&trees[2..], true)
    } else {
        (trees, false)
    }
}

/// Parse a Rust `use` tree directly from tokens, including grouped absolute
/// paths (`use {::tokio::net as n};`) that `syn` emits as `Item::Verbatim`.
/// Any syntax this parser cannot prove fails closed (`Err(())`). Deleting the
/// `Verbatim` / absolute-group handling fails
/// `census_handles_verbatim_grouped_absolute_imports_and_paths`.
fn parse_use_tree_tokens(
    trees: &[TokenTree],
    prefix: &str,
    out: &mut Vec<CensusUseItem>,
) -> Result<(), ()> {
    let (trees, had_leading_colon) = strip_leading_colons(trees);
    if (had_leading_colon && !prefix.is_empty()) || trees.is_empty() {
        return Err(());
    }
    if matches!(&trees[0], TokenTree::Punct(p) if p.as_char() == '*') {
        if trees.len() != 1 || prefix.is_empty() {
            return Err(());
        }
        out.push(CensusUseItem {
            path: prefix.to_string(),
            binding: None,
            glob: true,
        });
        return Ok(());
    }
    if let TokenTree::Group(group) = &trees[0] {
        if group.delimiter() != proc_macro2::Delimiter::Brace || trees.len() != 1 {
            return Err(());
        }
        let inner: Vec<TokenTree> = group.stream().into_iter().collect();
        let mut start = 0;
        for i in 0..=inner.len() {
            let is_comma =
                i < inner.len() && matches!(&inner[i], TokenTree::Punct(p) if p.as_char() == ',');
            if is_comma || i == inner.len() {
                let slice = &inner[start..i];
                if !slice.is_empty() {
                    parse_use_tree_tokens(slice, prefix, out)?;
                } else if is_comma {
                    return Err(());
                }
                start = i + 1;
            }
        }
        return Ok(());
    }
    let TokenTree::Ident(ident) = &trees[0] else {
        return Err(());
    };
    let ident_str = unraw(ident);
    match trees.get(1) {
        None => {
            let path = join_use_path(prefix, &ident_str);
            let binding = if ident_str == "self" && !prefix.is_empty() {
                prefix.rsplit("::").next().map(str::to_string)
            } else {
                Some(ident_str)
            };
            out.push(CensusUseItem {
                path,
                binding,
                glob: false,
            });
            Ok(())
        }
        Some(TokenTree::Punct(p)) if p.as_char() == ':' => {
            if !matches!(trees.get(2), Some(TokenTree::Punct(p2)) if p2.as_char() == ':') {
                return Err(());
            }
            let next = join_use_path(prefix, &ident_str);
            parse_use_tree_tokens(&trees[3..], &next, out)
        }
        Some(TokenTree::Ident(kw)) if kw == "as" => {
            if trees.len() != 3 {
                return Err(());
            }
            let TokenTree::Ident(rename) = &trees[2] else {
                return Err(());
            };
            let path = join_use_path(prefix, &ident_str);
            let alias = unraw(rename);
            out.push(CensusUseItem {
                path,
                binding: (alias != "_").then_some(alias),
                glob: false,
            });
            Ok(())
        }
        _ => Err(()),
    }
}

fn collect_uses_in_tokens(tokens: TokenStream, out: &mut Vec<CensusUseItem>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if matches!(&trees[i], TokenTree::Ident(ident) if ident == "use") {
            if matches!(trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '<') {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < trees.len() {
                if matches!(&trees[j], TokenTree::Punct(p) if p.as_char() == ';') {
                    break;
                }
                j += 1;
            }
            if j >= trees.len() {
                panic!("unparsed use tree");
            }
            parse_use_tree_tokens(&trees[i + 1..j], "", out)
                .unwrap_or_else(|()| panic!("unparsed use tree"));
            i = j + 1;
            continue;
        }
        if let TokenTree::Group(group) = &trees[i] {
            collect_uses_in_tokens(group.stream(), out);
        }
        i += 1;
    }
}

pub(super) fn census_extern_crates(text: &str) -> Vec<(String, String)> {
    census_extern_crates_from_file(&parse_census_file(text))
}

fn census_extern_crates_from_file(file: &File) -> Vec<(String, String)> {
    let mut out = Vec::new();
    ExternWalk { out: &mut out }.visit_file(file);
    out
}

struct ExternWalk<'a> {
    out: &'a mut Vec<(String, String)>,
}

impl Visit<'_> for ExternWalk<'_> {
    fn visit_item_extern_crate(&mut self, item: &syn::ItemExternCrate) {
        let name = unraw(&item.ident);
        let alias = item
            .rename
            .as_ref()
            .map(|(_, ident)| unraw(ident))
            .unwrap_or_else(|| name.clone());
        let target = if name == "self" {
            "crate".to_string()
        } else {
            name
        };
        if alias != "_" {
            self.out.push((alias, target));
        }
        visit::visit_item_extern_crate(self, item);
    }

    fn visit_macro(&mut self, mac: &Macro) {
        collect_extern_in_tokens(mac.tokens.clone(), self.out);
        visit::visit_macro(self, mac);
    }

    fn visit_item(&mut self, item: &Item) {
        if let Item::Verbatim(tokens) = item {
            collect_extern_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        if let ImplItem::Verbatim(tokens) = item {
            collect_extern_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        if let TraitItem::Verbatim(tokens) = item {
            collect_extern_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        if let ForeignItem::Verbatim(tokens) = item {
            collect_extern_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Verbatim(tokens) = expr {
            collect_extern_in_tokens(tokens.clone(), self.out);
        }
        visit::visit_expr(self, expr);
    }
}

fn collect_extern_in_tokens(tokens: TokenStream, out: &mut Vec<(String, String)>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_extern_in_tokens(group.stream(), out);
        }
        if matches!(&trees[i], TokenTree::Ident(ident) if ident == "extern")
            && matches!(trees.get(i + 1), Some(TokenTree::Ident(ident)) if ident == "crate")
        {
            let Some(TokenTree::Ident(name)) = trees.get(i + 2) else {
                panic!("unparsed extern crate");
            };
            let mut alias = unraw(name);
            let mut cursor = i + 3;
            if matches!(trees.get(cursor), Some(TokenTree::Ident(ident)) if ident == "as") {
                let Some(TokenTree::Ident(renamed)) = trees.get(cursor + 1) else {
                    panic!("unparsed extern crate");
                };
                alias = unraw(renamed);
                cursor += 2;
            }
            if !matches!(trees.get(cursor), Some(TokenTree::Punct(p)) if p.as_char() == ';') {
                panic!("unparsed extern crate");
            }
            let target = if unraw(name) == "self" {
                "crate".to_string()
            } else {
                unraw(name)
            };
            if alias != "_" {
                out.push((alias, target));
            }
        }
        i += 1;
    }
}

pub(super) fn census_idents_and_paths(text: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let file = parse_census_file(text);
    let mut idents = Vec::new();
    let mut paths = Vec::new();
    PathWalk {
        idents: &mut idents,
        paths: &mut paths,
    }
    .visit_file(&file);
    (idents, paths)
}

struct PathWalk<'a> {
    idents: &'a mut Vec<String>,
    paths: &'a mut Vec<Vec<String>>,
}

impl Visit<'_> for PathWalk<'_> {
    fn visit_attribute(&mut self, attr: &Attribute) {
        if path_is(attr.path(), "doc") {
            return;
        }
        visit::visit_attribute(self, attr);
    }

    fn visit_meta(&mut self, meta: &Meta) {
        if path_is(meta.path(), "doc") {
            return;
        }
        visit::visit_meta(self, meta);
    }

    fn visit_meta_list(&mut self, list: &syn::MetaList) {
        if path_is(&list.path, "doc") {
            return;
        }
        if path_is(&list.path, "cfg_attr") {
            let parser = Punctuated::<Meta, syn::Token![,]>::parse_terminated;
            if let Ok(parts) = parser.parse2(list.tokens.clone()) {
                for part in &parts {
                    self.visit_meta(part);
                }
                return;
            }
        }
        collect_paths_in_tokens(list.tokens.clone(), self.idents, self.paths);
        visit::visit_meta_list(self, list);
    }

    fn visit_path(&mut self, path: &syn::Path) {
        let segments: Vec<String> = path.segments.iter().map(|seg| unraw(&seg.ident)).collect();
        if let Some(first) = segments.first() {
            self.idents.push(first.clone());
        }
        if segments.len() > 1 {
            self.paths.push(segments);
        }
        visit::visit_path(self, path);
    }

    fn visit_ident(&mut self, ident: &proc_macro2::Ident) {
        self.idents.push(unraw(ident));
    }

    fn visit_macro(&mut self, mac: &Macro) {
        collect_paths_in_tokens(mac.tokens.clone(), self.idents, self.paths);
        visit::visit_macro(self, mac);
    }

    fn visit_item(&mut self, item: &Item) {
        if let Item::Verbatim(tokens) = item {
            collect_paths_in_tokens(tokens.clone(), self.idents, self.paths);
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        if let ImplItem::Verbatim(tokens) = item {
            collect_paths_in_tokens(tokens.clone(), self.idents, self.paths);
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        if let TraitItem::Verbatim(tokens) = item {
            collect_paths_in_tokens(tokens.clone(), self.idents, self.paths);
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        if let ForeignItem::Verbatim(tokens) = item {
            collect_paths_in_tokens(tokens.clone(), self.idents, self.paths);
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Verbatim(tokens) = expr {
            collect_paths_in_tokens(tokens.clone(), self.idents, self.paths);
        }
        visit::visit_expr(self, expr);
    }

    fn visit_pat(&mut self, pat: &Pat) {
        if let Pat::Verbatim(tokens) = pat {
            collect_paths_in_tokens(tokens.clone(), self.idents, self.paths);
        }
        visit::visit_pat(self, pat);
    }

    fn visit_type(&mut self, ty: &syn::Type) {
        if let syn::Type::Verbatim(tokens) = ty {
            collect_paths_in_tokens(tokens.clone(), self.idents, self.paths);
        }
        visit::visit_type(self, ty);
    }

    fn visit_type_param_bound(&mut self, bound: &syn::TypeParamBound) {
        if let syn::TypeParamBound::Verbatim(tokens) = bound {
            collect_paths_in_tokens(tokens.clone(), self.idents, self.paths);
        }
        visit::visit_type_param_bound(self, bound);
    }
}

fn collect_paths_in_tokens(
    tokens: TokenStream,
    idents: &mut Vec<String>,
    paths: &mut Vec<Vec<String>>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_paths_in_tokens(group.stream(), idents, paths);
        }
        if let TokenTree::Ident(ident) = &trees[i] {
            idents.push(unraw(ident));
            let mut segments = vec![unraw(ident)];
            let mut j = i + 1;
            while matches!(trees.get(j), Some(TokenTree::Punct(p)) if p.as_char() == ':')
                && matches!(trees.get(j + 1), Some(TokenTree::Punct(p)) if p.as_char() == ':')
            {
                let Some(TokenTree::Ident(next)) = trees.get(j + 2) else {
                    break;
                };
                let next_name = unraw(next);
                idents.push(next_name.clone());
                segments.push(next_name);
                j += 3;
            }
            if segments.len() > 1 {
                paths.push(segments);
            }
            i = j;
            continue;
        }
        i += 1;
    }
}

/// Parse leading outer attributes (`#[...]`) from a `syn::*::Verbatim` token
/// stream (such as `#[cfg(test)] use {::tokio::net as n};`, macro 2.0 items,
/// or `become` expressions). Unparseable leading tokens fail closed by
/// returning no attributes so unknown code stays in production. Deleting this
/// fails `test_item_filter_strips_cfg_test_generics_and_verbatim_items` and
/// `census_excludes_test_only_generics_and_verbatim_items`.
fn verbatim_outer_attrs(tokens: &TokenStream) -> Vec<Attribute> {
    let parser = |input: syn::parse::ParseStream<'_>| -> syn::Result<Vec<Attribute>> {
        let attrs = input.call(Attribute::parse_outer)?;
        let _rest: TokenStream = input.parse()?;
        Ok(attrs)
    };
    parser.parse2(tokens.clone()).unwrap_or_default()
}

fn item_attrs(item: &Item) -> Cow<'_, [Attribute]> {
    match item {
        Item::Const(item) => Cow::Borrowed(&item.attrs),
        Item::Enum(item) => Cow::Borrowed(&item.attrs),
        Item::ExternCrate(item) => Cow::Borrowed(&item.attrs),
        Item::Fn(item) => Cow::Borrowed(&item.attrs),
        Item::ForeignMod(item) => Cow::Borrowed(&item.attrs),
        Item::Impl(item) => Cow::Borrowed(&item.attrs),
        Item::Macro(item) => Cow::Borrowed(&item.attrs),
        Item::Mod(item) => Cow::Borrowed(&item.attrs),
        Item::Static(item) => Cow::Borrowed(&item.attrs),
        Item::Struct(item) => Cow::Borrowed(&item.attrs),
        Item::Trait(item) => Cow::Borrowed(&item.attrs),
        Item::TraitAlias(item) => Cow::Borrowed(&item.attrs),
        Item::Type(item) => Cow::Borrowed(&item.attrs),
        Item::Union(item) => Cow::Borrowed(&item.attrs),
        Item::Use(item) => Cow::Borrowed(&item.attrs),
        Item::Verbatim(tokens) => Cow::Owned(verbatim_outer_attrs(tokens)),
        _ => Cow::Borrowed(&[]),
    }
}

fn impl_item_attrs(item: &ImplItem) -> Cow<'_, [Attribute]> {
    match item {
        ImplItem::Const(item) => Cow::Borrowed(&item.attrs),
        ImplItem::Fn(item) => Cow::Borrowed(&item.attrs),
        ImplItem::Type(item) => Cow::Borrowed(&item.attrs),
        ImplItem::Macro(item) => Cow::Borrowed(&item.attrs),
        ImplItem::Verbatim(tokens) => Cow::Owned(verbatim_outer_attrs(tokens)),
        _ => Cow::Borrowed(&[]),
    }
}

fn trait_item_attrs(item: &TraitItem) -> Cow<'_, [Attribute]> {
    match item {
        TraitItem::Const(item) => Cow::Borrowed(&item.attrs),
        TraitItem::Fn(item) => Cow::Borrowed(&item.attrs),
        TraitItem::Type(item) => Cow::Borrowed(&item.attrs),
        TraitItem::Macro(item) => Cow::Borrowed(&item.attrs),
        TraitItem::Verbatim(tokens) => Cow::Owned(verbatim_outer_attrs(tokens)),
        _ => Cow::Borrowed(&[]),
    }
}

fn foreign_item_attrs(item: &ForeignItem) -> Cow<'_, [Attribute]> {
    match item {
        ForeignItem::Fn(item) => Cow::Borrowed(&item.attrs),
        ForeignItem::Static(item) => Cow::Borrowed(&item.attrs),
        ForeignItem::Type(item) => Cow::Borrowed(&item.attrs),
        ForeignItem::Macro(item) => Cow::Borrowed(&item.attrs),
        ForeignItem::Verbatim(tokens) => Cow::Owned(verbatim_outer_attrs(tokens)),
        _ => Cow::Borrowed(&[]),
    }
}

fn expr_attrs(expr: &Expr) -> Cow<'_, [Attribute]> {
    match expr {
        Expr::Array(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Assign(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Async(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Await(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Binary(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Block(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Break(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Call(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Cast(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Closure(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Const(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Continue(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Field(inner) => Cow::Borrowed(&inner.attrs),
        Expr::ForLoop(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Group(inner) => Cow::Borrowed(&inner.attrs),
        Expr::If(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Index(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Infer(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Let(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Lit(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Loop(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Macro(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Match(inner) => Cow::Borrowed(&inner.attrs),
        Expr::MethodCall(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Paren(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Path(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Range(inner) => Cow::Borrowed(&inner.attrs),
        Expr::RawAddr(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Reference(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Repeat(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Return(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Struct(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Try(inner) => Cow::Borrowed(&inner.attrs),
        Expr::TryBlock(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Tuple(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Unary(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Unsafe(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Verbatim(tokens) => Cow::Owned(verbatim_outer_attrs(tokens)),
        Expr::While(inner) => Cow::Borrowed(&inner.attrs),
        Expr::Yield(inner) => Cow::Borrowed(&inner.attrs),
        _ => Cow::Borrowed(&[]),
    }
}

fn pat_attrs(pat: &Pat) -> Cow<'_, [Attribute]> {
    match pat {
        Pat::Const(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Ident(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Lit(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Macro(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Or(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Paren(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Path(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Range(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Reference(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Rest(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Slice(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Struct(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Tuple(inner) => Cow::Borrowed(&inner.attrs),
        Pat::TupleStruct(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Type(inner) => Cow::Borrowed(&inner.attrs),
        Pat::Verbatim(tokens) => Cow::Owned(verbatim_outer_attrs(tokens)),
        Pat::Wild(inner) => Cow::Borrowed(&inner.attrs),
        _ => Cow::Borrowed(&[]),
    }
}

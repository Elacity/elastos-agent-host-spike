//! Syn visitors for the start census and the no-TCP tripwire.
//!
//! Production files are parsed as Rust. Test-only items are found from
//! `#[cfg(test)]` attributes, module files from `mod` and `include!`, and
//! macro bodies from their token streams. A parse or include the visitor
//! cannot read panics.

use std::collections::BTreeSet;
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

use super::{resolve_module_files, unparsed_module, unresolved_include, ModDir};

pub(super) fn parse_census_file(text: &str) -> File {
    syn::parse_file(text).unwrap_or_else(|err| panic!("unmatched delimiter: {err}"))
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
    let file = parse_census_file(text);
    if attrs_are_test_only(&file.attrs) {
        return std::iter::once(0..text.len()).collect();
    }
    let mut ranges = TestRanges { ranges: Vec::new() };
    ranges.visit_file(&file);
    ranges.ranges
}

pub(super) fn without_test_items(text: &str) -> String {
    let mut ranges = test_item_ranges(text);
    ranges.sort_by_key(|range| range.start);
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
    ranges: Vec<std::ops::Range<usize>>,
}

impl TestRanges {
    fn take(&mut self, span: proc_macro2::Span, attrs: &[Attribute]) {
        self.ranges.push(span_with_attrs(span, attrs));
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
        self.ranges.push(range);
    }

    fn visit_punctuated<'ast, T, FAttrs, FVisit>(
        &mut self,
        list: &'ast Punctuated<T, syn::Token![,]>,
        get_attrs: FAttrs,
        mut visit_elem: FVisit,
    ) where
        T: Spanned,
        FAttrs: Fn(&'ast T) -> &'ast [Attribute],
        FVisit: FnMut(&mut Self, &'ast T),
    {
        for pair in list.pairs() {
            let (elem, comma) = match pair {
                syn::punctuated::Pair::Punctuated(elem, comma) => (elem, Some(comma)),
                syn::punctuated::Pair::End(elem) => (elem, None),
            };
            let attrs = get_attrs(elem);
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
        if attrs_are_test_only(attrs) {
            self.take(item.span(), attrs);
            return;
        }
        visit::visit_item(self, item);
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
        if attrs_are_test_only(attrs) {
            self.take(item.span(), attrs);
            return;
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        let attrs = trait_item_attrs(item);
        if attrs_are_test_only(attrs) {
            self.take(item.span(), attrs);
            return;
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        let attrs = foreign_item_attrs(item);
        if attrs_are_test_only(attrs) {
            self.take(item.span(), attrs);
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
                if attrs_are_test_only(attrs) {
                    self.take_with_punct(expr.span(), attrs, semi.as_ref());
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
        if attrs_are_test_only(attrs) {
            self.take(expr.span(), attrs);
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
        if attrs_are_test_only(attrs) {
            self.take(pat.span(), attrs);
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

pub(super) fn children(path: &Path, kind: ModDir, text: &str) -> Vec<(PathBuf, ModDir)> {
    let file = parse_census_file(text);
    refuse_macro_include_or_mod(path, &file);
    let aliases = include_aliases(&file);
    let mut found = Vec::new();
    collect_mod_children(path, kind, &file.items, &[], &mut found);
    collect_includes(path, &file, &aliases, &mut found);
    found
}

fn refuse_macro_include_or_mod(path: &Path, file: &File) {
    let aliases = include_aliases(file);
    MacroRefuse {
        path,
        aliases: &aliases,
    }
    .visit_file(file);
}

struct MacroRefuse<'a> {
    path: &'a Path,
    aliases: &'a BTreeSet<String>,
}

impl Visit<'_> for MacroRefuse<'_> {
    fn visit_item_macro(&mut self, item: &syn::ItemMacro) {
        if path_is(&item.mac.path, "macro_rules")
            && tokens_have_mod_or_include(item.mac.tokens.clone(), self.aliases)
        {
            unparsed_module(self.path, 0);
        }
        visit::visit_item_macro(self, item);
    }
}

fn tokens_have_mod_or_include(tokens: TokenStream, aliases: &BTreeSet<String>) -> bool {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Group(group) if tokens_have_mod_or_include(group.stream(), aliases) => {
                return true;
            }
            TokenTree::Ident(ident) => {
                if ident_is(ident, "mod") {
                    return true;
                }
                let name = unraw(ident);
                if (name == "include" || aliases.contains(&name))
                    && matches!(trees.get(i + 1), Some(TokenTree::Punct(punct)) if punct.as_char() == '!')
                {
                    return true;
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

fn include_aliases(file: &File) -> BTreeSet<String> {
    let mut aliases = BTreeSet::new();
    aliases.insert("include".to_string());
    let items = census_use_items_from_file(file);
    loop {
        let mut grew = false;
        for item in &items {
            if item.glob {
                continue;
            }
            let Some(binding) = &item.binding else {
                continue;
            };
            let binding = binding.strip_prefix("r#").unwrap_or(binding);
            if aliases.contains(binding) {
                continue;
            }
            if is_include_path(&item.path) || aliases.contains(&item.path) {
                aliases.insert(binding.to_string());
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    aliases.remove("include");
    aliases
}

fn is_include_path(path: &str) -> bool {
    matches!(path, "include" | "std::include" | "core::include")
}

fn collect_includes(
    path: &Path,
    file: &File,
    aliases: &BTreeSet<String>,
    found: &mut Vec<(PathBuf, ModDir)>,
) {
    IncludeWalk {
        path,
        aliases,
        found,
    }
    .visit_file(file);
}

struct IncludeWalk<'a> {
    path: &'a Path,
    aliases: &'a BTreeSet<String>,
    found: &'a mut Vec<(PathBuf, ModDir)>,
}

impl Visit<'_> for IncludeWalk<'_> {
    fn visit_macro(&mut self, mac: &Macro) {
        if macro_is_include(mac, self.aliases) {
            self.found
                .push((resolve_include(self.path, mac), ModDir::Either));
        } else {
            collect_includes_in_tokens(self.path, mac.tokens.clone(), self.aliases, self.found);
        }
        visit::visit_macro(self, mac);
    }
}

fn collect_includes_in_tokens(
    path: &Path,
    tokens: TokenStream,
    aliases: &BTreeSet<String>,
    found: &mut Vec<(PathBuf, ModDir)>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_includes_in_tokens(path, group.stream(), aliases, found);
        }
        if include_bang_at(&trees, i, aliases) {
            let relative = include_literal_from_tokens(&trees, i, path);
            found.push((existing_include(path, &relative), ModDir::Either));
        }
        i += 1;
    }
}

fn include_bang_at(trees: &[TokenTree], i: usize, aliases: &BTreeSet<String>) -> bool {
    let TokenTree::Ident(ident) = &trees[i] else {
        return false;
    };
    let name = unraw(ident);
    let bare = name == "include" || aliases.contains(&name);
    if bare {
        return matches!(trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
            && !matches!(trees.get(i + 2), Some(TokenTree::Punct(p)) if p.as_char() == '=');
    }
    false
}

fn include_literal_from_tokens(trees: &[TokenTree], i: usize, path: &Path) -> String {
    let bang = if matches!(trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!') {
        i + 1
    } else {
        unresolved_include(path, 0);
    };
    match trees.get(bang + 1) {
        Some(TokenTree::Group(group)) => literal_include_arg(group.stream(), path),
        _ => unresolved_include(path, 0),
    }
}

fn macro_is_include(mac: &Macro, aliases: &BTreeSet<String>) -> bool {
    let segs: Vec<String> = mac
        .path
        .segments
        .iter()
        .map(|seg| unraw(&seg.ident))
        .collect();
    match segs.as_slice() {
        [name] => name == "include" || aliases.contains(name),
        [root, name] if (root == "std" || root == "core") && name == "include" => true,
        _ => false,
    }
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

use super::CensusUseItem;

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

fn collect_uses_in_tokens(tokens: TokenStream, out: &mut Vec<CensusUseItem>) {
    let trees: Vec<TokenTree> = tokens.clone().into_iter().collect();
    for tree in &trees {
        if let TokenTree::Group(group) = tree {
            collect_uses_in_tokens(group.stream(), out);
        }
    }
    let mut i = 0;
    while i < trees.len() {
        if matches!(&trees[i], TokenTree::Ident(ident) if ident_is(ident, "use")) {
            if matches!(trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '<') {
                i += 1;
                continue;
            }
            let mut rest = TokenStream::new();
            let mut j = i + 1;
            while j < trees.len() {
                if matches!(&trees[j], TokenTree::Punct(p) if p.as_char() == ';') {
                    break;
                }
                rest.extend(std::iter::once(trees[j].clone()));
                j += 1;
            }
            if j >= trees.len() {
                panic!("unparsed use tree");
            }
            let parsed =
                syn::parse2::<UseTree>(rest).unwrap_or_else(|_| panic!("unparsed use tree"));
            collect_use_tree(&parsed, "", out);
            i = j + 1;
            continue;
        }
        i += 1;
    }
}

pub(super) fn census_extern_crates(text: &str) -> Vec<(String, String)> {
    let file = parse_census_file(text);
    let mut out = Vec::new();
    ExternWalk { out: &mut out }.visit_file(&file);
    collect_extern_in_file_macros(&file, &mut out);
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
}

fn collect_extern_in_file_macros(file: &File, out: &mut Vec<(String, String)>) {
    struct MacroExtern<'a> {
        out: &'a mut Vec<(String, String)>,
    }
    impl Visit<'_> for MacroExtern<'_> {
        fn visit_macro(&mut self, mac: &Macro) {
            collect_extern_in_tokens(mac.tokens.clone(), self.out);
            visit::visit_macro(self, mac);
        }
    }
    MacroExtern { out }.visit_file(file);
}

fn collect_extern_in_tokens(tokens: TokenStream, out: &mut Vec<(String, String)>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_extern_in_tokens(group.stream(), out);
        }
        if matches!(&trees[i], TokenTree::Ident(ident) if ident_is(ident, "extern"))
            && matches!(trees.get(i + 1), Some(TokenTree::Ident(ident)) if ident_is(ident, "crate"))
        {
            let Some(TokenTree::Ident(name)) = trees.get(i + 2) else {
                panic!("unparsed extern crate");
            };
            let mut alias = unraw(name);
            let mut cursor = i + 3;
            if matches!(trees.get(cursor), Some(TokenTree::Ident(ident)) if ident_is(ident, "as")) {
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
    collect_paths_in_file_macros(&file, &mut idents, &mut paths);
    (idents, paths)
}

struct PathWalk<'a> {
    idents: &'a mut Vec<String>,
    paths: &'a mut Vec<Vec<String>>,
}

impl Visit<'_> for PathWalk<'_> {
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
}

fn collect_paths_in_file_macros(
    file: &File,
    idents: &mut Vec<String>,
    paths: &mut Vec<Vec<String>>,
) {
    struct MacroPaths<'a> {
        idents: &'a mut Vec<String>,
        paths: &'a mut Vec<Vec<String>>,
    }
    impl Visit<'_> for MacroPaths<'_> {
        fn visit_macro(&mut self, mac: &Macro) {
            collect_paths_in_tokens(mac.tokens.clone(), self.idents, self.paths);
            visit::visit_macro(self, mac);
        }
    }
    MacroPaths { idents, paths }.visit_file(file);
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
                segments.push(unraw(next));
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

fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::ExternCrate(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::ForeignMod(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::TraitAlias(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Union(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        Item::Verbatim(_) => &[],
        _ => &[],
    }
}

fn impl_item_attrs(item: &ImplItem) -> &[Attribute] {
    match item {
        ImplItem::Const(item) => &item.attrs,
        ImplItem::Fn(item) => &item.attrs,
        ImplItem::Type(item) => &item.attrs,
        ImplItem::Macro(item) => &item.attrs,
        ImplItem::Verbatim(_) => &[],
        _ => &[],
    }
}

fn trait_item_attrs(item: &TraitItem) -> &[Attribute] {
    match item {
        TraitItem::Const(item) => &item.attrs,
        TraitItem::Fn(item) => &item.attrs,
        TraitItem::Type(item) => &item.attrs,
        TraitItem::Macro(item) => &item.attrs,
        TraitItem::Verbatim(_) => &[],
        _ => &[],
    }
}

fn foreign_item_attrs(item: &ForeignItem) -> &[Attribute] {
    match item {
        ForeignItem::Fn(item) => &item.attrs,
        ForeignItem::Static(item) => &item.attrs,
        ForeignItem::Type(item) => &item.attrs,
        ForeignItem::Macro(item) => &item.attrs,
        ForeignItem::Verbatim(_) => &[],
        _ => &[],
    }
}

fn expr_attrs(expr: &Expr) -> &[Attribute] {
    match expr {
        Expr::Array(inner) => &inner.attrs,
        Expr::Assign(inner) => &inner.attrs,
        Expr::Async(inner) => &inner.attrs,
        Expr::Await(inner) => &inner.attrs,
        Expr::Binary(inner) => &inner.attrs,
        Expr::Block(inner) => &inner.attrs,
        Expr::Break(inner) => &inner.attrs,
        Expr::Call(inner) => &inner.attrs,
        Expr::Cast(inner) => &inner.attrs,
        Expr::Closure(inner) => &inner.attrs,
        Expr::Const(inner) => &inner.attrs,
        Expr::Continue(inner) => &inner.attrs,
        Expr::Field(inner) => &inner.attrs,
        Expr::ForLoop(inner) => &inner.attrs,
        Expr::Group(inner) => &inner.attrs,
        Expr::If(inner) => &inner.attrs,
        Expr::Index(inner) => &inner.attrs,
        Expr::Infer(inner) => &inner.attrs,
        Expr::Let(inner) => &inner.attrs,
        Expr::Lit(inner) => &inner.attrs,
        Expr::Loop(inner) => &inner.attrs,
        Expr::Macro(inner) => &inner.attrs,
        Expr::Match(inner) => &inner.attrs,
        Expr::MethodCall(inner) => &inner.attrs,
        Expr::Paren(inner) => &inner.attrs,
        Expr::Path(inner) => &inner.attrs,
        Expr::Range(inner) => &inner.attrs,
        Expr::RawAddr(inner) => &inner.attrs,
        Expr::Reference(inner) => &inner.attrs,
        Expr::Repeat(inner) => &inner.attrs,
        Expr::Return(inner) => &inner.attrs,
        Expr::Struct(inner) => &inner.attrs,
        Expr::Try(inner) => &inner.attrs,
        Expr::TryBlock(inner) => &inner.attrs,
        Expr::Tuple(inner) => &inner.attrs,
        Expr::Unary(inner) => &inner.attrs,
        Expr::Unsafe(inner) => &inner.attrs,
        Expr::Verbatim(_) => &[],
        Expr::While(inner) => &inner.attrs,
        Expr::Yield(inner) => &inner.attrs,
        _ => &[],
    }
}

fn pat_attrs(pat: &Pat) -> &[Attribute] {
    match pat {
        Pat::Const(inner) => &inner.attrs,
        Pat::Ident(inner) => &inner.attrs,
        Pat::Lit(inner) => &inner.attrs,
        Pat::Macro(inner) => &inner.attrs,
        Pat::Or(inner) => &inner.attrs,
        Pat::Paren(inner) => &inner.attrs,
        Pat::Path(inner) => &inner.attrs,
        Pat::Range(inner) => &inner.attrs,
        Pat::Reference(inner) => &inner.attrs,
        Pat::Rest(inner) => &inner.attrs,
        Pat::Slice(inner) => &inner.attrs,
        Pat::Struct(inner) => &inner.attrs,
        Pat::Tuple(inner) => &inner.attrs,
        Pat::TupleStruct(inner) => &inner.attrs,
        Pat::Type(inner) => &inner.attrs,
        Pat::Verbatim(_) => &[],
        Pat::Wild(inner) => &inner.attrs,
        _ => &[],
    }
}

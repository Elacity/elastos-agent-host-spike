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
pub(crate) type ModPath = Vec<String>;
pub(crate) type ScopeId = usize;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ScopedRawPath {
    pub(crate) leading_colon: bool,
    pub(crate) segments: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ScopeVis {
    /// Visible within `root` and every descendant module or block.
    /// `pub` / `pub(crate)` => `vec![]`, private in `M` => `M`,
    /// `pub(super)` in `M` => `parent(M)`.
    ModuleSubtree(ModPath),
    /// Visible only inside `owner` and its lexically nested blocks.
    BlockOnly(ScopeId),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum TargetPath {
    External(Vec<String>),
    Internal(Vec<String>),
    BlockMod(ScopeId, Vec<String>),
    Relative(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ScopedTarget {
    path: TargetPath,
    vis: ScopeVis,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScopeNode {
    module_path: ModPath,
    /// Lexical parent for block scopes; `None` for module scopes (inline
    /// `mod` does not inherit its parent's unqualified `use` bindings).
    lexical_parent: Option<ScopeId>,
    /// True for inline `mod` scopes declared inside a block (or nested inside
    /// one), which are addressed by `ScopeId` rather than `module_scopes`.
    block_local_mod: bool,
    bindings: BTreeMap<String, BTreeSet<ScopedTarget>>,
    /// Unconditional (`#[cfg]`-free) binding names declared directly in this
    /// scope. Stops lexical lookup so inner bindings shadow outer ones, while
    /// `#[cfg]`-gated inner bindings fail closed and still see enclosing scopes.
    shadowing_bindings: BTreeSet<String>,
    globs: BTreeSet<ScopedTarget>,
}

/// Module-, visibility-, and block-scoped alias graph for one Rust
/// compilation target. Both the networking tripwire and the module/include
/// walker resolve aliases through this single graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScopeGraph {
    scopes: Vec<ScopeNode>,
    module_scopes: BTreeMap<ModPath, ScopeId>,
    extern_prelude: BTreeMap<String, BTreeSet<TargetPath>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedScopeGraph {
    graph: ScopeGraph,
}

#[derive(Clone, Debug)]
pub(crate) struct IncludeMacroCall {
    pub(crate) scope: ScopeId,
    pub(crate) mod_path: ModPath,
    pub(crate) path: ScopedRawPath,
    pub(crate) tokens: TokenStream,
    pub(crate) in_test: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct MacroDefCheck {
    pub(crate) scope: ScopeId,
    pub(crate) has_mod: bool,
    pub(crate) macro_paths: Vec<ScopedRawPath>,
    pub(crate) in_test: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FileScanData {
    pub(crate) paths: Vec<(ScopeId, ScopedRawPath)>,
    pub(crate) scopes: Vec<ScopeId>,
    pub(crate) include_calls: Vec<IncludeMacroCall>,
    pub(crate) macro_defs: Vec<MacroDefCheck>,
}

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

pub(crate) fn parse_census_file(text: &str) -> File {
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

fn attrs_have_cfg(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| path_is(attr.path(), "cfg") || path_is(attr.path(), "cfg_attr"))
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

pub(super) fn mod_children(
    path: &Path,
    kind: ModDir,
    base_mod: &ModPath,
    file: &File,
) -> Vec<(PathBuf, ModDir, ModPath)> {
    let mut found = Vec::new();
    collect_mod_children(path, kind, base_mod, &file.items, &[], &mut found);
    found
}

/// Infer a Rust module path from a relative source file key when scanning an
/// in-memory `BTreeMap<String, String>` (or a non-target submodule root).
pub(crate) fn inferred_mod_path(file: &str) -> ModPath {
    let normalized = file.replace('\\', "/");
    let within_src = normalized
        .rsplit_once("/src/")
        .map(|(_, rest)| rest)
        .or_else(|| normalized.strip_prefix("src/"))
        .unwrap_or(normalized.as_str());
    let without_ext = within_src.strip_suffix(".rs").unwrap_or(within_src);
    let mut segs: Vec<String> = without_ext
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(str::to_string)
        .collect();
    if segs.len() == 1 && matches!(segs[0].as_str(), "lib" | "main") {
        return Vec::new();
    }
    if segs.last().map(String::as_str) == Some("mod")
        || (segs.len() > 1 && segs.last().map(String::as_str) == Some("main"))
    {
        segs.pop();
    }
    segs
}

/// True when a `use` imports an item with the same name as its own leading
/// crate/module (`use anyhow::anyhow;`, `use log::log;`,
/// `pub use model_provider_config::model_provider_config;`). That names a
/// value/macro inside `name`, not a module alias rewriting `name::*`.
fn is_self_item_import_segs(name: &str, segs: &[String]) -> bool {
    match segs {
        [only] => only == name,
        [first, .., last] => first == name && last == name,
        [] => true,
    }
}

fn append_target_segs(base: &TargetPath, tail: &[String]) -> TargetPath {
    match base {
        TargetPath::External(segs) => {
            let mut out = segs.clone();
            out.extend(tail.iter().cloned());
            TargetPath::External(out)
        }
        TargetPath::Internal(segs) => {
            let mut out = segs.clone();
            out.extend(tail.iter().cloned());
            TargetPath::Internal(out)
        }
        TargetPath::BlockMod(scope, segs) => {
            let mut out = segs.clone();
            out.extend(tail.iter().cloned());
            TargetPath::BlockMod(*scope, out)
        }
        TargetPath::Relative(segs) => {
            let mut out = segs.clone();
            out.extend(tail.iter().cloned());
            TargetPath::Relative(out)
        }
    }
}

fn target_path_len(path: &TargetPath) -> usize {
    match path {
        TargetPath::External(segs)
        | TargetPath::Internal(segs)
        | TargetPath::BlockMod(_, segs)
        | TargetPath::Relative(segs) => segs.len(),
    }
}

fn path_names_any_target(segs: &[String], targets: &[String]) -> bool {
    if segs.is_empty() {
        return false;
    }
    let joined = segs.join("::");
    targets.iter().any(|t| {
        if t.starts_with("wasi:") {
            return false;
        }
        if t == &joined
            || t.starts_with(&format!("{joined}::"))
            || joined.starts_with(&format!("{t}::"))
        {
            return true;
        }
        if let Some(prefix) = t.strip_suffix("::Tcp") {
            if let Some(rest) = joined.strip_prefix(&format!("{prefix}::")) {
                if rest.starts_with("Tcp") {
                    return true;
                }
            }
        }
        if let Some(prefix) = t.strip_suffix("::Udp") {
            if let Some(rest) = joined.strip_prefix(&format!("{prefix}::")) {
                if rest.starts_with("Udp") {
                    return true;
                }
            }
        }
        if t == "libc::accept"
            && (joined == "libc::accept4" || joined.starts_with("libc::accept4::"))
        {
            return true;
        }
        !t.contains("::") && segs.iter().any(|seg| seg == t)
    })
}

fn scope_vis_from_syn(
    vis: &syn::Visibility,
    module_path: &ModPath,
    block_owner: Option<ScopeId>,
) -> ScopeVis {
    if let Some(owner) = block_owner {
        return ScopeVis::BlockOnly(owner);
    }
    match vis {
        syn::Visibility::Public(_) => ScopeVis::ModuleSubtree(Vec::new()),
        syn::Visibility::Inherited => ScopeVis::ModuleSubtree(module_path.clone()),
        syn::Visibility::Restricted(restricted) => {
            let segs: Vec<String> = restricted
                .path
                .segments
                .iter()
                .map(|seg| unraw(&seg.ident))
                .collect();
            match segs.first().map(String::as_str) {
                Some("crate") => ScopeVis::ModuleSubtree(segs[1..].to_vec()),
                Some("self") => {
                    let mut root = module_path.clone();
                    root.extend(segs[1..].iter().cloned());
                    ScopeVis::ModuleSubtree(root)
                }
                Some("super") => {
                    let supers = segs
                        .iter()
                        .take_while(|seg| seg.as_str() == "super")
                        .count();
                    let keep = module_path.len().saturating_sub(supers);
                    let mut root = module_path[..keep].to_vec();
                    root.extend(segs[supers..].iter().cloned());
                    ScopeVis::ModuleSubtree(root)
                }
                _ => ScopeVis::ModuleSubtree(Vec::new()),
            }
        }
    }
}

fn token_visibility_before(
    trees: &[TokenTree],
    idx: usize,
    module_path: &ModPath,
    block_owner: Option<ScopeId>,
) -> ScopeVis {
    if let Some(owner) = block_owner {
        return ScopeVis::BlockOnly(owner);
    }
    if idx >= 1 && matches!(&trees[idx - 1], TokenTree::Ident(id) if id == "pub") {
        return ScopeVis::ModuleSubtree(Vec::new());
    }
    if idx >= 2 && matches!(&trees[idx - 2], TokenTree::Ident(id) if id == "pub") {
        if let TokenTree::Group(group) = &trees[idx - 1] {
            if group.delimiter() == proc_macro2::Delimiter::Parenthesis {
                let mut stream = TokenStream::new();
                stream.extend([trees[idx - 2].clone(), trees[idx - 1].clone()]);
                if let Ok(vis) = syn::parse2::<syn::Visibility>(stream) {
                    return scope_vis_from_syn(&vis, module_path, None);
                }
            }
        }
    }
    ScopeVis::ModuleSubtree(module_path.clone())
}

impl ScopeGraph {
    pub(crate) fn new(seed_renames: &CensusBindings) -> Self {
        let mut graph = Self {
            scopes: vec![ScopeNode {
                module_path: Vec::new(),
                lexical_parent: None,
                block_local_mod: false,
                bindings: BTreeMap::new(),
                shadowing_bindings: BTreeSet::new(),
                globs: BTreeSet::new(),
            }],
            module_scopes: BTreeMap::from([(Vec::new(), 0)]),
            extern_prelude: BTreeMap::new(),
        };
        graph.add_extern_renames(seed_renames);
        graph
    }

    pub(crate) fn add_extern_renames(&mut self, seed_renames: &CensusBindings) {
        for (alias, targets) in seed_renames {
            if alias == "_" {
                continue;
            }
            for target in targets {
                let segs: Vec<String> = target.split("::").map(str::to_string).collect();
                if is_self_item_import_segs(alias, &segs) {
                    continue;
                }
                let path = if segs.as_slice() == ["crate"] {
                    TargetPath::Internal(Vec::new())
                } else {
                    TargetPath::External(segs)
                };
                self.extern_prelude
                    .entry(alias.clone())
                    .or_default()
                    .insert(path);
            }
        }
    }

    pub(crate) fn is_block_scope(&self, scope: ScopeId) -> bool {
        self.scopes[scope].lexical_parent.is_some()
    }

    pub(crate) fn has_binding_named(&self, name: &str) -> bool {
        self.extern_prelude.contains_key(name)
            || self
                .scopes
                .iter()
                .any(|scope| scope.bindings.contains_key(name))
    }

    pub(crate) fn ensure_module_scope(&mut self, mod_path: &ModPath) -> ScopeId {
        if let Some(&id) = self.module_scopes.get(mod_path) {
            return id;
        }
        let id = self.scopes.len();
        self.scopes.push(ScopeNode {
            module_path: mod_path.clone(),
            lexical_parent: None,
            block_local_mod: false,
            bindings: BTreeMap::new(),
            shadowing_bindings: BTreeSet::new(),
            globs: BTreeSet::new(),
        });
        self.module_scopes.insert(mod_path.clone(), id);
        id
    }

    fn add_block_scope(&mut self, parent: ScopeId) -> ScopeId {
        let id = self.scopes.len();
        let module_path = self.scopes[parent].module_path.clone();
        self.scopes.push(ScopeNode {
            module_path,
            lexical_parent: Some(parent),
            block_local_mod: false,
            bindings: BTreeMap::new(),
            shadowing_bindings: BTreeSet::new(),
            globs: BTreeSet::new(),
        });
        id
    }

    fn add_inline_mod_scope(
        &mut self,
        parent: ScopeId,
        name: &str,
        vis: ScopeVis,
        in_block: bool,
        unconditional: bool,
    ) -> ScopeId {
        let mut child_mod = self.scopes[parent].module_path.clone();
        child_mod.push(name.to_string());
        if in_block || self.scopes[parent].block_local_mod {
            let id = self.scopes.len();
            self.scopes.push(ScopeNode {
                module_path: child_mod,
                lexical_parent: None,
                block_local_mod: true,
                bindings: BTreeMap::new(),
                shadowing_bindings: BTreeSet::new(),
                globs: BTreeSet::new(),
            });
            self.add_binding(
                parent,
                name.to_string(),
                TargetPath::BlockMod(id, Vec::new()),
                vis,
                unconditional,
            );
            return id;
        }
        let child_scope = self.ensure_module_scope(&child_mod);
        self.add_binding(
            parent,
            name.to_string(),
            TargetPath::Internal(child_mod),
            vis,
            unconditional,
        );
        child_scope
    }

    fn add_binding(
        &mut self,
        scope: ScopeId,
        name: String,
        path: TargetPath,
        vis: ScopeVis,
        unconditional: bool,
    ) {
        if name == "_" {
            return;
        }
        if unconditional {
            self.scopes[scope].shadowing_bindings.insert(name.clone());
        }
        self.scopes[scope]
            .bindings
            .entry(name)
            .or_default()
            .insert(ScopedTarget { path, vis });
    }

    fn add_glob(&mut self, scope: ScopeId, path: TargetPath, vis: ScopeVis) {
        self.scopes[scope].globs.insert(ScopedTarget { path, vis });
    }

    /// Synthesize missing parent-to-child module links for ancestor modules
    /// whose own file was not included in the scan set (such as scanning
    /// `a.rs` and `b.rs` without `lib.rs`). Explicit `mod` declarations already
    /// in a parent scope keep their exact declared visibility.
    pub(crate) fn ensure_ancestor_links(&mut self) {
        let known_mods: Vec<ModPath> = self.module_scopes.keys().cloned().collect();
        for mod_path in known_mods {
            for i in 0..mod_path.len() {
                let parent_mod = mod_path[..i].to_vec();
                let child_name = mod_path[i].clone();
                let child_mod = mod_path[..=i].to_vec();
                let parent_scope = self.ensure_module_scope(&parent_mod);
                let expected = TargetPath::Internal(child_mod.clone());
                let already_linked = self.scopes[parent_scope]
                    .bindings
                    .get(&child_name)
                    .is_some_and(|entries| entries.iter().any(|entry| entry.path == expected));
                if !already_linked {
                    self.add_binding(
                        parent_scope,
                        child_name,
                        expected,
                        ScopeVis::ModuleSubtree(Vec::new()),
                        false,
                    );
                }
            }
        }
    }

    fn is_visible_from(&self, vis: &ScopeVis, caller: ScopeId) -> bool {
        match vis {
            ScopeVis::ModuleSubtree(root) => {
                self.scopes[caller].module_path.starts_with(root.as_slice())
            }
            ScopeVis::BlockOnly(owner) => {
                let mut cur = Some(caller);
                while let Some(id) = cur {
                    if id == *owner {
                        return true;
                    }
                    cur = self.scopes[id].lexical_parent;
                }
                false
            }
        }
    }

    fn enclosing_module_scope(&self, mut scope: ScopeId) -> ScopeId {
        while let Some(parent) = self.scopes[scope].lexical_parent {
            scope = parent;
        }
        scope
    }

    fn raw_to_target(&self, scope: ScopeId, raw: &ScopedRawPath) -> Option<TargetPath> {
        if raw.segments.is_empty() {
            return None;
        }
        if raw.leading_colon {
            return Some(TargetPath::External(raw.segments.clone()));
        }
        match raw.segments[0].as_str() {
            "crate" => Some(TargetPath::Internal(raw.segments[1..].to_vec())),
            "self" => {
                let mod_scope = self.enclosing_module_scope(scope);
                if self.scopes[mod_scope].block_local_mod {
                    Some(TargetPath::BlockMod(mod_scope, raw.segments[1..].to_vec()))
                } else {
                    let mut segs = self.scopes[scope].module_path.clone();
                    segs.extend(raw.segments[1..].iter().cloned());
                    Some(TargetPath::Internal(segs))
                }
            }
            "super" => {
                let supers = raw
                    .segments
                    .iter()
                    .take_while(|seg| seg.as_str() == "super")
                    .count();
                let m = &self.scopes[scope].module_path;
                if supers > m.len() {
                    return None;
                }
                let mut segs = m[..m.len() - supers].to_vec();
                segs.extend(raw.segments[supers..].iter().cloned());
                Some(TargetPath::Internal(segs))
            }
            _ => Some(TargetPath::Relative(raw.segments.clone())),
        }
    }

    fn has_lexical_binding(&self, scope: ScopeId, name: &str) -> bool {
        let mut cur = Some(scope);
        while let Some(id) = cur {
            if self.scopes[id].bindings.contains_key(name) {
                return true;
            }
            cur = self.scopes[id].lexical_parent;
        }
        false
    }

    /// Anchor any `Relative(segs)` whose head is not locally bound in `scope`'s
    /// lexical chain as `External(segs)` so cross-module exports never carry
    /// unresolved scope-relative names into another module.
    fn anchor_external_relative(&self, scope: ScopeId, path: &TargetPath) -> TargetPath {
        match path {
            TargetPath::Relative(segs)
                if !segs.is_empty() && !self.has_lexical_binding(scope, &segs[0]) =>
            {
                TargetPath::External(segs.clone())
            }
            other => other.clone(),
        }
    }

    fn expand_target_once(
        &self,
        caller: ScopeId,
        target: &TargetPath,
        skip_self_binding: Option<&str>,
    ) -> Vec<TargetPath> {
        let mut out = Vec::new();
        match target {
            TargetPath::External(segs) => {
                if let Some(first) = segs.first() {
                    for ext in self.extern_prelude.get(first).into_iter().flatten() {
                        out.push(append_target_segs(ext, &segs[1..]));
                    }
                }
            }
            TargetPath::Relative(segs) => {
                let Some(first) = segs.first() else {
                    return out;
                };
                let mut cur = Some(caller);
                let mut shadowed = false;
                while let Some(id) = cur {
                    let skip = id == caller && skip_self_binding == Some(first.as_str());
                    if !skip {
                        if let Some(entries) = self.scopes[id].bindings.get(first) {
                            for entry in entries {
                                out.push(append_target_segs(&entry.path, &segs[1..]));
                            }
                        }
                        if self.scopes[id].shadowing_bindings.contains(first) {
                            shadowed = true;
                            break;
                        }
                    }
                    cur = self.scopes[id].lexical_parent;
                }
                if !shadowed {
                    out.push(TargetPath::External(segs.clone()));
                    for ext in self.extern_prelude.get(first).into_iter().flatten() {
                        out.push(append_target_segs(ext, &segs[1..]));
                    }
                }
            }
            TargetPath::BlockMod(mod_scope, segs) => {
                if let Some((first, rest)) = segs.split_first() {
                    if let Some(entries) = self.scopes[*mod_scope].bindings.get(first) {
                        for entry in entries {
                            if !self.is_visible_from(&entry.vis, caller) {
                                continue;
                            }
                            let anchored = self.anchor_external_relative(*mod_scope, &entry.path);
                            if !matches!(anchored, TargetPath::Relative(_)) {
                                out.push(append_target_segs(&anchored, rest));
                            }
                        }
                    }
                    for glob in &self.scopes[*mod_scope].globs {
                        if !self.is_visible_from(&glob.vis, caller) {
                            continue;
                        }
                        if let TargetPath::External(ext) = &glob.path {
                            let mut expanded = ext.clone();
                            expanded.push(first.clone());
                            expanded.extend(rest.iter().cloned());
                            out.push(TargetPath::External(expanded));
                        }
                    }
                }
            }
            TargetPath::Internal(segs) => {
                let mut cur_mod = Vec::new();
                for (i, seg) in segs.iter().enumerate() {
                    let Some(&cur_scope) = self.module_scopes.get(&cur_mod) else {
                        break;
                    };
                    let rest = &segs[i + 1..];
                    let mut next_mod_visible = false;
                    let mut expected_child = cur_mod.clone();
                    expected_child.push(seg.clone());
                    let expected_target = TargetPath::Internal(expected_child.clone());
                    if let Some(entries) = self.scopes[cur_scope].bindings.get(seg) {
                        for entry in entries {
                            if !self.is_visible_from(&entry.vis, caller) {
                                continue;
                            }
                            if entry.path == expected_target {
                                next_mod_visible = true;
                            }
                            // Never leak an un-anchored Relative path across scopes.
                            let anchored = self.anchor_external_relative(cur_scope, &entry.path);
                            if !matches!(anchored, TargetPath::Relative(_)) {
                                out.push(append_target_segs(&anchored, rest));
                            }
                        }
                    }
                    for glob in &self.scopes[cur_scope].globs {
                        if !self.is_visible_from(&glob.vis, caller) {
                            continue;
                        }
                        if let TargetPath::External(ext) = &glob.path {
                            let mut expanded = ext.clone();
                            expanded.push(seg.clone());
                            expanded.extend(rest.iter().cloned());
                            out.push(TargetPath::External(expanded));
                        }
                    }
                    if next_mod_visible && self.module_scopes.contains_key(&expected_child) {
                        cur_mod = expected_child;
                    } else {
                        break;
                    }
                }
            }
        }
        out
    }

    /// Resolve every module-, visibility-, and block-scoped alias chain and
    /// glob in this compilation target to a fixed point. Both the networking
    /// tripwire and the module/include walker use this single fixed-point
    /// resolver. Stopping early or crossing module boundaries fails
    /// `census_follows_long_alias_chains_to_a_fixed_point`,
    /// `census_panics_on_cyclic_aliases`,
    /// `production_sources_from_follows_qualified_and_reexported_include_aliases`,
    /// and `census_keeps_aliases_isolated_across_sibling_modules`.
    pub(crate) fn resolve_for_targets(&self, targets: &[String]) -> ResolvedScopeGraph {
        let mut resolved = self.clone();
        resolved.ensure_ancestor_links();

        // Anchor unshadowed Relative paths to External before iterating.
        for s in 0..resolved.scopes.len() {
            let anchored_bindings: BTreeMap<String, BTreeSet<ScopedTarget>> = resolved.scopes[s]
                .bindings
                .iter()
                .map(|(name, set)| {
                    let mapped = set
                        .iter()
                        .map(|entry| ScopedTarget {
                            path: resolved.anchor_external_relative(s, &entry.path),
                            vis: entry.vis.clone(),
                        })
                        .collect();
                    (name.clone(), mapped)
                })
                .collect();
            let anchored_globs: BTreeSet<ScopedTarget> = resolved.scopes[s]
                .globs
                .iter()
                .map(|entry| ScopedTarget {
                    path: resolved.anchor_external_relative(s, &entry.path),
                    vis: entry.vis.clone(),
                })
                .collect();
            resolved.scopes[s].bindings = anchored_bindings;
            resolved.scopes[s].globs = anchored_globs;
        }

        let mut changing = Vec::new();
        for _ in 0..ALIAS_PASSES {
            let mut next = resolved.clone();
            for s in 0..resolved.scopes.len() {
                for (name, entries) in &resolved.scopes[s].bindings {
                    let target_set = next.scopes[s].bindings.entry(name.clone()).or_default();
                    for entry in entries {
                        for expanded in
                            resolved.expand_target_once(s, &entry.path, Some(name.as_str()))
                        {
                            let anchored = resolved.anchor_external_relative(s, &expanded);
                            target_set.insert(ScopedTarget {
                                path: anchored,
                                vis: entry.vis.clone(),
                            });
                        }
                    }
                }
                for glob in &resolved.scopes[s].globs {
                    let mut glob_paths = vec![glob.path.clone()];
                    for expanded in resolved.expand_target_once(s, &glob.path, None) {
                        let anchored = resolved.anchor_external_relative(s, &expanded);
                        next.scopes[s].globs.insert(ScopedTarget {
                            path: anchored.clone(),
                            vis: glob.vis.clone(),
                        });
                        glob_paths.push(anchored);
                    }
                    for cand in glob_paths {
                        match cand {
                            TargetPath::External(ext) => {
                                let prefix = format!("{}::", ext.join("::"));
                                for t in targets {
                                    if let Some(rest) = t.strip_prefix(&prefix) {
                                        if let Some(child) = rest.split("::").next() {
                                            if !child.is_empty() {
                                                let mut full = ext.clone();
                                                full.push(child.to_string());
                                                next.scopes[s]
                                                    .bindings
                                                    .entry(child.to_string())
                                                    .or_default()
                                                    .insert(ScopedTarget {
                                                        path: TargetPath::External(full),
                                                        vis: glob.vis.clone(),
                                                    });
                                            }
                                        }
                                    }
                                }
                            }
                            TargetPath::Internal(_) | TargetPath::BlockMod(_, _) => {
                                let target_scope = match cand {
                                    TargetPath::Internal(target_mod) => {
                                        resolved.module_scopes.get(&target_mod).copied()
                                    }
                                    TargetPath::BlockMod(scope_id, segs) if segs.is_empty() => {
                                        Some(scope_id)
                                    }
                                    _ => None,
                                };
                                if let Some(target_scope) = target_scope {
                                    for (bname, bset) in &resolved.scopes[target_scope].bindings {
                                        for bentry in bset {
                                            if !resolved.is_visible_from(&bentry.vis, s) {
                                                continue;
                                            }
                                            let anchored = resolved.anchor_external_relative(
                                                target_scope,
                                                &bentry.path,
                                            );
                                            if !matches!(anchored, TargetPath::Relative(_)) {
                                                next.scopes[s]
                                                    .bindings
                                                    .entry(bname.clone())
                                                    .or_default()
                                                    .insert(ScopedTarget {
                                                        path: anchored,
                                                        vis: glob.vis.clone(),
                                                    });
                                            }
                                        }
                                    }
                                    for tglob in &resolved.scopes[target_scope].globs {
                                        if !resolved.is_visible_from(&tglob.vis, s) {
                                            continue;
                                        }
                                        if matches!(&tglob.path, TargetPath::External(_)) {
                                            next.scopes[s].globs.insert(ScopedTarget {
                                                path: tglob.path.clone(),
                                                vis: glob.vis.clone(),
                                            });
                                        }
                                    }
                                }
                            }
                            TargetPath::Relative(_) => {}
                        }
                    }
                }
            }

            changing.clear();
            for s in 0..next.scopes.len() {
                for (name, target_set) in &next.scopes[s].bindings {
                    if resolved.scopes[s].bindings.get(name) != Some(target_set) {
                        changing.push(name.clone());
                    }
                }
                if resolved.scopes[s].globs != next.scopes[s].globs {
                    changing.push(format!("glob@{}", next.scopes[s].module_path.join("::")));
                }
            }
            resolved = next;
            if changing.is_empty() {
                break;
            }
            let runaway = resolved.scopes.iter().any(|scope| {
                scope.bindings.values().any(|set| {
                    set.len() > ALIAS_TARGETS
                        || set
                            .iter()
                            .any(|entry| target_path_len(&entry.path) > ALIAS_PASSES)
                }) || scope.globs.len() > ALIAS_TARGETS
                    || scope
                        .globs
                        .iter()
                        .any(|entry| target_path_len(&entry.path) > ALIAS_PASSES)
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

        // Retain only target-matching External entries and Internal/BlockMod
        // module links. `shadowing_bindings` stays intact so inner bindings
        // that resolved to harmless External targets still shadow outer scopes.
        for scope in &mut resolved.scopes {
            scope.bindings.retain(|_, set| {
                set.retain(|entry| match &entry.path {
                    TargetPath::External(segs) => path_names_any_target(segs, targets),
                    TargetPath::Internal(_) | TargetPath::BlockMod(_, _) => true,
                    TargetPath::Relative(_) => false,
                });
                !set.is_empty()
            });
            scope.globs.retain(|entry| match &entry.path {
                TargetPath::External(segs) => path_names_any_target(segs, targets),
                TargetPath::Internal(_) | TargetPath::BlockMod(_, _) | TargetPath::Relative(_) => {
                    false
                }
            });
        }
        resolved.extern_prelude.retain(|_, set| {
            set.retain(|path| match path {
                TargetPath::External(segs) => path_names_any_target(segs, targets),
                TargetPath::Internal(_) | TargetPath::BlockMod(_, _) => true,
                TargetPath::Relative(_) => false,
            });
            !set.is_empty()
        });
        ResolvedScopeGraph { graph: resolved }
    }
}

impl ResolvedScopeGraph {
    /// Walk internal module re-exports to a fixed limit. Exceeding
    /// `ALIAS_PASSES` hops panics rather than silently truncating analysis;
    /// deleting the panic fails
    /// `census_panics_when_internal_alias_hops_exceed_limit`.
    fn step_internal(
        &self,
        caller: ScopeId,
        segs: &[String],
        depth: usize,
        out: &mut Vec<Vec<String>>,
    ) {
        if depth >= ALIAS_PASSES {
            panic!(
                "alias resolution did not settle within {ALIAS_PASSES} internal hops: {}",
                segs.join("::")
            );
        }
        let mut cur_mod = Vec::new();
        for (i, seg) in segs.iter().enumerate() {
            let Some(&cur_scope) = self.graph.module_scopes.get(&cur_mod) else {
                break;
            };
            let rest = &segs[i + 1..];
            let mut next_mod_visible = false;
            let mut expected_child = cur_mod.clone();
            expected_child.push(seg.clone());
            if let Some(entries) = self.graph.scopes[cur_scope].bindings.get(seg) {
                for entry in entries {
                    if !self.graph.is_visible_from(&entry.vis, caller) {
                        continue;
                    }
                    match &entry.path {
                        TargetPath::External(ext) => {
                            let mut full = ext.clone();
                            full.extend(rest.iter().cloned());
                            out.push(full);
                        }
                        TargetPath::Internal(target_mod) => {
                            if *target_mod == expected_child {
                                next_mod_visible = true;
                            } else {
                                let mut full = target_mod.clone();
                                full.extend(rest.iter().cloned());
                                self.step_internal(caller, &full, depth + 1, out);
                            }
                        }
                        TargetPath::BlockMod(next_scope, prefix) => {
                            let mut full = prefix.clone();
                            full.extend(rest.iter().cloned());
                            self.step_block_mod(caller, *next_scope, &full, depth + 1, out);
                        }
                        TargetPath::Relative(_) => {}
                    }
                }
            }
            for glob in &self.graph.scopes[cur_scope].globs {
                if !self.graph.is_visible_from(&glob.vis, caller) {
                    continue;
                }
                if let TargetPath::External(ext) = &glob.path {
                    let mut full = ext.clone();
                    full.push(seg.clone());
                    full.extend(rest.iter().cloned());
                    out.push(full);
                }
            }
            if next_mod_visible && self.graph.module_scopes.contains_key(&expected_child) {
                cur_mod = expected_child;
            } else {
                break;
            }
        }
    }

    fn step_block_mod(
        &self,
        caller: ScopeId,
        mod_scope: ScopeId,
        segs: &[String],
        depth: usize,
        out: &mut Vec<Vec<String>>,
    ) {
        if depth >= ALIAS_PASSES {
            panic!(
                "alias resolution did not settle within {ALIAS_PASSES} internal hops: {}",
                segs.join("::")
            );
        }
        let Some((first, rest)) = segs.split_first() else {
            return;
        };
        if let Some(entries) = self.graph.scopes[mod_scope].bindings.get(first) {
            for entry in entries {
                if !self.graph.is_visible_from(&entry.vis, caller) {
                    continue;
                }
                match &entry.path {
                    TargetPath::External(ext) => {
                        let mut full = ext.clone();
                        full.extend(rest.iter().cloned());
                        out.push(full);
                    }
                    TargetPath::Internal(target_mod) => {
                        let mut full = target_mod.clone();
                        full.extend(rest.iter().cloned());
                        self.step_internal(caller, &full, depth + 1, out);
                    }
                    TargetPath::BlockMod(next_scope, prefix) => {
                        let mut full = prefix.clone();
                        full.extend(rest.iter().cloned());
                        self.step_block_mod(caller, *next_scope, &full, depth + 1, out);
                    }
                    TargetPath::Relative(_) => {}
                }
            }
        }
        for glob in &self.graph.scopes[mod_scope].globs {
            if !self.graph.is_visible_from(&glob.vis, caller) {
                continue;
            }
            if let TargetPath::External(ext) = &glob.path {
                let mut full = ext.clone();
                full.push(first.clone());
                full.extend(rest.iter().cloned());
                out.push(full);
            }
        }
    }

    fn expand_resolved_entry(
        &self,
        caller: ScopeId,
        path: &TargetPath,
        tail: &[String],
        out: &mut Vec<Vec<String>>,
    ) {
        match path {
            TargetPath::External(head) => {
                let mut full = head.clone();
                full.extend(tail.iter().cloned());
                out.push(full);
            }
            TargetPath::Internal(head) => {
                let mut full = head.clone();
                full.extend(tail.iter().cloned());
                self.step_internal(caller, &full, 0, out);
            }
            TargetPath::BlockMod(mod_scope, head) => {
                let mut full = head.clone();
                full.extend(tail.iter().cloned());
                self.step_block_mod(caller, *mod_scope, &full, 0, out);
            }
            TargetPath::Relative(_) => {}
        }
    }

    /// Resolve a raw path in `caller`'s lexical scope. Unconditional inner
    /// bindings shadow outer scopes and `extern_prelude`; removing the shadow
    /// stop fails `census_inner_bindings_shadow_outer_bindings`.
    pub(crate) fn resolve_path(&self, caller: ScopeId, raw: &ScopedRawPath) -> Vec<Vec<String>> {
        let mut out = vec![raw.segments.clone()];
        let Some(target) = self.graph.raw_to_target(caller, raw) else {
            return out;
        };
        match target {
            TargetPath::External(segs) => {
                if let Some(first) = segs.first() {
                    for ext in self.graph.extern_prelude.get(first).into_iter().flatten() {
                        self.expand_resolved_entry(caller, ext, &segs[1..], &mut out);
                    }
                }
            }
            TargetPath::Relative(segs) => {
                if let Some(first) = segs.first() {
                    let mut cur = Some(caller);
                    let mut shadowed = false;
                    while let Some(id) = cur {
                        if let Some(entries) = self.graph.scopes[id].bindings.get(first) {
                            for entry in entries {
                                self.expand_resolved_entry(
                                    caller,
                                    &entry.path,
                                    &segs[1..],
                                    &mut out,
                                );
                            }
                        }
                        if self.graph.scopes[id].shadowing_bindings.contains(first) {
                            shadowed = true;
                            break;
                        }
                        cur = self.graph.scopes[id].lexical_parent;
                    }
                    if !shadowed {
                        for ext in self.graph.extern_prelude.get(first).into_iter().flatten() {
                            self.expand_resolved_entry(caller, ext, &segs[1..], &mut out);
                        }
                    }
                }
            }
            TargetPath::Internal(segs) => {
                self.step_internal(caller, &segs, 0, &mut out);
            }
            TargetPath::BlockMod(mod_scope, segs) => {
                self.step_block_mod(caller, mod_scope, &segs, 0, &mut out);
            }
        }
        out
    }

    pub(crate) fn scope_external_globs(&self, scope: ScopeId) -> Vec<Vec<String>> {
        self.graph.scopes[scope]
            .globs
            .iter()
            .filter_map(|entry| match &entry.path {
                TargetPath::External(segs) => Some(segs.clone()),
                TargetPath::Internal(_) | TargetPath::BlockMod(_, _) | TargetPath::Relative(_) => {
                    None
                }
            })
            .collect()
    }

    pub(crate) fn path_is_include(&self, caller: ScopeId, raw: &ScopedRawPath) -> bool {
        self.resolve_path(caller, raw)
            .iter()
            .any(|segs| INCLUDE_TARGETS.contains(&segs.join("::").as_str()))
    }

    pub(crate) fn has_binding_named(&self, name: &str) -> bool {
        self.graph.has_binding_named(name)
    }
}

pub(super) fn resolve_include_graph(graph: &ScopeGraph) -> ResolvedScopeGraph {
    let targets: Vec<String> = INCLUDE_TARGETS.iter().map(|s| (*s).to_string()).collect();
    graph.resolve_for_targets(&targets)
}

/// Evaluate collected `macro_rules!` / macro 2.0 definitions and macro
/// invocations for one file against `resolved`. `test_only_filter`:
/// - `None`: check all items (whole file is production or whole file is test)
/// - `Some(true)`: check only `#[cfg(test)]`-gated subtrees (Phase 2 on a
///   production file, so test-only include aliases never misinterpret
///   unrelated production macros)
pub(super) fn check_file_includes(
    path: &Path,
    scan: &FileScanData,
    resolved: &ResolvedScopeGraph,
    test_only_filter: Option<bool>,
) -> Vec<(PathBuf, ModDir, ScopeId, ModPath)> {
    for mac_def in &scan.macro_defs {
        if let Some(want_test) = test_only_filter {
            if mac_def.in_test != want_test {
                continue;
            }
        }
        if mac_def.has_mod
            || mac_def
                .macro_paths
                .iter()
                .any(|raw| resolved.path_is_include(mac_def.scope, raw))
        {
            unparsed_module(path, 0);
        }
    }
    let mut found = Vec::new();
    for call in &scan.include_calls {
        if let Some(want_test) = test_only_filter {
            if call.in_test != want_test {
                continue;
            }
        }
        if resolved.path_is_include(call.scope, &call.path) {
            let relative = literal_include_arg(call.tokens.clone(), path);
            found.push((
                existing_include(path, &relative),
                ModDir::Either,
                call.scope,
                call.mod_path.clone(),
            ));
        }
    }
    found
}

fn tokens_define_macro2(tokens: TokenStream) -> bool {
    tokens
        .into_iter()
        .any(|tree| matches!(tree, TokenTree::Ident(ident) if ident == "macro"))
}

fn has_leading_colon_before(trees: &[TokenTree], i: usize) -> bool {
    i >= 2
        && matches!(trees.get(i - 2), Some(TokenTree::Punct(p)) if p.as_char() == ':')
        && matches!(trees.get(i - 1), Some(TokenTree::Punct(p)) if p.as_char() == ':')
        && !matches!(
            i.checked_sub(3).and_then(|k| trees.get(k)),
            Some(TokenTree::Ident(_))
        )
}

fn macro_path_at(trees: &[TokenTree], i: usize) -> Option<(ScopedRawPath, usize)> {
    let TokenTree::Ident(first) = &trees[i] else {
        return None;
    };
    let leading_colon = has_leading_colon_before(trees, i);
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
        Some((
            ScopedRawPath {
                leading_colon,
                segments,
            },
            j,
        ))
    } else {
        None
    }
}

fn scan_macro_def_tokens(
    tokens: TokenStream,
    has_mod: &mut bool,
    macro_paths: &mut Vec<ScopedRawPath>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Group(group) => {
                scan_macro_def_tokens(group.stream(), has_mod, macro_paths);
            }
            TokenTree::Ident(ident) => {
                if ident_is(ident, "mod") {
                    *has_mod = true;
                }
                if let Some((raw, _)) = macro_path_at(&trees, i) {
                    macro_paths.push(raw);
                }
            }
            _ => {}
        }
    }
}

fn collect_mod_children(
    path: &Path,
    kind: ModDir,
    base_mod: &ModPath,
    items: &[Item],
    inline: &[String],
    found: &mut Vec<(PathBuf, ModDir, ModPath)>,
) {
    for item in items {
        match item {
            Item::Mod(module) => collect_one_mod(path, kind, base_mod, module, inline, found),
            Item::Macro(mac) if !path_is(&mac.mac.path, "macro_rules") => {
                collect_mods_in_tokens(path, kind, base_mod, mac.mac.tokens.clone(), inline, found);
            }
            _ => {}
        }
    }
}

fn collect_one_mod(
    path: &Path,
    kind: ModDir,
    base_mod: &ModPath,
    module: &ItemMod,
    inline: &[String],
    found: &mut Vec<(PathBuf, ModDir, ModPath)>,
) {
    let name = unraw(&module.ident);
    let (path_attr, cfg_paths) = module_path_attributes(path, &module.attrs);
    if let Some((_, items)) = &module.content {
        if path_attr.is_some() || !cfg_paths.is_empty() {
            unparsed_module(path, 0);
        }
        let mut nested = inline.to_vec();
        nested.push(name);
        collect_mod_children(path, kind, base_mod, items, &nested, found);
        return;
    }
    if module.semi.is_none() {
        unparsed_module(path, 0);
    }
    let inline_refs: Vec<&str> = inline.iter().map(String::as_str).collect();
    let mut child_mod = base_mod.clone();
    child_mod.extend(inline.iter().cloned());
    child_mod.push(name.clone());
    for (file_path, mod_dir) in resolve_module_files(
        path,
        kind,
        &inline_refs,
        &name,
        path_attr.as_deref(),
        &cfg_paths,
    ) {
        found.push((file_path, mod_dir, child_mod.clone()));
    }
}

fn collect_mods_in_tokens(
    path: &Path,
    kind: ModDir,
    base_mod: &ModPath,
    tokens: TokenStream,
    inline: &[String],
    found: &mut Vec<(PathBuf, ModDir, ModPath)>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_mods_in_tokens(path, kind, base_mod, group.stream(), inline, found);
        }
        if let TokenTree::Ident(ident) = &trees[i] {
            if ident_is(ident, "mod") {
                let Some(TokenTree::Ident(name)) = trees.get(i + 1) else {
                    unparsed_module(path, 0);
                };
                match trees.get(i + 2) {
                    Some(TokenTree::Punct(punct)) if punct.as_char() == ';' => {
                        let inline_refs: Vec<&str> = inline.iter().map(String::as_str).collect();
                        let mod_name = unraw(name);
                        let mut child_mod = base_mod.clone();
                        child_mod.extend(inline.iter().cloned());
                        child_mod.push(mod_name.clone());
                        for (file_path, mod_dir) in
                            resolve_module_files(path, kind, &inline_refs, &mod_name, None, &[])
                        {
                            found.push((file_path, mod_dir, child_mod.clone()));
                        }
                    }
                    Some(TokenTree::Group(_)) => {}
                    _ => unparsed_module(path, 0),
                }
            }
        }
        i += 1;
    }
}

pub(crate) struct InMemoryFileLinks {
    pub(crate) path_mods: Vec<(ModPath, String, String)>,
    pub(crate) includes: Vec<(ModPath, String)>,
}

/// Extract in-memory `#[path = "..."] mod name;` and literal `include!("...")`
/// links from a parsed file so direct `BTreeMap<String, String>` scans keep
/// explicit `#[path]` module names and spliced `include!` scopes accurate.
pub(crate) fn in_memory_file_links(file: &File) -> InMemoryFileLinks {
    let mut path_mods = Vec::new();
    let mut includes = Vec::new();
    collect_in_memory_links(&file.items, &[], &mut path_mods, &mut includes);
    InMemoryFileLinks {
        path_mods,
        includes,
    }
}

fn collect_in_memory_links(
    items: &[Item],
    inline: &[String],
    path_mods: &mut Vec<(ModPath, String, String)>,
    includes: &mut Vec<(ModPath, String)>,
) {
    for item in items {
        match item {
            Item::Mod(module) => {
                let name = unraw(&module.ident);
                if let Some((_, inner)) = &module.content {
                    let mut nested = inline.to_vec();
                    nested.push(name);
                    collect_in_memory_links(inner, &nested, path_mods, includes);
                } else {
                    for attr in &module.attrs {
                        if path_is(attr.path(), "path") {
                            if let Meta::NameValue(nv) = &attr.meta {
                                if let syn::Expr::Lit(expr) = &nv.value {
                                    if let Lit::Str(lit) = &expr.lit {
                                        path_mods.push((
                                            inline.to_vec(),
                                            name.clone(),
                                            lit.value(),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Item::Macro(mac) => {
                let segs: Vec<String> = mac
                    .mac
                    .path
                    .segments
                    .iter()
                    .map(|seg| unraw(&seg.ident))
                    .collect();
                if INCLUDE_TARGETS.contains(&segs.join("::").as_str()) {
                    let trees: Vec<TokenTree> = mac.mac.tokens.clone().into_iter().collect();
                    if let [TokenTree::Literal(lit)] = trees.as_slice() {
                        if let Ok(val) = syn::parse_str::<syn::LitStr>(&lit.to_string()) {
                            includes.push((inline.to_vec(), val.value()));
                        }
                    }
                }
            }
            _ => {}
        }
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
    let file = parse_census_file(text);
    let mut scoped = Vec::new();
    let vis = ScopeVis::ModuleSubtree(Vec::new());
    UseWalk {
        vis: &vis,
        out: &mut scoped,
    }
    .visit_file(&file);
    scoped
        .into_iter()
        .map(|item| CensusUseItem {
            path: item.raw_path.segments.join("::"),
            binding: item.binding,
            glob: item.glob,
        })
        .collect()
}

struct UseWalk<'a> {
    vis: &'a ScopeVis,
    out: &'a mut Vec<ScopedUseItem>,
}

impl Visit<'_> for UseWalk<'_> {
    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        collect_scoped_use_tree(
            &item.tree,
            &[],
            item.leading_colon.is_some(),
            self.vis,
            self.out,
        );
        visit::visit_item_use(self, item);
    }

    fn visit_macro(&mut self, mac: &Macro) {
        collect_scoped_uses_in_tokens(mac.tokens.clone(), &Vec::new(), None, self.out);
        visit::visit_macro(self, mac);
    }

    fn visit_item(&mut self, item: &Item) {
        if let Item::Verbatim(tokens) = item {
            collect_scoped_uses_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        if let ImplItem::Verbatim(tokens) = item {
            collect_scoped_uses_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        if let TraitItem::Verbatim(tokens) = item {
            collect_scoped_uses_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        if let ForeignItem::Verbatim(tokens) = item {
            collect_scoped_uses_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Verbatim(tokens) = expr {
            collect_scoped_uses_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_expr(self, expr);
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

pub(super) fn census_extern_crates(text: &str) -> Vec<(String, String)> {
    let file = parse_census_file(text);
    let mut scoped = Vec::new();
    ExternWalk { out: &mut scoped }.visit_file(&file);
    scoped
        .into_iter()
        .filter(|(alias, _, _)| alias != "_")
        .map(|(alias, name, _)| {
            let target = if name == "self" {
                "crate".to_string()
            } else {
                name
            };
            (alias, target)
        })
        .collect()
}

struct ExternWalk<'a> {
    out: &'a mut Vec<(String, String, ScopeVis)>,
}

impl Visit<'_> for ExternWalk<'_> {
    fn visit_item_extern_crate(&mut self, item: &syn::ItemExternCrate) {
        let name = unraw(&item.ident);
        let alias = item
            .rename
            .as_ref()
            .map(|(_, ident)| unraw(ident))
            .unwrap_or_else(|| name.clone());
        self.out
            .push((alias, name, ScopeVis::ModuleSubtree(Vec::new())));
        visit::visit_item_extern_crate(self, item);
    }

    fn visit_macro(&mut self, mac: &Macro) {
        collect_scoped_externs_in_tokens(mac.tokens.clone(), &Vec::new(), None, self.out);
        visit::visit_macro(self, mac);
    }

    fn visit_item(&mut self, item: &Item) {
        if let Item::Verbatim(tokens) = item {
            collect_scoped_externs_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        if let ImplItem::Verbatim(tokens) = item {
            collect_scoped_externs_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        if let TraitItem::Verbatim(tokens) = item {
            collect_scoped_externs_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        if let ForeignItem::Verbatim(tokens) = item {
            collect_scoped_externs_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Verbatim(tokens) = expr {
            collect_scoped_externs_in_tokens(tokens.clone(), &Vec::new(), None, self.out);
        }
        visit::visit_expr(self, expr);
    }
}

struct ScopedUseItem {
    raw_path: ScopedRawPath,
    binding: Option<String>,
    glob: bool,
    vis: ScopeVis,
}

fn collect_scoped_use_tree(
    tree: &UseTree,
    prefix: &[String],
    leading_colon: bool,
    vis: &ScopeVis,
    out: &mut Vec<ScopedUseItem>,
) {
    match tree {
        UseTree::Path(path) => {
            let next = join_use_segs(prefix, &unraw(&path.ident));
            collect_scoped_use_tree(&path.tree, &next, leading_colon, vis, out);
        }
        UseTree::Name(name) => {
            let ident = unraw(&name.ident);
            let segments = join_use_segs(prefix, &ident);
            let binding = if ident == "self" && !prefix.is_empty() {
                prefix.last().cloned()
            } else {
                Some(ident)
            };
            out.push(ScopedUseItem {
                raw_path: ScopedRawPath {
                    leading_colon,
                    segments,
                },
                binding,
                glob: false,
                vis: vis.clone(),
            });
        }
        UseTree::Rename(rename) => {
            let ident = unraw(&rename.ident);
            let segments = join_use_segs(prefix, &ident);
            let alias = unraw(&rename.rename);
            out.push(ScopedUseItem {
                raw_path: ScopedRawPath {
                    leading_colon,
                    segments,
                },
                binding: (alias != "_").then_some(alias),
                glob: false,
                vis: vis.clone(),
            });
        }
        UseTree::Glob(_) => {
            if !prefix.is_empty() {
                out.push(ScopedUseItem {
                    raw_path: ScopedRawPath {
                        leading_colon,
                        segments: prefix.to_vec(),
                    },
                    binding: None,
                    glob: true,
                    vis: vis.clone(),
                });
            }
        }
        UseTree::Group(group) => {
            for item in &group.items {
                collect_scoped_use_tree(item, prefix, leading_colon, vis, out);
            }
        }
    }
}

fn join_use_segs(prefix: &[String], name: &str) -> Vec<String> {
    let name = name.trim_start_matches("r#");
    if prefix.is_empty() {
        vec![name.to_string()]
    } else if name == "self" {
        prefix.to_vec()
    } else {
        let mut out = prefix.to_vec();
        out.push(name.to_string());
        out
    }
}

fn parse_scoped_use_tree_tokens(
    trees: &[TokenTree],
    prefix: &[String],
    leading_colon: bool,
    vis: &ScopeVis,
    out: &mut Vec<ScopedUseItem>,
) -> Result<(), ()> {
    let (trees, had_leading_colon) = strip_leading_colons(trees);
    if (had_leading_colon && (!prefix.is_empty() || leading_colon)) || trees.is_empty() {
        return Err(());
    }
    let leading_colon = leading_colon || had_leading_colon;
    if matches!(&trees[0], TokenTree::Punct(p) if p.as_char() == '*') {
        if trees.len() != 1 || prefix.is_empty() {
            return Err(());
        }
        out.push(ScopedUseItem {
            raw_path: ScopedRawPath {
                leading_colon,
                segments: prefix.to_vec(),
            },
            binding: None,
            glob: true,
            vis: vis.clone(),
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
                    parse_scoped_use_tree_tokens(slice, prefix, leading_colon, vis, out)?;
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
            let segments = join_use_segs(prefix, &ident_str);
            let binding = if ident_str == "self" && !prefix.is_empty() {
                prefix.last().cloned()
            } else {
                Some(ident_str)
            };
            out.push(ScopedUseItem {
                raw_path: ScopedRawPath {
                    leading_colon,
                    segments,
                },
                binding,
                glob: false,
                vis: vis.clone(),
            });
            Ok(())
        }
        Some(TokenTree::Punct(p)) if p.as_char() == ':' => {
            if !matches!(trees.get(2), Some(TokenTree::Punct(p2)) if p2.as_char() == ':') {
                return Err(());
            }
            let next = join_use_segs(prefix, &ident_str);
            parse_scoped_use_tree_tokens(&trees[3..], &next, leading_colon, vis, out)
        }
        Some(TokenTree::Ident(kw)) if kw == "as" => {
            if trees.len() != 3 {
                return Err(());
            }
            let TokenTree::Ident(rename) = &trees[2] else {
                return Err(());
            };
            let segments = join_use_segs(prefix, &ident_str);
            let alias = unraw(rename);
            out.push(ScopedUseItem {
                raw_path: ScopedRawPath {
                    leading_colon,
                    segments,
                },
                binding: (alias != "_").then_some(alias),
                glob: false,
                vis: vis.clone(),
            });
            Ok(())
        }
        _ => Err(()),
    }
}

fn collect_scoped_uses_in_tokens(
    tokens: TokenStream,
    module_path: &ModPath,
    block_owner: Option<ScopeId>,
    out: &mut Vec<ScopedUseItem>,
) {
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
            let vis = token_visibility_before(&trees, i, module_path, block_owner);
            parse_scoped_use_tree_tokens(&trees[i + 1..j], &[], false, &vis, out)
                .unwrap_or_else(|()| panic!("unparsed use tree"));
            i = j + 1;
            continue;
        }
        if let TokenTree::Group(group) = &trees[i] {
            collect_scoped_uses_in_tokens(group.stream(), module_path, block_owner, out);
        }
        i += 1;
    }
}

fn collect_scoped_externs_in_tokens(
    tokens: TokenStream,
    module_path: &ModPath,
    block_owner: Option<ScopeId>,
    out: &mut Vec<(String, String, ScopeVis)>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_scoped_externs_in_tokens(group.stream(), module_path, block_owner, out);
        }
        if matches!(&trees[i], TokenTree::Ident(ident) if ident == "extern")
            && matches!(trees.get(i + 1), Some(TokenTree::Ident(ident)) if ident == "crate")
        {
            let Some(TokenTree::Ident(name)) = trees.get(i + 2) else {
                panic!("unparsed extern crate");
            };
            let raw_name = unraw(name);
            let mut alias = raw_name.clone();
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
            let vis = token_visibility_before(&trees, i, module_path, block_owner);
            out.push((alias, raw_name, vis));
        }
        i += 1;
    }
}

fn collect_scoped_paths_in_tokens(
    tokens: TokenStream,
    scope: ScopeId,
    out: &mut Vec<(ScopeId, ScopedRawPath)>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_scoped_paths_in_tokens(group.stream(), scope, out);
        }
        if let TokenTree::Ident(ident) = &trees[i] {
            let leading_colon = has_leading_colon_before(&trees, i);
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
            out.push((
                scope,
                ScopedRawPath {
                    leading_colon,
                    segments,
                },
            ));
            i = j;
            continue;
        }
        i += 1;
    }
}

fn collect_include_calls_in_tokens(
    tokens: TokenStream,
    scope: ScopeId,
    mod_path: &ModPath,
    in_test: bool,
    out: &mut Vec<IncludeMacroCall>,
) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let Some((path, bang)) = macro_path_at(&trees, i) {
            let arg_tokens = match trees.get(bang + 1) {
                Some(TokenTree::Group(group)) => group.stream(),
                _ => TokenStream::new(),
            };
            out.push(IncludeMacroCall {
                scope,
                mod_path: mod_path.clone(),
                path,
                tokens: arg_tokens.clone(),
                in_test,
            });
            collect_include_calls_in_tokens(arg_tokens, scope, mod_path, in_test, out);
            i = bang + 2;
            continue;
        }
        if let TokenTree::Group(group) = &trees[i] {
            collect_include_calls_in_tokens(group.stream(), scope, mod_path, in_test, out);
        }
        i += 1;
    }
}

fn collect_mod_decls_in_tokens(
    tokens: TokenStream,
    scope: ScopeId,
    module_path: &ModPath,
    block_owner: Option<ScopeId>,
    graph: &mut ScopeGraph,
) {
    if block_owner.is_some() {
        return;
    }
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(group) = &trees[i] {
            collect_mod_decls_in_tokens(group.stream(), scope, module_path, block_owner, graph);
        }
        if let TokenTree::Ident(ident) = &trees[i] {
            if ident_is(ident, "mod") {
                if let Some(TokenTree::Ident(name)) = trees.get(i + 1) {
                    if matches!(trees.get(i + 2), Some(TokenTree::Punct(p)) if p.as_char() == ';') {
                        let vis = token_visibility_before(&trees, i, module_path, None);
                        let mod_name = unraw(name);
                        let mut child_mod = module_path.clone();
                        child_mod.push(mod_name.clone());
                        graph.ensure_module_scope(&child_mod);
                        graph.add_binding(
                            scope,
                            mod_name,
                            TargetPath::Internal(child_mod),
                            vis,
                            false,
                        );
                    }
                }
            }
        }
        i += 1;
    }
}

fn block_may_declare_items(block: &syn::Block) -> bool {
    block.stmts.iter().any(|stmt| match stmt {
        Stmt::Item(_) | Stmt::Macro(_) => true,
        Stmt::Expr(expr, _) => matches!(expr, Expr::Verbatim(_) | Expr::Macro(_)),
        Stmt::Local(_) => false,
    })
}

/// Walk one parsed Rust file mounted at `root_scope`, populating `graph` with
/// module-, visibility-, and block-scoped bindings/globs while collecting
/// every path, `include!` candidate, and `macro_rules!`/macro 2.0 check at its
/// exact `ScopeId`.
pub(crate) fn collect_file_scope_and_data(
    file: &File,
    root_scope: ScopeId,
    graph: &mut ScopeGraph,
) -> FileScanData {
    let root_is_block = graph.is_block_scope(root_scope);
    let mut walk = FileScopeWalk {
        graph,
        scope_stack: vec![(root_scope, root_is_block)],
        test_depth: usize::from(attrs_are_test_only(&file.attrs)),
        data: FileScanData {
            scopes: vec![root_scope],
            ..FileScanData::default()
        },
    };
    walk.visit_file(file);
    walk.data
}

struct FileScopeWalk<'a> {
    graph: &'a mut ScopeGraph,
    scope_stack: Vec<(ScopeId, bool)>,
    test_depth: usize,
    data: FileScanData,
}

impl FileScopeWalk<'_> {
    fn current_scope(&self) -> (ScopeId, bool) {
        *self.scope_stack.last().expect("scope stack non-empty")
    }

    fn in_test(&self) -> bool {
        self.test_depth > 0
    }

    fn record_scoped_use(&mut self, scope: ScopeId, item: ScopedUseItem, unconditional: bool) {
        self.data.paths.push((scope, item.raw_path.clone()));
        let Some(target) = self.graph.raw_to_target(scope, &item.raw_path) else {
            return;
        };
        if item.glob {
            self.graph.add_glob(scope, target, item.vis);
        } else if let Some(name) = item.binding {
            if !is_self_item_import_segs(&name, &item.raw_path.segments) {
                self.graph
                    .add_binding(scope, name, target, item.vis, unconditional);
            }
        }
    }

    fn record_scoped_extern(
        &mut self,
        scope: ScopeId,
        is_block: bool,
        alias: String,
        name: String,
        vis: ScopeVis,
        unconditional: bool,
    ) {
        self.data.paths.push((
            scope,
            ScopedRawPath {
                leading_colon: false,
                segments: vec![name.clone()],
            },
        ));
        if alias == "_" {
            return;
        }
        let target = if name == "self" {
            TargetPath::Internal(Vec::new())
        } else {
            TargetPath::External(vec![name.clone()])
        };
        if !is_self_item_import_segs(&alias, std::slice::from_ref(&name)) {
            let is_crate_root = !is_block && self.graph.scopes[scope].module_path.is_empty();
            if is_crate_root {
                self.graph
                    .extern_prelude
                    .entry(alias.clone())
                    .or_default()
                    .insert(target.clone());
            }
            self.graph
                .add_binding(scope, alias, target, vis, unconditional);
        }
    }

    fn visit_token_stream_items(&mut self, tokens: TokenStream, collect_includes: bool) {
        let (scope, is_block) = self.current_scope();
        let mod_path = self.graph.scopes[scope].module_path.clone();
        let block_owner = is_block.then_some(scope);

        let mut uses = Vec::new();
        collect_scoped_uses_in_tokens(tokens.clone(), &mod_path, block_owner, &mut uses);
        for item in uses {
            self.record_scoped_use(scope, item, false);
        }

        let mut externs = Vec::new();
        collect_scoped_externs_in_tokens(tokens.clone(), &mod_path, block_owner, &mut externs);
        for (alias, name, vis) in externs {
            self.record_scoped_extern(scope, is_block, alias, name, vis, false);
        }

        collect_mod_decls_in_tokens(tokens.clone(), scope, &mod_path, block_owner, self.graph);
        collect_scoped_paths_in_tokens(tokens.clone(), scope, &mut self.data.paths);
        if collect_includes {
            collect_include_calls_in_tokens(
                tokens,
                scope,
                &mod_path,
                self.in_test(),
                &mut self.data.include_calls,
            );
        }
    }
}

impl Visit<'_> for FileScopeWalk<'_> {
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
        let (scope, _) = self.current_scope();
        collect_scoped_paths_in_tokens(list.tokens.clone(), scope, &mut self.data.paths);
        visit::visit_meta_list(self, list);
    }

    fn visit_item(&mut self, item: &Item) {
        let entered_test = attrs_are_test_only(&item_attrs(item));
        if entered_test {
            self.test_depth += 1;
        }
        match item {
            Item::Verbatim(tokens) => {
                let is_macro2 = tokens_define_macro2(tokens.clone());
                if is_macro2 {
                    let (scope, _) = self.current_scope();
                    let mut has_mod = false;
                    let mut macro_paths = Vec::new();
                    scan_macro_def_tokens(tokens.clone(), &mut has_mod, &mut macro_paths);
                    self.data.macro_defs.push(MacroDefCheck {
                        scope,
                        has_mod,
                        macro_paths,
                        in_test: self.in_test(),
                    });
                }
                self.visit_token_stream_items(tokens.clone(), !is_macro2);
            }
            Item::Mod(item_mod) => {
                for attr in &item_mod.attrs {
                    self.visit_attribute(attr);
                }
                let name = unraw(&item_mod.ident);
                let (scope, is_block) = self.current_scope();
                self.data.paths.push((
                    scope,
                    ScopedRawPath {
                        leading_colon: false,
                        segments: vec![name.clone()],
                    },
                ));
                let cur_mod = self.graph.scopes[scope].module_path.clone();
                let vis = scope_vis_from_syn(&item_mod.vis, &cur_mod, is_block.then_some(scope));
                let unconditional = !attrs_have_cfg(&item_mod.attrs);
                if let Some((_, items)) = &item_mod.content {
                    let child_scope =
                        self.graph
                            .add_inline_mod_scope(scope, &name, vis, is_block, unconditional);
                    self.data.scopes.push(child_scope);
                    self.scope_stack.push((child_scope, false));
                    for child in items {
                        self.visit_item(child);
                    }
                    self.scope_stack.pop();
                } else if !is_block {
                    let mut child_mod = cur_mod;
                    child_mod.push(name.clone());
                    self.graph.ensure_module_scope(&child_mod);
                    self.graph.add_binding(
                        scope,
                        name,
                        TargetPath::Internal(child_mod),
                        vis,
                        unconditional,
                    );
                }
            }
            _ => visit::visit_item(self, item),
        }
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        for attr in &item.attrs {
            self.visit_attribute(attr);
        }
        let (scope, is_block) = self.current_scope();
        let cur_mod = self.graph.scopes[scope].module_path.clone();
        let vis = scope_vis_from_syn(&item.vis, &cur_mod, is_block.then_some(scope));
        let unconditional = !attrs_have_cfg(&item.attrs);
        let mut uses = Vec::new();
        collect_scoped_use_tree(
            &item.tree,
            &[],
            item.leading_colon.is_some(),
            &vis,
            &mut uses,
        );
        for u in uses {
            self.record_scoped_use(scope, u, unconditional);
        }
    }

    fn visit_item_extern_crate(&mut self, item: &syn::ItemExternCrate) {
        for attr in &item.attrs {
            self.visit_attribute(attr);
        }
        let (scope, is_block) = self.current_scope();
        let cur_mod = self.graph.scopes[scope].module_path.clone();
        let vis = scope_vis_from_syn(&item.vis, &cur_mod, is_block.then_some(scope));
        let unconditional = !attrs_have_cfg(&item.attrs);
        let name = unraw(&item.ident);
        let alias = item
            .rename
            .as_ref()
            .map(|(_, ident)| unraw(ident))
            .unwrap_or_else(|| name.clone());
        self.record_scoped_extern(scope, is_block, alias, name, vis, unconditional);
    }

    fn visit_item_macro(&mut self, item: &syn::ItemMacro) {
        if path_is(&item.mac.path, "macro_rules") {
            for attr in &item.attrs {
                self.visit_attribute(attr);
            }
            let (scope, _) = self.current_scope();
            let mut has_mod = false;
            let mut macro_paths = Vec::new();
            scan_macro_def_tokens(item.mac.tokens.clone(), &mut has_mod, &mut macro_paths);
            self.data.macro_defs.push(MacroDefCheck {
                scope,
                has_mod,
                macro_paths,
                in_test: self.in_test(),
            });
            self.visit_token_stream_items(item.mac.tokens.clone(), false);
            return;
        }
        visit::visit_item_macro(self, item);
    }

    fn visit_macro(&mut self, mac: &Macro) {
        let (scope, _) = self.current_scope();
        let mod_path = self.graph.scopes[scope].module_path.clone();
        let segments: Vec<String> = mac
            .path
            .segments
            .iter()
            .map(|seg| unraw(&seg.ident))
            .collect();
        self.data.include_calls.push(IncludeMacroCall {
            scope,
            mod_path,
            path: ScopedRawPath {
                leading_colon: mac.path.leading_colon.is_some(),
                segments,
            },
            tokens: mac.tokens.clone(),
            in_test: self.in_test(),
        });
        self.visit_token_stream_items(mac.tokens.clone(), true);
        visit::visit_macro(self, mac);
    }

    fn visit_block(&mut self, block: &syn::Block) {
        if block_may_declare_items(block) {
            let (parent, _) = self.current_scope();
            let block_scope = self.graph.add_block_scope(parent);
            self.data.scopes.push(block_scope);
            self.scope_stack.push((block_scope, true));
            visit::visit_block(self, block);
            self.scope_stack.pop();
        } else {
            visit::visit_block(self, block);
        }
    }

    fn visit_path(&mut self, path: &syn::Path) {
        let segments: Vec<String> = path.segments.iter().map(|seg| unraw(&seg.ident)).collect();
        if !segments.is_empty() {
            let (scope, _) = self.current_scope();
            self.data.paths.push((
                scope,
                ScopedRawPath {
                    leading_colon: path.leading_colon.is_some(),
                    segments,
                },
            ));
        }
        for seg in &path.segments {
            self.visit_path_arguments(&seg.arguments);
        }
    }

    fn visit_ident(&mut self, ident: &proc_macro2::Ident) {
        let (scope, _) = self.current_scope();
        self.data.paths.push((
            scope,
            ScopedRawPath {
                leading_colon: false,
                segments: vec![unraw(ident)],
            },
        ));
    }

    fn visit_impl_item(&mut self, item: &ImplItem) {
        let entered_test = attrs_are_test_only(&impl_item_attrs(item));
        if entered_test {
            self.test_depth += 1;
        }
        if let ImplItem::Verbatim(tokens) = item {
            self.visit_token_stream_items(tokens.clone(), true);
        }
        visit::visit_impl_item(self, item);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        let entered_test = attrs_are_test_only(&trait_item_attrs(item));
        if entered_test {
            self.test_depth += 1;
        }
        if let TraitItem::Verbatim(tokens) = item {
            self.visit_token_stream_items(tokens.clone(), true);
        }
        visit::visit_trait_item(self, item);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_foreign_item(&mut self, item: &ForeignItem) {
        let entered_test = attrs_are_test_only(&foreign_item_attrs(item));
        if entered_test {
            self.test_depth += 1;
        }
        if let ForeignItem::Verbatim(tokens) = item {
            self.visit_token_stream_items(tokens.clone(), true);
        }
        visit::visit_foreign_item(self, item);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_generic_param(&mut self, param: &syn::GenericParam) {
        let entered_test = attrs_are_test_only(generic_param_attrs(param));
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_generic_param(self, param);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_field(&mut self, field: &Field) {
        let entered_test = attrs_are_test_only(&field.attrs);
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_field(self, field);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_variant(&mut self, variant: &Variant) {
        let entered_test = attrs_are_test_only(&variant.attrs);
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_variant(self, variant);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_fn_arg(&mut self, arg: &FnArg) {
        let entered_test = attrs_are_test_only(fn_arg_attrs(arg));
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_fn_arg(self, arg);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_local(&mut self, local: &Local) {
        let entered_test = attrs_are_test_only(&local.attrs);
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_local(self, local);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        let entered_test = match stmt {
            Stmt::Macro(mac) => attrs_are_test_only(&mac.attrs),
            Stmt::Expr(expr, _) => attrs_are_test_only(&expr_attrs(expr)),
            _ => false,
        };
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_stmt(self, stmt);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_arm(&mut self, arm: &Arm) {
        let entered_test = attrs_are_test_only(&arm.attrs);
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_arm(self, arm);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_expr(&mut self, expr: &Expr) {
        let entered_test = attrs_are_test_only(&expr_attrs(expr));
        if entered_test {
            self.test_depth += 1;
        }
        if let Expr::Verbatim(tokens) = expr {
            self.visit_token_stream_items(tokens.clone(), true);
        }
        visit::visit_expr(self, expr);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_pat(&mut self, pat: &Pat) {
        let entered_test = attrs_are_test_only(&pat_attrs(pat));
        if entered_test {
            self.test_depth += 1;
        }
        if let Pat::Verbatim(tokens) = pat {
            let (scope, _) = self.current_scope();
            collect_scoped_paths_in_tokens(tokens.clone(), scope, &mut self.data.paths);
        }
        visit::visit_pat(self, pat);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_type(&mut self, ty: &syn::Type) {
        if let syn::Type::Verbatim(tokens) = ty {
            let (scope, _) = self.current_scope();
            collect_scoped_paths_in_tokens(tokens.clone(), scope, &mut self.data.paths);
        }
        visit::visit_type(self, ty);
    }

    fn visit_type_param_bound(&mut self, bound: &syn::TypeParamBound) {
        if let syn::TypeParamBound::Verbatim(tokens) = bound {
            let (scope, _) = self.current_scope();
            collect_scoped_paths_in_tokens(tokens.clone(), scope, &mut self.data.paths);
        }
        visit::visit_type_param_bound(self, bound);
    }

    fn visit_field_value(&mut self, field: &FieldValue) {
        let entered_test = attrs_are_test_only(&field.attrs);
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_field_value(self, field);
        if entered_test {
            self.test_depth -= 1;
        }
    }

    fn visit_field_pat(&mut self, field: &FieldPat) {
        let entered_test = attrs_are_test_only(&field.attrs);
        if entered_test {
            self.test_depth += 1;
        }
        visit::visit_field_pat(self, field);
        if entered_test {
            self.test_depth -= 1;
        }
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

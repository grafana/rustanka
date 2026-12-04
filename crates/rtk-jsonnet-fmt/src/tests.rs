//! Focused cases for each pass. Every expected output was produced by
//! go-jsonnet v0.22.0's formatter with `formatter.DefaultOptions()`. Note
//! that it is not idempotent: `FixParens` removes one level of nesting per run.

use crate::Quirks;

#[track_caller]
fn check(input: &str, expected: &str) {
	check_with(Quirks::Go, input, expected);
}

#[track_caller]
fn check_with(quirks: Quirks, input: &str, expected: &str) {
	let formatted = crate::format(input, quirks).unwrap();
	assert_eq!(formatted, expected, "formatting {input:?}");
}

#[track_caller]
fn rejects(quirks: Quirks, input: &str) {
	let result = crate::format(input, quirks);
	assert!(result.is_err(), "formatting {input:?}: {result:?}");
}

#[test]
fn apply_alignment() {
	check(
		r"foo(1,
    2, bar(3,
4))",
		r"foo(1,
    2,
    bar(3,
        4))
",
	);
}

#[test]
fn asserts_and_super() {
	check(
		r"{
  assert self.a : 'msg',
  a: super.a + super['b'],
  c: 'a' in super,
}
",
		r"{
  assert self.a : 'msg',
  a: super.a + super['b'],
  c: 'a' in super,
}
",
	);
}

#[test]
fn binary_alignment() {
	check(
		r"a &&
b &&
    c",
		r"a &&
b &&
c
",
	);
}

#[test]
fn carriage_return_does_not_end_a_comment() {
	check(
		"{\n  a: 1, // note\r  b: 2,\n  c: 3, # more\r\n}\n",
		"{\n  a: 1,  // note\r  b: 2,\n  c: 3,  // more\n}\n",
	);
}

#[test]
fn comment_style() {
	check(
		r"#!/usr/bin/env jsonnet
# hash
{
  a: 1,  # trailing
  /* inline */ b: 2,
  /*
     block
       comment
  */
  c: 3,
}
",
		r"#!/usr/bin/env jsonnet
// hash
{
  a: 1,  // trailing
  /* inline */
  b: 2,
  /*
     block
       comment
  */
  c: 3,
}
",
	);
}

#[test]
fn comprehension_condition_text_block() {
	check(
		r"[x for x in a if |||
    blk
  ||| == x]",
		r"[x for x in a if |||
    blk
  ||| == x]
",
	);
}

#[test]
fn comprehension_over_super() {
	check(
		r"{ a: [x for x in super.y] }",
		r"{ a: [x for x in super.y] }
",
	);
}

#[test]
fn comprehensions() {
	check(
		r"{
  [k]: v
  for k in ks
  if k != 'x'
    for v in vs
}
",
		r"{
  [k]: v
  for k in ks
  if k != 'x'
  for v in vs
}
",
	);
}

#[test]
fn conditionals_and_functions() {
	check(
		r"local f(x, y=2) = if x then
y else
  error 'no';
function(a,
b) f(a,
  b)",
		r"local f(x, y=2) = if x then
  y else
  error 'no';
function(a,
         b) f(a,
              b)
",
	);
}

#[test]
fn digit_separators() {
	check(
		r"[1_000, 1e1_0, 1.0_1, a[1_0]]",
		r"[1000, 1e10, 1.01, a[10]]
",
	);
}

#[test]
fn empty_things() {
	check(
		r"[{}, [], f(), {  }, [  ]]",
		r"[{}, [], f(), {}, []]
",
	);
}

#[test]
fn expands_when_split() {
	check(
		r"{a: 1, b: [1, 2,
3], c: f(1,
2), d: (
1)}",
		r"{ a: 1, b: [
  1,
  2,
  3,
], c: f(1,
        2), d: (
  1
) }
",
	);
}

#[test]
fn field_names() {
	check(
		r#"{ 'a': 1, "b-c": 2, ['d']: 3, ['e'](x): x, 'local': 4, x: y['z'], w: y["if"] }"#,
		r"{ a: 1, 'b-c': 2, d: 3, e(x): x, 'local': 4, x: y.z, w: y['if'] }
",
	);
}

#[test]
fn final_comment() {
	check(
		r"{}
// trailing comment


",
		r"{}
// trailing comment
",
	);
}

#[test]
fn hashbang_only_first() {
	check(
		r"# not a hashbang
#! but this is not first
1
",
		r"// not a hashbang
//! but this is not first
1
",
	);
}

#[test]
fn implicit_plus() {
	check(
		r"a + { b: 1 } + c.d + { e: 2 } + f() + {}",
		r"a { b: 1 } + c.d + { e: 2 } + f() + {}
",
	);
}

#[test]
fn import_kinds() {
	check(
		r#"[import 'a.jsonnet', importstr "b.txt", importbin 'c.bin']"#,
		r"[import 'a.jsonnet', importstr 'b.txt', importbin 'c.bin']
",
	);
}

#[test]
fn indentation() {
	check(
		r"{
local x = 1,
      a: {
 b: [
         1,
  ],
      },
  f(x, y)::
    x +
      y,
}
",
		r"{
  local x = 1,
  a: {
    b: [
      1,
    ],
  },
  f(x, y)::
    x +
    y,
}
",
	);
}

#[test]
fn initial_and_max_blank_lines() {
	check(
		r"


{
  a: 1,




  b: 2,
}



",
		r"{
  a: 1,


  b: 2,
}
",
	);
}

#[test]
fn interstitial_comments() {
	check(
		r"[1 /* one */, /* two */ 2]",
		r"[1/* one */, /* two */ 2]
",
	);
}

#[test]
fn locals() {
	check(
		r"local a = 1, b = 2,
  c = 3; local
  d = 4; [a, b, c, d]",
		r"local a = 1,
      b = 2,
      c = 3; local
  d = 4; [a, b, c, d]
",
	);
}

#[test]
fn named_args() {
	check(
		r"f(a,
  b=1,
  c=2)",
		r"f(a,
  b=1,
  c=2)
",
	);
}

#[test]
fn object_locals_and_methods() {
	check(
		r"{ local a = 1, f(x):: x, g: function(y) y, h+: { i: 1 } }",
		r"{ local a = 1, f(x):: x, g: function(y) y, h+: { i: 1 } }
",
	);
}

#[test]
fn parens() {
	check(
		r"((((1)))) + ((a))",
		r"((1)) + (a)
",
	);
}

#[test]
fn slice_colons() {
	check(
		r"[a[1::], a[::], a[1:2:3], a[:2], a[::2]]",
		r"[a[1:], a[:], a[1:2:3], a[:2], a[::2]]
",
	);
}

#[test]
fn slice_double_colon_before_unary() {
	check(
		r"[a[1::-1], a[::-1], a[:-1]]",
		r"[a[1::-1], a[::-1], a[:-1]]
",
	);
}

#[test]
fn sort_imports() {
	check(
		r#"local z = import 'z.libsonnet';  // zed
local a = import "a.libsonnet";

local c = import 'c.libsonnet';
local b = import 'b.libsonnet';
{}
"#,
		r"local a = import 'a.libsonnet';
local z = import 'z.libsonnet';  // zed

local b = import 'b.libsonnet';
local c = import 'c.libsonnet';
{}
",
	);
}

#[test]
fn sort_imports_duplicate_names() {
	check(
		r"local a = import 'z.libsonnet';
local a = import 'a.libsonnet';
a
",
		r"local a = import 'z.libsonnet';
local a = import 'a.libsonnet';
a
",
	);
}

#[test]
fn string_style() {
	check(
		r#"["a", "it's", 'say "hi"', "both ' and \"", "\u00e9\n", @"verbatim "" here", @'v''s']"#,
		r#"['a', "it's", 'say "hi"', "both ' and \"", 'é\n', @"verbatim "" here", @'v''s']
"#,
	);
}

#[test]
fn tailstrict_and_unary() {
	check(
		r"[-x, !y, ~z, f(1) tailstrict, -$.a]",
		r"[-x, !y, ~z, f(1) tailstrict, -$.a]
",
	);
}

#[test]
fn text_block() {
	check(
		r"{
    a: |||
        line one

          indented
    |||,
    b: |||-
      chomped
    |||,
}
",
		r"{
  a: |||
    line one

      indented
  |||,
  b: |||-
    chomped
  |||,
}
",
	);
}

#[test]
fn trailing_commas() {
	check(
		r"[
  1,
  2
] + [1, 2,] + { a: 1, } + [x, for x in y] + {[k]: 1, for k in y}",
		r"[
  1,
  2,
] + [1, 2] + { a: 1 } + [x for x in y] + { [k]: 1 for k in y }
",
	);
}

#[test]
fn unary_binds_tighter_than_multiplication() {
	check(
		r"local x = -a *
  b; [x, !c
% d, ~e / f
]",
		r"local x = -a *
          b; [
  x,
  !c
  % d,
  ~e / f,
]
",
	);
}

#[test]
fn unary_statements() {
	check(
		r"[-local x = 1; x, !assert true; x]",
		r"[-local x = 1; x, !assert true; x]
",
	);
}

/// Each operator run here lexes the same in go-jsonnet as in jrsonnet.
#[rstest::rstest]
#[case::dollars(r"$*$", "$ * $\n")]
#[case::dollar_in_slice(r"a[$:-1]", "a[$:-1]\n")]
#[case::plus_visibility(r"{a+::1}", "{ a+:: 1 }\n")]
#[case::slice_step(r"a[1::-1]", "a[1::-1]\n")]
#[case::sign_after_operator(r"a+-b", "a + -b\n")]
#[case::sign_after_division(r"a/-b", "a / -b\n")]
#[case::field_then_sign(r"{ a:-1 }", "{ a: -1 }\n")]
fn operators_lexed_alike(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// What follows `in super` is handed back to the enclosing operators, as
/// go-jsonnet's parser does, and accepted wherever one of them can take it.
#[rstest::rstest]
#[case::after_error(r"0+error a in super-1", "0 + error a in super - 1\n")]
#[case::after_local(r"0+local x=1; a in super-1", "0 + local x = 1; a in super - 1\n")]
#[case::after_unary_function(r"-function() a in super+1", "-function() a in super + 1\n")]
#[case::dangling_else(
	r"if c then 0 + if d then a in super - 1 else b",
	"if c then 0 + if d then a in super - 1 else b\n"
)]
fn in_super_hands_back(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// Formatting recurses on the tree's depth, so the stack has to grow with it.
#[rstest::rstest]
#[case::binary("0+", "0", "")]
#[case::parens("(", "0", ")")]
#[case::arrays("[", "0", "]")]
#[case::unary("-", "0", "")]
fn deep_nesting(#[case] open: &str, #[case] middle: &str, #[case] close: &str) {
	let input = format!("{}{middle}{}", open.repeat(3000), close.repeat(3000));
	crate::format(&input, Quirks::Go).unwrap();
}

/// Each of these is a parse error to go-jsonnet.
#[rstest::rstest]
#[case::collapsed_and(r"a&&!b")]
#[case::collapsed_dollar(r"self.a==$.a")]
#[case::collapsed_equality(r"a==-1")]
#[case::collapsed_visibility(r"{a::-1}")]
#[case::collapsed_dollar_comparison(r"$<0")]
#[case::collapsed_plus_visibility(r"{a+::-1}")]
#[case::in_super_then_tighter(r"0 + if d then a in super * 2 else b")]
#[case::in_super_in_then_branch(r"if c then a in super*2 else b")]
#[case::in_super_after_unary(r"0*-a in super+1")]
#[case::in_super_at_the_top(r"a in super+1")]
#[case::in_super_claims_no_second_else(r"if c then 0 + if d then a in super - 1 else b else e")]
#[case::computed_import_on_the_right(r"x + import 'a' + b")]
#[case::computed_import_under_unary(r"-import 'a' + b")]
#[case::sign_in_unicode_escape(r#""\u+abc""#)]
#[case::suffix_after_in_super(r"x in super.b")]
#[case::unterminated_comment(r"{a: 1} /* x")]
fn go_rejects(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

#[test]
fn jrsonnet_digit_separators_are_kept() {
	check_with(
		Quirks::Jrsonnet,
		r"[1_000, 1e1_0]",
		r"[1_000, 1e1_0]
",
	);
}

#[test]
fn jrsonnet_operators_are_not_collapsed() {
	check_with(
		Quirks::Jrsonnet,
		r"[a==-1, a&&!b, {a::-1}]",
		r"[a == -1, a && !b, { a:: -1 }]
",
	);
}

#[test]
fn jrsonnet_suffix_after_in_super_is_indexed() {
	check_with(
		Quirks::Jrsonnet,
		r"x in super.b",
		r"x in super.b
",
	);
}

/// Refused by every implementation, whatever the quirks.
#[test]
fn jrsonnet_still_rejects() {
	rejects(Quirks::Jrsonnet, r"{a: 1} /* x");
	rejects(Quirks::Jrsonnet, r"x + import 'a' + b");
}

mod layout;
mod lexing;
mod parsing;

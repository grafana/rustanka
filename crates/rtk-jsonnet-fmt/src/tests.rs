//! Focused cases for each pass. Every expected output was produced by
//! go-jsonnet v0.22.0's formatter with `formatter.DefaultOptions()`. Note
//! that it is not idempotent: `FixParens` removes one level of nesting per run.

#[track_caller]
fn check(input: &str, expected: &str) {
	let formatted = crate::format(input).unwrap();
	assert_eq!(formatted, expected, "formatting {input:?}");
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

//! Edge cases where go-jsonnet and jrsonnet differ: layout. Every expected
//! output comes from go-jsonnet v0.22.0 (tk fmt).

#[allow(unused_imports)]
use super::{check, check_with, rejects};
#[allow(unused_imports)]
use crate::Quirks;

/// Comments on one line stay where they are, though go drops the space before a comment that precedes a closing bracket, a comma or a colon, and loses one between a named argument and its `=` entirely.
#[rstest::rstest]
#[case::empty_object("{ /* nothing */ }", "{/* nothing */ }\n")]
#[case::empty_array("[ /* x */ ]", "[/* x */]\n")]
#[case::empty_call("f(/* c */)", "f(/* c */)\n")]
#[case::before_colon(r#"{ "a" /* c */ : "b" }"#, "{ a/* c */: 'b' }\n")]
#[case::before_comma("{ a: 1 /* c */ , b: 2 }", "{ a: 1/* c */, b: 2 }\n")]
#[case::before_paren_close("(1 /* c */)", "(1/* c */)\n")]
#[case::before_array_close("[1 /* c */]", "[1 /* c */]\n")]
#[case::after_trailing_comma("[1, /* x */]", "[1 /* x */]\n")]
#[case::around_dot("a. /* c */ b", "a./* c */b\n")]
#[case::after_super("{ a: super /* c */ .b }", "{ a: super/* c */.b }\n")]
#[case::after_unary("! /* c */ a", "!/* c */ a\n")]
#[case::before_semicolon("assert a /* c */ ; b", "assert a/* c */; b\n")]
#[case::in_slice_step("a[1:2: /* c */ 3]", "a[1:2:/* c */ 3]\n")]
#[case::param_default("function(a /* c */ = 1) a", "function(a/* c */=1) a\n")]
#[case::named_arg_name_is_dropped("f(a /* c */ = 1)", "f(a=1)\n")]
#[case::named_arg_value("f(a = /* c */ 1)", "f(a=/* c */ 1)\n")]
#[case::several("1 /* a */ /* b */ // c\n", "1 /* a */ /* b */  // c\n")]
#[case::after_final_expression("{} // end", "{}  // end\n")]
#[case::tab_inside("1 //\tx", "1  //\tx\n")]
#[case::tab_before("1\t// x\n", "1  // x\n")]
fn comments_inline(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[test]
fn comment_before_comma() {
	check(
		r"[1 // one
, 2]",
		r"[1  // one
 , 2]
",
	);
}

#[test]
fn comment_after_comma_expands_array() {
	check(
		r"[1, // one
2]",
		r"[
  1,  // one
  2,
]
",
	);
}

#[test]
fn comment_before_for_expands_comprehension() {
	check(
		r"[x // c
for x in y]",
		r"[
  x  // c
  for x in y
]
",
	);
}

#[test]
fn comment_between_for_and_in() {
	check(
		r"[x for x // c
in y]",
		r"[x for x  // c
 in y]
",
	);
}

#[test]
fn comment_in_empty_object() {
	check(
		r"{ // nothing
}",
		r"{  // nothing
}
",
	);
}

#[test]
fn comment_in_empty_call() {
	check(
		r"f( // c
)",
		r"f(  // c
)
",
	);
}

#[test]
fn comment_before_else() {
	check(
		r"if a then b
// otherwise
else c",
		r"if a then b
// otherwise
else c
",
	);
}

#[test]
fn comments_around_operator() {
	check(
		r"a // x
+ // y
b",
		r"a  // x
+  // y
b
",
	);
}

#[test]
fn comment_after_trailing_comma_in_params() {
	check(
		r"function(a, // c
) a",
		r"function(
  a,  // c
) a
",
	);
}

#[test]
fn comment_after_local_keyword() {
	check(
		r"local // c
a = 1; a",
		r"local  // c
  a = 1; a
",
	);
}

#[test]
fn comment_after_function_keyword() {
	check(
		r"function // c
(x) x",
		r"function  // c
(x) x
",
	);
}

#[test]
fn comment_before_semicolon() {
	check(
		r"local a = 1 // c
; a",
		r"local a = 1  // c
; a
",
	);
}

#[test]
fn comment_before_assert_colon() {
	check(
		r#"{ assert a // c
: "m" }"#,
		r"{ assert a  // c
         : 'm' }
",
	);
}

#[test]
fn comment_inside_parens() {
	check(
		r"( // p
 1 )",
		r"(  // p
  1
)
",
	);
}

#[test]
fn comment_after_last_field_gets_comma() {
	check(
		r"{
  a: 1,
  b: 2  // last
}",
		r"{
  a: 1,
  b: 2,  // last
}
",
	);
}

#[test]
fn block_comment_before_trailing_comma() {
	check(
		r"{
  a: 1 /* x */,
}",
		r"{
  a: 1/* x */,
}
",
	);
}

#[test]
fn hash_comment_becomes_slashes_and_expands() {
	check(
		r"{ a: 1 # c
}",
		r"{
  a: 1,  // c
}
",
	);
}

#[test]
fn multi_line_block_comment_after_expression() {
	check(
		r"1 /* a
b */",
		r"1
/* a
b */
",
	);
}

#[test]
fn final_comments_keep_two_blank_lines() {
	check(
		r"1


// a



// b
",
		r"1


// a


// b
",
	);
}

#[test]
fn block_comment_after_line_comment_at_eof() {
	check(
		r"1 // a
/* b */",
		r"1  // a
/* b */
",
	);
}

#[test]
#[allow(clippy::literal_string_with_formatting_args)]
fn hashbang_keeps_blank_lines() {
	check(
		r"#!/bin/jsonnet


{a:1}",
		r"#!/bin/jsonnet


{ a: 1 }
",
	);
}

#[test]
fn hashbang_then_hash_comment() {
	check(
		r"#!/x
# y
1",
		r"#!/x
// y
1
",
	);
}

/// `#` becomes `//` with the rest of the line untouched; `//` comments are never rewritten.
#[rstest::rstest]
#[case::extra_spaces("#   a\n1", "//   a\n1\n")]
#[case::double_hash("## a\n1", "//# a\n1\n")]
#[case::triple_slash("/// doc\n1", "/// doc\n1\n")]
#[case::many_slashes("////  a\n1", "////  a\n1\n")]
#[case::no_space("#x\n1", "//x\n1\n")]
fn hash_comments(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[test]
fn block_comment_reindented_from_shallower() {
	check(
		r"{
  a: 1,
/*
   x
  y
*/
  b: 2,
}",
		r"{
  a: 1,
  /*
     x
    y
  */
  b: 2,
}
",
	);
}

#[test]
fn block_comment_line_left_of_opening() {
	check(
		r"{
    /* a
  b */
    c: 1,
}",
		r"{
  /* a
  b */
  c: 1,
}
",
	);
}

#[test]
fn block_comment_star_lines() {
	check(
		r"{
      /* a
       * b */
      a: 1,
}",
		r"{
  /* a
   * b */
  a: 1,
}
",
	);
}

#[test]
fn block_comment_from_first_column() {
	check(
		r"{
a: {
/* a
  b
    c */
b: 1,
},
}",
		r"{
  a: {
    /* a
      b
        c */
    b: 1,
  },
}
",
	);
}

#[test]
fn block_comment_keeps_blank_line() {
	check(
		r"{
    /*

      x
    */
    a: 1,
}",
		r"{
  /*

    x
  */
  a: 1,
}
",
	);
}

#[test]
fn block_comment_strips_trailing_whitespace() {
	check(
		"{\n    /*   \n      x   \n    */\n    a: 1,\n}",
		r"{
  /*
    x
  */
  a: 1,
}
",
	);
}

#[test]
fn block_comment_tab_indented_line() {
	check(
		"{\n  /*\n\tx\n    y\n  */\n  a: 1,\n}",
		r"{
  /*
  x
    y
  */
  a: 1,
}
",
	);
}

#[test]
fn block_comment_tab_indented() {
	check(
		"{\n\t/*\n\t\tx\n\t*/\n\ta: 1,\n}",
		"{\n  /*\n  \tx\n  */\n  a: 1,\n}\n",
	);
}

#[test]
fn block_comment_mid_line_moves_value() {
	check(
		r"{
  a: 1, b: /* x
     y */ 2,
}",
		r"{
  a: 1,
  b:
    /* x
    y */
    2,
}
",
	);
}

#[test]
fn block_comment_after_comma_moves_to_own_line() {
	check(
		r"{
  a: 1, /* x
  y */
  b: 2,
}",
		r"{
  a: 1,
  /* x
  y */
  b: 2,
}
",
	);
}

#[test]
fn blank_lines_capped_around_comment() {
	check(
		r"{
  a: 1,



  // c



  b: 2,
}",
		r"{
  a: 1,


  // c


  b: 2,
}
",
	);
}

#[test]
fn blank_lines_kept_before_closing_brace() {
	check(
		r"{
  a: 1,


}",
		r"{
  a: 1,


}
",
	);
}

#[test]
fn blank_lines_kept_after_opening_brace() {
	check(
		r"{


  a: 1,
}",
		r"{


  a: 1,
}
",
	);
}

#[test]
fn blank_lines_inside_empty_object() {
	check(
		r"{

  // c

}",
		r"{

  // c

}
",
	);
}

#[test]
fn blank_lines_after_leading_comment() {
	check(
		r"// c



1",
		r"// c


1
",
	);
}

#[test]
fn initial_blank_lines_before_comment() {
	check(
		r"


// top
1",
		r"// top
1
",
	);
}

#[test]
fn binary_chain_continuations_lose_indent() {
	check(
		r"a + b
  + c
      + d",
		r"a + b
+ c
+ d
",
	);
}

#[test]
fn parenthesised_binary_aligns_to_paren() {
	check(
		r"(a
+ b) * c",
		r"(a
 + b) * c
",
	);
}

#[test]
fn else_if_chain_flattens() {
	check(
		r"if a then 1
else if b then 2
   else if c then 3
      else 4",
		r"if a then 1
else if b then 2
else if c then 3
else 4
",
	);
}

#[test]
fn if_branches_on_own_lines_indent() {
	check(
		r"if a then
{
x: 1,
}
else
{
y: 2,
}",
		r"if a then
  {
    x: 1,
  }
else
  {
    y: 2,
  }
",
	);
}

#[test]
fn object_value_on_next_line_indents() {
	check(
		r"{
  a:
    {
      b: 1,
    },
}",
		r"{
  a:
    {
      b: 1,
    },
}
",
	);
}

#[test]
fn local_value_on_next_line_indents() {
	check(
		r"local x =
{
a: 1,
};
x",
		r"local x =
  {
    a: 1,
  };
x
",
	);
}

#[test]
fn local_binds_align_after_multiline_params() {
	check(
		r"local f(a,
b) = a,
g = 1; f",
		r"local f(a,
        b) = a,
      g = 1; f
",
	);
}

#[test]
fn array_of_split_objects_hugs() {
	check(
		r"[{
a: 1,
}, {
b: 2,
}]",
		r"[{
  a: 1,
}, {
  b: 2,
}]
",
	);
}

#[test]
fn nested_closers_on_one_line() {
	check(
		r"[[[
1]]]",
		r"[[[
  1,
]]]
",
	);
}

#[test]
fn elements_on_continuation_lines_expand() {
	check(
		r"[1, 2,
 3, 4]",
		r"[
  1,
  2,
  3,
  4,
]
",
	);
}

#[test]
fn call_args_on_split_line_stay_together() {
	check(
		r"f(a, b
)",
		r"f(
  a, b
)
",
	);
}

#[test]
fn split_slice_aligns_after_colon() {
	check(
		r"a[
1:
2
]",
		r"a[
  1:
   2
]
",
	);
}

#[test]
fn split_index_chain_is_not_indented() {
	check(
		r"a
.b
.c",
		r"a
.b
.c
",
	);
}

#[test]
fn split_unary_indents_operand() {
	check(
		r"-
a", r"-
  a
",
	);
}

#[test]
fn split_object_assert_aligns_message() {
	check(
		r#"{
assert a
: "m",
c: 1,
}"#,
		r"{
  assert a
         : 'm',
  c: 1,
}
",
	);
}

#[test]
fn in_super_continuation() {
	check(
		r#"{ a: "x"
in super }"#,
		r"{ a: 'x'
    in super }
",
	);
}

#[test]
fn text_block_argument_alignment() {
	check(
		r"[f(|||
  x
|||, 2,
3)]",
		r"[f(|||
     x
   |||,
   2,
   3)]
",
	);
}

#[test]
fn text_block_in_array_is_reindented() {
	check(
		r"[
|||
  a
|||,
|||
  b
|||,
]",
		r"[
  |||
    a
  |||,
  |||
    b
  |||,
]
",
	);
}

/// Continuation lines align to a byte column, not a character column, and to the column of the *formatted* text.
#[rstest::rstest]
#[case::two_byte_chars("f('éé', h(1,\n2))", "f('éé', h(1,\n            2))\n")]
#[case::four_byte_chars("['😀😀', f(1,\n2)]", "['😀😀', f(1,\n               2)]\n")]
#[case::escape_decoded("['\\u00e9', f(1,\n2)]", "['é', f(1,\n         2)]\n")]
#[case::parens_stripped("[((1)), f(1,\n2)]", "[(1), f(1,\n        2)]\n")]
#[case::plus_removed("[a + {}, f(1,\n2)]", "[a {}, f(1,\n         2)]\n")]
#[case::tab_dropped("[\tf(1,\n2)]", "[f(1,\n   2)]\n")]
fn alignment_counts_bytes(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// `FixParens` strips one level per run, and keeps the last pair even around literals and variables.
#[rstest::rstest]
#[case::literals(
	r#"[(1), ("s"), (true), (null), (self), ($)]"#,
	"[(1), ('s'), (true), (null), (self), ($)]\n"
)]
#[case::vars_and_calls("(a) + (b.c) + (f(x))", "(a) + (b.c) + (f(x))\n")]
#[case::four_levels("((((a))))", "((a))\n")]
#[case::index_target("((a)).b", "(a).b\n")]
#[case::call_target("((f))(1)", "(f)(1)\n")]
#[case::around_local("((local x = 1; x))", "(local x = 1; x)\n")]
#[case::comment_after_inner("((1) /* c */)", "(1/* c */)\n")]
#[case::comment_before_inner_moves_out("( /* c */ (1))", "/* c */ (1)\n")]
fn fix_parens(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[test]
fn split_parens_gain_a_leading_blank_line() {
	check(
		r"(
(
1
)
)",
		r"
(
  1
)
",
	);
}

#[test]
fn split_inner_parens_leading_blank_line() {
	check(
		r"(
(1))", r"
(1
)
",
	);
}

#[test]
fn split_parens_one_level() {
	check(
		r"((1
))",
		r"(
  1
)
",
	);
}

#[test]
fn split_triple_parens() {
	check(
		r"(((
1)))",
		r"((
   1
 ))
",
	);
}

/// `a + { ... }` becomes `a { ... }` only when the left side is a variable, an index or a call, and not `self`, `$`, `super` or a chain.
#[rstest::rstest]
#[case::chain_first_only("a + {} + {b: 1}", "a {} + { b: 1 }\n")]
#[case::in_field("{ a: x + { b: 1 } }", "{ a: x { b: 1 } }\n")]
#[case::dollar_index("$.a + { b: 1 }", "$.a { b: 1 }\n")]
#[case::comment_kept("a + /* c */ {b: 1}", "a /* c */ { b: 1 }\n")]
#[case::parens_kept("(a) + {b: 1}", "(a) + { b: 1 }\n")]
#[case::super_index_kept("{ a: super.b + { c: 1 } }", "{ a: super.b + { c: 1 } }\n")]
#[case::self_kept("{ a: self + { b: 1 } }", "{ a: self + { b: 1 } }\n")]
#[case::dollar_kept("$ + { b: 1 }", "$ + { b: 1 }\n")]
#[case::left_assoc_chain_kept("a + b + { c: 1 }", "a + b + { c: 1 }\n")]
#[case::object_lhs_kept("{ a: 1 } + { b: 2 }", "{ a: 1 } + { b: 2 }\n")]
#[case::minus_kept("a - {b: 1}", "a - { b: 1 }\n")]
fn plus_object(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[test]
fn plus_object_across_lines() {
	check(
		r"a +
{b: 1}",
		r"a
{ b: 1 }
",
	);
}

#[test]
fn plus_object_line_comment() {
	check(
		r"a + // c
{ b: 1 }",
		r"a  // c
{ b: 1 }
",
	);
}

#[test]
fn plus_object_multiline_rhs() {
	check(
		r"a + {
b: 1,
}",
		r"a {
  b: 1,
}
",
	);
}

#[test]
fn imports_sorted_by_path_not_name() {
	check(
		r"local b = import 'a';
local a = import 'b';
{}",
		r"local b = import 'a';
local a = import 'b';
{}
",
	);
}

#[test]
fn imports_equal_paths_keep_order() {
	check(
		r"local b = import 'x';
local a = import 'x';
local c = import 'a';
{}",
		r"local c = import 'a';
local b = import 'x';
local a = import 'x';
{}
",
	);
}

#[test]
fn imports_sorted_bytewise() {
	check(
		r"local b = import 'b';
local B = import 'B';
local a = import 'a';
{}",
		r"local B = import 'B';
local a = import 'a';
local b = import 'b';
{}
",
	);
}

#[test]
fn imports_comment_line_splits_groups() {
	check(
		r"local c = import 'c';
// sep
local b = import 'b';
local a = import 'a';
{}",
		r"local c = import 'c';
// sep
local a = import 'a';
local b = import 'b';
{}
",
	);
}

#[test]
fn imports_comments_above_keep_order() {
	check(
		r"// bee
local b = import 'b';
// ay
local a = import 'a';
{}",
		r"// bee
local b = import 'b';
// ay
local a = import 'a';
{}
",
	);
}

#[test]
fn imports_trailing_comments_move_with_bind() {
	check(
		r"local b = import 'b';  // bee
local a = import 'a';  // ay
{}",
		r"local a = import 'a';  // ay
local b = import 'b';  // bee
{}
",
	);
}

#[test]
fn imports_trailing_block_comment_spacing() {
	check(
		r"local b = import 'b';  /* bee */
local a = import 'a';
{}",
		r"local a = import 'a';
local b = import 'b'; /* bee */
{}
",
	);
}

#[test]
fn imports_stop_at_first_non_import() {
	check(
		r"local c = import 'c';
local x = 1;
local b = import 'b';
local a = import 'a';
{}",
		r"local c = import 'c';
local x = 1;
local b = import 'b';
local a = import 'a';
{}
",
	);
}

#[test]
fn imports_after_non_import_unsorted() {
	check(
		r"local x = 1;
local b = import 'b';
local a = import 'a';
{}",
		r"local x = 1;
local b = import 'b';
local a = import 'a';
{}
",
	);
}

#[test]
fn imports_sorted_before_non_import() {
	check(
		r"local b = import 'b';
local a = import 'a';
local x = 1;
local d = import 'd';
local c = import 'c';
{}",
		r"local a = import 'a';
local b = import 'b';
local x = 1;
local d = import 'd';
local c = import 'c';
{}
",
	);
}

#[test]
fn importstr_and_importbin_not_sorted() {
	check(
		r"local c = importbin 'c';
local b = importstr 'b';
local a = import 'a';
{}",
		r"local c = importbin 'c';
local b = importstr 'b';
local a = import 'a';
{}
",
	);
}

#[test]
fn imports_multi_bind_split() {
	check(
		r"local b = import 'b', a = import 'a';
local c = import 'c';
{}",
		r"local a = import 'a';
local b = import 'b';
local c = import 'c';
{}
",
	);
}

#[test]
fn imports_multi_bind_with_non_import() {
	check(
		r"local b = import 'b', f(x) = x;
local a = import 'a';
{}",
		r"local b = import 'b', f(x) = x;
local a = import 'a';
{}
",
	);
}

#[test]
fn imports_parenthesised_not_sorted() {
	check(
		r"local b = (import 'b');
local a = import 'a';
{}",
		r"local b = (import 'b');
local a = import 'a';
{}
",
	);
}

#[test]
fn imports_on_one_line_split() {
	check(
		"local b = import 'b'; local a = import 'a'; {}",
		r"local a = import 'a';
local b = import 'b';
{}
",
	);
}

#[test]
fn imports_after_leading_block_comment() {
	check(
		r"/* hi */
local b = import 'b';
local a = import 'a';
{}",
		r"/* hi */
local a = import 'a';
local b = import 'b';
{}
",
	);
}

#[test]
fn imports_nested_not_sorted() {
	check(
		r"function(x)
  local b = import 'b';
  local a = import 'a';
  x",
		r"function(x)
  local b = import 'b';
  local a = import 'a';
  x
",
	);
}

#[test]
fn imports_object_locals_not_sorted() {
	check(
		r"{
local b = import 'b',
local a = import 'a',
}",
		r"{
  local b = import 'b',
  local a = import 'a',
}
",
	);
}

/// Trailing commas: dropped on one line in arrays and objects, but kept in params and calls.
#[rstest::rstest]
#[case::params("function(a, b,) a", "function(a, b,) a\n")]
#[case::call("f(a, b,)", "f(a, b,)\n")]
#[case::local_function("local f(a, b,) = a; f", "local f(a, b,) = a; f\n")]
fn trailing_commas(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[test]
fn trailing_comma_added_when_object_closes_inline() {
	check(
		r"{
  a: 1,
  b: 2 }",
		r"{
  a: 1,
  b: 2,
}
",
	);
}

#[test]
fn trailing_comma_added_when_object_opens_inline() {
	check(
		r"{
a: 1 }",
		r"{
  a: 1,
}
",
	);
}

#[test]
fn trailing_comma_split_call_not_added() {
	check(
		r"f(
  a,
  b
)",
		r"f(
  a,
  b
)
",
	);
}

#[test]
fn trailing_comma_split_params_not_added() {
	check(
		r"function(
a,
b
) a",
		r"function(
  a,
  b
) a
",
	);
}

#[test]
fn trailing_comma_comprehension_not_added() {
	check(
		r"[
  x
  for x in y
]",
		r"[
  x
  for x in y
]
",
	);
}

#[test]
fn trailing_comma_before_line_comment() {
	check(
		r"[
  1 // one
]",
		r"[
  1,  // one
]
",
	);
}

/// Strings switch to single quotes unless the text holds one, re-escaping as they go.
#[rstest::rstest]
#[case::escaped_single_in_double(
	r#""it\'s""#,
	r#""it's"
"#
)]
#[case::escaped_double_in_single(
	r#"'say \"hi\"'"#,
	r#"'say "hi"'
"#
)]
#[case::escaped_double_in_double(
	r#""a\"b""#,
	r#"'a"b'
"#
)]
#[case::both_quotes(
	r#""a'b\"c""#,
	r#""a'b\"c"
"#
)]
#[case::escapes(
	r#""\t\n\\\/""#,
	r"'\t\n\\/'
"
)]
#[case::unicode_escape_decoded(r#""\u0041""#, "'A'\n")]
#[case::raw_crlf_escaped(
	"'a\r\nb'",
	r"'a\r\nb'
"
)]
#[case::verbatim_double_kept(
	r#"@"plain""#,
	r#"@"plain"
"#
)]
#[case::import_path(
	r#"import "it's""#,
	r#"import "it's"
"#
)]
fn strings(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// Field names and indices are unquoted when they are identifiers; keywords and the empty string stay quoted.
#[rstest::rstest]
#[case::keywords(
	r#"{ "if": 1, "self": 2, "function": 3, "importstr": 4, "tailstrict": 5 }"#,
	"{ 'if': 1, 'self': 2, 'function': 3, 'importstr': 4, 'tailstrict': 5 }\n"
)]
#[case::non_identifiers(
	r#"{ "1a": 1, "a1": 2, "_": 3, "": 4 }"#,
	"{ '1a': 1, a1: 2, _: 3, '': 4 }\n"
)]
#[case::single_quote_in_name(
	r#"{ "it's": 1 }"#,
	r#"{ "it's": 1 }
"#
)]
#[case::verbatim_name(r#"{ @"a": 1 }"#, "{ a: 1 }\n")]
#[case::computed_string(r#"{ ["a b"]: 1, ["c"]: 2 }"#, "{ 'a b': 1, c: 2 }\n")]
#[case::hidden_and_plus(r#"{ "a":: 1, "b"::: 2, "c"+: 3 }"#, "{ a:: 1, b::: 2, c+: 3 }\n")]
#[case::index_keyword(r#"a["local"] + a["ok"] + a["a.b"]"#, "a['local'] + a.ok + a['a.b']\n")]
#[case::index_verbatim(r#"a[@"x"]"#, "a.x\n")]
fn field_names(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// Spacing inside one-line constructs.
#[rstest::rstest]
#[case::method_params("{f( x , y ):x}", "{ f(x, y): x }\n")]
#[case::object_only_locals("{local a = 1, local b = 2}", "{ local a = 1, local b = 2 }\n")]
#[case::object_asserts(
	r#"{assert a,assert b:"m",c:1}"#,
	"{ assert a, assert b : 'm', c: 1 }\n"
)]
#[case::named_args("f(a,b =1, c= 2)", "f(a, b=1, c=2)\n")]
#[case::tailstrict("f(1)   tailstrict", "f(1) tailstrict\n")]
#[case::call_chain("a.b.c(1)(2) [3]", "a.b.c(1)(2)[3]\n")]
fn spacing(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[test]
fn empty_object_keeps_blank_line() {
	check(
		r"{

}", r"{

}
",
	);
}

#[test]
fn empty_call_keeps_newline() {
	check(
		r"f(
)", r"f(
)
",
	);
}

#[test]
fn tailstrict_on_next_line() {
	check(
		r"f(1)
tailstrict",
		r"f(1)
tailstrict
",
	);
}

#[test]
fn named_args_realigned() {
	check(
		r"f(a,
    b = 1,
         c=2)",
		r"f(a,
  b=1,
  c=2)
",
	);
}

#[test]
fn crlf_blank_lines() {
	check(
		"{\r\n  a: 1,\r\n\r\n\r\n\r\n  b: 2,\r\n}\r\n",
		r"{
  a: 1,


  b: 2,
}
",
	);
}

#[test]
fn crlf_block_comment() {
	check(
		"{\r\n  /*\r\n   x\r\n  */\r\n  a: 1,\r\n}\r\n",
		r"{
  /*
   x
  */
  a: 1,
}
",
	);
}

#[test]
fn crlf_block_comment_mid_line() {
	check(
		"{\r\n  a: 1, /* x\r\n     y */\r\n  b: 2,\r\n}\r\n",
		r"{
  a: 1,
  /* x
  y */
  b: 2,
}
",
	);
}

#[test]
fn crlf_hashbang() {
	check(
		"#!/x\r\n1\r\n",
		r"#!/x
1
",
	);
}

#[test]
fn crlf_imports() {
	check(
		"local b = import 'b';\r\nlocal a = import 'a';\r\n{}\r\n",
		r"local a = import 'a';
local b = import 'b';
{}
",
	);
}

#[test]
fn crlf_text_block() {
	check(
		"{\r\n  a: |||\r\n    x\r\n  |||,\r\n}\r\n",
		r"{
  a: |||
    x
  |||,
}
",
	);
}

#[test]
fn crlf_verbatim_string() {
	check("@\"a\r\nb\"", "@\"a\r\nb\"\n");
}

#[test]
fn mixed_line_endings() {
	check(
		"{\n  a: 1,\r\n  b: 2,\n}\r\n",
		r"{
  a: 1,
  b: 2,
}
",
	);
}

#[test]
fn lone_cr_is_not_a_line_break() {
	check(
		"{\r  a: 1,\r}\r",
		r"{ a: 1 }
",
	);
}

#[test]
fn tab_indentation() {
	check(
		"{\n\ta: 1,\n\t\tb: 2,\n}",
		r"{
  a: 1,
  b: 2,
}
",
	);
}

#[test]
fn tab_indented_text_block() {
	check(
		"{\n    a: |||\n\tx\n\t  y\n    |||,\n}",
		r"{
  a: |||
    x
      y
  |||,
}
",
	);
}

#[test]
fn tab_inside_text_block() {
	check(
		"{\n  a: |||\n    x\ty\n  |||,\n}",
		"{\n  a: |||\n    x\ty\n  |||,\n}\n",
	);
}

#[test]
fn trailing_whitespace() {
	check(
		"{  \n  a: 1,   \n}   \n",
		r"{
  a: 1,
}
",
	);
}

#[test]
fn long_import_chain() {
	use std::fmt::Write;

	let mut input = String::new();
	for i in 0..50_000 {
		writeln!(input, "local x{i} = import 'a';").unwrap();
	}
	input.push_str("1\n");
	check(&input, &input);
}

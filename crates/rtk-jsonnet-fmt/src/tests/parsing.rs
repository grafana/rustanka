//! Edge cases where go-jsonnet and jrsonnet differ: parsing. Every expected
//! output comes from go-jsonnet v0.22.0 (tk fmt).

#[allow(unused_imports)]
use super::{check, check_with, rejects};
#[allow(unused_imports)]
use crate::Quirks;

/// An operator after `x in super` is taken by whichever enclosing frame is
/// loose enough for it: go accepts it exactly when it binds no tighter than
/// both the `in` (level 8) and the operator the construct hangs off.
#[rstest::rstest]
#[case::looser_after_multiplicative("0 * error a in super + 1")]
#[case::loosest_after_multiplicative("0 * error a in super || 1")]
#[case::same_level_additive("0 - error a in super + 1")]
#[case::same_level_shift("0 << error a in super >> 1")]
#[case::same_level_comparison("0 < error a in super <= 1")]
#[case::in_after_equality("0 == error a in super in 1")]
#[case::comparison_after_or("0 || error a in super < 1")]
#[case::then_branch_without_else("0 & if c then a in super ^ 1")]
#[case::after_function("0 && function() a in super || 1")]
#[case::after_assert("0 * assert true; a in super % 1")]
#[case::after_nested_errors("0 + error error a in super + 1")]
#[case::after_else_chain("0 + if c then 1 else if d then 2 else a in super + 1")]
#[case::after_unary_error("0 * -error a in super + 1")]
#[case::after_object_extend("a { b: 1 } + error a in super + 1")]
#[case::second_in_super("0 + error a in super in super + 1")]
#[case::after_local_under_not("!local x = 1; a in super && b")]
fn in_super_tail_levels(#[case] input: &str) {
	check(input, &format!("{input}\n"));
}

/// The same table's refusals: an operator tighter than every frame that
/// could take it.
#[rstest::rstest]
#[case::multiplicative_after_additive("0 + error a in super * 1")]
#[case::additive_after_shift("0 << error a in super + 1")]
#[case::shift_after_comparison("0 < error a in super >> 1")]
#[case::shift_after_or("0 || error a in super >> 1")]
#[case::additive_at_the_top("error a in super - 1")]
#[case::multiplicative_after_local("local x=1; a in super * 1")]
#[case::additive_after_multiplicative_left("1 * a in super + 2")]
#[case::multiplicative_after_unary("~a in super * 2")]
#[case::in_then_branch_with_else("if c then error a in super + 1 else b")]
#[case::nested_errors_at_the_top("error error a in super + 1")]
#[case::third_operator_after_handing_back("0 + error a in super + b in super + 1")]
fn in_super_tail_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

/// A leftmost `x in super` gains a leading space in go's output, unless it is
/// the right operand of a looser operator.
#[rstest::rstest]
#[case::equality("a in super == 1", " a in super == 1\n")]
#[case::chained("a in super in super", " a in super in super\n")]
#[case::several(
	"x in super != y in super && z in super",
	" x in super != y in super && z in super\n"
)]
#[case::right_of_tighter("1 + a in super == 2", " 1 + a in super == 2\n")]
#[case::right_of_looser("1 == a in super", "1 == a in super\n")]
#[case::under_unary("-a in super == 1", " -a in super == 1\n")]
#[case::super_field("super.a in super", " super.a in super\n")]
#[case::split_lines("a in\nsuper", " a in\nsuper\n")]
fn in_super_leading_space(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// Inside a delimiter, `x in super` formats where it stands.
#[rstest::rstest]
#[case::array("[a in super, 1]", "[ a in super, 1]\n")]
#[case::computed_field("{[a in super]: 1}", "{ [ a in super]: 1 }\n")]
#[case::field("{x: a in super, y: 1}", "{ x: a in super, y: 1 }\n")]
#[case::argument("f(a in super, b)", "f( a in super, b)\n")]
#[case::named_argument("f(x=a in super)", "f(x= a in super)\n")]
#[case::slice_start("a[b in super:]", "a[ b in super:]\n")]
#[case::slice_step("a[::b in super]", "a[:: b in super]\n")]
#[case::parens("(a in super) + 1", "( a in super) + 1\n")]
#[case::parens_around_error("(error a in super) * 1", "(error a in super) * 1\n")]
#[case::comprehension_condition("[x for x in y if x in super]", "[x for x in y if x in super]\n")]
#[case::object_comprehension_value(
	"{[x]: x in super for x in y}",
	"{ [x]: x in super for x in y }\n"
)]
#[case::default_parameter("function(x=a in super, y) x", "function(x= a in super, y) x\n")]
#[case::local_binding("local x = a in super, y = 1; x", "local x = a in super, y = 1; x\n")]
#[case::object_assert("{assert a in super : 'm'}", "{ assert a in super : 'm' }\n")]
#[case::condition("if a in super then 1 else 2", "if a in super then 1 else 2\n")]
#[case::assert_message("assert c : a in super; 1", "assert c : a in super; 1\n")]
#[case::comment_in_parens("(a in super /* c */)", "( a in super/* c */)\n")]
#[case::line_comment_in_call("f(a in super // c\n)", "f(\n  a in super  // c\n)\n")]
fn in_super_in_delimiters(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// A tail cannot escape a delimiter or a statement, and `super` takes no
/// suffix after `in`.
#[rstest::rstest]
#[case::array("[error a in super + 1]")]
#[case::field("{x: error a in super + 1}")]
#[case::argument("f(error a in super + 1)")]
#[case::slice("a[error b in super + 1:]")]
#[case::parens("(error a in super + 1)")]
#[case::comprehension_condition("[x for x in y if error x in super + 1]")]
#[case::local_binding("local x = error a in super + 1; x")]
#[case::assert_condition("assert error a in super + 1; 1")]
#[case::if_condition("if error a in super + 1 then 1")]
#[case::comprehension_source("[x for x in super]")]
#[case::object_comprehension_source("{[x]: 1 for x in super}")]
#[case::call("a in super(1)")]
#[case::index("a in super[1]")]
#[case::extend("a in super {}")]
#[case::tailstrict("a in super tailstrict")]
fn in_super_in_delimiters_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

/// The tail of an inner `if`'s then-branch is taken by an operator around
/// it, so its `else` belongs to the nearest `if` still open.
#[rstest::rstest]
#[case::two_levels_up("if a then 0 + if b then 0 + if e then c in super + 1 else d")]
#[case::under_error("if a then 0 + error if b then c in super + 1 else d")]
#[case::under_function("if a then 0 + function() if b then c in super + 1 else d")]
#[case::under_local("if a then local x = 1; 0 + if b then c in super + 1 else d")]
#[case::tighter_after_handing_back("if a then 0 + if b then c in super + 1 * 2 else d")]
#[case::looser_tail("if a then 0 + if b then c in super == 1 else d")]
#[case::in_local_binding("local x = if b then 0 + error c in super + 1 else d; x")]
#[case::parens_close_it("if a then 0 + (if b then 0 + if e then c in super + 1 else d) else f")]
#[case::error_keeps_its_if("if a then 0 + if b then 0 + error c in super + 1 else d else f")]
fn dangling_else(#[case] input: &str) {
	check(input, &format!("{input}\n"));
}

#[test]
fn dangling_else_over_lines() {
	check(
		"if a then 0 + if b then c in super\n  + 1\nelse d",
		"if a then 0 + if b then c in super\n          + 1\nelse d\n",
	);
}

/// Each `else` goes to the innermost `if` whose then-branch has ended.
#[rstest::rstest]
#[case::middle_and_outer("if a then 0 + if b then 0 + if e then c in super + 1 else d else f")]
#[case::middle_and_outer_bare("if a then if b then 0 + if e then c in super + 1 else d else f")]
#[case::under_local(
	"if a then 0 + if b then 0 + local x = 1; if e then c in super + 1 else d else f"
)]
fn dangling_else_twice(#[case] input: &str) {
	check(input, &format!("{input}\n"));
}

#[rstest::rstest]
#[case::closed_by_parens("if a then (0 + if b then c in super + 1 else d)")]
#[case::closed_by_array("[if b then c in super + 1 else d]")]
#[case::equality_cannot_take_it("if a then 0 == if b then c in super + 1 else d")]
#[case::assert_cannot_take_it("if a then 0 + assert if b then c in super + 1 else d; e")]
#[case::one_else_too_many(
	"if a then 0 + if b then 0 + if e then c in super + 1 else d else f else g"
)]
#[case::bare_if_has_no_else_left("if a then 0 + if b then if e then c in super + 1 else d else f")]
fn dangling_else_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

/// After `0 + error a in super`, a further `x in super` belongs to the
/// expression around it: `((0 + error a in super) + b) in super`.
#[rstest::rstest]
#[case::additive(
	"0 + error a in super + b in super",
	" 0 + error a in super + b in super\n"
)]
#[case::under_multiplicative(
	"0 * error a in super + b in super",
	" 0 * error a in super + b in super\n"
)]
#[case::literal(
	"0 + error a in super - 1 in super",
	" 0 + error a in super - 1 in super\n"
)]
fn in_super_twice_in_a_tail(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::in_super_only(
	"0 + error a in super == b in super",
	"0 + error a in super == b in super\n"
)]
#[case::parenthesised(
	"0 + error a in super + (b in super)",
	"0 + error a in super + ( b in super)\n"
)]
#[case::plain_in("0 + error a in super - 1 in c", "0 + error a in super - 1 in c\n")]
fn in_super_then_another_in(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// An import only takes a string literal; anything binding tighter than
/// the enclosing expression makes it computed.
#[rstest::rstest]
#[case::right_operand("x + import 'a'")]
#[case::parenthesised("(import 'a') + b")]
#[case::parenthesised_between("x + (import 'a') + b")]
#[case::parenthesised_under_unary("-(import 'a') + b")]
#[case::importstr("x + importstr 'a'")]
#[case::array("[import 'a', import 'b']")]
#[case::branches("if c then import 'a' else import 'b'")]
fn imports(#[case] input: &str) {
	check(input, &format!("{input}\n"));
}

#[test]
fn import_in_local() {
	check("local x = import 'a'; x", "local x = import 'a';\nx\n");
}

#[rstest::rstest]
#[case::left_operand("import 'a' + b")]
#[case::field("import 'a'.b")]
#[case::index("import 'a'[0]")]
#[case::call("import 'a'(1)")]
#[case::extend("import 'a' {}")]
#[case::importstr("importstr 'a' + b")]
#[case::importbin("importbin 'a' + b")]
#[case::in_operator("import 'a' in b")]
#[case::in_super("importstr 'a' in super")]
#[case::text_block("import |||\n  a\n||| + b")]
#[case::text_block_path("x + import |||\n  a\n|||")]
fn computed_imports_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

/// Unary operators bind tighter than every binary one, and take a keyword
/// construct whole.
#[rstest::rstest]
#[case::negation_times("-1 * 2", "-1 * 2\n")]
#[case::not_times("!a * b", "!a * b\n")]
#[case::complement_shift("~x << 1", "~x << 1\n")]
#[case::over_field("-a.b", "-a.b\n")]
#[case::over_extend("-a {b: 1}", "-a { b: 1 }\n")]
#[case::over_object("-{a: 1}", "-{ a: 1 }\n")]
#[case::double_negation("- -a", "--a\n")]
#[case::stacked("-~!+a", "-~!+a\n")]
#[case::over_local("-local x = 1; x * 2", "-local x = 1; x * 2\n")]
#[case::over_if("!if a then b else c", "!if a then b else c\n")]
#[case::over_if_with_tail("-if a then b else c * 2", "-if a then b else c * 2\n")]
#[case::over_assert("~assert true; 1", "~assert true; 1\n")]
#[case::over_error("!error 'a' || b", "!error 'a' || b\n")]
fn unary_operands(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// `a {…}` is a suffix like any other, so indexing and calls apply to the
/// extended object.
#[rstest::rstest]
#[case::index("a {b: 1}[c]", "a { b: 1 }[c]\n")]
#[case::call("a {b: 1}(c)", "a { b: 1 }(c)\n")]
#[case::twice("a {b: 1} {c: 2}", "a { b: 1 } { c: 2 }\n")]
#[case::after_call("a(0) {c: 1}", "a(0) { c: 1 }\n")]
#[case::after_index("a[0]{b: 1}", "a[0] { b: 1 }\n")]
#[case::empty("a {} {}", "a {} {}\n")]
#[case::object_called("{a: 1}(1)", "{ a: 1 }(1)\n")]
fn object_extend(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::mixed("a.b[c](d).e[f]", "a.b[c](d).e[f]\n")]
#[case::call_after_tailstrict("a(b) tailstrict (c)", "a(b) tailstrict(c)\n")]
#[case::field_after_tailstrict("a(b) tailstrict.c", "a(b) tailstrict.c\n")]
#[case::tailstrict_last_call("a(b)(c) tailstrict", "a(b)(c) tailstrict\n")]
#[case::tailstrict_operand("a.b(c) tailstrict + 1", "a.b(c) tailstrict + 1\n")]
#[case::spaced_field("a . b", "a.b\n")]
#[case::string_index("a['b'].c", "a.b.c\n")]
#[case::string_index_on_object("{a: 1}['a']", "{ a: 1 }.a\n")]
#[case::over_lines("a\n.b\n[c]\n(d)", "a\n.b\n[c]\n(d)\n")]
fn suffix_chains(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::tailstrict_without_call("a tailstrict")]
#[case::tailstrict_after_index("a[b] tailstrict")]
#[case::tailstrict_twice("a(b) tailstrict tailstrict")]
#[case::string_field("a.'b'")]
#[case::number_field("a.1")]
#[case::keyword_field("a.local")]
#[case::self_field("a.self")]
fn suffix_chains_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

#[rstest::rstest]
#[case::assert_local_assert(
	"assert a; local b = 1; assert b; b",
	"assert a; local b = 1; assert b; b\n"
)]
#[case::assert_in_condition("assert assert a; b; c", "assert assert a; b; c\n")]
#[case::local_in_binding("local a = local b = 1; b; a", "local a = local b = 1; b; a\n")]
#[case::function_bindings(
	"local a(x=1) = x, b(y, z=2,) = y; a",
	"local a(x=1) = x, b(y, z=2,) = y; a\n"
)]
#[case::assert_operand("a + assert b; c + 1", "a + assert b; c + 1\n")]
#[case::object_members(
	"{assert a : b, local c = 1, d: c}",
	"{ assert a : b, local c = 1, d: c }\n"
)]
#[case::object_local_trailing_comma("{local a = 1,}", "{ local a = 1 }\n")]
#[case::methods(
	"{a(x): x, b(x, y=1):: x, c(x)::: x}",
	"{ a(x): x, b(x, y=1):: x, c(x)::: x }\n"
)]
#[case::computed_method("{[a](x): 1}", "{ [a](x): 1 }\n")]
#[case::string_method("{'a'(x): 1}", "{ a(x): 1 }\n")]
#[case::plus_visibilities("{a+: 1, b+:: 2, c+::: 3}", "{ a+: 1, b+:: 2, c+::: 3 }\n")]
fn statements_and_members(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::trailing_comma_in_local("local a = 1, b = 2,; a")]
#[case::plus_method("{a(x)+: 1}")]
#[case::duplicate_field("{a: 1, a: 2}")]
#[case::keyword_field("{local: 1}")]
#[case::keyword_binding("local function = 1; 1")]
fn statements_and_members_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

#[rstest::rstest]
#[case::calls(
	"{a: super.a(1), b: super.f(1)(2)}",
	"{ a: super.a(1), b: super.f(1)(2) }\n"
)]
#[case::indexes(
	"{a: super['b'], b: 'c' in super, c: super[a][b]}",
	"{ a: super['b'], b: 'c' in super, c: super[a][b] }\n"
)]
#[case::spaced_field("{a: super .b}", "{ a: super.b }\n")]
#[case::field_on_next_line("{a: super\n.b}", "{ a: super\n    .b }\n")]
fn super_forms(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::alone("super")]
#[case::operand("super + 1")]
#[case::field_value("{a: super}")]
#[case::parenthesised("{a: (super).b}")]
fn super_forms_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

/// An empty step is dropped, and so is the colon before it.
#[rstest::rstest]
#[case::nothing("a[::]", "a[:]\n")]
#[case::colon("a[:]", "a[:]\n")]
#[case::start("a[1:]", "a[1:]\n")]
#[case::step("a[::2]", "a[::2]\n")]
#[case::start_and_empty_step("a[1::]", "a[1:]\n")]
#[case::end_and_empty_step("a[:2:]", "a[:2]\n")]
#[case::start_end_and_empty_step("a[1:2:]", "a[1:2]\n")]
#[case::start_and_step("a[1::3]", "a[1::3]\n")]
#[case::end_and_step("a[:2:3]", "a[:2:3]\n")]
#[case::chained("a[::][::]", "a[:][:]\n")]
#[case::if_start("a[if b then c :]", "a[if b then c:]\n")]
#[case::local_start("a[local x = 1; x:]", "a[local x = 1; x:]\n")]
fn slices(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::empty_index("a[]")]
#[case::three_colons("a[:::]")]
#[case::two_indexes("a[1, 2]")]
fn slices_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

/// Defaults may come before plain parameters, unlike named arguments.
#[rstest::rstest]
#[case::named_trailing_comma("f(a, b=1,)")]
#[case::parameter_trailing_comma("function(a, b=1,) a")]
#[case::default_before_plain("function(a=1, b) a")]
#[case::function_default("function(a=function(b=1) b) a")]
#[case::local_function("local f(a,) = a; f")]
#[case::method("{ f(a, b=1,): a }")]
#[case::over_lines("function(\n  a,\n  b=1,\n) a")]
fn parameters(#[case] input: &str) {
	check(input, &format!("{input}\n"));
}

#[rstest::rstest]
#[case::positional_after_named("f(a=1, b)")]
#[case::lone_comma("f(,)")]
#[case::empty_parens("()")]
#[case::tuple("(a, b)")]
fn parameters_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

/// A comma may come before a comprehension's first `for`, but not after it.
#[rstest::rstest]
#[case::array_comma_before_for("[x, for x in a]", "[x for x in a]\n")]
#[case::object_comma_before_for("{[x]: 1, for x in a}", "{ [x]: 1 for x in a }\n")]
#[case::if_then_for("[x for x in a if c for y in b]", "[x for x in a if c for y in b]\n")]
#[case::object_local(
	"{local y = 1, [x]: y for x in a}",
	"{ local y = 1, [x]: y for x in a }\n"
)]
#[case::array_trailing_comma("[1,]", "[1]\n")]
#[case::object_trailing_comma("{a: 1,}", "{ a: 1 }\n")]
fn comprehensions_and_commas(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::comma_after_for("[x for x in a,]")]
#[case::object_comma_after_for("{[x]: 1 for x in a,}")]
#[case::fixed_field("{a: 1 for x in b}")]
#[case::two_fields("{[x]: 1, [y]: 2 for x in a}")]
#[case::two_commas("[1,,]")]
#[case::lone_object_comma("{,}")]
fn comprehensions_and_commas_rejected(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

#[rstest::rstest]
#[case::if_as_condition("if if a then b else c then d else e")]
#[case::nested_both_else("if a then if b then c else d else e")]
#[case::parenthesised_operand("(if a then b) + 1")]
#[case::argument("f(if a then b, c)")]
fn conditionals(#[case] input: &str) {
	check(input, &format!("{input}\n"));
}

/// Each formats back to itself, a couple of thousand levels deep.
#[rstest::rstest]
#[case::locals("local x = 1; ", "x", "")]
#[case::asserts("assert true; ", "x", "")]
#[case::ifs("if c then ", "x", "")]
#[case::else_ifs("if c then 1 else ", "x", "")]
#[case::functions("function() ", "x", "")]
#[case::errors("error ", "x", "")]
#[case::errors_with_in_super_tail("error ", "a in super + 1", "")]
#[case::calls("f(", "1", ")")]
#[case::slices("a[", "0", "]")]
#[case::comprehensions("[", "x for x in a", "]")]
fn deep_constructs(#[case] open: &str, #[case] middle: &str, #[case] close: &str) {
	let mut input = format!("{}{middle}{}", open.repeat(2000), close.repeat(2000));
	if middle.contains("in super") {
		input.insert_str(0, "0 + ");
	}
	check(&input, &format!("{input}\n"));
}

#[rstest::rstest]
#[case::indexes("[0]")]
#[case::fields(".b")]
#[case::extends(" {}")]
#[case::additions(" + a")]
fn deep_suffixes(#[case] suffix: &str) {
	let input = format!("a{}", suffix.repeat(2000));
	check(&input, &format!("{input}\n"));
}

/// What a tail leaves where go-jsonnet's operators end: an operator binding
/// tighter than the one before it goes on outwards, through any construct,
/// as does what a construct in an operand or a dangling `else` leaves.
#[rstest::rstest]
#[case::through_two_constructs(
	"!if a then -if a then c in super - if a then c in super % e",
	"!if a then -if a then c in super - if a then c in super % e\n"
)]
#[case::from_a_dangling_else(
	"0 % if a then + if a then c in super << 1 else c in super % e",
	"0 % if a then +if a then c in super << 1 else c in super % e\n"
)]
#[case::from_an_else_under_unary(
	"+ if a then -if a then (c in super) in super * e else -c in super - c",
	"+if a then -if a then ( c in super) in super * e else -c in super - c\n"
)]
#[case::under_two_unaries("--local x = 1; c in super + e", "--local x = 1; c in super + e\n")]
#[case::out_of_an_else_branch(
	"if a then 0 - function() if a then c in super else 0 + local x = 1; c in super - c in super + c in super",
	"if a then 0 - function() if a then c in super else 0 + local x = 1; c in super - c in super + c in super\n"
)]
#[case::as_loose_as_in(
	"0 + error a in super + b in super < 1",
	" 0 + error a in super + b in super < 1\n"
)]
#[case::in_super_again(
	"-if a then 0 * c in super - c in super in super",
	" -if a then 0 * c in super - c in super in super\n"
)]
fn tail_goes_on_outwards(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::standalone("function")]
#[case::local_binding("local f = function; f")]
#[case::object_field("{ f: function }")]
fn function_requires_parameter_list(#[case] input: &str) {
	for quirks in [Quirks::Go, Quirks::Jrsonnet] {
		rejects(quirks, input);
	}
}

#[test]
fn first_repeated_literal_field() {
	let input = "{ a: 0, b: 0, local b = 1, ['b']: 0, 'b': 1, a: 2 }";
	let error = crate::format(input, Quirks::Go).unwrap_err();
	assert_eq!(error.offset, input.find("'b':").unwrap());
	assert_eq!(error.message, "Duplicate field: b");
}

/// Duplicates are scanned for among the first few names and looked up in a
/// table after, which is built from everything before it.
#[rstest::rstest]
#[case::scanned(3)]
#[case::at_the_switch(16)]
#[case::looked_up(20)]
fn duplicate_either_side_of_the_table(#[case] at: usize) {
	let names: Vec<_> = (0..at).map(|i| format!("f{i}: 0, [x]: 0")).collect();
	let input = format!("{{ {}, f1: 0 }}", names.join(", "));
	let error = crate::format(&input, Quirks::Go).unwrap_err();
	assert_eq!(error.offset, input.rfind("f1:").unwrap());
	assert_eq!(error.message, "Duplicate field: f1");

	let binds: Vec<_> = (0..at).map(|i| format!("v{i} = 0")).collect();
	let input = format!("local {}, v1 = 0; 0", binds.join(", "));
	let error = crate::format(&input, Quirks::Go).unwrap_err();
	assert_eq!(error.offset, input.rfind("v1 =").unwrap());
	assert_eq!(error.message, "Duplicate local var: v1");
}

#[test]
fn large_literal_object() {
	use std::fmt::Write;
	let mut input = String::from("{\n");
	for i in 0..50_000 {
		writeln!(input, "  field{i}: 0,").unwrap();
	}
	input.push_str("}\n");
	let start = std::time::Instant::now();
	check(&input, &input);
	let elapsed = start.elapsed();
	assert!(elapsed.as_secs() < 15, "formatting took {elapsed:?}");
}

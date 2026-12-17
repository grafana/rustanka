//! Edge cases where go-jsonnet and jrsonnet differ: lexing. Every expected
//! output comes from go-jsonnet v0.22.0 (tk fmt).

#[allow(unused_imports)]
use super::{check, check_with, rejects};
#[allow(unused_imports)]
use crate::Quirks;

/// Operator runs go-jsonnet's `lexSymbol` cuts the way jrsonnet does: a run
/// ending in `+ - ~ ! $` winds back to one character, which is harmless when
/// that character is an operator of its own, and `/`, `//`, `/*` and `|||`
/// end a run.
#[rstest::rstest]
#[case::slash_ends_a_run("$/2", "$ / 2\n")]
#[case::dollar_wound_back_from_plus("$+1", "$ + 1\n")]
#[case::dollar_wound_back_twice("$<$", "$ < $\n")]
#[case::minus_wound_back_twice("$--1", "$ - -1\n")]
#[case::sign_chain("a-+-1", "a - +-1\n")]
#[case::less_than_negative("a<-b", "a < -b\n")]
#[case::bitwise_and_negative("a&-b", "a & -b\n")]
#[case::modulo_not("a%!b", "a % !b\n")]
#[case::keyword_then_unary("a in!b", "a in !b\n")]
#[case::unary_chain("!!-~a", "!!-~a\n")]
#[case::assert_colon_sign("{assert x:-1}", "{ assert x : -1 }\n")]
#[case::field_colon_not("{a:!b}", "{ a: !b }\n")]
#[case::field_colon_dollar("{a:$.b}", "{ a: $.b }\n")]
#[case::method_colon_sign("{f(x):-x}", "{ f(x): -x }\n")]
#[case::plus_triple_colon("{a+:::1}", "{ a+::: 1 }\n")]
#[case::spaced_triple_colon("{a::: -1}", "{ a::: -1 }\n")]
#[case::default_parameter("function(x=-1) x", "function(x=-1) x\n")]
#[case::named_argument("f(x=!b)", "f(x=!b)\n")]
#[case::local_binding("local x=-1; x", "local x = -1; x\n")]
#[case::keywords_then_sign("if x then-1 else-1", "if x then -1 else -1\n")]
#[case::slice_end_negative_dollar("a[:-$]", "a[:-$]\n")]
#[case::slice_step_not("a[1::!b]", "a[1::!b]\n")]
#[case::text_block_after_and("a&&|||\n  x\n|||", "a && |||\n  x\n|||\n")]
#[case::text_block_after_colons("{a::|||\n  x\n|||}", "{ a:: |||\n  x\n||| }\n")]
#[case::or_then_text_block("a|| |||\n  x\n|||", "a || |||\n  x\n|||\n")]
#[case::block_comment_splits_a_run("a-/*x*/-b", "a - /*x*/ -b\n")]
#[case::line_comment_splits_a_run("a+//x\n-1", "a +  //x\n-1\n")]
fn operator_runs(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

/// Operator runs go-jsonnet cuts into tokens it cannot parse.
#[rstest::rstest]
#[case::dollar_swallows_modulo("$%2")]
#[case::dollar_swallows_comparison("$>=1")]
#[case::not_equal_negative("a!=-1")]
#[case::not_equal_complement("a!=~b")]
#[case::less_equal_complement("a<=~b")]
#[case::and_negative("a&&-b")]
#[case::or_not("a||!b")]
#[case::shift_negative("a<<-1")]
#[case::equal_dollar("a==$")]
#[case::space_before_does_not_help("a ==-1")]
#[case::hidden_not("{a::!b}")]
#[case::hidden_dollar("{a::$}")]
#[case::visible_negative("{a:::-1}")]
#[case::plus_colon_negative("{a+:-1}")]
#[case::computed_field_hidden_negative("{[k]::-1}")]
#[case::method_hidden_negative("{f(x)::-x}")]
#[case::text_block_from_the_first_bar("a||||||\n  x\n|||")]
#[case::four_bars("a ||||\n  x\n|||")]
fn go_rejects_operator_runs(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

/// jrsonnet's lexer keeps each operator, and its quirks keep what it lexed.
#[test]
fn jrsonnet_operator_runs() {
	check_with(
		Quirks::Jrsonnet,
		"[$%2, a!=-1, a||!b, {a::$}]",
		"[$ % 2, a != -1, a || !b, { a:: $ }]\n",
	);
}

#[rstest::rstest]
#[case::upper_exponent("1E5", "1E5\n")]
#[case::signed_exponent("1.5e-3", "1.5e-3\n")]
#[case::zero_padded_exponent("1e00", "1e00\n")]
#[case::separator_in_fraction("0.0_0", "0.00\n")]
#[case::separators_on_both_sides("1_0e1_0", "10e10\n")]
#[case::negated_separator("-1_0", "-10\n")]
#[case::index_on_number("1 .a", "1.a\n")]
#[case::past_f64_precision("123456789012345678901234567890", "123456789012345678901234567890\n")]
fn numbers(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::leading_dot(".5")]
#[case::trailing_dot("5.")]
#[case::hex("0x10")]
#[case::leading_zero("01")]
#[case::separator_after_zero("0_1")]
#[case::trailing_separator("1_")]
#[case::double_separator("1__0")]
#[case::separator_before_dot("1_.5")]
#[case::separator_after_exponent("1e_5")]
#[case::exponent_after_dot("1.e5")]
#[case::field_after_dot("1.a")]
#[case::empty_exponent("1e+")]
fn go_rejects_numbers(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

#[test]
fn jrsonnet_keeps_separators_in_fractions() {
	check_with(Quirks::Jrsonnet, "[-1_0, 0.0_0]", "[-1_0, 0.0_0]\n");
}

#[rstest::rstest]
#[case::lone_cr_in_hash_comment("1 # c\r+ 2", "1  // c\r+ 2\n")]
#[case::crlf_ends_a_comment("1 // c\r\n+ 2", "1  // c\n+ 2\n")]
#[case::cr_inside_block_comment("1 /* c\r */ + 2", "1 /* c\r */ + 2\n")]
#[case::crlf_inside_block_comment("/* x\r\n y */ 1", "/* x\n y */\n1\n")]
#[case::slash_star_slash_opens_only("/*/ a */ 1", "/*/ a */ 1\n")]
#[case::three_stars("/***/a", "/***/ a\n")]
#[case::adjacent_block_comments("/*x*//*y*/a", "/*x*/ /*y*/ a\n")]
#[case::trailing_hashbang_is_kept("1 #!x", "1  #!x\n")]
#[case::hashbang_on_a_later_line("1\n#!x", "1\n//!x\n")]
#[case::hash_then_slashes("1 #//", "1  ////\n")]
#[case::trailing_spaces_trimmed("1 // x   ", "1  // x\n")]
#[case::comment_inside_string(r#""// x /* y */""#, "'// x /* y */'\n")]
fn comments(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::unterminated_at_the_end("1 /*")]
#[case::closing_without_opening("1 */")]
#[case::only_a_comment("// x")]
#[case::empty("")]
fn go_rejects_comments(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

#[rstest::rstest]
#[case::nul_stays_escaped(
	r#""\u0000""#,
	r"'\u0000'
"
)]
#[case::raw_control_is_escaped(
	"\"\x01\"",
	r"'\u0001'
"
)]
#[case::raw_delete_is_escaped(
	"\"\x7f\"",
	r"'\u007f'
"
)]
#[case::c1_control_stays_escaped(
	r#""\u0085""#,
	r"'\u0085'
"
)]
#[case::no_break_space_is_unescaped(r#""\u00a0""#, "'\u{a0}'\n")]
#[case::line_separator_is_unescaped(r#""\u2028""#, "'\u{2028}'\n")]
#[case::surrogate_pair_upper_case(r#""\uD83D\uDE00""#, "'😀'\n")]
#[case::escaped_slash(r#""\/""#, "'/'\n")]
#[case::escaped_single_quote_switches(r"'\u0027'", "\"'\"\n")]
#[case::escaped_double_quote_stays(r#""\u0022""#, "'\"'\n")]
#[case::raw_tab_is_escaped(
	"\"a\tb\"", r"'a\tb'
"
)]
#[case::raw_cr_is_escaped(
	"\"a\rb\"", r"'a\rb'
"
)]
#[case::escaped_field_name(r#"{"\u0041": 1}"#, "{ 'A': 1 }\n")]
#[case::escaped_index(r"x['\u0041']", "x['A']\n")]
#[case::keyword_index(r#"x["if"]"#, "x['if']\n")]
#[case::verbatim_keeps_escapes(
	r"@'\u0041'",
	r"@'\u0041'
"
)]
#[case::verbatim_trailing_backslash(
	r#"@"x\""#,
	r#"@"x\"
"#
)]
#[case::verbatim_newline("@'a\nb'", "@'a\nb'\n")]
fn strings(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::lone_high_surrogate(r#""\ud83d""#)]
#[case::lone_low_surrogate(r#""\ude00""#)]
#[case::short_unicode_escape(r#""\u12""#)]
#[case::bad_hex_digit(r#""\u12g4""#)]
#[case::minus_in_unicode_escape(r#""\u-abc""#)]
#[case::hex_escape(r#""\x41""#)]
#[case::escaped_closing_quote(r#""a\"#)]
#[case::space_after_at("@ 'a'")]
#[case::identifier_after_at("@x")]
#[case::unterminated_verbatim("@'a")]
fn go_rejects_strings(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

#[rstest::rstest]
#[case::tab_indent("|||\n\ta\n\t\tb\n|||", "|||\n  a\n  \tb\n|||\n")]
#[case::mixed_indent("|||\n\t a\n\t  b\n|||", "|||\n  a\n   b\n|||\n")]
#[case::indent_only_line_emptied("|||\n  a\n  \n  b\n|||", "|||\n  a\n\n  b\n|||\n")]
#[case::longer_blank_line_kept("|||\n  a\n     \n  b\n|||", "|||\n  a\n     \n  b\n|||\n")]
#[case::whitespace_first_line("|||\n  \n  a\n|||", "|||\n\n  a\n|||\n")]
#[case::leading_blank_line("|||\n\n  a\n|||", "|||\n\n  a\n|||\n")]
#[case::chomp_absorbs_blank_line("|||-\n  a\n\n|||", "|||\n  a\n|||\n")]
#[case::chomp_absorbs_one_of_two("|||-\n  a\n\n\n|||", "|||\n  a\n\n|||\n")]
#[case::spaces_after_header("|||  \n  a\n|||", "|||\n  a\n|||\n")]
#[case::crlf("|||\r\n  a\r\n|||", "|||\n  a\n|||\n")]
#[case::lone_cr_dropped("|||\n  a\rb\n|||", "|||\n  ab\n|||\n")]
#[case::shallower_terminator("|||\n  a\n |||", "|||\n  a\n|||\n")]
#[case::tab_before_terminator("|||\n  a\n\t|||", "|||\n  a\n|||\n")]
#[case::bars_inside("|||\n  a |||\n  |||\n|||", "|||\n  a |||\n  |||\n|||\n")]
#[case::field_name("{|||\n  a\n|||: 1}", "{ |||\n  a\n|||: 1 }\n")]
fn text_blocks(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::text_after_header("||| x\n  a\n|||")]
#[case::unindented_first_line("|||\na\n|||")]
#[case::empty("|||\n|||")]
#[case::dedented_line("|||\n  a\n b\n|||")]
#[case::other_whitespace_prefix("|||\n\t a\n  b\n|||")]
#[case::shorter_blank_line_ends_it("|||\n  a\n \n  b\n|||")]
#[case::deeper_terminator("|||\n  a\n    |||")]
#[case::unterminated("|||\n  a")]
#[case::imported("import |||\n  a\n|||")]
fn go_rejects_text_blocks(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

#[rstest::rstest]
#[case::lone_cr_is_whitespace("{\ra: 1\r}", "{ a: 1 }\n")]
#[case::crlf_newlines("{\r\n  a: 1,\r\n}\r\n", "{\n  a: 1,\n}\n")]
#[case::bom_inside_a_string("\"\u{feff}\"", "'\u{feff}'\n")]
#[case::keyword_prefixes("[truex, nulll, iff, _]", "[truex, nulll, iff, _]\n")]
fn whitespace_and_identifiers(#[case] input: &str, #[case] expected: &str) {
	check(input, expected);
}

#[rstest::rstest]
#[case::byte_order_mark("\u{feff}1")]
#[case::vertical_tab("\x0b1")]
#[case::form_feed("\x0c1")]
#[case::no_break_space("\u{a0}1")]
#[case::non_ascii_identifier("{é: 1}")]
#[case::keyword_field("{if: 1}")]
#[case::keyword_after_dot("x.self")]
#[case::dollar_then_identifier("$a")]
fn go_rejects_characters(#[case] input: &str) {
	rejects(Quirks::Go, input);
}

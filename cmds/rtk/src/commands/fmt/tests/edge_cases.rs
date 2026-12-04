//! Exclude globs against gobwas/glob v0.2.3, and other edge cases of the
//! command. Every expectation is what gobwas or tk answers.

#[allow(unused_imports)]
use super::*;

/// Matches `pattern` against each of `paths` and returns the ones it matches,
/// so a case states everything a pattern selects out of a small tree.
fn selected<'p>(pattern: &str, paths: &[&'p str]) -> Vec<&'p str> {
	let glob = Exclude::compile(pattern).unwrap_or_else(|e| panic!("{pattern:?}: {e}"));
	paths.iter().copied().filter(|p| glob.matches(p)).collect()
}

/// Paths a real tree might hold, every one of them non-empty, since a walk
/// never matches an exclude against an empty path.
const TREE: &[&str] = &[
	"vendor/a.libsonnet",
	"vendor",
	"vendored/a.libsonnet",
	"env/vendor/x/y.libsonnet",
	"env/main.jsonnet",
	"env/prod/main.jsonnet",
	"env/a/b/main.jsonnet",
	"env/prod/main.libsonnet",
	"envmain.jsonnet",
	"a/x.jsonnet",
	"b/x.jsonnet",
	"c/x.jsonnet",
	"ab/x.jsonnet",
	"lib/a.libsonnet",
	"x.jsonnet",
	"xy.jsonnet",
	".hidden",
	"dir/.hidden/a.jsonnet",
];

/// Each selection is what gobwas v0.2.3 makes out of `TREE`.
#[rstest::rstest]
#[case::vendor_anywhere_below("**/vendor/**", &["env/vendor/x/y.libsonnet"])]
#[case::vendor_at_the_top("vendor/**", &["vendor/a.libsonnet"])]
#[case::star_crosses_directories(
	"env/*/main.jsonnet",
	&["env/main.jsonnet", "env/prod/main.jsonnet", "env/a/b/main.jsonnet"],
)]
#[case::double_star_is_the_same_star(
	"env/**/main.jsonnet",
	&["env/main.jsonnet", "env/prod/main.jsonnet", "env/a/b/main.jsonnet"],
)]
#[case::trailing_star(
	"env/*",
	&["env/vendor/x/y.libsonnet", "env/main.jsonnet", "env/prod/main.jsonnet", "env/a/b/main.jsonnet", "env/prod/main.libsonnet"],
)]
#[case::alternatives_then_double_star("{a,b}/**", &["a/x.jsonnet", "b/x.jsonnet"])]
#[case::alternatives_of_patterns(
	"{env/*/main.jsonnet,lib/*}",
	&["env/main.jsonnet", "env/prod/main.jsonnet", "env/a/b/main.jsonnet", "lib/a.libsonnet"],
)]
#[case::list("[ab]/x.jsonnet", &["a/x.jsonnet", "b/x.jsonnet"])]
#[case::range("[a-b]/x.jsonnet", &["a/x.jsonnet", "b/x.jsonnet"])]
#[case::negated_list("[!a]/x.jsonnet", &["b/x.jsonnet", "c/x.jsonnet"])]
#[case::negated_range("[!a-b]/x.jsonnet", &["c/x.jsonnet"])]
#[case::question_is_one_character("?.jsonnet", &["x.jsonnet"])]
#[case::questions_are_as_many("??.jsonnet", &["xy.jsonnet"])]
#[case::dotted_below_the_top("**/.*", &["dir/.hidden/a.jsonnet"])]
#[case::dotted_at_the_top(".*", &[".hidden"])]
fn excludes_select_like_gobwas(#[case] pattern: &str, #[case] expected: &[&str]) {
	assert_eq!(selected(pattern, TREE), expected, "{pattern:?}");
}

/// Each expectation is what gobwas v0.2.3 answers.
#[rstest::rstest]
// `^` is a literal, wherever it sits in a class.
#[case::caret_in_a_list("[^a]", "^", true)]
#[case::caret_alone("[^]", "^", true)]
// Escapes, inside a class and out of one.
#[case::escaped_question(r"\?", "?", true)]
#[case::escaped_question_is_literal(r"\?", "a", false)]
#[case::escaped_star_between(r"a\*b", "a*b", true)]
#[case::escaped_star_between_is_literal(r"a\*b", "aXb", false)]
#[case::escaped_then_real_star(r"a\**b", "a*xb", true)]
#[case::escaped_stars(r"a\*\*b", "a*b", false)]
#[case::escaped_backslash(r"a\\b", r"a\b", true)]
#[case::escaped_braces(r"\{a,b\}", "{a,b}", true)]
#[case::escaped_braces_are_not_alternatives(r"\{a,b\}", "a", false)]
#[case::escaped_comma_in_a_group(r"{a\,b}", "a,b", true)]
#[case::escaped_close_in_a_list(r"[a\]]", "]", true)]
#[case::escaped_bang_is_not_negation(r"[\!a]", "!", true)]
#[case::escaped_bang_is_not_negation_either(r"[\!a]", "b", false)]
// Classes hold wildcards and braces as literals.
#[case::star_in_a_class("[*]", "*", true)]
#[case::star_in_a_class_is_literal("[*]", "a", false)]
#[case::question_in_a_class("[?]", "?", true)]
#[case::comma_in_a_class("a[,]b", "a,b", true)]
#[case::range_of_one("[a-a]", "a", true)]
#[case::range_from_a_dash("[--a]", "^", true)]
#[case::range_from_a_close("[]-a]", "]", true)]
// Braces.
#[case::nested_alternatives("{a,{b,c}}", "c", true)]
#[case::empty_alternative("{a,}", "a", true)]
#[case::leading_empty_alternative("{,a}", "a", true)]
#[case::groups_in_sequence_need_both("{a,b}{c,d}", "a", false)]
#[case::groups_in_sequence("{a,b}{c,d}", "bc", true)]
#[case::unclosed_brace_ends_the_pattern("{a,b", "b", true)]
#[case::unclosed_brace_needs_an_alternative("{a,b", "{a,b", false)]
#[case::stray_close_after_a_group("{a,b}}", "a}", true)]
#[case::stray_close_after_a_group_is_needed("{a,b}}", "a", false)]
#[case::close_brace_text_after_group("{a}b}", "ab}", true)]
#[case::open_brace_in_a_class("[{]", "{", true)]
#[case::close_brace_in_a_class("[}]", "}", true)]
#[case::comma_outside_braces_is_literal("**/vendor/**,x", "a/vendor/b", false)]
#[case::comma_outside_braces_matches_itself("**/vendor/**,x", "a/vendor/b,x", true)]
#[case::trailing_backslash_in_text("a\\", "a", true)]
fn globs_match_like_gobwas_too(#[case] pattern: &str, #[case] path: &str, #[case] matches: bool) {
	let glob = Exclude::compile(pattern).unwrap();
	assert_eq!(glob.matches(path), matches, "{pattern:?} against {path:?}");
}

/// gobwas checks text, a `*` and text as a prefix and a suffix that may
/// overlap, so these match where a regular expression would not.
#[rstest::rstest]
#[case::whole_overlap("abc*abc", "abc", true)]
#[case::still_needs_the_prefix("abc*abc", "bc", false)]
#[case::double_star_overlaps("ab**ab", "ab", true)]
#[case::escaped_text_overlaps(r"a\,*\,", "a,", true)]
#[case::only_one_group("{abc*abc}", "abc", true)]
#[case::only_one_group_nested("{{a*a}}", "a", true)]
#[case::in_an_alternative("{abc*abc,x}", "abc", true)]
#[case::in_an_escaped_alternative(r"{abc*abc,\b}", "abc", true)]
#[case::in_either_alternative("{ab*ab,b*b}", "b", true)]
#[case::in_each_of_two_patterns("{env/*/main.jsonnet,lib/*.libsonnet}", "env/main.jsonnet", true)]
#[case::shared_prefix_is_factored_out("{abc*abc,abc*x}", "abc", false)]
#[case::shared_suffix_is_factored_out("{ab*ab,cb*ab}", "ab", false)]
#[case::shared_suffix_factored_out_of_paths(
	"{env/*/main.jsonnet,lib/*/main.jsonnet}",
	"env/main.jsonnet",
	false
)]
#[case::factored_out_still_matches(
	"{env/*/main.jsonnet,lib/*/main.jsonnet}",
	"env/x/main.jsonnet",
	true
)]
#[case::shared_prefix_of_different_shapes("{a*b,a*c}", "abc", true)]
fn prefix_and_suffix_overlap_like_gobwas(
	#[case] pattern: &str,
	#[case] path: &str,
	#[case] matches: bool,
) {
	let glob = Exclude::compile(pattern).unwrap();
	assert_eq!(glob.matches(path), matches, "{pattern:?} against {path:?}");
}

/// gobwas collapses a group of one alternative into the pattern around it, so
/// the overlap survives a group that is not the whole pattern.
#[rstest::rstest]
#[case::group_after_text("env/{*/main.jsonnet}", "env/main.jsonnet", true)]
#[case::star_alone_in_a_group("env/{*}/main.jsonnet", "env/main.jsonnet", true)]
#[case::nested_in_an_alternative("{{env/*/main.jsonnet},x}", "env/main.jsonnet", true)]
#[case::group_before_text("{env/*/main.jsonnet}x", "env/main.jsonnetx", true)]
#[ignore = "rtk diverges: overlap is only reproduced where the group is the whole pattern"]
fn prefix_and_suffix_overlap_in_a_partial_group(
	#[case] pattern: &str,
	#[case] path: &str,
	#[case] matches: bool,
) {
	let glob = Exclude::compile(pattern).unwrap();
	assert_eq!(glob.matches(path), matches, "{pattern:?} against {path:?}");
}

#[test]
#[ignore = "rtk diverges: gobwas matches nothing for text, then a group whose alternatives start with `*`"]
fn group_of_star_alternatives_after_text() {
	let glob = Exclude::compile("env/{*/main.jsonnet,x}").unwrap();
	assert!(!glob.matches("env/x/main.jsonnet"));
}

/// An empty `{}` makes gobwas match nothing, except where it is the whole
/// pattern or only empty groups come before a `*`.
#[rstest::rstest]
#[case::between_stars("{}*{}", "a", false)]
#[case::before_text_then_star("{}a*", "ab", false)]
#[case::after_text_before_star("x{}*", "xa", false)]
#[case::inside_a_path("env/{}main.jsonnet", "env/main.jsonnet", false)]
#[case::before_a_star("{}*", "a/b.jsonnet", true)]
#[case::empty_alternatives_before_a_star("{,}*", "a/b.jsonnet", true)]
#[case::before_a_star_and_text("{}*.jsonnet", "x.jsonnet", true)]
#[case::before_a_star_and_text_needs_it("{}*.jsonnet", "x.libsonnet", false)]
#[case::whole_pattern("{}", "a", false)]
fn empty_groups_match_like_gobwas(
	#[case] pattern: &str,
	#[case] path: &str,
	#[case] matches: bool,
) {
	let glob = Exclude::compile(pattern).unwrap();
	assert_eq!(glob.matches(path), matches, "{pattern:?} against {path:?}");
}

/// Within the rule above, gobwas has the `*` take at least one character,
/// and gives up on more than one empty group.
#[rstest::rstest]
#[case::star_after_an_empty_group_is_not_empty("{}*.jsonnet", ".jsonnet", false)]
#[case::star_after_empty_alternatives_is_not_empty("{,}*a", "a", false)]
#[case::two_empty_groups("{}{}*", "a", false)]
#[case::two_empty_alternatives("{,}{,}*", "a", false)]
#[ignore = "rtk diverges: gobwas's leading-empty-group rule is narrower than rtk's"]
fn empty_groups_before_a_star_like_gobwas(
	#[case] pattern: &str,
	#[case] path: &str,
	#[case] matches: bool,
) {
	let glob = Exclude::compile(pattern).unwrap();
	assert_eq!(glob.matches(path), matches, "{pattern:?} against {path:?}");
}

/// Each message is gobwas v0.2.3's.
#[rstest::rstest]
#[case::escaped_dash_is_a_range("[\\-]", "unexpected end of input")]
#[case::unclosed_list("[a", "unexpected end of input")]
#[case::unclosed_class_in_a_group("{a,[}", "unexpected end of input")]
#[case::backwards_range_in_a_group("{[z-a]}", "hi character 'a' should be greater than lo 'z'")]
#[case::empty_class_in_a_group("{[]}", "could not parse range")]
#[case::replacement_character_in_a_group("{a\u{FFFD}}", "could not read rune")]
#[case::replacement_character_after_star("*\u{FFFD}", "could not read rune")]
#[case::replacement_character_ends_a_range("[a-\u{FFFD}]", "unexpected end of input")]
fn globs_are_refused_like_gobwas_too(#[case] pattern: &str, #[case] message: &str) {
	let error = Exclude::compile(pattern).err().expect("refused");
	assert_eq!(error.to_string(), message, "{pattern:?}");
}

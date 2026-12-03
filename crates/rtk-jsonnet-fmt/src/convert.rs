//! Building go-jsonnet's AST from jrsonnet's lossless rowan CST.
//!
//! The CST already holds every token and every piece of trivia, so the only
//! work is reshaping: each fodder slot of the Go AST is the trivia before one
//! particular token, and that is looked up by the token's offset.

use std::collections::HashMap;

use jrsonnet_rowan_parser::{
	AstNode, AstToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken,
	nodes::{SourceFile, Trivia},
};

use crate::{Error, ast::*, fodder::Fodder, strings};

use SyntaxKind::*;

/// An `assert`: the keyword's fodder, the condition, and the colon's fodder
/// with the message when there is one.
type Assertion = (Fodder, Node, Option<(Fodder, Node)>);

/// The significant (non-trivia) direct children of a node.
struct Children {
	items: Vec<SyntaxElement>,
	pos: usize,
}

impl Children {
	fn of(node: &SyntaxNode) -> Self {
		Self {
			items: node
				.children_with_tokens()
				.filter(|e| !Trivia::can_cast(e.kind()))
				.collect(),
			pos: 0,
		}
	}

	fn peek_kind(&self) -> Option<SyntaxKind> {
		self.items.get(self.pos).map(SyntaxElement::kind)
	}

	fn next(&mut self) -> Option<SyntaxElement> {
		let item = self.items.get(self.pos).cloned();
		self.pos += 1;
		item
	}

	fn eat(&mut self, kind: SyntaxKind) -> Option<SyntaxElement> {
		(self.peek_kind() == Some(kind)).then(|| self.next().expect("peeked"))
	}

	fn token(&mut self, kind: SyntaxKind) -> Result<SyntaxToken, Error> {
		match self.next() {
			Some(SyntaxElement::Token(t)) if t.kind() == kind => Ok(t),
			other => Err(unexpected(other.as_ref(), &format!("{kind:?}"))),
		}
	}

	fn node(&mut self) -> Result<SyntaxNode, Error> {
		match self.next() {
			Some(SyntaxElement::Node(n)) => Ok(n),
			other => Err(unexpected(other.as_ref(), "an expression")),
		}
	}
}

fn unexpected(found: Option<&SyntaxElement>, expected: &str) -> Error {
	match found {
		Some(e) => Error::at(
			e.text_range().start().into(),
			format!("expected {expected}, got {:?}", e.kind()),
		),
		None => Error::at(0, format!("expected {expected}")),
	}
}

fn unsupported(element: &impl AstOrToken, what: &str) -> Error {
	Error::at(
		element.start(),
		format!("{what} is not supported by go-jsonnet"),
	)
}

trait AstOrToken {
	fn start(&self) -> usize;
}
impl AstOrToken for SyntaxNode {
	fn start(&self) -> usize {
		self.text_range().start().into()
	}
}
impl AstOrToken for SyntaxToken {
	fn start(&self) -> usize {
		self.text_range().start().into()
	}
}

pub struct Converter {
	/// The fodder before each significant token, keyed by its offset.
	fodders: HashMap<usize, Fodder>,
}

impl Converter {
	/// Converts a parsed file into its root node and final fodder.
	pub fn convert(source: &str, file: &SourceFile) -> Result<(Node, Fodder), Error> {
		let mut fodders = HashMap::new();
		let mut prev_end = 0;
		for token in file
			.syntax()
			.descendants_with_tokens()
			.filter_map(SyntaxElement::into_token)
			.filter(|t| !Trivia::can_cast(t.kind()))
		{
			let range = token.text_range();
			let start = range.start().into();
			fodders.insert(start, Fodder::lex(source, prev_end, start, false));
			prev_end = range.end().into();
		}
		let final_fodder = Fodder::lex(source, prev_end, source.len(), true);

		let mut converter = Self { fodders };
		let expr = file
			.expr()
			.ok_or_else(|| Error::at(source.len(), "unexpected end of file".to_owned()))?;
		let root = converter.expr(expr.syntax())?;
		Ok((root, final_fodder))
	}

	fn fodder(&mut self, token: &SyntaxToken) -> Fodder {
		self.fodders
			.remove(&token.text_range().start().into())
			.unwrap_or_default()
	}

	/// Converts an `EXPR` (or an alias of one): statements, a base, suffixes.
	fn expr(&mut self, node: &SyntaxNode) -> Result<Node, Error> {
		let mut children = Children::of(node);
		let mut stmts = Vec::new();
		while matches!(children.peek_kind(), Some(STMT_LOCAL | STMT_ASSERT)) {
			stmts.push(children.node()?);
		}
		let base = children.node()?;
		let mut suffixes = Vec::new();
		while let Some(item) = children.next() {
			suffixes.push(item.into_node().ok_or_else(|| {
				Error::at(node.start(), "unexpected token after expression".to_owned())
			})?);
		}

		if base.kind() == EXPR_IMPORT && !suffixes.is_empty() {
			return Err(computed_import(&base));
		}
		let mut suffixes = suffixes.into_iter().peekable();
		let mut result = if is_super(&base) {
			let first = suffixes
				.next()
				.ok_or_else(|| Error::at(base.start(), "Expected . or [ after super".to_owned()))?;
			self.super_index(&base, &first)?
		} else {
			self.base(&base)?
		};
		for suffix in suffixes {
			result = self.suffix(result, &suffix)?;
		}

		for stmt in stmts.iter().rev() {
			result = self.stmt(stmt, result)?;
		}
		Ok(result)
	}

	fn expr_child(&mut self, children: &mut Children) -> Result<Node, Error> {
		let node = children.node()?;
		self.expr(&node)
	}

	/// The left operand of a binary operator. go-jsonnet parses everything after
	/// `import` as the imported path, so `import 'a' + b` is a computed import.
	fn import_operand(&mut self, children: &mut Children) -> Result<Node, Error> {
		let node = children.node()?;
		let inner = Children::of(&node);
		if let [SyntaxElement::Node(base)] = inner.items.as_slice()
			&& base.kind() == EXPR_IMPORT
		{
			return Err(computed_import(base));
		}
		self.expr(&node)
	}

	fn stmt(&mut self, stmt: &SyntaxNode, rest: Node) -> Result<Node, Error> {
		let mut children = Children::of(stmt);
		if stmt.kind() == STMT_ASSERT {
			let (fodder, cond, message) = self.assertion(&children.node()?)?;
			let semicolon_fodder = self.fodder(&children.token(SEMI)?);
			return Ok(Node::new(
				fodder,
				Expr::Assert {
					cond,
					message,
					semicolon_fodder,
					rest,
				},
			));
		}
		let fodder = self.fodder(&children.token(LOCAL_KW)?);
		let mut binds: Vec<Bind> = Vec::new();
		loop {
			let bind = children.node()?;
			let delim = match children.next() {
				Some(SyntaxElement::Token(t)) if matches!(t.kind(), COMMA | SEMI) => t,
				other => return Err(unexpected(other.as_ref(), "`,` or `;`")),
			};
			let close_fodder = self.fodder(&delim);
			let bind_node = bind;
			let bind = self.bind(&bind_node, close_fodder)?;
			if binds.iter().any(|b| b.variable == bind.variable) {
				return Err(Error::at(
					bind_node.start(),
					format!("Duplicate local var: {}", bind.variable),
				));
			}
			binds.push(bind);
			if delim.kind() == SEMI {
				break;
			}
			if children.peek_kind() == Some(SEMI) {
				return Err(unsupported(&delim, "a trailing comma in local"));
			}
		}
		Ok(Node::new(fodder, Expr::Local { binds, body: rest }))
	}

	fn assertion(&mut self, node: &SyntaxNode) -> Result<Assertion, Error> {
		let mut children = Children::of(node);
		let fodder = self.fodder(&children.token(ASSERT_KW)?);
		let cond = self.expr_child(&mut children)?;
		let message = match children.eat(COLON) {
			Some(colon) => {
				let colon = self.fodder(&colon.into_token().expect("token"));
				Some((colon, self.expr_child(&mut children)?))
			}
			None => None,
		};
		Ok((fodder, cond, message))
	}

	fn bind(&mut self, node: &SyntaxNode, close_fodder: Fodder) -> Result<Bind, Error> {
		let mut children = Children::of(node);
		let (var_fodder, variable) = match node.kind() {
			BIND_DESTRUCT => self.destruct_name(&children.node()?)?,
			_ => self.name(&children.node()?)?,
		};
		let fun = match children.peek_kind() {
			Some(PARAMS_DESC) => Some(self.params(&children.node()?)?),
			_ => None,
		};
		let eq_fodder = self.fodder(&children.token(ASSIGN)?);
		let body = self.function_or_expr(&mut children)?;
		Ok(Bind {
			var_fodder,
			variable,
			fun,
			eq_fodder,
			body,
			close_fodder,
		})
	}

	fn name(&mut self, node: &SyntaxNode) -> Result<(Fodder, String), Error> {
		let ident = Children::of(node).token(IDENT)?;
		Ok((self.fodder(&ident), ident.text().to_owned()))
	}

	/// go-jsonnet has no destructuring, so only a plain name is accepted.
	fn destruct_name(&mut self, node: &SyntaxNode) -> Result<(Fodder, String), Error> {
		if node.kind() != DESTRUCT_FULL {
			return Err(unsupported(node, "destructuring"));
		}
		self.name(&Children::of(node).node()?)
	}

	fn params(&mut self, node: &SyntaxNode) -> Result<Params, Error> {
		let mut children = Children::of(node);
		let paren_left_fodder = self.fodder(&children.token(L_PAREN)?);
		let mut params = Vec::new();
		let mut trailing_comma = false;
		while children.peek_kind() == Some(PARAM) {
			let param = children.node()?;
			let mut parts = Children::of(&param);
			let (name_fodder, name) = self.destruct_name(&parts.node()?)?;
			let default = match parts.eat(ASSIGN) {
				Some(eq) => {
					let eq = self.fodder(&eq.into_token().expect("token"));
					Some((eq, self.expr_child(&mut parts)?))
				}
				None => None,
			};
			let comma = children.eat(COMMA);
			trailing_comma = comma.is_some();
			let comma_fodder = match comma {
				Some(c) => self.fodder(&c.into_token().expect("token")),
				None => Fodder::default(),
			};
			params.push(Param {
				name_fodder,
				name,
				default,
				comma_fodder,
			});
		}
		let paren_right_fodder = self.fodder(&children.token(R_PAREN)?);
		Ok(Params {
			paren_left_fodder,
			params,
			trailing_comma,
			paren_right_fodder,
		})
	}

	fn base(&mut self, node: &SyntaxNode) -> Result<Node, Error> {
		let mut c = Children::of(node);
		let expr = match node.kind() {
			EXPR_BINARY => {
				let left = self.import_operand(&mut c)?;
				let op = c
					.next()
					.and_then(SyntaxElement::into_token)
					.ok_or_else(|| {
						Error::at(node.start(), "expected a binary operator".to_owned())
					})?;
				let op_fodder = self.fodder(&op);
				let right = c.node()?;
				if op.kind() == IN_KW && is_bare_super(&right) {
					let super_kw = right
						.descendants_with_tokens()
						.find_map(|e| e.into_token().filter(|t| t.kind() == SUPER_KW))
						.expect("checked by is_bare_super");
					let super_fodder = self.fodder(&super_kw);
					Expr::InSuper {
						index: left,
						in_fodder: op_fodder,
						super_fodder,
					}
				} else {
					match op.kind() {
						NULL_COAELSE => return Err(unsupported(&op, "`??`")),
						ERROR_NO_OPERATOR => return Err(unsupported(&op, "a missing operator")),
						_ => {}
					}
					Expr::Binary {
						left,
						op_fodder,
						op: op.text().to_owned(),
						right: self.expr(&right)?,
					}
				}
			}
			EXPR_UNARY => {
				let op = c
					.next()
					.and_then(SyntaxElement::into_token)
					.ok_or_else(|| {
						Error::at(node.start(), "expected a unary operator".to_owned())
					})?;
				let fodder = self.fodder(&op);
				let expr = self.expr_child(&mut c)?;
				return Ok(Node::new(
					fodder,
					Expr::Unary {
						op: op.text().to_owned(),
						expr,
					},
				));
			}
			EXPR_OBJ_EXTEND => {
				// rowan binds `a {…}[i]` as `a ({…}[i])`; go-jsonnet as `(a {…})[i]`.
				let left = self.import_operand(&mut c)?;
				let rhs = c.node()?;
				let mut rhs_children = Children::of(&rhs);
				let object = rhs_children.node()?;
				let mut result = Node::new(
					Fodder::default(),
					Expr::ApplyBrace {
						left,
						right: self.base(&object)?,
					},
				);
				while let Some(suffix) = rhs_children.next() {
					let suffix = suffix.into_node().ok_or_else(|| {
						Error::at(rhs.start(), "unexpected token after object".to_owned())
					})?;
					result = self.suffix(result, &suffix)?;
				}
				return Ok(result);
			}
			EXPR_PARENED => {
				let fodder = self.fodder(&c.token(L_PAREN)?);
				let inner = self.expr_child(&mut c)?;
				let close_fodder = self.fodder(&c.token(R_PAREN)?);
				return Ok(Node::new(
					fodder,
					Expr::Parens {
						inner,
						close_fodder,
					},
				));
			}
			EXPR_LITERAL => {
				let token = c
					.next()
					.and_then(SyntaxElement::into_token)
					.ok_or_else(|| Error::at(node.start(), "expected a literal".to_owned()))?;
				let keyword = match token.kind() {
					NULL_KW => "null",
					TRUE_KW => "true",
					FALSE_KW => "false",
					SELF_KW => "self",
					DOLLAR => "$",
					_ => return Err(unexpected(Some(&token.into()), "a literal")),
				};
				return Ok(Node::new(self.fodder(&token), Expr::Keyword(keyword)));
			}
			EXPR_STRING => {
				return self.string(
					&c.next()
						.and_then(SyntaxElement::into_token)
						.ok_or_else(|| Error::at(node.start(), "expected a string".to_owned()))?,
				);
			}
			EXPR_NUMBER => {
				let token = c.token(FLOAT)?;
				return Ok(Node::new(
					self.fodder(&token),
					Expr::Number(token.text().to_owned()),
				));
			}
			EXPR_ARRAY => {
				let fodder = self.fodder(&c.token(L_BRACK)?);
				let (elements, trailing_comma) = self.comma_separated(&mut c)?;
				let close_fodder = self.fodder(&c.token(R_BRACK)?);
				return Ok(Node::new(
					fodder,
					Expr::Array {
						elements,
						trailing_comma,
						close_fodder,
					},
				));
			}
			EXPR_ARRAY_COMP => {
				let fodder = self.fodder(&c.token(L_BRACK)?);
				let body = self.expr_child(&mut c)?;
				let (trailing_comma, trailing_comma_fodder) = match c.eat(COMMA) {
					Some(comma) => (true, self.fodder(&comma.into_token().expect("token"))),
					None => (false, Fodder::default()),
				};
				let spec = self.for_spec(&mut c)?;
				let close_fodder = self.fodder(&c.token(R_BRACK)?);
				return Ok(Node::new(
					fodder,
					Expr::ArrayComp {
						body,
						trailing_comma_fodder,
						trailing_comma,
						spec,
						close_fodder,
					},
				));
			}
			EXPR_OBJECT => return self.object(&c.node()?),
			EXPR_IMPORT => {
				let keyword = c
					.next()
					.and_then(SyntaxElement::into_token)
					.ok_or_else(|| Error::at(node.start(), "expected import".to_owned()))?;
				let fodder = self.fodder(&keyword);
				let file_token = c
					.next()
					.and_then(SyntaxElement::into_token)
					.ok_or_else(|| {
						Error::at(node.start(), "Computed imports are not allowed".to_owned())
					})?;
				let file = self.string(&file_token)?;
				if matches!(&*file.kind, Expr::String(s) if s.kind == StringKind::Block) {
					return Err(Error::at(
						file_token.start(),
						"Block string literals not allowed in imports".to_owned(),
					));
				}
				let keyword = match keyword.kind() {
					IMPORTSTR_KW => "importstr",
					IMPORTBIN_KW => "importbin",
					_ => "import",
				};
				return Ok(Node::new(fodder, Expr::Import { keyword, file }));
			}
			EXPR_VAR => {
				let (fodder, name) = self.name(&c.node()?)?;
				return Ok(Node::new(fodder, Expr::Var(name)));
			}
			EXPR_IF_THEN_ELSE => {
				let fodder = self.fodder(&c.token(IF_KW)?);
				let cond = self.expr_child(&mut c)?;
				let then_fodder = self.fodder(&c.token(THEN_KW)?);
				let branch_true = self.wrapped_expr(&c.node()?)?;
				let branch_false = match c.eat(ELSE_KW) {
					Some(else_kw) => {
						let else_fodder = self.fodder(&else_kw.into_token().expect("token"));
						Some((else_fodder, self.wrapped_expr(&c.node()?)?))
					}
					None => None,
				};
				return Ok(Node::new(
					fodder,
					Expr::Conditional {
						cond,
						then_fodder,
						branch_true,
						branch_false,
					},
				));
			}
			EXPR_FUNCTION => {
				let fodder = self.fodder(&c.token(FUNCTION_KW)?);
				let params = self.params(&c.node()?)?;
				let body = self.expr_child(&mut c)?;
				return Ok(Node::new(fodder, Expr::Function { params, body }));
			}
			EXPR_ERROR => {
				let fodder = self.fodder(&c.token(ERROR_KW)?);
				let expr = self.expr_child(&mut c)?;
				return Ok(Node::new(fodder, Expr::Error(expr)));
			}
			_ => return Err(unexpected(Some(&node.clone().into()), "an expression")),
		};
		Ok(Node::new(Fodder::default(), expr))
	}

	/// The value of a bind or a field. rowan folds `f = function(x) body` into
	/// the bind or field itself, leaving `function (…) body` in its children.
	fn function_or_expr(&mut self, children: &mut Children) -> Result<Node, Error> {
		let Some(kw) = children.eat(FUNCTION_KW) else {
			return self.expr_child(children);
		};
		let fodder = self.fodder(&kw.into_token().expect("token"));
		let params = self.params(&children.node()?)?;
		let body = self.expr_child(children)?;
		Ok(Node::new(fodder, Expr::Function { params, body }))
	}

	/// `TRUE_EXPR` and `FALSE_EXPR` wrap an ordinary `EXPR`.
	fn wrapped_expr(&mut self, node: &SyntaxNode) -> Result<Node, Error> {
		let inner = Children::of(node).node()?;
		self.expr(&inner)
	}

	fn string(&mut self, token: &SyntaxToken) -> Result<Node, Error> {
		let fodder = self.fodder(token);
		let text = token.text();
		let (kind, value) = match token.kind() {
			STRING_SINGLE => (StringKind::Single, &text[1..text.len() - 1]),
			STRING_DOUBLE => (StringKind::Double, &text[1..text.len() - 1]),
			STRING_SINGLE_VERBATIM => (StringKind::VerbatimSingle, &text[2..text.len() - 1]),
			STRING_DOUBLE_VERBATIM => (StringKind::VerbatimDouble, &text[2..text.len() - 1]),
			STRING_BLOCK => {
				let value = strings::block_value(text)
					.ok_or_else(|| Error::at(token.start(), "invalid text block".to_owned()))?;
				return Ok(Node::new(
					fodder,
					Expr::String(StringLit {
						kind: StringKind::Block,
						value,
						block_indent: String::new(),
						block_term_indent: String::new(),
					}),
				));
			}
			_ => return Err(unexpected(Some(&token.clone().into()), "a string")),
		};
		let value = match kind {
			StringKind::VerbatimSingle => value.replace("''", "'"),
			StringKind::VerbatimDouble => value.replace("\"\"", "\""),
			_ => {
				strings::unescape(value).map_err(|e| Error::at(token.start(), e))?;
				value.to_owned()
			}
		};
		Ok(Node::new(
			fodder,
			Expr::String(StringLit {
				kind,
				value,
				block_indent: String::new(),
				block_term_indent: String::new(),
			}),
		))
	}

	/// Expressions separated by commas, as in arrays. Returns whether the last
	/// one was followed by a comma.
	fn comma_separated(&mut self, c: &mut Children) -> Result<(Vec<CommaSeparated>, bool), Error> {
		let mut elements = Vec::new();
		let mut trailing_comma = false;
		while matches!(c.peek_kind(), Some(k) if k != R_BRACK && k != R_PAREN) {
			let expr = self.expr_child(c)?;
			trailing_comma = false;
			let comma_fodder = match c.eat(COMMA) {
				Some(comma) => {
					trailing_comma = true;
					self.fodder(&comma.into_token().expect("token"))
				}
				None => Fodder::default(),
			};
			elements.push(CommaSeparated { expr, comma_fodder });
		}
		Ok((elements, trailing_comma))
	}

	fn suffix(&mut self, target: Node, suffix: &SyntaxNode) -> Result<Node, Error> {
		let mut c = Children::of(suffix);
		let expr = match suffix.kind() {
			SUFFIX_INDEX => {
				if let Some(q) = c.eat(QUESTION_MARK) {
					return Err(unsupported(&q.into_token().expect("token"), "`?.`"));
				}
				let left_bracket_fodder = self.fodder(&c.token(DOT)?);
				let (right_bracket_fodder, id) = self.name(&c.node()?)?;
				Expr::Index {
					target,
					left_bracket_fodder,
					index: IndexBy::Id(id),
					right_bracket_fodder,
				}
			}
			SUFFIX_INDEX_EXPR => {
				if let Some(q) = c.eat(QUESTION_MARK) {
					return Err(unsupported(&q.into_token().expect("token"), "`?.`"));
				}
				let left_bracket_fodder = self.fodder(&c.token(L_BRACK)?);
				let index = self.expr_child(&mut c)?;
				let right_bracket_fodder = self.fodder(&c.token(R_BRACK)?);
				Expr::Index {
					target,
					left_bracket_fodder,
					index: IndexBy::Expr(index),
					right_bracket_fodder,
				}
			}
			SUFFIX_SLICE => {
				let mut c = Children::of(&c.node()?);
				let left_bracket_fodder = self.fodder(&c.token(L_BRACK)?);
				let begin = match c.peek_kind() {
					Some(EXPR) => Some(self.expr_child(&mut c)?),
					_ => None,
				};
				let end_colon_fodder = self.fodder(&c.token(COLON)?);
				let end = match c.peek_kind() {
					Some(SLICE_DESC_END) => Some(self.wrapped_expr(&c.node()?)?),
					_ => None,
				};
				let step_colon_fodder = match c.eat(COLON) {
					Some(colon) => self.fodder(&colon.into_token().expect("token")),
					None => Fodder::default(),
				};
				let step = match c.peek_kind() {
					Some(SLICE_DESC_STEP) => Some(self.wrapped_expr(&c.node()?)?),
					_ => None,
				};
				let right_bracket_fodder = self.fodder(&c.token(R_BRACK)?);
				Expr::Slice {
					target,
					left_bracket_fodder,
					begin,
					end_colon_fodder,
					end,
					step_colon_fodder,
					step,
					right_bracket_fodder,
				}
			}
			SUFFIX_APPLY => Expr::Apply(self.apply(target, &c.node()?)?),
			_ => return Err(unexpected(Some(&suffix.clone().into()), "a suffix")),
		};
		Ok(Node::new(Fodder::default(), expr))
	}

	fn apply(&mut self, target: Node, args: &SyntaxNode) -> Result<Apply, Error> {
		let mut c = Children::of(args);
		let fodder_left = self.fodder(&c.token(L_PAREN)?);
		let mut positional = Vec::new();
		let mut named: Vec<NamedArg> = Vec::new();
		let mut trailing_comma = false;
		while c.peek_kind() == Some(ARG) {
			let arg = c.node()?;
			let mut parts = Children::of(&arg);
			let name = match parts.peek_kind() {
				Some(NAME) => {
					let (name_fodder, name) = self.name(&parts.node()?)?;
					let eq_fodder = self.fodder(&parts.token(ASSIGN)?);
					Some((name_fodder, name, eq_fodder))
				}
				_ => None,
			};
			let expr = self.expr_child(&mut parts)?;
			trailing_comma = false;
			let comma_fodder = match c.eat(COMMA) {
				Some(comma) => {
					trailing_comma = true;
					self.fodder(&comma.into_token().expect("token"))
				}
				None => Fodder::default(),
			};
			match name {
				Some((name_fodder, name, eq_fodder)) => named.push(NamedArg {
					name_fodder,
					name,
					eq_fodder,
					arg: expr,
					comma_fodder,
				}),
				None if !named.is_empty() => {
					return Err(Error::at(
						arg.start(),
						"Positional argument after a named argument is not allowed".to_owned(),
					));
				}
				None => positional.push(CommaSeparated { expr, comma_fodder }),
			}
		}
		let fodder_right = self.fodder(&c.token(R_PAREN)?);
		let tailstrict = c
			.eat(TAILSTRICT_KW)
			.map(|t| self.fodder(&t.into_token().expect("token")));
		Ok(Apply {
			target,
			fodder_left,
			positional,
			named,
			trailing_comma,
			fodder_right,
			tailstrict,
		})
	}

	fn super_index(&mut self, base: &SyntaxNode, suffix: &SyntaxNode) -> Result<Node, Error> {
		let super_kw = Children::of(base).token(SUPER_KW)?;
		let fodder = self.fodder(&super_kw);
		let mut c = Children::of(suffix);
		let (dot_fodder, index, id_fodder) = match suffix.kind() {
			SUFFIX_INDEX if c.peek_kind() == Some(DOT) => {
				let dot_fodder = self.fodder(&c.token(DOT)?);
				let (id_fodder, id) = self.name(&c.node()?)?;
				(dot_fodder, IndexBy::Id(id), id_fodder)
			}
			SUFFIX_INDEX_EXPR if c.peek_kind() == Some(L_BRACK) => {
				let dot_fodder = self.fodder(&c.token(L_BRACK)?);
				let index = self.expr_child(&mut c)?;
				let id_fodder = self.fodder(&c.token(R_BRACK)?);
				(dot_fodder, IndexBy::Expr(index), id_fodder)
			}
			_ => {
				return Err(Error::at(
					super_kw.start(),
					"Expected . or [ after super".to_owned(),
				));
			}
		};
		Ok(Node::new(
			fodder,
			Expr::SuperIndex {
				dot_fodder,
				index,
				id_fodder,
			},
		))
	}

	fn object(&mut self, body: &SyntaxNode) -> Result<Node, Error> {
		let mut c = Children::of(body);
		let fodder = self.fodder(&c.token(L_BRACE)?);
		let mut fields: Vec<Field> = Vec::new();
		let mut trailing_comma = false;
		while matches!(
			c.peek_kind(),
			Some(MEMBER_BIND_STMT | MEMBER_ASSERT_STMT | MEMBER_FIELD_NORMAL | MEMBER_FIELD_METHOD)
		) {
			let member = c.node()?;
			let mut field = self.field(&member)?;
			if let Some(duplicate) = field.literal_name().filter(|name| {
				fields.iter().any(|f| {
					f.literal_name() == Some(name)
						&& (f.kind == FieldKind::Local) == (field.kind == FieldKind::Local)
				})
			}) {
				let what = if field.kind == FieldKind::Local {
					"local var"
				} else {
					"field"
				};
				return Err(Error::at(
					member.start(),
					format!("Duplicate {what}: {duplicate}"),
				));
			}
			trailing_comma = false;
			if let Some(comma) = c.eat(COMMA) {
				trailing_comma = true;
				field.comma_fodder = self.fodder(&comma.into_token().expect("token"));
			}
			fields.push(field);
		}
		let spec = match c.peek_kind() {
			Some(FOR_SPEC | IF_SPEC | FOR_OBJ_SPEC) => Some(self.for_spec(&mut c)?),
			_ => None,
		};
		let close_fodder = self.fodder(&c.token(R_BRACE)?);
		if spec.is_some() {
			check_comprehension(&fields).map_err(|e| Error::at(body.start(), e.to_owned()))?;
		}
		let expr = match spec {
			Some(spec) => Expr::ObjectComp {
				fields,
				trailing_comma,
				spec,
				close_fodder,
			},
			None => Expr::Object {
				fields,
				trailing_comma,
				close_fodder,
			},
		};
		Ok(Node::new(fodder, expr))
	}

	fn field(&mut self, member: &SyntaxNode) -> Result<Field, Error> {
		let mut c = Children::of(member);
		let mut field = Field {
			kind: FieldKind::Local,
			hide: ":",
			super_sugar: false,
			method: None,
			fodder1: Fodder::default(),
			expr1: None,
			id: None,
			fodder2: Fodder::default(),
			op_fodder: Fodder::default(),
			expr2: Node::new(Fodder::default(), Expr::Keyword("null")),
			expr3: None,
			comma_fodder: Fodder::default(),
		};
		match member.kind() {
			MEMBER_BIND_STMT => {
				let mut local = Children::of(&c.node()?);
				field.fodder1 = self.fodder(&local.token(LOCAL_KW)?);
				let bind = self.bind(&local.node()?, Fodder::default())?;
				field.fodder2 = bind.var_fodder;
				field.id = Some(bind.variable);
				field.method = bind.fun;
				field.op_fodder = bind.eq_fodder;
				field.expr2 = bind.body;
			}
			MEMBER_ASSERT_STMT => {
				let (fodder1, cond, message) = self.assertion(&c.node()?)?;
				field.kind = FieldKind::Assert;
				field.fodder1 = fodder1;
				field.expr2 = cond;
				if let Some((op_fodder, message)) = message {
					field.op_fodder = op_fodder;
					field.expr3 = Some(message);
				}
			}
			_ => {
				self.field_name(&mut field, &c.node()?)?;
				if c.peek_kind() == Some(PARAMS_DESC) {
					field.method = Some(self.params(&c.node()?)?);
				}
				let plus = c.eat(PLUS).map(|p| p.into_token().expect("token"));
				let visibility = c.node()?;
				let colons: Vec<SyntaxToken> = Children::of(&visibility)
					.items
					.into_iter()
					.filter_map(SyntaxElement::into_token)
					.collect();
				let op_start = plus.as_ref().unwrap_or(&colons[0]);
				let op_end = colons.last().expect("visibility has a colon");
				if usize::from(op_end.text_range().end()) - op_start.start()
					!= usize::from(plus.is_some()) + colons.len()
				{
					return Err(unsupported(op_start, "whitespace inside a field operator"));
				}
				field.op_fodder = self.fodder(op_start);
				field.super_sugar = plus.is_some();
				field.hide = match colons.len() {
					1 => ":",
					2 => "::",
					_ => ":::",
				};
				field.expr2 = self.function_or_expr(&mut c)?;
			}
		}
		Ok(field)
	}

	fn field_name(&mut self, field: &mut Field, name: &SyntaxNode) -> Result<(), Error> {
		let mut c = Children::of(name);
		if name.kind() == FIELD_NAME_DYNAMIC {
			field.kind = FieldKind::Expr;
			field.fodder1 = self.fodder(&c.token(L_BRACK)?);
			field.expr1 = Some(self.expr_child(&mut c)?);
			field.fodder2 = self.fodder(&c.token(R_BRACK)?);
			return Ok(());
		}
		match c.next() {
			Some(SyntaxElement::Node(n)) => {
				let (fodder, id) = self.name(&n)?;
				field.kind = FieldKind::Id;
				field.fodder1 = fodder;
				field.id = Some(id);
			}
			Some(SyntaxElement::Token(t)) => {
				let lit = self.string(&t)?;
				field.kind = FieldKind::Str;
				field.expr1 = Some(lit);
			}
			None => return Err(Error::at(name.start(), "expected a field name".to_owned())),
		}
		Ok(())
	}

	/// Folds `for … if … for …` into go-jsonnet's nested `ForSpec`.
	fn for_spec(&mut self, c: &mut Children) -> Result<ForSpec, Error> {
		let mut spec: Option<ForSpec> = None;
		while matches!(c.peek_kind(), Some(FOR_SPEC | IF_SPEC | FOR_OBJ_SPEC)) {
			let node = c.node()?;
			let mut parts = Children::of(&node);
			match node.kind() {
				FOR_SPEC => {
					let for_fodder = self.fodder(&parts.token(FOR_KW)?);
					let (var_fodder, var_name) = self.destruct_name(&parts.node()?)?;
					let in_fodder = self.fodder(&parts.token(IN_KW)?);
					let expr = self.expr_child(&mut parts)?;
					spec = Some(ForSpec {
						for_fodder,
						var_fodder,
						var_name,
						in_fodder,
						expr,
						conditions: Vec::new(),
						outer: spec.map(Box::new),
					});
				}
				IF_SPEC => {
					let if_fodder = self.fodder(&parts.token(IF_KW)?);
					let expr = self.expr_child(&mut parts)?;
					spec.as_mut()
						.ok_or_else(|| Error::at(node.start(), "expected for".to_owned()))?
						.conditions
						.push(IfSpec { if_fodder, expr });
				}
				_ => return Err(unsupported(&node, "`for [k]: v in`")),
			}
		}
		spec.ok_or_else(|| Error::at(0, "expected for".to_owned()))
	}
}

/// `super` on its own, as in `x in super`.
fn is_bare_super(expr: &SyntaxNode) -> bool {
	let children = Children::of(expr);
	children.items.len() == 1 && children.items[0].as_node().is_some_and(is_super)
}

fn is_super(base: &SyntaxNode) -> bool {
	base.kind() == EXPR_LITERAL && Children::of(base).peek_kind() == Some(SUPER_KW)
}

fn computed_import(import: &SyntaxNode) -> Error {
	Error::at(
		import.start(),
		"Computed imports are not allowed".to_owned(),
	)
}

impl Field {
	/// The name a duplicate is detected by: an object local's variable, or a
	/// field's name as written, quotes and escapes aside.
	fn literal_name(&self) -> Option<&str> {
		match self.kind {
			FieldKind::Local | FieldKind::Id => self.id.as_deref(),
			FieldKind::Str => match self.expr1.as_ref().map(|e| &*e.kind) {
				Some(Expr::String(s)) => Some(&s.value),
				_ => None,
			},
			FieldKind::Expr | FieldKind::Assert => None,
		}
	}
}

/// The checks `parseObjectRemainderComp` makes of an object comprehension.
fn check_comprehension(fields: &[Field]) -> Result<(), &'static str> {
	if fields.iter().any(|f| f.kind == FieldKind::Assert) {
		return Err("Object comprehension cannot have asserts");
	}
	let mut fields = fields.iter().filter(|f| f.kind != FieldKind::Local);
	let (Some(field), None) = (fields.next(), fields.next()) else {
		return Err("Object comprehension can only have one field");
	};
	if field.hide != ":" {
		return Err("Object comprehensions cannot have hidden fields");
	}
	if field.kind != FieldKind::Expr {
		return Err("Object comprehensions can only have [e] fields");
	}
	Ok(())
}

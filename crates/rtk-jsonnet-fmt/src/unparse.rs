//! The unparser, after go-jsonnet's `unparser.go`: everything about spacing
//! between tokens is decided here, everything about lines by the fodder.

use crate::{
	ast::*,
	fodder::{Fodder, Kind},
};

pub struct Unparser {
	out: String,
	pad_arrays: bool,
	pad_objects: bool,
}

impl Unparser {
	pub fn run(root: &Node, final_fodder: &Fodder) -> String {
		let mut u = Self {
			out: String::new(),
			pad_arrays: false,
			pad_objects: true,
		};
		u.unparse(root, false);
		u.fodder_fill(final_fodder, true, false, true);
		if final_fodder
			.0
			.last()
			.is_none_or(|f| f.kind == Kind::Interstitial)
		{
			u.out.push('\n');
		}
		u.out
	}

	fn write(&mut self, s: &str) {
		self.out.push_str(s);
	}

	fn spaces(&mut self, n: usize) {
		self.out.extend(std::iter::repeat_n(' ', n));
	}

	/// `fodderFill`. `crowded` says the previous token would run into whatever
	/// comes next; `separate_token` asks for a space before the next token if
	/// the fodder left things crowded.
	fn fodder_fill(
		&mut self,
		fodder: &Fodder,
		mut crowded: bool,
		separate_token: bool,
		last: bool,
	) {
		let mut last_indent = 0;
		for (i, f) in fodder.0.iter().enumerate() {
			let skip_trailing = last && i == fodder.0.len() - 1;
			match f.kind {
				Kind::Paragraph | Kind::LineEnd => {
					if f.kind == Kind::Paragraph {
						for (j, line) in f.comment.iter().enumerate() {
							if !line.is_empty() {
								if j > 0 {
									self.spaces(last_indent);
								}
								self.write(line);
							}
							self.write("\n");
						}
					} else {
						if let Some(comment) = f.comment.first() {
							self.write("  ");
							self.write(comment);
						}
						self.write("\n");
					}
					if !skip_trailing {
						self.out.extend(std::iter::repeat_n('\n', f.blanks));
						self.spaces(f.indent);
					}
					last_indent = f.indent;
					crowded = false;
				}
				Kind::Interstitial => {
					if crowded {
						self.write(" ");
					}
					self.write(&f.comment[0]);
					crowded = true;
				}
			}
		}
		if separate_token && crowded {
			self.write(" ");
		}
	}

	fn fill(&mut self, fodder: &Fodder, crowded: bool, separate_token: bool) {
		self.fodder_fill(fodder, crowded, separate_token, false);
	}

	fn specs(&mut self, spec: &ForSpec) {
		if let Some(outer) = &spec.outer {
			self.specs(outer);
		}
		self.fill(&spec.for_fodder, true, true);
		self.write("for");
		self.fill(&spec.var_fodder, true, true);
		self.write(&spec.var_name);
		self.fill(&spec.in_fodder, true, true);
		self.write("in");
		self.unparse(&spec.expr, true);
		for cond in &spec.conditions {
			self.fill(&cond.if_fodder, true, true);
			self.write("if");
			self.unparse(&cond.expr, true);
		}
	}

	fn params(&mut self, params: &Params) {
		self.fill(&params.paren_left_fodder, false, false);
		self.write("(");
		for (i, param) in params.params.iter().enumerate() {
			if i > 0 {
				self.write(",");
			}
			self.fill(&param.name_fodder, i > 0, true);
			self.write(&param.name);
			if let Some((eq_fodder, default)) = &param.default {
				self.fill(eq_fodder, false, false);
				self.write("=");
				self.unparse(default, false);
			}
			self.fill(&param.comma_fodder, false, false);
		}
		if params.trailing_comma {
			self.write(",");
		}
		self.fill(&params.paren_right_fodder, false, false);
		self.write(")");
	}

	fn field_remainder(&mut self, field: &Field) {
		if let Some(method) = &field.method {
			self.params(method);
		}
		self.fill(&field.op_fodder, false, false);
		if field.super_sugar {
			self.write("+");
		}
		self.write(field.hide);
		self.unparse(&field.expr2, true);
	}

	fn fields(&mut self, fields: &[Field], crowded: bool) {
		for (i, field) in fields.iter().enumerate() {
			if i > 0 {
				self.write(",");
			}
			let crowded = i > 0 || crowded;
			match field.kind {
				FieldKind::Local => {
					self.fill(&field.fodder1, crowded, true);
					self.write("local");
					self.fill(&field.fodder2, true, true);
					self.write(field.id.as_deref().unwrap_or_default());
					if let Some(method) = &field.method {
						self.params(method);
					}
					self.fill(&field.op_fodder, true, true);
					self.write("=");
					self.unparse(&field.expr2, true);
				}
				FieldKind::Id => {
					self.fill(&field.fodder1, crowded, true);
					self.write(field.id.as_deref().unwrap_or_default());
					self.field_remainder(field);
				}
				FieldKind::Str => {
					self.unparse(field.expr1.as_ref().expect("string field"), crowded);
					self.field_remainder(field);
				}
				FieldKind::Expr => {
					self.fill(&field.fodder1, crowded, true);
					self.write("[");
					self.unparse(field.expr1.as_ref().expect("computed field"), false);
					self.fill(&field.fodder2, false, false);
					self.write("]");
					self.field_remainder(field);
				}
				FieldKind::Assert => {
					self.fill(&field.fodder1, crowded, true);
					self.write("assert");
					self.unparse(&field.expr2, true);
					if let Some(expr3) = &field.expr3 {
						self.fill(&field.op_fodder, true, true);
						self.write(":");
						self.unparse(expr3, true);
					}
				}
			}
			self.fill(&field.comma_fodder, false, false);
		}
	}

	fn unparse(&mut self, node: &Node, crowded: bool) {
		crate::grow(|| self.unparse_node(node, crowded));
	}

	#[allow(clippy::too_many_lines)]
	fn unparse_node(&mut self, node: &Node, crowded: bool) {
		if node.left_recursive().is_none() {
			self.fill(&node.fodder, crowded, true);
		}
		match &*node.kind {
			Expr::Apply(apply) => {
				self.unparse(&apply.target, crowded);
				self.fill(&apply.fodder_left, false, false);
				self.write("(");
				let mut first = true;
				for arg in &apply.positional {
					if !first {
						self.write(",");
					}
					self.unparse(&arg.expr, !first);
					self.fill(&arg.comma_fodder, false, false);
					first = false;
				}
				for arg in &apply.named {
					if !first {
						self.write(",");
					}
					// The fodder before `=` is dropped, as go-jsonnet drops it.
					self.fill(&arg.name_fodder, !first, true);
					self.write(&arg.name);
					self.write("=");
					self.unparse(&arg.arg, false);
					self.fill(&arg.comma_fodder, false, false);
					first = false;
				}
				if apply.trailing_comma {
					self.write(",");
				}
				self.fill(&apply.fodder_right, false, false);
				self.write(")");
				if let Some(tailstrict) = &apply.tailstrict {
					self.fill(tailstrict, true, true);
					self.write("tailstrict");
				}
			}
			Expr::ApplyBrace { left, right } => {
				self.unparse(left, crowded);
				self.unparse(right, true);
			}
			Expr::Array {
				elements,
				trailing_comma,
				close_fodder,
			} => {
				self.write("[");
				for (i, element) in elements.iter().enumerate() {
					if i > 0 {
						self.write(",");
					}
					self.unparse(&element.expr, i > 0 || self.pad_arrays);
					self.fill(&element.comma_fodder, false, false);
				}
				if *trailing_comma {
					self.write(",");
				}
				self.fill(close_fodder, !elements.is_empty(), self.pad_arrays);
				self.write("]");
			}
			Expr::ArrayComp {
				body,
				trailing_comma_fodder,
				trailing_comma,
				spec,
				close_fodder,
			} => {
				self.write("[");
				self.unparse(body, self.pad_arrays);
				self.fill(trailing_comma_fodder, false, false);
				if *trailing_comma {
					self.write(",");
				}
				self.specs(spec);
				self.fill(close_fodder, true, self.pad_arrays);
				self.write("]");
			}
			Expr::Assert {
				cond,
				message,
				semicolon_fodder,
				rest,
			} => {
				self.write("assert");
				self.unparse(cond, true);
				if let Some((colon_fodder, message)) = message {
					self.fill(colon_fodder, true, true);
					self.write(":");
					self.unparse(message, true);
				}
				self.fill(semicolon_fodder, false, false);
				self.write(";");
				self.unparse(rest, true);
			}
			Expr::Binary {
				left,
				op_fodder,
				op,
				right,
			} => {
				self.unparse(left, crowded);
				self.fill(op_fodder, true, true);
				self.write(op);
				self.unparse(right, true);
			}
			Expr::Conditional {
				cond,
				then_fodder,
				branch_true,
				branch_false,
			} => {
				self.write("if");
				self.unparse(cond, true);
				self.fill(then_fodder, true, true);
				self.write("then");
				self.unparse(branch_true, true);
				if let Some((else_fodder, branch_false)) = branch_false {
					self.fill(else_fodder, true, true);
					self.write("else");
					self.unparse(branch_false, true);
				}
			}
			Expr::Error(expr) => {
				self.write("error");
				self.unparse(expr, true);
			}
			Expr::Function { params, body } => {
				self.write("function");
				self.params(params);
				self.unparse(body, true);
			}
			Expr::Import { keyword, file } => {
				self.write(keyword);
				self.unparse(file, true);
			}
			Expr::Index {
				target,
				left_bracket_fodder,
				index,
				right_bracket_fodder,
			} => {
				self.unparse(target, crowded);
				self.fill(left_bracket_fodder, false, false);
				match index {
					IndexBy::Id(id) => {
						self.write(".");
						self.fill(right_bracket_fodder, false, false);
						self.write(id);
					}
					IndexBy::Expr(index) => {
						self.write("[");
						self.unparse(index, false);
						self.fill(right_bracket_fodder, false, false);
						self.write("]");
					}
				}
			}
			Expr::Slice {
				target,
				left_bracket_fodder,
				begin,
				end_colon_fodder,
				end,
				step_colon_fodder,
				step,
				right_bracket_fodder,
			} => {
				self.unparse(target, crowded);
				self.fill(left_bracket_fodder, false, false);
				self.write("[");
				if let Some(begin) = begin {
					self.unparse(begin, false);
				}
				self.fill(end_colon_fodder, false, false);
				self.write(":");
				if let Some(end) = end {
					self.unparse(end, false);
				}
				if step.is_some() || !step_colon_fodder.is_empty() {
					self.fill(step_colon_fodder, false, false);
					self.write(":");
					if let Some(step) = step {
						self.unparse(step, false);
					}
				}
				self.fill(right_bracket_fodder, false, false);
				self.write("]");
			}
			Expr::InSuper {
				index,
				in_fodder,
				super_fodder,
			} => {
				self.unparse(index, true);
				self.fill(in_fodder, true, true);
				self.write("in");
				self.fill(super_fodder, true, true);
				self.write("super");
			}
			Expr::Local { binds, body } => {
				self.write("local");
				for (i, bind) in binds.iter().enumerate() {
					if i > 0 {
						self.write(",");
					}
					self.fill(&bind.var_fodder, true, true);
					self.write(&bind.variable);
					if let Some(fun) = &bind.fun {
						self.params(fun);
					}
					self.fill(&bind.eq_fodder, true, true);
					self.write("=");
					self.unparse(&bind.body, true);
					self.fill(&bind.close_fodder, false, false);
				}
				self.write(";");
				self.unparse(body, true);
			}
			Expr::Keyword(k) => self.write(k),
			Expr::Number(n) => self.write(n),
			Expr::String(lit) => self.string(lit),
			Expr::Object {
				fields,
				trailing_comma,
				close_fodder,
			} => {
				self.write("{");
				self.fields(fields, self.pad_objects);
				if *trailing_comma {
					self.write(",");
				}
				self.fill(close_fodder, !fields.is_empty(), self.pad_objects);
				self.write("}");
			}
			Expr::ObjectComp {
				fields,
				trailing_comma,
				spec,
				close_fodder,
			} => {
				self.write("{");
				self.fields(fields, self.pad_objects);
				if *trailing_comma {
					self.write(",");
				}
				self.specs(spec);
				self.fill(close_fodder, true, self.pad_objects);
				self.write("}");
			}
			Expr::Parens {
				inner,
				close_fodder,
			} => {
				self.write("(");
				self.unparse(inner, false);
				self.fill(close_fodder, false, false);
				self.write(")");
			}
			Expr::SuperIndex {
				dot_fodder,
				index,
				id_fodder,
			} => {
				self.write("super");
				self.fill(dot_fodder, false, false);
				match index {
					IndexBy::Id(id) => {
						self.write(".");
						self.fill(id_fodder, false, false);
						self.write(id);
					}
					IndexBy::Expr(index) => {
						self.write("[");
						self.unparse(index, false);
						self.fill(id_fodder, false, false);
						self.write("]");
					}
				}
			}
			Expr::Unary { op, expr } => {
				self.write(op);
				self.unparse(expr, false);
			}
			Expr::Var(id) => self.write(id),
		}
	}

	fn string(&mut self, lit: &StringLit) {
		match lit.kind {
			StringKind::Double => {
				self.write("\"");
				self.write(&lit.value);
				self.write("\"");
			}
			StringKind::Single => {
				self.write("'");
				self.write(&lit.value);
				self.write("'");
			}
			StringKind::Block => {
				let value = &lit.value;
				self.write("|||");
				if !value.ends_with('\n') {
					self.write("-");
				}
				self.write("\n");
				if !value.starts_with('\n') {
					self.write(&lit.block_indent);
				}
				let mut chars = value.chars().peekable();
				while let Some(c) = chars.next() {
					// The formatter always writes Unix line endings.
					if c == '\r' {
						continue;
					}
					self.out.push(c);
					if c == '\n' && chars.peek().is_some_and(|n| *n != '\n') {
						self.write(&lit.block_indent);
					}
				}
				if !value.ends_with('\n') {
					self.write("\n");
				}
				self.write(&lit.block_term_indent);
				self.write("|||");
			}
			StringKind::VerbatimDouble => {
				self.write("@\"");
				self.write(&lit.value.replace('"', "\"\""));
				self.write("\"");
			}
			StringKind::VerbatimSingle => {
				self.write("@'");
				self.write(&lit.value.replace('\'', "''"));
				self.write("'");
			}
		}
	}
}

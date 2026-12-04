//! `FixIndentation`: sets the indentation of every line ending so it follows
//! the structure of the code, tracking the output column as the unparser
//! will produce it.
//!
//! This is a line-for-line port of `fix_indentation.go`, quirks included: the
//! output has to match go-jsonnet's, not what it meant to do.

use crate::{
	ast::*,
	fodder::{Fodder, Kind},
};

#[derive(Clone, Copy)]
struct Indent {
	base: usize,
	line_up: usize,
}

pub struct FixIndentation {
	column: usize,
	indent: usize,
	pad_arrays: bool,
	pad_objects: bool,
}

impl FixIndentation {
	pub fn run(root: &mut Node, final_fodder: &mut Fodder, indent: usize) {
		let mut fix = Self {
			column: 0,
			indent,
			pad_arrays: false,
			pad_objects: true,
		};
		fix.visit(
			root,
			Indent {
				base: 0,
				line_up: 0,
			},
			false,
		);
		Self::set_indents(final_fodder, 0, 0);
	}

	fn set_indents(fodder: &mut Fodder, all_but_last: usize, last: usize) {
		let count = fodder
			.0
			.iter()
			.filter(|f| f.kind != Kind::Interstitial)
			.count();
		for (i, f) in fodder
			.0
			.iter_mut()
			.filter(|f| f.kind != Kind::Interstitial)
			.enumerate()
		{
			f.indent = if i + 1 < count { all_but_last } else { last };
		}
	}

	fn fill_last(
		&mut self,
		fodder: &mut Fodder,
		mut crowded: bool,
		separate_token: bool,
		all_but_last: usize,
		last: usize,
	) {
		Self::set_indents(fodder, all_but_last, last);
		for f in &fodder.0 {
			match f.kind {
				Kind::Paragraph | Kind::LineEnd => {
					self.column = f.indent;
					crowded = false;
				}
				Kind::Interstitial => {
					if crowded {
						self.column += 1;
					}
					self.column += f.comment[0].len();
					crowded = true;
				}
			}
		}
		if separate_token && crowded {
			self.column += 1;
		}
	}

	fn fill(&mut self, fodder: &mut Fodder, crowded: bool, separate_token: bool, indent: usize) {
		self.fill_last(fodder, crowded, separate_token, indent, indent);
	}

	fn new_indent(&self, first: &Fodder, old: Indent, line_up: usize) -> Indent {
		if first.first_is_newline() {
			let base = old.base + self.indent;
			Indent {
				base,
				line_up: base,
			}
		} else {
			Indent {
				base: old.base,
				line_up,
			}
		}
	}

	fn new_indent_strong(&self, first: &Fodder, old: Indent, line_up: usize) -> Indent {
		if first.first_is_newline() {
			let base = old.base + self.indent;
			Indent {
				base,
				line_up: base,
			}
		} else {
			Indent {
				base: line_up,
				line_up,
			}
		}
	}

	fn align(first: &Fodder, old: Indent, line_up: usize) -> Indent {
		if first.first_is_newline() {
			old
		} else {
			Indent {
				base: old.base,
				line_up,
			}
		}
	}

	fn align_strong(first: &Fodder, old: Indent, line_up: usize) -> Indent {
		if first.first_is_newline() {
			old
		} else {
			Indent {
				base: line_up,
				line_up,
			}
		}
	}

	fn specs(&mut self, spec: &mut ForSpec, indent: Indent) {
		if let Some(outer) = &mut spec.outer {
			self.specs(outer, indent);
		}
		self.fill(&mut spec.for_fodder, true, true, indent.line_up);
		self.column += 3; // for
		self.fill(&mut spec.var_fodder, true, true, indent.line_up);
		self.column += spec.var_name.len();
		self.fill(&mut spec.in_fodder, true, true, indent.line_up);
		self.column += 2; // in
		let new_indent = self.new_indent(spec.expr.open_fodder(), indent, self.column);
		self.visit(&mut spec.expr, new_indent, true);
		for cond in &mut spec.conditions {
			self.fill(&mut cond.if_fodder, true, true, indent.line_up);
			self.column += 2; // if
			// go-jsonnet visits the `for`'s expression again rather than the
			// condition, so a condition keeps the indentation it was written with.
			let new_indent = self.new_indent(spec.expr.open_fodder(), indent, self.column);
			self.visit(&mut spec.expr, new_indent, true);
		}
	}

	fn params(&mut self, params: &mut Params, indent: Indent) {
		self.fill(&mut params.paren_left_fodder, false, false, indent.line_up);
		self.column += 1; // (
		let first_inside = params
			.params
			.first()
			.map_or(&params.paren_right_fodder, |p| &p.name_fodder);
		let new_indent = self.new_indent(first_inside, indent, self.column);
		for (i, param) in params.params.iter_mut().enumerate() {
			if i > 0 {
				self.column += 1; // ,
			}
			self.fill(&mut param.name_fodder, i > 0, true, new_indent.line_up);
			self.column += param.name.len();
			if let Some((eq_fodder, default)) = &mut param.default {
				self.fill(eq_fodder, false, false, new_indent.line_up);
				self.column += 1; // =
				self.visit(default, new_indent, false);
			}
			self.fill(&mut param.comma_fodder, false, false, new_indent.line_up);
		}
		if params.trailing_comma {
			self.column += 1;
		}
		self.fill_last(
			&mut params.paren_right_fodder,
			false,
			false,
			new_indent.line_up,
			indent.line_up,
		);
		self.column += 1; // )
	}

	fn field_remainder(&mut self, field: &mut Field, indent: Indent, new_indent: usize) {
		if let Some(method) = &mut field.method {
			self.params(method, indent);
		}
		self.fill(&mut field.op_fodder, false, false, new_indent);
		if field.super_sugar {
			self.column += 1;
		}
		self.column += field.hide.len();
		let expr_indent = self.new_indent(field.expr2.open_fodder(), indent, self.column);
		self.visit(&mut field.expr2, expr_indent, true);
	}

	fn fields(&mut self, fields: &mut [Field], indent: Indent, crowded: bool) {
		let new_indent = indent.line_up;
		for (i, field) in fields.iter_mut().enumerate() {
			if i > 0 {
				self.column += 1; // ,
			}
			let crowded = i > 0 || crowded;
			match field.kind {
				FieldKind::Local => {
					self.fill(&mut field.fodder1, crowded, true, indent.line_up);
					self.column += 5; // local
					self.fill(&mut field.fodder2, true, true, indent.line_up);
					self.column += field.id.as_ref().map_or(0, String::len);
					if let Some(method) = &mut field.method {
						self.params(method, indent);
					}
					self.fill(&mut field.op_fodder, true, true, indent.line_up);
					self.column += 1; // =
					let body_indent =
						self.new_indent(field.expr2.open_fodder(), indent, self.column);
					self.visit(&mut field.expr2, body_indent, true);
				}
				FieldKind::Id => {
					self.fill(&mut field.fodder1, crowded, true, new_indent);
					self.column += field.id.as_ref().map_or(0, String::len);
					self.field_remainder(field, indent, new_indent);
				}
				FieldKind::Str => {
					self.visit(field.expr1.as_mut().expect("string field"), indent, crowded);
					self.field_remainder(field, indent, new_indent);
				}
				FieldKind::Expr => {
					self.fill(&mut field.fodder1, crowded, true, new_indent);
					self.column += 1; // [
					self.visit(field.expr1.as_mut().expect("computed field"), indent, false);
					self.fill(&mut field.fodder2, false, false, new_indent);
					self.column += 1; // ]
					self.field_remainder(field, indent, new_indent);
				}
				FieldKind::Assert => {
					self.fill(&mut field.fodder1, crowded, true, new_indent);
					self.column += 6; // assert
					let message_indent =
						self.new_indent(field.expr2.open_fodder(), indent, self.column + 1);
					self.visit(&mut field.expr2, indent, true);
					if let Some(expr3) = &mut field.expr3 {
						self.fill(&mut field.op_fodder, true, true, message_indent.line_up);
						self.column += 1; // :
						self.visit(expr3, message_indent, true);
					}
				}
			}
			self.fill(&mut field.comma_fodder, false, false, new_indent);
		}
	}

	/// The first fodder inside an object: that of its first field, or of `}`.
	fn first_field_fodder<'a>(fields: &'a [Field], close_fodder: &'a Fodder) -> &'a Fodder {
		fields.first().map_or(close_fodder, Field::open_fodder)
	}

	fn visit(&mut self, node: &mut Node, indent: Indent, crowded: bool) {
		crate::grow(|| self.visit_node(node, indent, crowded));
	}

	#[allow(clippy::too_many_lines)]
	fn visit_node(&mut self, node: &mut Node, indent: Indent, crowded: bool) {
		let separate_token = node.left_recursive().is_none();
		self.fill(&mut node.fodder, crowded, separate_token, indent.line_up);
		match &mut *node.kind {
			Expr::Apply(apply) => {
				let column = self.column + usize::from(crowded);
				let new_indent = Self::align(apply.target.open_fodder(), indent, column);
				self.visit(&mut apply.target, new_indent, crowded);
				self.fill(&mut apply.fodder_left, false, false, new_indent.line_up);
				self.column += 1; // (
				let first_fodder = apply
					.positional
					.first()
					.map(|a| a.expr.open_fodder())
					.or_else(|| apply.named.first().map(|a| &a.name_fodder))
					.unwrap_or(&apply.fodder_right);
				let strong = apply
					.positional
					.iter()
					.map(|a| a.expr.open_fodder())
					.chain(apply.named.iter().map(|a| &a.name_fodder))
					.skip(1)
					.any(Fodder::has_newlines);
				let arg_indent = if strong {
					self.new_indent_strong(first_fodder, indent, self.column)
				} else {
					self.new_indent(first_fodder, indent, self.column)
				};
				let mut first = true;
				for arg in &mut apply.positional {
					if !first {
						self.column += 1; // ,
					}
					self.visit(&mut arg.expr, arg_indent, !first);
					self.fill(&mut arg.comma_fodder, false, false, arg_indent.line_up);
					first = false;
				}
				for arg in &mut apply.named {
					if !first {
						self.column += 1; // ,
					}
					self.fill(&mut arg.name_fodder, !first, false, arg_indent.line_up);
					self.column += arg.name.len() + 1; // name=
					self.visit(&mut arg.arg, arg_indent, false);
					self.fill(&mut arg.comma_fodder, false, false, arg_indent.line_up);
					first = false;
				}
				if apply.trailing_comma {
					self.column += 1;
				}
				self.fill_last(
					&mut apply.fodder_right,
					false,
					false,
					arg_indent.line_up,
					indent.base,
				);
				self.column += 1; // )
				if let Some(tailstrict) = &mut apply.tailstrict {
					self.fill(tailstrict, true, true, indent.base);
					self.column += 10; // tailstrict
				}
			}
			Expr::ApplyBrace { left, right } => {
				let column = self.column + usize::from(crowded);
				let new_indent = Self::align(left.open_fodder(), indent, column);
				self.visit(left, new_indent, crowded);
				self.visit(right, new_indent, true);
			}
			Expr::Array {
				elements,
				trailing_comma,
				close_fodder,
			} => {
				self.column += 1; // [
				let first_fodder = elements
					.first()
					.map_or(&*close_fodder, |e| e.expr.open_fodder());
				let column = self.column + usize::from(self.pad_arrays);
				let strong = elements
					.iter()
					.skip(1)
					.any(|e| e.expr.open_fodder().has_newlines());
				let new_indent = if strong {
					self.new_indent_strong(first_fodder, indent, column)
				} else {
					self.new_indent(first_fodder, indent, column)
				};
				for (i, element) in elements.iter_mut().enumerate() {
					if i > 0 {
						self.column += 1;
					}
					self.visit(&mut element.expr, new_indent, i > 0 || self.pad_arrays);
					self.fill(&mut element.comma_fodder, false, false, new_indent.line_up);
				}
				if *trailing_comma {
					self.column += 1;
				}
				let has_elements = !elements.is_empty();
				self.fill_last(
					close_fodder,
					has_elements,
					self.pad_arrays,
					new_indent.line_up,
					indent.base,
				);
				self.column += 1; // ]
			}
			Expr::ArrayComp {
				body,
				trailing_comma_fodder,
				trailing_comma,
				spec,
				close_fodder,
			} => {
				self.column += 1; // [
				let column = self.column + usize::from(self.pad_arrays);
				let new_indent = self.new_indent(body.open_fodder(), indent, column);
				self.visit(body, new_indent, self.pad_arrays);
				self.fill(trailing_comma_fodder, false, false, new_indent.line_up);
				if *trailing_comma {
					self.column += 1;
				}
				self.specs(spec, new_indent);
				self.fill_last(
					close_fodder,
					true,
					self.pad_arrays,
					new_indent.line_up,
					indent.base,
				);
				self.column += 1; // ]
			}
			Expr::Assert {
				cond,
				message,
				semicolon_fodder,
				rest,
			} => {
				self.column += 6; // assert
				let new_indent = self.new_indent(cond.open_fodder(), indent, self.column + 1);
				self.visit(cond, new_indent, true);
				if let Some((colon_fodder, message)) = message {
					self.fill(colon_fodder, true, true, new_indent.line_up);
					self.column += 1; // :
					self.visit(message, new_indent, true);
				}
				self.fill(semicolon_fodder, false, false, new_indent.line_up);
				self.column += 1; // ;
				self.visit(rest, indent, true);
			}
			Expr::Binary {
				left,
				op_fodder,
				op,
				right,
			} => {
				let column = self.column + usize::from(crowded);
				let new_indent = if op_fodder.has_newlines() || right.open_fodder().has_newlines() {
					Self::align_strong(left.open_fodder(), indent, column)
				} else {
					Self::align(left.open_fodder(), indent, column)
				};
				self.visit(left, new_indent, crowded);
				self.fill(op_fodder, true, true, new_indent.line_up);
				self.column += op.len();
				self.visit(right, new_indent, true);
			}
			Expr::Conditional {
				cond,
				then_fodder,
				branch_true,
				branch_false,
			} => {
				self.column += 2; // if
				let cond_indent = self.new_indent(cond.open_fodder(), indent, self.column + 1);
				self.visit(cond, cond_indent, true);
				self.fill(then_fodder, true, true, indent.base);
				self.column += 4; // then
				let true_indent =
					self.new_indent(branch_true.open_fodder(), indent, self.column + 1);
				self.visit(branch_true, true_indent, true);
				if let Some((else_fodder, branch_false)) = branch_false {
					self.fill(else_fodder, true, true, indent.base);
					self.column += 4; // else
					let false_indent =
						self.new_indent(branch_false.open_fodder(), indent, self.column + 1);
					self.visit(branch_false, false_indent, true);
				}
			}
			Expr::Error(expr) => {
				self.column += 5; // error
				let new_indent = self.new_indent(expr.open_fodder(), indent, self.column + 1);
				self.visit(expr, new_indent, true);
			}
			Expr::Function { params, body } => {
				self.column += 8; // function
				self.params(params, indent);
				let new_indent = self.new_indent(body.open_fodder(), indent, self.column + 1);
				self.visit(body, new_indent, true);
			}
			Expr::Import { keyword, file } => {
				self.column += keyword.len();
				let new_indent = self.new_indent(file.open_fodder(), indent, self.column + 1);
				self.visit(file, new_indent, true);
			}
			Expr::InSuper {
				index,
				in_fodder,
				super_fodder,
			} => {
				self.visit(index, indent, crowded);
				self.fill(in_fodder, true, true, indent.line_up);
				self.column += 2; // in
				self.fill(super_fodder, true, true, indent.line_up);
				self.column += 5; // super
			}
			Expr::Index {
				target,
				left_bracket_fodder,
				index,
				right_bracket_fodder,
			} => {
				self.visit(target, indent, crowded);
				self.fill(left_bracket_fodder, false, false, indent.line_up);
				self.column += 1; // . or [
				match index {
					IndexBy::Id(id) => {
						let new_indent = self.new_indent(right_bracket_fodder, indent, self.column);
						self.fill(right_bracket_fodder, false, false, new_indent.line_up);
						self.column += id.len();
					}
					IndexBy::Expr(index) => {
						let new_indent = self.new_indent(index.open_fodder(), indent, self.column);
						self.visit(index, new_indent, false);
						self.fill_last(
							right_bracket_fodder,
							false,
							false,
							new_indent.line_up,
							indent.base,
						);
						self.column += 1; // ]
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
				..
			} => {
				self.visit(target, indent, crowded);
				self.fill(left_bracket_fodder, false, false, indent.line_up);
				self.column += 1; // [
				let mut new_indent = indent;
				if let Some(begin) = begin {
					new_indent = self.new_indent(begin.open_fodder(), indent, self.column);
					self.visit(begin, new_indent, false);
				}
				if let Some(end) = end {
					new_indent = self.new_indent(end_colon_fodder, indent, self.column);
					self.fill(end_colon_fodder, false, false, new_indent.line_up);
					self.column += 1; // :
					self.visit(end, new_indent, false);
				}
				if let Some(step) = step {
					if end.is_none() {
						new_indent = self.new_indent(end_colon_fodder, indent, self.column);
						self.fill(end_colon_fodder, false, false, new_indent.line_up);
						self.column += 1; // :
					}
					self.fill(step_colon_fodder, false, false, new_indent.line_up);
					self.column += 1; // :
					self.visit(step, new_indent, false);
				}
				if begin.is_none() && end.is_none() && step.is_none() {
					new_indent = self.new_indent(end_colon_fodder, indent, self.column);
					self.fill(end_colon_fodder, false, false, new_indent.line_up);
					self.column += 1; // :
				}
				self.column += 1; // ]
			}
			Expr::Local { binds, body } => {
				self.column += 5; // local
				let new_indent = self.new_indent(&binds[0].var_fodder, indent, self.column + 1);
				for (i, bind) in binds.iter_mut().enumerate() {
					if i > 0 {
						self.column += 1; // ,
					}
					self.fill(&mut bind.var_fodder, true, true, new_indent.line_up);
					self.column += bind.variable.len();
					if let Some(fun) = &mut bind.fun {
						self.params(fun, new_indent);
					}
					self.fill(&mut bind.eq_fodder, true, true, new_indent.line_up);
					self.column += 1; // =
					let body_indent =
						self.new_indent(bind.body.open_fodder(), new_indent, self.column + 1);
					self.visit(&mut bind.body, body_indent, true);
					self.fill_last(
						&mut bind.close_fodder,
						false,
						false,
						body_indent.line_up,
						indent.base,
					);
				}
				self.column += 1; // ;
				self.visit(body, indent, true);
			}
			Expr::Keyword(k) => self.column += k.len(),
			Expr::Number(n) => self.column += n.len(),
			Expr::String(lit) => match lit.kind {
				StringKind::Single | StringKind::Double => self.column += 2 + lit.value.len(),
				StringKind::Block => {
					lit.block_indent = " ".repeat(indent.base + self.indent);
					lit.block_term_indent = " ".repeat(indent.base);
					self.column = indent.base + 3; // |||
				}
				StringKind::VerbatimSingle | StringKind::VerbatimDouble => {
					let quote = if lit.kind == StringKind::VerbatimSingle {
						'\''
					} else {
						'"'
					};
					self.column += 3 + lit
						.value
						.chars()
						.map(|c| if c == quote { 2 } else { 1 })
						.sum::<usize>();
				}
			},
			Expr::Object {
				fields,
				trailing_comma,
				close_fodder,
			} => {
				self.column += 1; // {
				let first_fodder = Self::first_field_fodder(fields, close_fodder);
				let column = self.column + usize::from(self.pad_objects);
				let new_indent = self.new_indent(first_fodder, indent, column);
				self.fields(fields, new_indent, self.pad_objects);
				if *trailing_comma {
					self.column += 1;
				}
				let has_fields = !fields.is_empty();
				self.fill_last(
					close_fodder,
					has_fields,
					self.pad_objects,
					new_indent.line_up,
					indent.base,
				);
				self.column += 1; // }
			}
			Expr::ObjectComp {
				fields,
				trailing_comma,
				spec,
				close_fodder,
			} => {
				self.column += 1; // {
				let first_fodder = Self::first_field_fodder(fields, close_fodder);
				let column = self.column + usize::from(self.pad_objects);
				let new_indent = self.new_indent(first_fodder, indent, column);
				self.fields(fields, new_indent, self.pad_objects);
				if *trailing_comma {
					self.column += 1;
				}
				self.specs(spec, new_indent);
				self.fill_last(
					close_fodder,
					true,
					self.pad_objects,
					new_indent.line_up,
					indent.base,
				);
				self.column += 1; // }
			}
			Expr::Parens {
				inner,
				close_fodder,
			} => {
				self.column += 1; // (
				let new_indent = self.new_indent_strong(inner.open_fodder(), indent, self.column);
				self.visit(inner, new_indent, false);
				self.fill_last(close_fodder, false, false, new_indent.line_up, indent.base);
				self.column += 1; // )
			}
			Expr::SuperIndex {
				dot_fodder,
				index,
				id_fodder,
			} => {
				self.column += 5; // super
				self.fill(dot_fodder, false, false, indent.line_up);
				self.column += 1; // . or [
				match index {
					IndexBy::Id(id) => {
						let new_indent = self.new_indent(id_fodder, indent, self.column);
						self.fill(id_fodder, false, false, new_indent.line_up);
						self.column += id.len();
					}
					IndexBy::Expr(index) => {
						let new_indent = self.new_indent(index.open_fodder(), indent, self.column);
						self.visit(index, new_indent, false);
						self.fill_last(id_fodder, false, false, new_indent.line_up, indent.base);
						self.column += 1; // ]
					}
				}
			}
			Expr::Unary { op, expr } => {
				self.column += op.len();
				let new_indent = self.new_indent(expr.open_fodder(), indent, self.column);
				let left_is_dollar = matches!(&*expr.leftmost().kind, Expr::Keyword("$"));
				self.visit(expr, new_indent, left_is_dollar);
			}
			Expr::Var(id) => self.column += id.len(),
		}
	}
}

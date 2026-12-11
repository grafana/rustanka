//! go-jsonnet's formatter passes, minus `FixIndentation`, which has a
//! traversal of its own.
//!
//! [`Pass`] reproduces `internal/pass.Base`: the same slots are visited in the
//! same order, including the ones it skips (an `.id`'s fodder, the fodder of
//! `in super`), because two passes act on every fodder element they reach.

use std::mem;

use crate::{
	ast::*,
	fodder::{Element, Fodder, Kind},
	strings,
};

pub trait Pass {
	fn fodder_element(&mut self, _element: &mut Element) {}
	/// Runs on each node before its children are visited.
	fn node(&mut self, _node: &mut Node) {}
	fn params(&mut self, _params: &mut Params) {}
	fn args(&mut self, _apply: &mut Apply) {}
	fn field(&mut self, _field: &mut Field) {}

	fn file(&mut self, root: &mut Node, final_fodder: &mut Fodder) {
		self.visit(root);
		self.fodder(final_fodder);
	}

	fn fodder(&mut self, fodder: &mut Fodder) {
		for element in &mut fodder.0 {
			self.fodder_element(element);
		}
	}

	fn visit(&mut self, node: &mut Node) {
		crate::grow(|| self.visit_node(node));
	}

	fn visit_node(&mut self, node: &mut Node) {
		self.node(node);
		self.fodder(&mut node.fodder);
		match &mut *node.kind {
			Expr::Apply(apply) => {
				self.visit(&mut apply.target);
				self.args(apply);
				self.fodder(&mut apply.fodder_left);
				for arg in &mut apply.positional {
					self.visit(&mut arg.expr);
					self.fodder(&mut arg.comma_fodder);
				}
				for arg in &mut apply.named {
					self.fodder(&mut arg.name_fodder);
					self.fodder(&mut arg.eq_fodder);
					self.visit(&mut arg.arg);
					self.fodder(&mut arg.comma_fodder);
				}
				self.fodder(&mut apply.fodder_right);
				if let Some(tailstrict) = &mut apply.tailstrict {
					self.fodder(tailstrict);
				}
			}
			Expr::ApplyBrace { left, right } => {
				self.visit(left);
				self.visit(right);
			}
			Expr::Array {
				elements,
				close_fodder,
				..
			} => {
				for element in elements {
					self.visit(&mut element.expr);
					self.fodder(&mut element.comma_fodder);
				}
				self.fodder(close_fodder);
			}
			Expr::ArrayComp {
				body,
				trailing_comma_fodder,
				spec,
				close_fodder,
				..
			} => {
				self.visit(body);
				self.fodder(trailing_comma_fodder);
				self.spec(spec);
				self.fodder(close_fodder);
			}
			Expr::Assert {
				cond,
				message,
				semicolon_fodder,
				rest,
			} => {
				self.visit(cond);
				if let Some((colon_fodder, message)) = message {
					self.fodder(colon_fodder);
					self.visit(message);
				}
				self.fodder(semicolon_fodder);
				self.visit(rest);
			}
			Expr::Binary {
				left,
				op_fodder,
				right,
				..
			} => {
				self.visit(left);
				self.fodder(op_fodder);
				self.visit(right);
			}
			Expr::Conditional {
				cond,
				then_fodder,
				branch_true,
				branch_false,
			} => {
				self.visit(cond);
				self.fodder(then_fodder);
				self.visit(branch_true);
				if let Some((else_fodder, branch_false)) = branch_false {
					self.fodder(else_fodder);
					self.visit(branch_false);
				}
			}
			Expr::Error(expr) | Expr::Unary { expr, .. } | Expr::InSuper { index: expr, .. } => {
				self.visit(expr);
			}
			Expr::Function { params, body } => {
				self.visit_params(params);
				self.visit(body);
			}
			Expr::Import { file, .. } => self.visit(file),
			Expr::Index {
				target,
				left_bracket_fodder,
				index,
				right_bracket_fodder,
			} => {
				self.visit(target);
				self.fodder(left_bracket_fodder);
				if let IndexBy::Expr(index) = index {
					self.visit(index);
					self.fodder(right_bracket_fodder);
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
				self.visit(target);
				self.fodder(left_bracket_fodder);
				if let Some(begin) = begin {
					self.visit(begin);
				}
				self.fodder(end_colon_fodder);
				if let Some(end) = end {
					self.visit(end);
				}
				self.fodder(step_colon_fodder);
				if let Some(step) = step {
					self.visit(step);
				}
				self.fodder(right_bracket_fodder);
			}
			Expr::Local { binds, body } => {
				for bind in binds {
					self.fodder(&mut bind.var_fodder);
					if let Some(fun) = &mut bind.fun {
						self.visit_params(fun);
					}
					self.fodder(&mut bind.eq_fodder);
					self.visit(&mut bind.body);
					self.fodder(&mut bind.close_fodder);
				}
				self.visit(body);
			}
			Expr::Object {
				fields,
				close_fodder,
				..
			} => {
				for field in fields {
					self.visit_field(field);
				}
				self.fodder(close_fodder);
			}
			Expr::ObjectComp {
				fields,
				spec,
				close_fodder,
				..
			} => {
				for field in fields {
					self.visit_field(field);
				}
				self.spec(spec);
				self.fodder(close_fodder);
			}
			Expr::Parens {
				inner,
				close_fodder,
			} => {
				self.visit(inner);
				self.fodder(close_fodder);
			}
			Expr::SuperIndex {
				dot_fodder,
				index,
				id_fodder,
			} => {
				self.fodder(dot_fodder);
				if let IndexBy::Expr(index) = index {
					self.visit(index);
				}
				self.fodder(id_fodder);
			}
			Expr::Keyword(_) | Expr::Number(_) | Expr::String(_) | Expr::Var(_) => {}
		}
	}

	fn spec(&mut self, spec: &mut ForSpec) {
		if let Some(outer) = &mut spec.outer {
			self.spec(outer);
		}
		self.fodder(&mut spec.for_fodder);
		self.fodder(&mut spec.var_fodder);
		self.fodder(&mut spec.in_fodder);
		self.visit(&mut spec.expr);
		for cond in &mut spec.conditions {
			self.fodder(&mut cond.if_fodder);
			self.visit(&mut cond.expr);
		}
	}

	fn visit_params(&mut self, params: &mut Params) {
		self.params(params);
		self.fodder(&mut params.paren_left_fodder);
		for param in &mut params.params {
			self.fodder(&mut param.name_fodder);
			if let Some((eq_fodder, default)) = &mut param.default {
				self.fodder(eq_fodder);
				self.visit(default);
			}
			self.fodder(&mut param.comma_fodder);
		}
		self.fodder(&mut params.paren_right_fodder);
	}

	fn visit_field(&mut self, field: &mut Field) {
		self.field(field);
		match field.kind {
			FieldKind::Local => {
				self.fodder(&mut field.fodder1);
				self.fodder(&mut field.fodder2);
			}
			FieldKind::Id => self.fodder(&mut field.fodder1),
			FieldKind::Str => self.visit(field.expr1.as_mut().expect("string field")),
			FieldKind::Expr => {
				self.fodder(&mut field.fodder1);
				self.visit(field.expr1.as_mut().expect("computed field"));
				self.fodder(&mut field.fodder2);
			}
			FieldKind::Assert => {
				self.fodder(&mut field.fodder1);
				self.visit(&mut field.expr2);
				if let Some(expr3) = &mut field.expr3 {
					self.fodder(&mut field.op_fodder);
					self.visit(expr3);
				}
				self.fodder(&mut field.comma_fodder);
				return;
			}
		}
		if let Some(method) = &mut field.method {
			self.visit_params(method);
		}
		self.fodder(&mut field.op_fodder);
		self.visit(&mut field.expr2);
		self.fodder(&mut field.comma_fodder);
	}
}

pub struct EnforceMaxBlankLines(pub usize);

impl Pass for EnforceMaxBlankLines {
	fn fodder_element(&mut self, element: &mut Element) {
		if element.kind != Kind::Interstitial {
			element.blanks = element.blanks.min(self.0);
		}
	}
}

/// Expands a structure across lines if it is already partly across lines.
pub struct FixNewlines;

impl Pass for FixNewlines {
	fn node(&mut self, node: &mut Node) {
		match &mut *node.kind {
			Expr::Array {
				elements,
				close_fodder,
				..
			} => {
				if elements
					.iter()
					.any(|e| e.expr.open_fodder().count_newlines() > 0)
					|| close_fodder.count_newlines() > 0
				{
					for element in elements {
						element.expr.open_fodder_mut().ensure_clean_newline();
					}
					close_fodder.ensure_clean_newline();
				}
			}
			Expr::Object {
				fields,
				close_fodder,
				..
			} => expand_fields(fields, None, close_fodder),
			Expr::ObjectComp {
				fields,
				spec,
				close_fodder,
				..
			} => expand_fields(fields, Some(spec), close_fodder),
			Expr::Local { binds, .. } => {
				if binds.iter().any(|b| b.var_fodder.count_newlines() > 0) {
					for bind in binds.iter_mut().skip(1) {
						bind.var_fodder.ensure_clean_newline();
					}
				}
			}
			Expr::ArrayComp {
				body,
				spec,
				close_fodder,
				..
			} => {
				if body.open_fodder().count_newlines() > 0
					|| spec.should_expand()
					|| close_fodder.count_newlines() > 0
				{
					body.open_fodder_mut().ensure_clean_newline();
					spec.expand();
					close_fodder.ensure_clean_newline();
				}
			}
			Expr::Parens {
				inner,
				close_fodder,
			} => {
				if inner.open_fodder().count_newlines() > 0 || close_fodder.count_newlines() > 0 {
					inner.open_fodder_mut().ensure_clean_newline();
					close_fodder.ensure_clean_newline();
				}
			}
			_ => {}
		}
	}

	fn params(&mut self, params: &mut Params) {
		let mut near_parens = params.paren_right_fodder.count_newlines() > 0;
		let mut between = false;
		for (i, param) in params.params.iter().enumerate() {
			if param.name_fodder.count_newlines() > 0 {
				if i == 0 {
					near_parens = true;
				} else {
					between = true;
				}
			}
		}
		for (i, param) in params.params.iter_mut().enumerate() {
			if (i == 0 && near_parens) || (i > 0 && between) {
				param.name_fodder.ensure_clean_newline();
			}
		}
		if near_parens {
			params.paren_right_fodder.ensure_clean_newline();
		}
	}

	fn args(&mut self, apply: &mut Apply) {
		let mut near_parens = apply.fodder_right.count_newlines() > 0;
		let mut between = false;
		let fodders = apply
			.positional
			.iter()
			.map(|a| a.expr.open_fodder())
			.chain(apply.named.iter().map(|a| &a.name_fodder));
		for (i, fodder) in fodders.enumerate() {
			if fodder.count_newlines() > 0 {
				if i == 0 {
					near_parens = true;
				} else {
					between = true;
				}
			}
		}
		let fodders = apply
			.positional
			.iter_mut()
			.map(|a| a.expr.open_fodder_mut())
			.chain(apply.named.iter_mut().map(|a| &mut a.name_fodder));
		for (i, fodder) in fodders.enumerate() {
			if (i == 0 && near_parens) || (i > 0 && between) {
				fodder.ensure_clean_newline();
			}
		}
		if near_parens {
			apply.fodder_right.ensure_clean_newline();
		}
	}
}

fn expand_fields(fields: &mut [Field], spec: Option<&mut ForSpec>, close_fodder: &mut Fodder) {
	let expand = fields.iter().any(|f| f.open_fodder().count_newlines() > 0)
		|| spec.as_ref().is_some_and(|s| s.should_expand())
		|| close_fodder.count_newlines() > 0;
	if expand {
		for field in fields {
			field.open_fodder_mut().ensure_clean_newline();
		}
		if let Some(spec) = spec {
			spec.expand();
		}
		close_fodder.ensure_clean_newline();
	}
}

impl ForSpec {
	/// `shouldExpandSpec`.
	fn should_expand(&self) -> bool {
		self.outer.as_ref().is_some_and(|o| o.should_expand())
			|| self.for_fodder.count_newlines() > 0
			|| self
				.conditions
				.iter()
				.any(|c| c.if_fodder.count_newlines() > 0)
	}

	/// `ensureSpecExpanded`.
	fn expand(&mut self) {
		if let Some(outer) = &mut self.outer {
			outer.expand();
		}
		self.for_fodder.ensure_clean_newline();
		for cond in &mut self.conditions {
			cond.if_fodder.ensure_clean_newline();
		}
	}
}

/// Adds a trailing comma to anything split across lines, and removes it from
/// anything that is not.
pub struct FixTrailingCommas;

impl FixTrailingCommas {
	fn fix(last_comma: &mut Fodder, trailing_comma: &mut bool, close: &mut Fodder) {
		let need_comma = close.has_newlines() || last_comma.has_newlines();
		if *trailing_comma {
			if !need_comma {
				*trailing_comma = false;
				close.move_front(last_comma);
			} else if last_comma.has_newlines() {
				close.move_front(last_comma);
			}
		} else if need_comma {
			*trailing_comma = true;
		}
	}

	fn remove(last_comma: &mut Fodder, trailing_comma: &mut bool, close: &mut Fodder) {
		if *trailing_comma {
			*trailing_comma = false;
			close.move_front(last_comma);
		}
	}
}

impl Pass for FixTrailingCommas {
	fn node(&mut self, node: &mut Node) {
		match &mut *node.kind {
			Expr::Array {
				elements,
				trailing_comma,
				close_fodder,
			} => {
				if let Some(last) = elements.last_mut() {
					Self::fix(&mut last.comma_fodder, trailing_comma, close_fodder);
				}
			}
			Expr::Object {
				fields,
				trailing_comma,
				close_fodder,
			} => {
				if let Some(last) = fields.last_mut() {
					Self::fix(&mut last.comma_fodder, trailing_comma, close_fodder);
				}
			}
			Expr::ArrayComp {
				trailing_comma_fodder,
				trailing_comma,
				spec,
				..
			} => Self::remove(trailing_comma_fodder, trailing_comma, &mut spec.for_fodder),
			Expr::ObjectComp {
				fields,
				trailing_comma,
				spec,
				..
			} => {
				if let Some(last) = fields.last_mut() {
					Self::remove(&mut last.comma_fodder, trailing_comma, &mut spec.for_fodder);
				}
			}
			_ => {}
		}
	}
}

/// Replaces `((e))` with `(e)`, one level at a time.
pub struct FixParens;

impl Pass for FixParens {
	fn node(&mut self, node: &mut Node) {
		let Expr::Parens {
			inner,
			close_fodder,
		} = &mut *node.kind
		else {
			return;
		};
		if !matches!(&*inner.kind, Expr::Parens { .. }) {
			return;
		}
		let mut inner_parens = inner.take();
		let Expr::Parens {
			inner: inner_inner,
			close_fodder: mut inner_close,
		} = inner_parens.take_kind()
		else {
			unreachable!("checked above");
		};
		*inner = inner_inner;
		node.fodder.move_front(&mut inner_parens.fodder);
		close_fodder.move_front(&mut inner_close);
	}
}

/// Replaces `a + { … }` with `a { … }` where `a` is a variable or an index.
pub struct RemovePlusObject;

impl Pass for RemovePlusObject {
	fn node(&mut self, node: &mut Node) {
		let Expr::Binary {
			left, op, right, ..
		} = &*node.kind
		else {
			return;
		};
		if op != "+"
			|| !matches!(&*left.kind, Expr::Var(_) | Expr::Index { .. })
			|| !matches!(&*right.kind, Expr::Object { .. })
		{
			return;
		}
		let Expr::Binary {
			left,
			mut op_fodder,
			mut right,
			..
		} = node.take_kind()
		else {
			unreachable!("checked above");
		};
		right.fodder.move_front(&mut op_fodder);
		*node = Node::new(Fodder::default(), Expr::ApplyBrace { left, right });
	}
}

/// Turns `a[1::]` into `a[1:]`, keeping whatever was attached to the colon.
pub struct NoRedundantSliceColon;

impl Pass for NoRedundantSliceColon {
	fn node(&mut self, node: &mut Node) {
		if let Expr::Slice {
			step: None,
			step_colon_fodder,
			right_bracket_fodder,
			..
		} = &mut *node.kind
		{
			right_bracket_fodder.move_front(step_colon_fodder);
		}
	}
}

/// Unquotes field names and turns `a['b']` into `a.b` wherever possible.
pub struct PrettyFieldNames;

impl Pass for PrettyFieldNames {
	fn node(&mut self, node: &mut Node) {
		let Expr::Index {
			index,
			right_bracket_fodder,
			..
		} = &mut *node.kind
		else {
			return;
		};
		let IndexBy::Expr(lit) = index else {
			return;
		};
		let Expr::String(s) = &*lit.kind else {
			return;
		};
		if strings::is_valid_identifier(&s.value) {
			let id = s.value.clone();
			*right_bracket_fodder = mem::take(&mut lit.fodder);
			*index = IndexBy::Id(id);
		}
	}

	fn field(&mut self, field: &mut Field) {
		if field.kind == FieldKind::Expr {
			let lit = field.expr1.as_mut().expect("computed field");
			if matches!(&*lit.kind, Expr::String(_)) {
				field.kind = FieldKind::Str;
				lit.fodder.move_front(&mut field.fodder1);
				match &mut field.method {
					Some(method) => method.paren_left_fodder.move_front(&mut field.fodder2),
					None => field.op_fodder.move_front(&mut field.fodder2),
				}
			}
		}
		if field.kind == FieldKind::Str {
			let lit = field.expr1.as_mut().expect("string field");
			let Expr::String(s) = &*lit.kind else {
				return;
			};
			if strings::is_valid_identifier(&s.value) {
				field.kind = FieldKind::Id;
				field.id = Some(s.value.clone());
				field.fodder1 = mem::take(&mut lit.fodder);
				field.expr1 = None;
			}
		}
	}
}

/// Prefers single quotes, unless that would mean more escaping.
pub struct EnforceStringStyle;

impl Pass for EnforceStringStyle {
	fn node(&mut self, node: &mut Node) {
		let Expr::String(lit) = &mut *node.kind else {
			return;
		};
		if !matches!(lit.kind, StringKind::Single | StringKind::Double) {
			return;
		}
		let canonical =
			strings::unescape(&lit.value).expect("strings are validated while converting");
		let singles = canonical.contains('\'');
		let doubles = canonical.contains('"');
		if singles && doubles {
			return;
		}
		let use_single = !singles;
		lit.value = strings::escape(&canonical, use_single);
		lit.kind = if use_single {
			StringKind::Single
		} else {
			StringKind::Double
		};
	}
}

/// Rewrites `#` comments as `//`, except a `#!` at the very start of the file.
#[derive(Default)]
pub struct EnforceCommentStyle {
	seen_first_fodder: bool,
}

impl Pass for EnforceCommentStyle {
	fn fodder_element(&mut self, element: &mut Element) {
		if element.kind == Kind::Interstitial {
			return;
		}
		if let [comment] = element.comment.as_mut_slice()
			&& let Some(rest) = comment.strip_prefix('#')
		{
			if !self.seen_first_fodder && rest.starts_with('!') {
				return;
			}
			*comment = format!("//{rest}");
		}
		self.seen_first_fodder = true;
	}
}

/// `SortImports`: sorts the groups of `local x = import '…';` at the top of the
/// file. Groups are separated by blank lines and by comments on lines of their
/// own.
pub fn sort_imports(root: &mut Node) {
	if is_import_local(root) {
		let open = root.open_fodder().clone();
		let local = root.take();
		*root = ImportGroup::top_level(local, open);
	}
}

fn is_import_local(node: &Node) -> bool {
	let Expr::Local { binds, .. } = &*node.kind else {
		return false;
	};
	binds.iter().all(|b| {
		b.fun.is_none()
			&& matches!(
				&*b.body.kind,
				Expr::Import {
					keyword: "import",
					..
				}
			)
	})
}

struct ImportElem {
	adjacent_fodder: Fodder,
	key: String,
	bind: Bind,
}

#[derive(Default)]
struct ImportGroup(Vec<ImportElem>);

impl ImportGroup {
	/// `topLevelImport`.
	fn top_level(mut local: Node, mut group_open_fodder: Fodder) -> Node {
		let mut groups = Vec::new();
		let mut group = Self::default();
		let mut body = loop {
			let Expr::Local { binds, mut body } = local.take_kind() else {
				unreachable!("only called on import locals");
			};
			let (mut adjacent, mut before_next) = split_fodder(body.open_fodder());
			adjacent.ensure_clean_newline();
			group.extract(binds, adjacent);
			if !group_ends_after(&body) {
				local = body;
				continue;
			}

			// go-jsonnet's `sort.Slice` is an insertion sort, and so stable, for
			// groups of up to 12 imports.
			let names: std::collections::HashSet<_> =
				group.0.iter().map(|e| &e.bind.variable).collect();
			if names.len() == group.0.len() {
				group.0.sort_by(|a, b| a.key.cmp(&b.key));
			}
			before_next.ensure_clean_newline();
			let after_group = group
				.0
				.last()
				.expect("a group is never empty")
				.adjacent_fodder
				.clone();
			let next_open_fodder = after_group.concat(before_next);
			groups.push((mem::take(&mut group), group_open_fodder));
			if !is_import_local(&body) {
				*body.open_fodder_mut() = next_open_fodder;
				break body;
			}
			local = body;
			group_open_fodder = next_open_fodder;
		};
		for (group, open) in groups.into_iter().rev() {
			body = group.build(body, open);
		}
		body
	}

	/// `extractImportElems`.
	fn extract(&mut self, binds: Vec<Bind>, after: Fodder) {
		let mut before = binds[0].var_fodder.clone();
		let mut binds = binds.into_iter().peekable();
		let mut after = Some(after);
		while let Some(mut bind) = binds.next() {
			let (mut adjacent, before_next) = match binds.peek() {
				Some(next) => split_fodder(&next.var_fodder),
				None => (after.take().expect("only the last bind"), Fodder::default()),
			};
			adjacent.ensure_clean_newline();
			bind.var_fodder = mem::replace(&mut before, before_next);
			let Expr::Import { file, .. } = &*bind.body.kind else {
				unreachable!("checked by is_import_local");
			};
			let Expr::String(s) = &*file.kind else {
				unreachable!("imports are of string literals");
			};
			self.0.push(ImportElem {
				adjacent_fodder: adjacent,
				key: s.value.clone(),
				bind,
			});
		}
	}

	/// `buildGroupAST`.
	fn build(self, mut body: Node, group_open_fodder: Fodder) -> Node {
		let mut fodders: Vec<Fodder> = std::iter::once(group_open_fodder)
			.chain(self.0.iter().map(|e| e.adjacent_fodder.clone()))
			.collect();
		fodders.pop();
		for (elem, fodder) in self.0.into_iter().zip(fodders).rev() {
			body = Node::new(
				fodder,
				Expr::Local {
					binds: vec![elem.bind],
					body,
				},
			);
		}
		body
	}
}

/// `groupEndsAfter`: whether the next statement starts a new group.
fn group_ends_after(body: &Node) -> bool {
	if !is_import_local(body) {
		return true;
	}
	let mut newline_reached = false;
	for element in &body.open_fodder().0 {
		if newline_reached || element.blanks > 0 {
			return true;
		}
		if element.kind != Kind::Interstitial {
			newline_reached = true;
		}
	}
	false
}

/// `splitFodder`: splits after the first line ending, which belongs to the
/// token before; blank lines and whatever follows belong to the token after.
fn split_fodder(fodder: &Fodder) -> (Fodder, Fodder) {
	let mut after_prev = Fodder::default();
	let mut before_next = Fodder::default();
	let mut in_second_part = false;
	for element in &fodder.0 {
		if in_second_part {
			before_next.push(element.clone());
			continue;
		}
		after_prev.0.push(element.clone());
		if element.kind != Kind::Interstitial {
			in_second_part = true;
			if element.blanks > 0 {
				after_prev.0.last_mut().expect("just pushed").blanks = 0;
				before_next.0.push(Element::new(
					Kind::LineEnd,
					element.blanks,
					element.indent,
					Vec::new(),
				));
			}
		}
	}
	(after_prev, before_next)
}

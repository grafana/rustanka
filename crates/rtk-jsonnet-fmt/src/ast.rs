//! The shape of go-jsonnet's raw (unsugared) AST, as its formatter sees it.
//!
//! Field names follow `ast/ast.go`, so the passes can be read side by side with
//! their Go originals.

use std::mem;

use crate::fodder::Fodder;

/// Freeing a tree recurses as deeply as building it did.
impl Drop for Node {
	fn drop(&mut self) {
		if stacker::remaining_stack().is_some_and(|left| left < crate::RED_ZONE) {
			let kind = mem::replace(&mut self.kind, Box::new(Expr::Keyword("null")));
			crate::grow(move || drop(kind));
		}
	}
}

#[derive(Debug)]
pub struct Node {
	/// The fodder before the node's first token. Always empty for left-recursive
	/// nodes, whose first token belongs to their leftmost child.
	pub fodder: Fodder,
	pub kind: Box<Expr>,
}

impl Node {
	pub fn new(fodder: Fodder, kind: Expr) -> Self {
		Self {
			fodder,
			kind: Box::new(kind),
		}
	}

	/// Takes the node out, leaving a placeholder behind.
	pub fn take(&mut self) -> Self {
		mem::replace(self, Self::new(Fodder::default(), Expr::Keyword("null")))
	}

	/// Takes the node's expression, leaving a placeholder behind.
	pub fn take_kind(&mut self) -> Expr {
		*mem::replace(&mut self.kind, Box::new(Expr::Keyword("null")))
	}

	/// `leftRecursive`.
	pub fn left_recursive(&self) -> Option<&Self> {
		match &*self.kind {
			Expr::Apply(a) => Some(&a.target),
			Expr::ApplyBrace { left, .. } | Expr::Binary { left, .. } => Some(left),
			Expr::Index { target, .. } | Expr::Slice { target, .. } => Some(target),
			Expr::InSuper { index, .. } => Some(index),
			_ => None,
		}
	}

	fn left_recursive_mut(&mut self) -> Option<&mut Self> {
		match &mut *self.kind {
			Expr::Apply(a) => Some(&mut a.target),
			Expr::ApplyBrace { left, .. } | Expr::Binary { left, .. } => Some(left),
			Expr::Index { target, .. } | Expr::Slice { target, .. } => Some(target),
			Expr::InSuper { index, .. } => Some(index),
			_ => None,
		}
	}

	/// `leftRecursiveDeep`.
	pub fn leftmost(&self) -> &Self {
		let mut node = self;
		while let Some(left) = node.left_recursive() {
			node = left;
		}
		node
	}

	/// `openFodder`: the fodder before the first token of the whole expression.
	pub fn open_fodder(&self) -> &Fodder {
		&self.leftmost().fodder
	}

	pub fn open_fodder_mut(&mut self) -> &mut Fodder {
		let mut node = self;
		while node.left_recursive().is_some() {
			node = node.left_recursive_mut().expect("checked above");
		}
		&mut node.fodder
	}
}

#[derive(Debug)]
pub enum Expr {
	Apply(Apply),
	ApplyBrace {
		left: Node,
		right: Node,
	},
	Array {
		elements: Vec<CommaSeparated>,
		trailing_comma: bool,
		close_fodder: Fodder,
	},
	ArrayComp {
		body: Node,
		trailing_comma_fodder: Fodder,
		trailing_comma: bool,
		spec: ForSpec,
		close_fodder: Fodder,
	},
	Assert {
		cond: Node,
		message: Option<(Fodder, Node)>,
		semicolon_fodder: Fodder,
		rest: Node,
	},
	Binary {
		left: Node,
		op_fodder: Fodder,
		op: String,
		right: Node,
	},
	Conditional {
		cond: Node,
		then_fodder: Fodder,
		branch_true: Node,
		branch_false: Option<(Fodder, Node)>,
	},
	Error(Node),
	Function {
		params: Params,
		body: Node,
	},
	/// `import`, `importstr` or `importbin`; `file` is always a string literal.
	Import {
		keyword: &'static str,
		file: Node,
	},
	/// `target.id` or `target[index]`.
	Index {
		target: Node,
		left_bracket_fodder: Fodder,
		index: IndexBy,
		right_bracket_fodder: Fodder,
	},
	Slice {
		target: Node,
		left_bracket_fodder: Fodder,
		begin: Option<Node>,
		end_colon_fodder: Fodder,
		end: Option<Node>,
		step_colon_fodder: Fodder,
		step: Option<Node>,
		right_bracket_fodder: Fodder,
	},
	InSuper {
		index: Node,
		in_fodder: Fodder,
		super_fodder: Fodder,
	},
	Local {
		binds: Vec<Bind>,
		body: Node,
	},
	/// `true`, `false`, `null`, `self` and `$`.
	Keyword(&'static str),
	Number(String),
	String(StringLit),
	Object {
		fields: Vec<Field>,
		trailing_comma: bool,
		close_fodder: Fodder,
	},
	ObjectComp {
		fields: Vec<Field>,
		trailing_comma: bool,
		spec: ForSpec,
		close_fodder: Fodder,
	},
	Parens {
		inner: Node,
		close_fodder: Fodder,
	},
	SuperIndex {
		dot_fodder: Fodder,
		index: IndexBy,
		id_fodder: Fodder,
	},
	Unary {
		op: String,
		expr: Node,
	},
	Var(String),
}

#[derive(Debug)]
pub enum IndexBy {
	Id(String),
	Expr(Node),
}

#[derive(Debug)]
pub struct Apply {
	pub target: Node,
	pub fodder_left: Fodder,
	pub positional: Vec<CommaSeparated>,
	pub named: Vec<NamedArg>,
	pub trailing_comma: bool,
	pub fodder_right: Fodder,
	pub tailstrict: Option<Fodder>,
}

#[derive(Debug)]
pub struct CommaSeparated {
	pub expr: Node,
	pub comma_fodder: Fodder,
}

#[derive(Debug)]
pub struct NamedArg {
	pub name_fodder: Fodder,
	pub name: String,
	pub eq_fodder: Fodder,
	pub arg: Node,
	pub comma_fodder: Fodder,
}

#[derive(Debug)]
pub struct Params {
	pub paren_left_fodder: Fodder,
	pub params: Vec<Param>,
	pub trailing_comma: bool,
	pub paren_right_fodder: Fodder,
}

#[derive(Debug)]
pub struct Param {
	pub name_fodder: Fodder,
	pub name: String,
	pub default: Option<(Fodder, Node)>,
	pub comma_fodder: Fodder,
}

#[derive(Debug)]
pub struct Bind {
	pub var_fodder: Fodder,
	pub variable: String,
	pub fun: Option<Params>,
	pub eq_fodder: Fodder,
	pub body: Node,
	pub close_fodder: Fodder,
}

#[derive(Debug)]
pub struct ForSpec {
	pub for_fodder: Fodder,
	pub var_fodder: Fodder,
	pub var_name: String,
	pub in_fodder: Fodder,
	pub expr: Node,
	pub conditions: Vec<IfSpec>,
	pub outer: Option<Box<ForSpec>>,
}

#[derive(Debug)]
pub struct IfSpec {
	pub if_fodder: Fodder,
	pub expr: Node,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StringKind {
	Single,
	Double,
	Block,
	VerbatimSingle,
	VerbatimDouble,
}

#[derive(Debug)]
pub struct StringLit {
	pub kind: StringKind,
	/// Still escaped for `Single` and `Double`, unescaped for the rest.
	pub value: String,
	pub block_indent: String,
	pub block_term_indent: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
	Local,
	Assert,
	/// `id: …`; the name lives in `Field::id`.
	Id,
	/// `'str': …`; the literal is `Field::expr1`.
	Str,
	/// `[e]: …`; `e` is `Field::expr1`.
	Expr,
}

#[derive(Debug)]
pub struct Field {
	pub kind: FieldKind,
	/// `:`, `::` or `:::` as written.
	pub hide: &'static str,
	pub super_sugar: bool,
	pub method: Option<Params>,
	pub fodder1: Fodder,
	pub expr1: Option<Node>,
	pub id: Option<String>,
	pub fodder2: Fodder,
	pub op_fodder: Fodder,
	pub expr2: Node,
	pub expr3: Option<Node>,
	pub comma_fodder: Fodder,
}

impl Field {
	/// `objectFieldOpenFodder`.
	pub fn open_fodder_mut(&mut self) -> &mut Fodder {
		match (&self.kind, &mut self.expr1) {
			(FieldKind::Str, Some(e)) => e.open_fodder_mut(),
			_ => &mut self.fodder1,
		}
	}

	pub fn open_fodder(&self) -> &Fodder {
		match (&self.kind, &self.expr1) {
			(FieldKind::Str, Some(e)) => e.open_fodder(),
			_ => &self.fodder1,
		}
	}
}

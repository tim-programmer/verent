use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAX_ARRAY_LEN: usize = 256;
pub const MAX_LOOP_ITERS: u64 = 1_024;

/// Mutable, detached versioned program records. Accepting a program validates
/// and consumes it, producing a Snapshot with read-only access.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub schema: u32,
    pub modules: Vec<Module>,
    pub types: Vec<TypeDef>,
    pub functions: Vec<Function>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Module {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub imports: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeDef {
    pub schema: u32,
    pub id: String,
    pub module: String,
    pub name: String,
    pub repr: Primitive,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l1: Option<L1Type>,
}

impl TypeDef {
    pub(crate) fn expected_schema(&self) -> u32 {
        if self.l1.is_some() {
            4
        } else if self.bounds.is_some() {
            2
        } else {
            1
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum L1Type {
    Record { fields: Vec<FieldDef> },
    Array { elem: TypeRef, len: usize },
    Enum { variants: Vec<VariantDef> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldDef {
    pub name: String,
    pub ty: TypeRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariantDef {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<TypeRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub min: String,
    pub max: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    pub schema: u32,
    pub id: String,
    pub module: String,
    pub name: String,
    pub params: Vec<Binding>,
    pub result: TypeRef,
    pub body: Vec<Stmt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Pred>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ensures: Vec<Pred>,
}

impl Function {
    pub(crate) fn expected_schema(&self) -> u32 {
        if self.body.iter().any(|stmt| match stmt {
            Stmt::Let { value, .. } | Stmt::Return(value) => value.requires_schema_4(),
            Stmt::ForRange { .. } => true,
        }) {
            4
        } else if !self.requires.is_empty() || !self.ensures.is_empty() {
            3
        } else if self.body.iter().any(|stmt| match stmt {
            Stmt::Let { value, .. } | Stmt::Return(value) => value.requires_schema_2(),
            Stmt::ForRange { .. } => true,
        }) {
            2
        } else {
            1
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Pred {
    Param(String),
    Result,
    Int {
        ty: Primitive,
        value: String,
    },
    Bool(bool),
    Unit,
    Not(Box<Pred>),
    Implies {
        left: Box<Pred>,
        right: Box<Pred>,
    },
    Binary {
        op: Op,
        left: Box<Pred>,
        right: Box<Pred>,
    },
    Widen {
        ty: Primitive,
        value: Box<Pred>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub id: String,
    pub name: String,
    pub ty: TypeRef,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Primitive {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    Bool,
    Unit,
}

impl Primitive {
    pub(crate) fn integer_bounds(self) -> Option<(i128, i128)> {
        Some(match self {
            Self::U8 => (0, i128::from(u8::MAX)),
            Self::U16 => (0, i128::from(u16::MAX)),
            Self::U32 => (0, i128::from(u32::MAX)),
            Self::U64 => (0, i128::from(u64::MAX)),
            Self::I8 => (i128::from(i8::MIN), i128::from(i8::MAX)),
            Self::I16 => (i128::from(i16::MIN), i128::from(i16::MAX)),
            Self::I32 => (i128::from(i32::MIN), i128::from(i32::MAX)),
            Self::I64 => (i128::from(i64::MIN), i128::from(i64::MAX)),
            Self::Bool | Self::Unit => return None,
        })
    }

    pub(crate) fn is_integer(self) -> bool {
        self.integer_bounds().is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypeRef {
    Primitive(Primitive),
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Stmt {
    Let {
        binding: Binding,
        value: Expr,
    },
    Return(Expr),
    ForRange {
        index: Binding,
        start: Expr,
        end: Expr,
        acc: Binding,
        init: Expr,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invariant: Option<Pred>,
        step: Expr,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldInit {
    pub field: String,
    pub value: Expr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchArm {
    pub variant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<Binding>,
    pub body: Box<Expr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Expr {
    Read(String),
    Int {
        ty: Primitive,
        value: String,
    },
    Bool(bool),
    Unit,
    Binary {
        op: Op,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Call {
        function: String,
        args: Vec<Expr>,
    },
    If {
        condition: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },
    Widen {
        ty: Primitive,
        value: Box<Expr>,
    },
    Convert {
        ty: Primitive,
        value: Box<Expr>,
    },
    ArrayLit {
        elem_ty: TypeRef,
        items: Vec<Expr>,
    },
    Index {
        array: Box<Expr>,
        index: Box<Expr>,
    },
    RecordLit {
        ty: String,
        fields: Vec<FieldInit>,
    },
    Field {
        record: Box<Expr>,
        field: String,
    },
    Variant {
        ty: String,
        variant: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Box<Expr>>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
}

impl Expr {
    // Called only after checking expression depth.
    fn requires_schema_2(&self) -> bool {
        match self {
            Self::If { .. } | Self::Widen { .. } | Self::Convert { .. } => true,
            Self::Binary { left, right, .. } => {
                left.requires_schema_2() || right.requires_schema_2()
            }
            Self::Call { args, .. } => args.iter().any(Self::requires_schema_2),
            _ => false,
        }
    }

    fn requires_schema_4(&self) -> bool {
        match self {
            Self::ArrayLit { .. }
            | Self::Index { .. }
            | Self::RecordLit { .. }
            | Self::Field { .. }
            | Self::Variant { .. }
            | Self::Match { .. } => true,
            Self::Binary { left, right, .. } => {
                left.requires_schema_4() || right.requires_schema_4()
            }
            Self::Call { args, .. } => args.iter().any(Self::requires_schema_4),
            Self::If {
                condition,
                then_branch,
                else_branch,
            } => {
                condition.requires_schema_4()
                    || then_branch.requires_schema_4()
                    || else_branch.requires_schema_4()
            }
            Self::Widen { value, .. } | Self::Convert { value, .. } => value.requires_schema_4(),
            Self::Read(_) | Self::Int { .. } | Self::Bool(_) | Self::Unit => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Eq,
    Lt,
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Membership,
    Import,
    TypeUse,
    Call,
    Read,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Edge {
    pub source: String,
    pub target: String,
    pub kind: EdgeKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
    pub entity: Option<String>,
}

impl Diagnostic {
    pub(crate) fn new(
        code: &str,
        path: &str,
        message: impl Into<String>,
        entity: Option<&str>,
    ) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            message: message.into(),
            entity: entity.map(str::to_owned),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} at {}: {}",
            self.code, self.path, self.message
        )
    }
}

impl std::error::Error for Diagnostic {}

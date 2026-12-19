use super::{limit, primitive, reserved};
use crate::{Bounds, Diagnostic, Op, Primitive, MAX_EXPRESSION_DEPTH};

const MAX_PARSER_NESTING: usize = 64;

#[derive(Debug)]
pub(super) struct Module {
    pub name: String,
    pub imports: Vec<String>,
    pub types: Vec<Alias>,
    pub functions: Vec<Function>,
}

#[derive(Debug)]
pub(super) struct Alias {
    pub name: String,
    pub repr: Primitive,
    pub bounds: Option<Bounds>,
}

#[derive(Debug)]
pub(super) struct Function {
    pub name: String,
    pub params: Vec<Binding>,
    pub result: Type,
    pub requires: Vec<PredExpr>,
    pub ensures: Vec<PredExpr>,
    pub lets: Vec<(Binding, Expr)>,
    pub result_expr: Expr,
}

#[derive(Debug)]
pub(super) struct PredExpr {
    pub kind: PredKind,
    height: usize,
}

#[derive(Debug)]
pub(super) enum PredKind {
    Param(String),
    Result,
    Int {
        ty: Option<Primitive>,
        value: String,
    },
    Bool(bool),
    Unit,
    Not(Box<PredExpr>),
    Implies {
        left: Box<PredExpr>,
        right: Box<PredExpr>,
    },
    Binary {
        op: Op,
        left: Box<PredExpr>,
        right: Box<PredExpr>,
    },
    Widen {
        ty: Primitive,
        value: Box<PredExpr>,
    },
}

#[derive(Debug)]
pub(super) struct Binding {
    pub name: String,
    pub ty: Type,
}

#[derive(Debug)]
pub(super) struct Qualified {
    pub module: Option<String>,
    pub member: String,
}

#[derive(Debug)]
pub(super) enum Type {
    Primitive(Primitive),
    Named(Qualified),
}

#[derive(Debug)]
pub(super) struct Expr {
    pub kind: ExprKind,
    height: usize,
}

#[derive(Debug)]
pub(super) enum ExprKind {
    Read(String),
    Int {
        ty: Option<Primitive>,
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
        function: Qualified,
        args: Vec<Expr>,
    },
    If {
        condition: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },
    Conversion {
        widen: bool,
        ty: Primitive,
        value: Box<Expr>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind<'a> {
    Word(&'a str, bool),
    Number(&'a str),
    Symbol(&'static str),
    End,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    kind: TokenKind<'a>,
    offset: usize,
}

fn syntax(source: &str, offset: usize, message: &str) -> Diagnostic {
    let prefix = &source[..offset];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let column = prefix.rsplit('\n').next().unwrap_or("").len() + 1;
    Diagnostic::new(
        "syntax",
        &format!("/source/{line}/{column}"),
        format!("line {line}, column {column}: {message}"),
        None,
    )
}

struct Lexer<'a> {
    source: &'a str,
    offset: usize,
}

impl<'a> Lexer<'a> {
    fn next(&mut self) -> Result<Token<'a>, Diagnostic> {
        let bytes = self.source.as_bytes();
        loop {
            while matches!(bytes.get(self.offset), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                self.offset += 1;
            }
            if bytes.get(self.offset..self.offset + 2) == Some(b"//") {
                while let Some(&byte) = bytes.get(self.offset) {
                    if byte == b'\n' {
                        break;
                    }
                    self.offset += 1;
                }
            } else {
                break;
            }
        }
        let offset = self.offset;
        let Some(&first) = bytes.get(offset) else {
            return Ok(Token {
                kind: TokenKind::End,
                offset,
            });
        };
        let kind = if first.is_ascii_alphabetic() || first == b'_' {
            self.offset += 1;
            self.scan_word();
            TokenKind::Word(&self.source[offset..self.offset], false)
        } else if first == b'`' {
            self.offset += 1;
            let start = self.offset;
            self.scan_word();
            let name = &self.source[start..self.offset];
            if !crate::check::valid_identifier(name) || bytes.get(self.offset) != Some(&b'`') {
                return Err(syntax(self.source, offset, "invalid escaped identifier"));
            }
            self.offset += 1;
            TokenKind::Word(name, true)
        } else if first.is_ascii_digit() {
            self.offset += 1;
            self.scan_word();
            TokenKind::Number(&self.source[offset..self.offset])
        } else {
            let symbol = match bytes.get(offset..offset + 3) {
                Some(b"==>") => "==>",
                _ => match bytes.get(offset..offset + 2) {
                    Some(b"->") => "->",
                    Some(b"==") => "==",
                    Some(b"!=") => "!=",
                    Some(b"&&") => "&&",
                    Some(b"||") => "||",
                    Some(b"<=") => "<=",
                    Some(b">=") => ">=",
                    _ => match first {
                        b';' => ";",
                        b'=' => "=",
                        b'(' => "(",
                        b')' => ")",
                        b'{' => "{",
                        b'}' => "}",
                        b':' => ":",
                        b',' => ",",
                        b'.' => ".",
                        b'+' => "+",
                        b'-' => "-",
                        b'*' => "*",
                        b'/' => "/",
                        b'<' => "<",
                        b'>' => ">",
                        b'!' => "!",
                        _ => return Err(syntax(self.source, offset, "unexpected character")),
                    },
                },
            };
            self.offset += symbol.len();
            TokenKind::Symbol(symbol)
        };
        Ok(Token { kind, offset })
    }

    fn scan_word(&mut self) {
        while matches!(
            self.source.as_bytes().get(self.offset),
            Some(b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')
        ) {
            self.offset += 1;
        }
    }
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token<'a>,
    budget: usize,
}

pub(super) fn parse(source: &str) -> Result<Vec<Module>, Diagnostic> {
    let mut lexer = Lexer { source, offset: 0 };
    let current = lexer.next()?;
    let mut parser = Parser {
        lexer,
        current,
        budget: crate::MAX_JSON_BYTES,
    };
    let mut modules = Vec::new();
    while parser.current.kind != TokenKind::End {
        modules.push(parser.module()?);
    }
    Ok(modules)
}

pub(super) fn parse_body(source: &str) -> Result<(Vec<(Binding, Expr)>, Expr), Diagnostic> {
    let mut lexer = Lexer { source, offset: 0 };
    let current = lexer.next()?;
    let mut parser = Parser {
        lexer,
        current,
        budget: crate::MAX_JSON_BYTES,
    };
    let braced = parser.eat(TokenKind::Symbol("{"))?;
    let mut lets = Vec::new();
    while parser.eat(TokenKind::Word("let", false))? {
        let binding = parser.binding()?;
        parser.symbol("=")?;
        let expr = parser.expr(1, 0, 1)?;
        parser.symbol(";")?;
        lets.push((binding, expr));
    }
    parser.word("return")?;
    let result_expr = parser.expr(1, 0, 1)?;
    parser.symbol(";")?;
    if braced {
        parser.symbol("}")?;
    }
    if parser.current.kind != TokenKind::End {
        return Err(parser.error("unexpected trailing tokens in function body"));
    }
    Ok((lets, result_expr))
}

pub(super) fn parse_pred_only(source: &str, allow_result: bool) -> Result<PredExpr, Diagnostic> {
    let mut lexer = Lexer { source, offset: 0 };
    let current = lexer.next()?;
    let mut parser = Parser {
        lexer,
        current,
        budget: crate::MAX_JSON_BYTES,
    };
    let pred = parser.pred(1, 0, 1, allow_result)?;
    if parser.current.kind != TokenKind::End {
        return Err(parser.error("unexpected trailing tokens in predicate"));
    }
    Ok(pred)
}

impl<'a> Parser<'a> {
    // Charge a conservative lower bound on the bytes each retained node
    // requires in canonical JSON. A legitimate M1 snapshot fits this budget.
    fn charge(&mut self, cost: usize) -> Result<(), Diagnostic> {
        self.budget = self
            .budget
            .checked_sub(cost)
            .ok_or_else(|| limit("parsed nodes cannot fit the snapshot byte limit"))?;
        Ok(())
    }

    fn error(&self, message: &str) -> Diagnostic {
        syntax(self.lexer.source, self.current.offset, message)
    }

    fn bump(&mut self) -> Result<TokenKind<'a>, Diagnostic> {
        let result = self.current.kind;
        self.current = self.lexer.next()?;
        Ok(result)
    }

    fn eat(&mut self, token: TokenKind<'a>) -> Result<bool, Diagnostic> {
        if self.current.kind == token {
            self.bump()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect(&mut self, token: TokenKind<'a>) -> Result<(), Diagnostic> {
        if self.eat(token)? {
            Ok(())
        } else {
            Err(self.error(&format!("expected {token:?}")))
        }
    }

    fn word(&mut self, word: &'static str) -> Result<(), Diagnostic> {
        self.expect(TokenKind::Word(word, false))
    }

    fn symbol(&mut self, symbol: &'static str) -> Result<(), Diagnostic> {
        self.expect(TokenKind::Symbol(symbol))
    }

    fn name(&mut self) -> Result<String, Diagnostic> {
        if let TokenKind::Word(name, escaped) = self.current.kind {
            if crate::check::valid_identifier(name) && (escaped || !reserved(name)) {
                self.bump()?;
                return Ok(name.into());
            }
        }
        Err(self.error("expected an identifier (reserved words require backticks)"))
    }

    fn qualified(&mut self) -> Result<Qualified, Diagnostic> {
        let name = self.name()?;
        if self.eat(TokenKind::Symbol("."))? {
            Ok(Qualified {
                module: Some(name),
                member: self.name()?,
            })
        } else {
            Ok(Qualified {
                module: None,
                member: name,
            })
        }
    }

    fn primitive(&mut self) -> Result<Primitive, Diagnostic> {
        if let TokenKind::Word(name, false) = self.current.kind {
            if let Some(value) = primitive(name) {
                self.bump()?;
                return Ok(value);
            }
        }
        Err(self.error("expected a primitive type"))
    }

    fn ty(&mut self) -> Result<Type, Diagnostic> {
        if let TokenKind::Word(name, false) = self.current.kind {
            if primitive(name).is_some() {
                return Ok(Type::Primitive(self.primitive()?));
            }
        }
        Ok(Type::Named(self.qualified()?))
    }

    fn module(&mut self) -> Result<Module, Diagnostic> {
        self.charge(35)?;
        self.word("module")?;
        let name = self.name()?;
        self.symbol(";")?;
        let mut imports = Vec::new();
        while self.eat(TokenKind::Word("import", false))? {
            self.charge(3)?;
            imports.push(self.name()?);
            self.symbol(";")?;
        }
        let mut types = Vec::new();
        let mut functions = Vec::new();
        loop {
            if self.eat(TokenKind::Word("type", false))? {
                self.charge(35)?;
                let name = self.name()?;
                self.symbol("=")?;
                let repr = self.primitive()?;
                let bounds = if self.eat(TokenKind::Word("where", false))? {
                    Some(self.bounds(repr)?)
                } else {
                    None
                };
                self.symbol(";")?;
                types.push(Alias { name, repr, bounds });
            } else if self.eat(TokenKind::Word("fn", false))? {
                functions.push(self.function()?);
            } else {
                break;
            }
        }
        Ok(Module {
            name,
            imports,
            types,
            functions,
        })
    }

    fn bounds(&mut self, repr: Primitive) -> Result<Bounds, Diagnostic> {
        self.charge(20)?;
        let min = if self.eat(TokenKind::Word("value", false))? {
            repr.integer_bounds()
                .ok_or_else(|| self.error("refinement requires an integer representation"))?
                .0
                .to_string()
        } else {
            let min = self.bound_literal()?;
            self.symbol("<=")?;
            self.word("value")?;
            min
        };
        self.symbol("<=")?;
        let max = self.bound_literal()?;
        Ok(Bounds { min, max })
    }

    fn bound_literal(&mut self) -> Result<String, Diagnostic> {
        let negative = self.eat(TokenKind::Symbol("-"))?;
        let TokenKind::Number(number) = self.current.kind else {
            return Err(self.error("expected unsuffixed decimal bound"));
        };
        if number.len() > 20 || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(self.error("expected unsuffixed decimal bound of at most 20 digits"));
        }
        self.bump()?;
        Ok(if negative {
            format!("-{number}")
        } else {
            number.into()
        })
    }

    fn binding(&mut self) -> Result<Binding, Diagnostic> {
        self.charge(25)?;
        let name = self.name()?;
        self.symbol(":")?;
        Ok(Binding {
            name,
            ty: self.ty()?,
        })
    }

    fn function(&mut self) -> Result<Function, Diagnostic> {
        self.charge(40)?;
        let name = self.name()?;
        self.symbol("(")?;
        let params = self.list(")", |parser| parser.binding())?;
        self.symbol("->")?;
        let result = self.ty()?;
        let mut requires = Vec::new();
        while self.eat(TokenKind::Word("requires", false))? {
            requires.push(self.pred(1, 0, 1, false)?);
        }
        let mut ensures = Vec::new();
        while self.eat(TokenKind::Word("ensures", false))? {
            ensures.push(self.pred(1, 0, 1, true)?);
        }
        if self.current.kind == TokenKind::Word("requires", false) {
            return Err(self.error("requires clauses must precede ensures clauses"));
        }
        self.symbol("{")?;
        let mut lets = Vec::new();
        while self.eat(TokenKind::Word("let", false))? {
            let binding = self.binding()?;
            self.symbol("=")?;
            let expr = self.expr(1, 0, 1)?;
            self.symbol(";")?;
            lets.push((binding, expr));
        }
        self.word("return")?;
        let result_expr = self.expr(1, 0, 1)?;
        self.symbol(";")?;
        self.symbol("}")?;
        Ok(Function {
            name,
            params,
            result,
            requires,
            ensures,
            lets,
            result_expr,
        })
    }

    fn list<T>(
        &mut self,
        end: &'static str,
        mut parse_item: impl FnMut(&mut Self) -> Result<T, Diagnostic>,
    ) -> Result<Vec<T>, Diagnostic> {
        let mut values = Vec::new();
        if !self.eat(TokenKind::Symbol(end))? {
            loop {
                values.push(parse_item(self)?);
                if self.eat(TokenKind::Symbol(end))? {
                    break;
                }
                self.symbol(",")?;
            }
        }
        Ok(values)
    }

    fn expr(&mut self, minimum: u8, nesting: usize, descent: usize) -> Result<Expr, Diagnostic> {
        if nesting > MAX_PARSER_NESTING || descent > MAX_PARSER_NESTING + MAX_EXPRESSION_DEPTH {
            return Err(limit("parser nesting exceeds 64"));
        }
        let mut left = self.atom(nesting, descent)?;
        let mut non_associative = None;
        while let Some((op, precedence)) = operator(self.current.kind) {
            if precedence < minimum {
                break;
            }
            if non_associative == Some(precedence) {
                return Err(self.error("comparison and equality chains require parentheses"));
            }
            self.bump()?;
            let right = self.expr(precedence + 1, nesting, descent + 1)?;
            let height = left.height.max(right.height) + 1;
            check_height(height)?;
            self.charge(35)?;
            left = Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                height,
            };
            non_associative = if matches!(op, Op::Eq | Op::Lt) {
                Some(precedence)
            } else {
                None
            };
        }
        Ok(left)
    }

    fn atom(&mut self, nesting: usize, descent: usize) -> Result<Expr, Diagnostic> {
        if self.eat(TokenKind::Word("if", false))? {
            self.charge(40)?;
            let condition = self.expr(1, nesting + 1, descent + 1)?;
            self.symbol("{")?;
            let then_branch = self.expr(1, nesting + 1, descent + 1)?;
            self.symbol("}")?;
            self.word("else")?;
            self.symbol("{")?;
            let else_branch = self.expr(1, nesting + 1, descent + 1)?;
            self.symbol("}")?;
            let height = condition
                .height
                .max(then_branch.height)
                .max(else_branch.height)
                + 1;
            check_height(height)?;
            return Ok(Expr {
                kind: ExprKind::If {
                    condition: Box::new(condition),
                    then_branch: Box::new(then_branch),
                    else_branch: Box::new(else_branch),
                },
                height,
            });
        }
        if matches!(
            self.current.kind,
            TokenKind::Word("widen" | "convert", false)
        ) {
            self.charge(25)?;
            let widen = self.bump()? == TokenKind::Word("widen", false);
            self.symbol("<")?;
            let ty = self.primitive()?;
            self.symbol(">")?;
            self.symbol("(")?;
            let value = self.expr(1, nesting + 1, descent + 1)?;
            self.symbol(")")?;
            let height = value.height + 1;
            check_height(height)?;
            return Ok(Expr {
                kind: ExprKind::Conversion {
                    widen,
                    ty,
                    value: Box::new(value),
                },
                height,
            });
        }
        if self.eat(TokenKind::Symbol("("))? {
            if self.eat(TokenKind::Symbol(")"))? {
                self.charge(6)?;
                return Ok(Expr {
                    kind: ExprKind::Unit,
                    height: 1,
                });
            }
            let expr = self.expr(1, nesting + 1, descent + 1)?;
            self.symbol(")")?;
            return Ok(expr);
        }
        if self.eat(TokenKind::Word("true", false))? {
            self.charge(13)?;
            return Ok(Expr {
                kind: ExprKind::Bool(true),
                height: 1,
            });
        }
        if self.eat(TokenKind::Word("false", false))? {
            self.charge(13)?;
            return Ok(Expr {
                kind: ExprKind::Bool(false),
                height: 1,
            });
        }
        if let Some((ty, value)) = self.int_literal()? {
            return Ok(Expr {
                kind: ExprKind::Int { ty, value },
                height: 1,
            });
        }
        let name = self.qualified()?;
        if self.eat(TokenKind::Symbol("("))? {
            self.charge(30)?;
            if nesting >= MAX_PARSER_NESTING {
                return Err(limit("parser nesting exceeds 64"));
            }
            let args = self.list(")", |parser| parser.expr(1, nesting + 1, descent + 1))?;
            let height = args.iter().map(|arg| arg.height).max().unwrap_or(0) + 1;
            check_height(height)?;
            Ok(Expr {
                kind: ExprKind::Call {
                    function: name,
                    args,
                },
                height,
            })
        } else if name.module.is_none() {
            self.charge(12)?;
            Ok(Expr {
                kind: ExprKind::Read(name.member),
                height: 1,
            })
        } else {
            Err(self.error("qualified expression must be a call"))
        }
    }

    fn int_literal(&mut self) -> Result<Option<(Option<Primitive>, String)>, Diagnostic> {
        let negative = self.eat(TokenKind::Symbol("-"))?;
        if let TokenKind::Number(number) = self.current.kind {
            let digits = number.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 20 {
                return Err(Diagnostic::new(
                    "invalid_literal",
                    "/source",
                    "integer literal exceeds the maximum decimal width",
                    None,
                ));
            }
            self.charge(25)?;
            let suffix = &number[digits..];
            let ty = if suffix.is_empty() {
                None
            } else {
                Some(
                    primitive(suffix)
                        .filter(|ty| ty.is_integer())
                        .ok_or_else(|| self.error("invalid integer suffix"))?,
                )
            };
            let mut value = String::new();
            if negative {
                value.push('-');
            }
            value.push_str(&number[..digits]);
            self.bump()?;
            return Ok(Some((ty, value)));
        }
        if negative {
            return Err(self.error("minus in operand position requires a decimal literal"));
        }
        Ok(None)
    }

    fn pred(
        &mut self,
        minimum: u8,
        nesting: usize,
        descent: usize,
        allow_result: bool,
    ) -> Result<PredExpr, Diagnostic> {
        if nesting > MAX_PARSER_NESTING || descent > MAX_PARSER_NESTING + MAX_EXPRESSION_DEPTH {
            return Err(limit("parser nesting exceeds 64"));
        }
        let mut left = self.pred_atom(nesting, descent, allow_result)?;
        let mut non_associative = None;
        while let Some((op, precedence)) = pred_operator(self.current.kind) {
            if precedence < minimum {
                break;
            }
            if non_associative == Some(precedence) {
                return Err(self.error("comparison and equality chains require parentheses"));
            }
            self.bump()?;
            let next_min = if op == PredOp::Implies {
                precedence
            } else {
                precedence + 1
            };
            let right = self.pred(next_min, nesting, descent + 1, allow_result)?;
            let (kind, height) = self.lower_pred_op(op, left, right)?;
            self.charge(35)?;
            left = PredExpr { kind, height };
            non_associative = if matches!(
                op,
                PredOp::Eq | PredOp::Ne | PredOp::Lt | PredOp::Le | PredOp::Gt | PredOp::Ge
            ) {
                Some(precedence)
            } else {
                None
            };
        }
        Ok(left)
    }

    fn lower_pred_op(
        &mut self,
        op: PredOp,
        left: PredExpr,
        right: PredExpr,
    ) -> Result<(PredKind, usize), Diagnostic> {
        let binary_height = left.height.max(right.height) + 1;
        let wrap_not = |inner_kind, parser: &mut Self| -> Result<(PredKind, usize), Diagnostic> {
            let height = binary_height + 1;
            check_height(height)?;
            parser.charge(20)?;
            let inner = PredExpr {
                kind: inner_kind,
                height: binary_height,
            };
            Ok((PredKind::Not(Box::new(inner)), height))
        };
        match op {
            PredOp::Implies => {
                check_height(binary_height)?;
                Ok((
                    PredKind::Implies {
                        left: Box::new(left),
                        right: Box::new(right),
                    },
                    binary_height,
                ))
            }
            PredOp::Ne => wrap_not(
                PredKind::Binary {
                    op: Op::Eq,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                self,
            ),
            PredOp::Le => wrap_not(
                PredKind::Binary {
                    op: Op::Lt,
                    left: Box::new(right),
                    right: Box::new(left),
                },
                self,
            ),
            PredOp::Gt => {
                check_height(binary_height)?;
                Ok((
                    PredKind::Binary {
                        op: Op::Lt,
                        left: Box::new(right),
                        right: Box::new(left),
                    },
                    binary_height,
                ))
            }
            PredOp::Ge => wrap_not(
                PredKind::Binary {
                    op: Op::Lt,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                self,
            ),
            PredOp::Or
            | PredOp::And
            | PredOp::Eq
            | PredOp::Lt
            | PredOp::Add
            | PredOp::Sub
            | PredOp::Mul
            | PredOp::Div => {
                check_height(binary_height)?;
                let op = match op {
                    PredOp::Or => Op::Or,
                    PredOp::And => Op::And,
                    PredOp::Eq => Op::Eq,
                    PredOp::Lt => Op::Lt,
                    PredOp::Add => Op::Add,
                    PredOp::Sub => Op::Sub,
                    PredOp::Mul => Op::Mul,
                    PredOp::Div => Op::Div,
                    _ => unreachable!(),
                };
                Ok((
                    PredKind::Binary {
                        op,
                        left: Box::new(left),
                        right: Box::new(right),
                    },
                    binary_height,
                ))
            }
        }
    }

    fn pred_atom(
        &mut self,
        nesting: usize,
        descent: usize,
        allow_result: bool,
    ) -> Result<PredExpr, Diagnostic> {
        if nesting > MAX_PARSER_NESTING || descent > MAX_PARSER_NESTING + MAX_EXPRESSION_DEPTH {
            return Err(limit("parser nesting exceeds 64"));
        }
        if self.eat(TokenKind::Symbol("!"))? {
            let inner = self.pred_atom(nesting, descent + 1, allow_result)?;
            let height = inner.height + 1;
            check_height(height)?;
            self.charge(15)?;
            return Ok(PredExpr {
                kind: PredKind::Not(Box::new(inner)),
                height,
            });
        }
        if self.eat(TokenKind::Word("widen", false))? {
            self.charge(25)?;
            self.symbol("<")?;
            let ty = self.primitive()?;
            self.symbol(">")?;
            self.symbol("(")?;
            let value = self.pred(1, nesting + 1, descent + 1, allow_result)?;
            self.symbol(")")?;
            let height = value.height + 1;
            check_height(height)?;
            return Ok(PredExpr {
                kind: PredKind::Widen {
                    ty,
                    value: Box::new(value),
                },
                height,
            });
        }
        if self.eat(TokenKind::Symbol("("))? {
            if self.eat(TokenKind::Symbol(")"))? {
                self.charge(6)?;
                return Ok(PredExpr {
                    kind: PredKind::Unit,
                    height: 1,
                });
            }
            let pred = self.pred(1, nesting + 1, descent + 1, allow_result)?;
            self.symbol(")")?;
            return Ok(pred);
        }
        if self.eat(TokenKind::Word("true", false))? {
            self.charge(13)?;
            return Ok(PredExpr {
                kind: PredKind::Bool(true),
                height: 1,
            });
        }
        if self.eat(TokenKind::Word("false", false))? {
            self.charge(13)?;
            return Ok(PredExpr {
                kind: PredKind::Bool(false),
                height: 1,
            });
        }
        if let Some((ty, value)) = self.int_literal()? {
            return Ok(PredExpr {
                kind: PredKind::Int { ty, value },
                height: 1,
            });
        }
        if allow_result && self.eat(TokenKind::Word("result", false))? {
            self.charge(10)?;
            return Ok(PredExpr {
                kind: PredKind::Result,
                height: 1,
            });
        }
        let name = self.name()?;
        if self.current.kind == TokenKind::Symbol("(") {
            return Err(self.error("function calls are not allowed in predicates"));
        }
        if self.current.kind == TokenKind::Symbol(".") {
            return Err(self.error("qualified names are not allowed in predicates"));
        }
        self.charge(12)?;
        Ok(PredExpr {
            kind: PredKind::Param(name),
            height: 1,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PredOp {
    Implies,
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
}

fn pred_operator(token: TokenKind<'_>) -> Option<(PredOp, u8)> {
    Some(match token {
        TokenKind::Symbol("==>") => (PredOp::Implies, 1),
        TokenKind::Symbol("||") => (PredOp::Or, 2),
        TokenKind::Symbol("&&") => (PredOp::And, 3),
        TokenKind::Symbol("==") => (PredOp::Eq, 4),
        TokenKind::Symbol("!=") => (PredOp::Ne, 4),
        TokenKind::Symbol("<") => (PredOp::Lt, 5),
        TokenKind::Symbol("<=") => (PredOp::Le, 5),
        TokenKind::Symbol(">") => (PredOp::Gt, 5),
        TokenKind::Symbol(">=") => (PredOp::Ge, 5),
        TokenKind::Symbol("+") => (PredOp::Add, 6),
        TokenKind::Symbol("-") => (PredOp::Sub, 6),
        TokenKind::Symbol("*") => (PredOp::Mul, 7),
        TokenKind::Symbol("/") => (PredOp::Div, 7),
        _ => return None,
    })
}

fn check_height(height: usize) -> Result<(), Diagnostic> {
    if height > MAX_EXPRESSION_DEPTH {
        Err(limit("expression nesting exceeds 32 nodes"))
    } else {
        Ok(())
    }
}

fn operator(token: TokenKind<'_>) -> Option<(Op, u8)> {
    Some(match token {
        TokenKind::Symbol("||") => (Op::Or, 1),
        TokenKind::Symbol("&&") => (Op::And, 2),
        TokenKind::Symbol("==") => (Op::Eq, 3),
        TokenKind::Symbol("<") => (Op::Lt, 4),
        TokenKind::Symbol("+") => (Op::Add, 5),
        TokenKind::Symbol("-") => (Op::Sub, 5),
        TokenKind::Symbol("*") => (Op::Mul, 6),
        TokenKind::Symbol("/") => (Op::Div, 6),
        _ => return None,
    })
}

use crate::ast::*;
use crate::lexer::{lex, Token, TokenKind};

pub fn parse_module(src: &str, file: &str) -> Result<Module, String> {
    let tokens = lex(src, file)?;
    let mut p = Parser {
        tokens,
        pos: 0,
        file: file.to_string(),
    };
    p.parse_mod()
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    file: String,
}

impl Parser {
    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn at(&self, kind: &TokenKind) -> bool {
        &self.peek().kind == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn err(&self, msg: impl Into<String>) -> String {
        let t = self.peek();
        format!("{}:{}:{}: {}", self.file, t.line, t.col, msg.into())
    }

    fn expect(&mut self, kind: &TokenKind, label: &str) -> Result<Token, String> {
        if self.at(kind) {
            Ok(self.bump())
        } else {
            Err(self.err(format!("expected {label}, found {:?}", self.peek().kind)))
        }
    }

    fn expect_ident(&mut self, label: &str) -> Result<String, String> {
        match &self.peek().kind {
            TokenKind::Ident(_) => {
                if let TokenKind::Ident(s) = self.bump().kind {
                    Ok(s)
                } else {
                    unreachable!()
                }
            }
            other => Err(self.err(format!("expected {label}, found {other:?}"))),
        }
    }

    fn skip_attrs(&mut self) -> Result<(), String> {
        while self.eat(&TokenKind::At) {
            let _ = self.expect_ident("attribute name")?;
            if self.eat(&TokenKind::LParen) {
                let mut depth = 1usize;
                while depth > 0 && !self.at(&TokenKind::Eof) {
                    match self.bump().kind {
                        TokenKind::LParen => depth += 1,
                        TokenKind::RParen => depth -= 1,
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    fn skip_balanced_braces(&mut self) -> Result<(), String> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut depth = 1usize;
        while depth > 0 && !self.at(&TokenKind::Eof) {
            match self.bump().kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    fn parse_mod(&mut self) -> Result<Module, String> {
        let mut name = self.file.clone();
        if self.eat(&TokenKind::Module) {
            let mut segs = vec![self.expect_ident("module name")?];
            while self.eat(&TokenKind::Dot) {
                segs.push(self.expect_ident("module segment")?);
            }
            name = segs.join(".");
            if self.eat(&TokenKind::Uses) {
                self.skip_balanced_braces()?;
            }
            self.eat(&TokenKind::Semi);
        }

        let mut imports = Vec::new();
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        let mut fns = Vec::new();

        while !self.at(&TokenKind::Eof) {
            self.skip_attrs()?;
            let _is_pub = self.eat(&TokenKind::Pub);
            match &self.peek().kind {
                TokenKind::Import => {
                    self.bump();
                    let mut segs = vec![self.expect_ident("import path")?];
                    while self.eat(&TokenKind::Dot) {
                        segs.push(self.expect_ident("import segment")?);
                    }
                    self.eat(&TokenKind::Semi);
                    imports.push(segs.join("."));
                }
                TokenKind::Struct => structs.push(self.parse_struct()?),
                TokenKind::Enum => enums.push(self.parse_enum()?),
                TokenKind::Fn => fns.push(self.parse_fn()?),
                TokenKind::Test => self.skip_test_block()?,
                TokenKind::Eof => break,
                other => {
                    return Err(self.err(format!("unexpected top-level token {other:?}")));
                }
            }
        }

        Ok(Module {
            name,
            file: self.file.clone(),
            imports,
            structs,
            enums,
            fns,
        })
    }

    fn skip_test_block(&mut self) -> Result<(), String> {
        self.expect(&TokenKind::Test, "`test`")?;
        match self.peek().kind {
            TokenKind::StrLit(_) => {
                self.bump();
            }
            _ => return Err(self.err("expected test name string literal")),
        }
        // Skip optional post-name attributes or `with mock { ... }` before test body
        while !self.at(&TokenKind::LBrace) && !self.at(&TokenKind::Eof) {
            if self.at(&TokenKind::At) {
                self.skip_attrs()?;
            } else if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "with") {
                self.bump();
                if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "mock") {
                    self.bump();
                }
                self.skip_balanced_braces()?;
            } else {
                self.bump();
            }
        }
        self.skip_balanced_braces()
    }

    fn parse_struct(&mut self) -> Result<StructDecl, String> {
        self.expect(&TokenKind::Struct, "`struct`")?;
        let name = self.expect_ident("struct name")?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            self.skip_attrs()?;
            self.eat(&TokenKind::Pub);
            let fname = self.expect_ident("field name")?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let ty = self.parse_type()?;
            fields.push(FieldDecl { name: fname, ty });
            self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        self.eat(&TokenKind::Semi);
        Ok(StructDecl { name, fields })
    }

    fn parse_enum(&mut self) -> Result<EnumDecl, String> {
        self.expect(&TokenKind::Enum, "`enum`")?;
        let name = self.expect_ident("enum name")?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut variants = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            self.skip_attrs()?;
            let vname = self.expect_ident("variant name")?;
            let mut fields = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while !self.at(&TokenKind::RParen) && !self.at(&TokenKind::Eof) {
                    fields.push(self.parse_type()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, "`)`")?;
            }
            variants.push(VariantDecl {
                name: vname,
                fields,
            });
            self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        self.eat(&TokenKind::Semi);
        Ok(EnumDecl { name, variants })
    }

    fn parse_fn(&mut self) -> Result<FnDecl, String> {
        self.expect(&TokenKind::Fn, "`fn`")?;
        let name = self.expect_ident("function name")?;
        self.expect(&TokenKind::LParen, "`(`")?;
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at(&TokenKind::Eof) {
            let pname = self.expect_ident("parameter name")?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let ty = self.parse_type()?;
            params.push(Param { name: pname, ty });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)`")?;
        let ret_ty = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let body = self.parse_block()?;
        Ok(FnDecl {
            name,
            params,
            ret_ty,
            body,
        })
    }

    fn parse_type(&mut self) -> Result<TypeExpr, String> {
        let mut name = self.expect_ident("type name")?;
        while self.eat(&TokenKind::Dot) {
            name = self.expect_ident("type segment")?;
        }
        let mut args = Vec::new();
        if self.eat(&TokenKind::Lt) {
            while !self.at(&TokenKind::Gt) && !self.at(&TokenKind::Eof) {
                args.push(self.parse_type()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::Gt, "`>`")?;
        }
        Ok(TypeExpr { name, args })
    }

    fn parse_block(&mut self) -> Result<Block, String> {
        self.parse_block_mode(false)
    }

    fn parse_block_mode(&mut self, allow_semi_tail: bool) -> Result<Block, String> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        let mut tail = None;
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Semi) {
                continue;
            }
            let stmt = self.parse_stmt()?;
            if self.at(&TokenKind::RBrace) {
                if let Stmt::Expr { expr, has_semi } = stmt {
                    if stmts.is_empty() && (!has_semi || allow_semi_tail) {
                        tail = Some(Box::new(expr));
                        break;
                    }
                    stmts.push(Stmt::Expr { expr, has_semi });
                    break;
                }
            }
            stmts.push(stmt);
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Block { stmts, tail })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        match self.peek().kind {
            TokenKind::Let | TokenKind::Var => {
                let is_let = self.at(&TokenKind::Let);
                self.bump();
                if self.at(&TokenKind::Mut) {
                    return Err(self.err(if is_let {
                        "use 'var' instead of 'let mut'"
                    } else {
                        "redundant 'mut' after 'var'"
                    }));
                }
                let name = self.expect_ident("variable name")?;
                let ty = if self.eat(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(&TokenKind::Eq, "`=`")?;
                let value = self.parse_expr(true)?;
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Let { name, ty, value })
            }
            TokenKind::Return => {
                self.bump();
                if self.at(&TokenKind::Semi) || self.at(&TokenKind::RBrace) {
                    self.eat(&TokenKind::Semi);
                    Ok(Stmt::Return(None))
                } else {
                    let v = self.parse_expr(true)?;
                    self.eat(&TokenKind::Semi);
                    Ok(Stmt::Return(Some(v)))
                }
            }
            TokenKind::Yield => {
                self.bump();
                let v = self.parse_expr(true)?;
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Yield(v))
            }
            TokenKind::While => {
                self.bump();
                let cond = self.parse_expr(false)?;
                let body = self.parse_block()?;
                self.eat(&TokenKind::Semi);
                Ok(Stmt::While { cond, body })
            }
            TokenKind::Break => {
                self.bump();
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Break)
            }
            TokenKind::Continue => {
                self.bump();
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Continue)
            }
            _ => {
                let expr = self.parse_expr(true)?;
                if self.eat(&TokenKind::Eq) {
                    let value = self.parse_expr(true)?;
                    self.eat(&TokenKind::Semi);
                    Ok(Stmt::Assign {
                        target: expr,
                        value,
                    })
                } else {
                    let has_semi = self.eat(&TokenKind::Semi);
                    Ok(Stmt::Expr { expr, has_semi })
                }
            }
        }
    }

    fn parse_expr(&mut self, allow_struct: bool) -> Result<Expr, String> {
        self.parse_bin(1, allow_struct)
    }

    fn bin_prec(kind: &TokenKind) -> Option<(u8, BinOp)> {
        Some(match kind {
            TokenKind::OrOr => (1, BinOp::Or),
            TokenKind::AndAnd => (2, BinOp::And),
            TokenKind::EqEq => (3, BinOp::Eq),
            TokenKind::BangEq => (3, BinOp::Neq),
            TokenKind::Lt => (4, BinOp::Lt),
            TokenKind::LtEq => (4, BinOp::LtEq),
            TokenKind::Gt => (4, BinOp::Gt),
            TokenKind::GtEq => (4, BinOp::GtEq),
            TokenKind::Plus => (5, BinOp::Add),
            TokenKind::Minus => (5, BinOp::Sub),
            TokenKind::Star => (6, BinOp::Mul),
            TokenKind::Slash => (6, BinOp::Div),
            TokenKind::Percent => (6, BinOp::Mod),
            _ => return None,
        })
    }

    fn parse_bin(&mut self, min_prec: u8, allow_struct: bool) -> Result<Expr, String> {
        let mut lhs = self.parse_unary(allow_struct)?;
        while let Some((prec, op)) = Self::bin_prec(&self.peek().kind) {
            if prec < min_prec {
                break;
            }
            self.bump();
            let rhs = self.parse_bin(prec + 1, allow_struct)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self, allow_struct: bool) -> Result<Expr, String> {
        if self.eat(&TokenKind::Bang) {
            let e = self.parse_unary(allow_struct)?;
            return Ok(Expr::Unary(UnaryOp::Not, Box::new(e)));
        }
        if self.eat(&TokenKind::Minus) {
            let e = self.parse_unary(allow_struct)?;
            return Ok(Expr::Unary(UnaryOp::Neg, Box::new(e)));
        }
        self.parse_postfix(allow_struct)
    }

    fn parse_postfix(&mut self, allow_struct: bool) -> Result<Expr, String> {
        let raw_blk = matches!(
            self.peek().kind,
            TokenKind::If | TokenKind::Match | TokenKind::LBrace
        );
        let mut expr = self.parse_primary(allow_struct)?;
        loop {
            if self.at(&TokenKind::Dot) {
                let next_is_upper = matches!(
                    self.tokens.get(self.pos + 1).map(|t| &t.kind),
                    Some(TokenKind::Ident(s)) if s.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false)
                );
                let no_else = matches!(expr, Expr::If { else_branch: None, .. });
                let val_blk = matches!(
                    expr,
                    Expr::If { else_branch: Some(_), .. } | Expr::Match { .. } | Expr::Block(_)
                );
                if raw_blk && (no_else || (val_blk && next_is_upper)) {
                    break;
                }
                self.bump();
                let name = self.expect_ident("field or method name")?;
                if self.at(&TokenKind::LParen) {
                    let args = self.parse_arg_list()?;
                    expr = Expr::MethodCall {
                        recv: Box::new(expr),
                        method: name,
                        args,
                    };
                } else {
                    expr = Expr::Field {
                        obj: Box::new(expr),
                        field: name,
                    };
                }
            } else if self.eat(&TokenKind::LBracket) {
                let idx = self.parse_expr(true)?;
                self.expect(&TokenKind::RBracket, "`]`")?;
                expr = Expr::Index {
                    obj: Box::new(expr),
                    index: Box::new(idx),
                };
            } else if self.at(&TokenKind::LParen) {
                let args = self.parse_arg_list()?;
                let callee = match expr {
                    Expr::Ident(n) => n,
                    Expr::Path(a, b) => format!("{a}::{b}"),
                    _ => return Err(self.err("indirect calls are not in bootstrap subset")),
                };
                expr = Expr::Call { callee, args };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Expr>, String> {
        self.expect(&TokenKind::LParen, "`(`")?;
        let mut args = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at(&TokenKind::Eof) {
            args.push(self.parse_expr(true)?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)`")?;
        Ok(args)
    }

    fn parse_primary(&mut self, allow_struct: bool) -> Result<Expr, String> {
        match self.peek().kind.clone() {
            TokenKind::IntLit(v) => {
                self.bump();
                Ok(Expr::Int(v))
            }
            TokenKind::True => {
                self.bump();
                Ok(Expr::Bool(true))
            }
            TokenKind::False => {
                self.bump();
                Ok(Expr::Bool(false))
            }
            TokenKind::StrLit(s) => {
                self.bump();
                Ok(Expr::Str(s))
            }
            TokenKind::LParen => {
                self.bump();
                let e = self.parse_expr(true)?;
                self.expect(&TokenKind::RParen, "`)`")?;
                Ok(e)
            }
            TokenKind::LBracket => {
                self.bump();
                let mut elems = Vec::new();
                while !self.at(&TokenKind::RBracket) && !self.at(&TokenKind::Eof) {
                    elems.push(self.parse_expr(true)?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "`]`")?;
                Ok(Expr::List(elems))
            }
            TokenKind::LBrace => Ok(Expr::Block(self.parse_block_mode(true)?)),
            TokenKind::If => self.parse_if(),
            TokenKind::Match => self.parse_match(),
            TokenKind::Dot => {
                self.bump();
                let seg = self.expect_ident("enum variant name")?;
                if !seg.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false) {
                    return Err(self.err(format!(
                        "leading '.{seg}' is not a valid PascalCase enum variant"
                    )));
                }
                if self.at(&TokenKind::LParen) {
                    let args = self.parse_arg_list()?;
                    let callee = match seg.as_str() {
                        "Ok" | "Err" | "Some" => seg,
                        _ => format!(".{seg}"),
                    };
                    Ok(Expr::Call { callee, args })
                } else if seg == "None" {
                    Ok(Expr::Ident("None".into()))
                } else if seg == "Ok" {
                    Ok(Expr::Call {
                        callee: "Ok".into(),
                        args: Vec::new(),
                    })
                } else {
                    Ok(Expr::Path(String::new(), seg))
                }
            }
            TokenKind::Ident(name) => {
                self.bump();
                if allow_struct
                    && name.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false)
                    && self.at(&TokenKind::LBrace)
                {
                    self.bump();
                    let mut fields = Vec::new();
                    while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                        let fname = self.expect_ident("struct field name")?;
                        self.expect(&TokenKind::Colon, "`:`")?;
                        let val = self.parse_expr(true)?;
                        fields.push((fname, val));
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RBrace, "`}`")?;
                    Ok(Expr::StructLit { name, fields })
                } else {
                    Ok(Expr::Ident(name))
                }
            }
            other => Err(self.err(format!("unexpected token in expression: {other:?}"))),
        }
    }

    fn parse_if(&mut self) -> Result<Expr, String> {
        self.expect(&TokenKind::If, "`if`")?;
        let cond = self.parse_expr(false)?;
        let then_branch = self.parse_block_mode(true)?;
        let else_branch = if self.eat(&TokenKind::Else) {
            if self.at(&TokenKind::If) {
                Some(Box::new(self.parse_if()?))
            } else {
                Some(Box::new(Expr::Block(self.parse_block_mode(true)?)))
            }
        } else {
            None
        };
        Ok(Expr::If {
            cond: Box::new(cond),
            then_branch,
            else_branch,
        })
    }

    fn parse_match(&mut self) -> Result<Expr, String> {
        self.expect(&TokenKind::Match, "`match`")?;
        let scrutinee = self.parse_expr(false)?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut arms = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            let pat = self.parse_pattern()?;
            self.expect(&TokenKind::FatArrow, "`=>`")?;
            let body = self.parse_expr(true)?;
            arms.push(MatchArm { pat, body });
            self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms,
        })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, String> {
        match self.peek().kind.clone() {
            TokenKind::StrLit(s) => {
                self.bump();
                Ok(Pattern::Str(s))
            }
            TokenKind::IntLit(v) => {
                self.bump();
                Ok(Pattern::Int(v))
            }
            TokenKind::Minus => {
                self.bump();
                if let TokenKind::IntLit(v) = self.peek().kind {
                    self.bump();
                    Ok(Pattern::Int(-v))
                } else {
                    Err(self.err("expected integer after `-` in pattern"))
                }
            }
            TokenKind::True => {
                self.bump();
                Ok(Pattern::Bool(true))
            }
            TokenKind::False => {
                self.bump();
                Ok(Pattern::Bool(false))
            }
            TokenKind::Dot => {
                self.bump();
                let variant = self.expect_ident("variant name")?;
                let binds = self.parse_pat_binds()?;
                Ok(Pattern::Variant {
                    enum_name: None,
                    variant,
                    binds,
                })
            }
            TokenKind::Ident(name) => {
                self.bump();
                if name == "_" {
                    return Ok(Pattern::Wildcard);
                }
                if self.eat(&TokenKind::Dot) {
                    let variant = self.expect_ident("variant name")?;
                    let binds = self.parse_pat_binds()?;
                    Ok(Pattern::Variant {
                        enum_name: Some(name),
                        variant,
                        binds,
                    })
                } else if matches!(name.as_str(), "Ok" | "Err" | "Some" | "None") {
                    let binds = self.parse_pat_binds()?;
                    Ok(Pattern::Variant {
                        enum_name: None,
                        variant: name,
                        binds,
                    })
                } else {
                    Ok(Pattern::Ident(name))
                }
            }
            other => Err(self.err(format!("unexpected token in pattern: {other:?}"))),
        }
    }

    fn parse_pat_binds(&mut self) -> Result<Vec<String>, String> {
        let mut binds = Vec::new();
        if self.eat(&TokenKind::LParen) {
            while !self.at(&TokenKind::RParen) && !self.at(&TokenKind::Eof) {
                binds.push(self.expect_ident("pattern binding")?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "`)`")?;
        }
        Ok(binds)
    }
}

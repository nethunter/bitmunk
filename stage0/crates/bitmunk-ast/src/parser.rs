use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ast::*;
use crate::lexer::{lex, LexError, Lexer};
use crate::token::{Span, TaggedStrSegment, Token, TokenKind};

#[derive(Debug, Clone, PartialEq, Error, Serialize, Deserialize)]
pub enum ParseError {
    #[error(transparent)]
    Lex(#[from] LexError),
    #[error("unexpected token {found} at {line}:{col}; expected {expected}", line = .span.line, col = .span.col)]
    UnexpectedToken {
        expected: String,
        found: String,
        span: Span,
    },
    #[error("invalid syntax: {message} at {line}:{col}", line = .span.line, col = .span.col)]
    InvalidSyntax { message: String, span: Span },
}

pub fn parse(src: &str, file_id: u32) -> Result<Module, ParseError> {
    let tokens = lex(src, file_id)?;
    let mut parser = Parser::new(tokens, file_id);
    parser.parse_module()
}

pub fn parse_expr_str(src: &str, file_id: u32) -> Result<Expr, ParseError> {
    let tokens = lex(src, file_id)?;
    let mut parser = Parser::new(tokens, file_id);
    let expr = parser.parse_expr(true)?;
    if !parser.check_eof() {
        let tok = parser.peek();
        return Err(ParseError::UnexpectedToken {
            expected: "end of expression".to_string(),
            found: format!("{:?}", tok.kind),
            span: tok.span,
        });
    }
    Ok(expr)
}

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    file_id: u32,
}

impl Parser {
    pub fn new(tokens: Vec<Token>, file_id: u32) -> Self {
        Self {
            tokens,
            pos: 0,
            file_id,
        }
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("token stream always ends with Eof"))
    }

    fn peek_at(&self, offset: usize) -> &Token {
        self.tokens
            .get(self.pos + offset)
            .unwrap_or_else(|| self.tokens.last().expect("token stream always ends with Eof"))
    }

    fn check_eof(&self) -> bool {
        matches!(self.peek().kind, TokenKind::Eof)
    }

    fn bump(&mut self) -> Token {
        let tok = self.peek().clone();
        if !matches!(tok.kind, TokenKind::Eof) {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if &self.peek().kind == kind {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, label: &str) -> Result<Token, ParseError> {
        if &self.peek().kind == kind {
            Ok(self.bump())
        } else {
            let tok = self.peek();
            Err(ParseError::UnexpectedToken {
                expected: label.to_string(),
                found: format!("{:?}", tok.kind),
                span: tok.span,
            })
        }
    }

    fn expect_plain_ident(&mut self) -> Result<(String, Span), ParseError> {
        match self.peek().kind.clone() {
            TokenKind::Ident(name) => {
                let tok = self.bump();
                Ok((name, tok.span))
            }
            _ => {
                let tok = self.peek();
                Err(ParseError::UnexpectedToken {
                    expected: "identifier".to_string(),
                    found: format!("{:?}", tok.kind),
                    span: tok.span,
                })
            }
        }
    }

    fn parse_module(&mut self) -> Result<Module, ParseError> {
        let start = self.peek().span;
        let header = if matches!(self.peek().kind, TokenKind::Module) {
            Some(self.parse_module_header()?)
        } else {
            None
        };

        let mut items = Vec::new();
        while !self.check_eof() {
            items.push(self.parse_item()?);
        }

        let end = self.peek().span;
        let span = header
            .as_ref()
            .map(|h| h.span.merge(end))
            .unwrap_or_else(|| start.merge(end));

        Ok(Module {
            header,
            items,
            span,
        })
    }

    fn parse_module_header(&mut self) -> Result<ModuleHeader, ParseError> {
        let start = self.expect(&TokenKind::Module, "`module`")?.span;
        let (path, mut end) = self.parse_mod_path()?;

        let mut uses = Vec::new();
        if self.eat(&TokenKind::Uses) {
            self.expect(&TokenKind::LBrace, "`{`")?;
            while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                let (name, span) = self.expect_plain_ident()?;
                uses.push(Capability { name, span });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        }
        if let TokenKind::Semi = self.peek().kind {
            end = self.bump().span;
        }

        Ok(ModuleHeader {
            path,
            uses,
            span: start.merge(end),
        })
    }

    fn parse_mod_path(&mut self) -> Result<(Vec<String>, Span), ParseError> {
        let (first, first_span) = self.expect_plain_ident()?;
        let mut path = vec![first];
        let mut end = first_span;
        while matches!(self.peek().kind, TokenKind::Dot | TokenKind::ColonColon) {
            // Stop before `.{...}` in imports.
            if matches!(self.peek().kind, TokenKind::Dot)
                && matches!(self.peek_at(1).kind, TokenKind::LBrace)
            {
                break;
            }
            self.bump();
            let (seg, seg_span) = self.expect_plain_ident()?;
            path.push(seg);
            end = seg_span;
        }
        Ok((path, first_span.merge(end)))
    }

    fn parse_attributes(&mut self) -> Result<Vec<Attribute>, ParseError> {
        let mut attrs = Vec::new();
        while self.eat(&TokenKind::At) {
            let start = self.tokens[self.pos - 1].span;
            let (name, mut end) = self.expect_plain_ident()?;
            let mut args = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                    args.push(self.parse_attr_arg()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                end = self.expect(&TokenKind::RParen, "`)`")?.span;
            }
            attrs.push(Attribute {
                name,
                args,
                span: start.merge(end),
            });
        }
        Ok(attrs)
    }

    fn parse_attr_arg(&mut self) -> Result<AttrArg, ParseError> {
        match self.peek().kind.clone() {
            TokenKind::StrLit(s) => {
                self.bump();
                Ok(AttrArg::Str(s))
            }
            TokenKind::IntLit(i) => {
                self.bump();
                Ok(AttrArg::Int(i))
            }
            TokenKind::FloatLit(f) => {
                self.bump();
                Ok(AttrArg::Float(f))
            }
            TokenKind::True => {
                self.bump();
                Ok(AttrArg::Bool(true))
            }
            TokenKind::False => {
                self.bump();
                Ok(AttrArg::Bool(false))
            }
            TokenKind::Minus => {
                self.bump();
                match self.peek().kind.clone() {
                    TokenKind::IntLit(i) => {
                        self.bump();
                        Ok(AttrArg::Int(-i))
                    }
                    TokenKind::FloatLit(f) => {
                        self.bump();
                        Ok(AttrArg::Float(-f))
                    }
                    _ => Err(ParseError::UnexpectedToken {
                        expected: "number after `-`".to_string(),
                        found: format!("{:?}", self.peek().kind),
                        span: self.peek().span,
                    }),
                }
            }
            TokenKind::Ident(name) => {
                self.bump();
                if self.eat(&TokenKind::Eq) || self.eat(&TokenKind::Colon) {
                    let value = self.parse_attr_arg()?;
                    Ok(AttrArg::Named {
                        name,
                        value: Box::new(value),
                    })
                } else {
                    Ok(AttrArg::Ident(name))
                }
            }
            _ => {
                let tok = self.peek();
                Err(ParseError::UnexpectedToken {
                    expected: "attribute argument".to_string(),
                    found: format!("{:?}", tok.kind),
                    span: tok.span,
                })
            }
        }
    }

    fn parse_item(&mut self) -> Result<Item, ParseError> {
        let attrs = self.parse_attributes()?;

        if matches!(self.peek().kind, TokenKind::Import) {
            if !attrs.is_empty() {
                return Err(ParseError::InvalidSyntax {
                    message: "attributes are not allowed on import statements".to_string(),
                    span: attrs[0].span,
                });
            }
            return Ok(Item::Import(self.parse_import()?));
        }

        if matches!(self.peek().kind, TokenKind::Extern) {
            if !attrs.is_empty() {
                return Err(ParseError::InvalidSyntax {
                    message: "attributes are not allowed on extern blocks".to_string(),
                    span: attrs[0].span,
                });
            }
            return Ok(Item::ExternBlock(self.parse_extern_block()?));
        }

        if matches!(self.peek().kind, TokenKind::Test) {
            return Ok(Item::Test(self.parse_test(attrs)?));
        }

        let is_pub = self.eat(&TokenKind::Pub);

        match self.peek().kind {
            TokenKind::Type => Ok(Item::TypeAlias(self.parse_type_alias(attrs, is_pub)?)),
            TokenKind::Struct => Ok(Item::Struct(self.parse_struct(attrs, is_pub)?)),
            TokenKind::Enum => Ok(Item::Enum(self.parse_enum(attrs, is_pub)?)),
            TokenKind::Trait => Ok(Item::Trait(self.parse_trait(attrs, is_pub)?)),
            TokenKind::Impl => {
                if is_pub {
                    return Err(ParseError::InvalidSyntax {
                        message: "`pub` is not allowed on `impl` blocks".to_string(),
                        span: self.peek().span,
                    });
                }
                Ok(Item::Impl(self.parse_impl(attrs)?))
            }
            TokenKind::Fn => Ok(Item::Fn(self.parse_fn(attrs, is_pub)?)),
            _ => {
                let tok = self.peek();
                Err(ParseError::UnexpectedToken {
                    expected: "item declaration (`import`, `type`, `struct`, `enum`, `trait`, `impl`, `extern`, `fn`, `test`)".to_string(),
                    found: format!("{:?}", tok.kind),
                    span: tok.span,
                })
            }
        }
    }

    fn parse_import(&mut self) -> Result<ImportDecl, ParseError> {
        let start = self.expect(&TokenKind::Import, "`import`")?.span;
        let (path, mut end) = self.parse_mod_path()?;
        let mut items = None;
        let mut alias = None;

        if self.eat(&TokenKind::Dot) {
            self.expect(&TokenKind::LBrace, "`{`")?;
            let mut list = Vec::new();
            while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                let (name, _) = self.expect_plain_ident()?;
                list.push(name);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            end = self.expect(&TokenKind::RBrace, "`}`")?.span;
            items = Some(list);
        } else if matches!(&self.peek().kind, TokenKind::Ident(w) if w == "as") {
            self.bump();
            let (a, s) = self.expect_plain_ident()?;
            alias = Some(a);
            end = s;
        }

        if let TokenKind::Semi = self.peek().kind {
            end = self.bump().span;
        }

        Ok(ImportDecl {
            path,
            alias,
            items,
            span: start.merge(end),
        })
    }

    fn parse_type_params(&mut self) -> Result<Vec<TypeParam>, ParseError> {
        if !self.eat(&TokenKind::Lt) {
            return Ok(Vec::new());
        }
        let mut params = Vec::new();
        while !matches!(self.peek().kind, TokenKind::Gt | TokenKind::Eof) {
            let (name, start) = self.expect_plain_ident()?;
            let mut end = start;
            let mut bounds = Vec::new();
            if self.eat(&TokenKind::Colon) {
                loop {
                    let b = self.parse_type_expr()?;
                    end = b.span();
                    bounds.push(b);
                    if !self.eat(&TokenKind::Plus) {
                        break;
                    }
                }
            }
            params.push(TypeParam {
                name,
                bounds,
                span: start.merge(end),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::Gt, "`>`")?;
        Ok(params)
    }

    fn parse_type_alias(
        &mut self,
        attrs: Vec<Attribute>,
        is_pub: bool,
    ) -> Result<TypeAliasDecl, ParseError> {
        let start = self.expect(&TokenKind::Type, "`type`")?.span;
        let (name, _) = self.expect_plain_ident()?;
        let type_params = self.parse_type_params()?;
        self.expect(&TokenKind::Eq, "`=`")?;
        let target = self.parse_type_expr()?;
        let mut end = target.span();
        let where_clause = if self.eat(&TokenKind::Where) {
            let e = self.parse_expr(false)?;
            end = e.span();
            Some(e)
        } else {
            None
        };
        if let TokenKind::Semi = self.peek().kind {
            end = self.bump().span;
        }
        Ok(TypeAliasDecl {
            attrs,
            is_pub,
            name,
            type_params,
            target,
            where_clause,
            span: start.merge(end),
        })
    }

    fn parse_struct(
        &mut self,
        attrs: Vec<Attribute>,
        is_pub: bool,
    ) -> Result<StructDecl, ParseError> {
        let start = self.expect(&TokenKind::Struct, "`struct`")?.span;
        let (name, _) = self.expect_plain_ident()?;
        let type_params = self.parse_type_params()?;
        let fields = self.parse_field_block()?;
        let mut end = self.tokens[self.pos - 1].span;
        let where_clause = if self.eat(&TokenKind::Where) {
            let e = self.parse_expr(false)?;
            end = e.span();
            Some(e)
        } else {
            None
        };
        if let TokenKind::Semi = self.peek().kind {
            end = self.bump().span;
        }
        Ok(StructDecl {
            attrs,
            is_pub,
            name,
            type_params,
            fields,
            where_clause,
            span: start.merge(end),
        })
    }

    fn parse_field_block(&mut self) -> Result<Vec<FieldDecl>, ParseError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let attrs = self.parse_attributes()?;
            let is_pub = self.eat(&TokenKind::Pub);
            let (name, fstart) = self.expect_plain_ident()?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let ty = self.parse_type_expr()?;
            let fend = ty.span();
            fields.push(FieldDecl {
                attrs,
                is_pub,
                name,
                ty,
                span: fstart.merge(fend),
            });
            if !self.eat(&TokenKind::Comma) {
                self.eat(&TokenKind::Semi);
            }
        }
        self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(fields)
    }

    fn parse_enum(&mut self, attrs: Vec<Attribute>, is_pub: bool) -> Result<EnumDecl, ParseError> {
        let start = self.expect(&TokenKind::Enum, "`enum`")?.span;
        let (name, _) = self.expect_plain_ident()?;
        let type_params = self.parse_type_params()?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut variants = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let vattrs = self.parse_attributes()?;
            let (vname, vstart) = self.expect_plain_ident()?;
            let (fields, vend) = if self.eat(&TokenKind::LParen) {
                let mut types = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                    types.push(self.parse_type_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let e = self.expect(&TokenKind::RParen, "`)`")?.span;
                (VariantFields::Tuple(types), e)
            } else if matches!(self.peek().kind, TokenKind::LBrace) {
                let fs = self.parse_field_block()?;
                let e = self.tokens[self.pos - 1].span;
                (VariantFields::Struct(fs), e)
            } else {
                (VariantFields::Unit, vstart)
            };
            variants.push(VariantDecl {
                attrs: vattrs,
                name: vname,
                fields,
                span: vstart.merge(vend),
            });
            if !self.eat(&TokenKind::Comma) {
                self.eat(&TokenKind::Semi);
            }
        }
        let mut end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        let where_clause = if self.eat(&TokenKind::Where) {
            let e = self.parse_expr(false)?;
            end = e.span();
            Some(e)
        } else {
            None
        };
        if let TokenKind::Semi = self.peek().kind {
            end = self.bump().span;
        }
        Ok(EnumDecl {
            attrs,
            is_pub,
            name,
            type_params,
            variants,
            where_clause,
            span: start.merge(end),
        })
    }

    fn parse_trait(
        &mut self,
        attrs: Vec<Attribute>,
        is_pub: bool,
    ) -> Result<TraitDecl, ParseError> {
        let start = self.expect(&TokenKind::Trait, "`trait`")?.span;
        let (name, _) = self.expect_plain_ident()?;
        let type_params = self.parse_type_params()?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut methods = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let mattrs = self.parse_attributes()?;
            let mpub = self.eat(&TokenKind::Pub);
            methods.push(self.parse_fn_sig(mattrs, mpub)?);
            self.eat(&TokenKind::Semi);
        }
        let end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        Ok(TraitDecl {
            attrs,
            is_pub,
            name,
            type_params,
            methods,
            span: start.merge(end),
        })
    }

    fn parse_impl(&mut self, attrs: Vec<Attribute>) -> Result<ImplDecl, ParseError> {
        let start = self.expect(&TokenKind::Impl, "`impl`")?.span;
        let type_params = self.parse_type_params()?;
        let first_ty = self.parse_type_expr()?;
        let (trait_name, target) = if self.eat(&TokenKind::For) {
            let target_ty = self.parse_type_expr()?;
            (Some(first_ty), target_ty)
        } else {
            (None, first_ty)
        };
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut methods = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let mattrs = self.parse_attributes()?;
            let mpub = self.eat(&TokenKind::Pub);
            methods.push(self.parse_fn(mattrs, mpub)?);
        }
        let end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        Ok(ImplDecl {
            attrs,
            type_params,
            trait_name,
            target,
            methods,
            span: start.merge(end),
        })
    }

    fn parse_extern_block(&mut self) -> Result<ExternBlock, ParseError> {
        let start = self.expect(&TokenKind::Extern, "`extern`")?.span;
        let abi = match self.peek().kind.clone() {
            TokenKind::StrLit(s) => {
                self.bump();
                s
            }
            _ => {
                let tok = self.peek();
                return Err(ParseError::UnexpectedToken {
                    expected: "ABI string literal (e.g. \"C\")".to_string(),
                    found: format!("{:?}", tok.kind),
                    span: tok.span,
                });
            }
        };
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fns = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let fattrs = self.parse_attributes()?;
            let fpub = self.eat(&TokenKind::Pub);
            fns.push(self.parse_fn_sig(fattrs, fpub)?);
            self.eat(&TokenKind::Semi);
        }
        let end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        Ok(ExternBlock {
            abi,
            fns,
            span: start.merge(end),
        })
    }

    fn parse_fn_sig(&mut self, attrs: Vec<Attribute>, is_pub: bool) -> Result<FnSig, ParseError> {
        let start = self.expect(&TokenKind::Fn, "`fn`")?.span;
        let (name, _) = self.expect_plain_ident()?;
        let type_params = self.parse_type_params()?;
        let params = self.parse_param_list()?;
        let mut end = self.tokens[self.pos - 1].span;

        let ret_type = if self.eat(&TokenKind::Arrow) {
            let ty = self.parse_type_expr()?;
            end = ty.span();
            Some(ty)
        } else {
            None
        };

        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        loop {
            if self.eat(&TokenKind::Requires) {
                let e = self.parse_expr(false)?;
                end = e.span();
                requires.push(e);
            } else if self.eat(&TokenKind::Ensures) {
                let e = self.parse_expr(false)?;
                end = e.span();
                ensures.push(e);
            } else {
                break;
            }
        }

        Ok(FnSig {
            attrs,
            is_pub,
            name,
            type_params,
            params,
            ret_type,
            requires,
            ensures,
            span: start.merge(end),
        })
    }

    fn parse_param_list(&mut self) -> Result<Vec<Param>, ParseError> {
        self.expect(&TokenKind::LParen, "`(`")?;
        let mut params = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
            if matches!(self.peek().kind, TokenKind::SelfLower) {
                let stok = self.bump();
                let ty = if self.eat(&TokenKind::Colon) {
                    self.parse_type_expr()?
                } else {
                    TypeExpr::Named {
                        path: vec!["Self".to_string()],
                        args: Vec::new(),
                        span: stok.span,
                    }
                };
                let end = ty.span();
                params.push(Param {
                    name: "self".to_string(),
                    ty,
                    is_self: true,
                    span: stok.span.merge(end),
                });
            } else {
                let (name, pstart) = self.expect_plain_ident()?;
                self.expect(&TokenKind::Colon, "`:`")?;
                let ty = self.parse_type_expr()?;
                let end = ty.span();
                params.push(Param {
                    name,
                    ty,
                    is_self: false,
                    span: pstart.merge(end),
                });
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)`")?;
        Ok(params)
    }

    fn parse_fn(&mut self, attrs: Vec<Attribute>, is_pub: bool) -> Result<FnDecl, ParseError> {
        let sig = self.parse_fn_sig(attrs, is_pub)?;
        let body = self.parse_block()?;
        let span = sig.span.merge(body.span);
        Ok(FnDecl { sig, body, span })
    }

    fn parse_test(&mut self, mut attrs: Vec<Attribute>) -> Result<TestDecl, ParseError> {
        let start = self.expect(&TokenKind::Test, "`test`")?.span;
        let name = match self.peek().kind.clone() {
            TokenKind::StrLit(s) => {
                self.bump();
                s
            }
            _ => {
                let tok = self.peek();
                return Err(ParseError::UnexpectedToken {
                    expected: "test name string literal".to_string(),
                    found: format!("{:?}", tok.kind),
                    span: tok.span,
                });
            }
        };

        // Also allow attributes after the test name: `test "name" @live_ai ... { ... }`
        let post_attrs = self.parse_attributes()?;
        attrs.extend(post_attrs);

        let mut mocks = Vec::new();
        if self.eat(&TokenKind::With) {
            self.expect(&TokenKind::Mock, "`mock`")?;
            self.expect(&TokenKind::LBrace, "`{`")?;
            while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                let mstart = self.peek().span;
                let kind = if self.eat(&TokenKind::Decide) {
                    MockKind::Decide
                } else if self.eat(&TokenKind::Answer) {
                    MockKind::Answer
                } else {
                    let tok = self.peek();
                    return Err(ParseError::UnexpectedToken {
                        expected: "`decide` or `answer`".to_string(),
                        found: format!("{:?}", tok.kind),
                        span: tok.span,
                    });
                };
                self.expect(&TokenKind::Lt, "`<`")?;
                let target_type = self.parse_type_expr()?;
                self.expect(&TokenKind::Gt, "`>`")?;
                self.expect(&TokenKind::FatArrow, "`=>`")?;
                let handler = self.parse_expr(true)?;
                let mend = handler.span();
                mocks.push(MockArm {
                    kind,
                    target_type,
                    handler,
                    span: mstart.merge(mend),
                });
                if !self.eat(&TokenKind::Comma) {
                    self.eat(&TokenKind::Semi);
                }
            }
            self.expect(&TokenKind::RBrace, "`}`")?;
        }

        let body = self.parse_block()?;
        let span = start.merge(body.span);
        Ok(TestDecl {
            attrs,
            name,
            mocks,
            body,
            span,
        })
    }

    fn parse_type_expr(&mut self) -> Result<TypeExpr, ParseError> {
        let start = self.peek().span;
        match self.peek().kind.clone() {
            TokenKind::LParen => {
                self.bump();
                if self.eat(&TokenKind::RParen) {
                    let end = self.tokens[self.pos - 1].span;
                    return Ok(TypeExpr::Unit(start.merge(end)));
                }
                let mut elems = vec![self.parse_type_expr()?];
                while self.eat(&TokenKind::Comma) {
                    if matches!(self.peek().kind, TokenKind::RParen) {
                        break;
                    }
                    elems.push(self.parse_type_expr()?);
                }
                let end = self.expect(&TokenKind::RParen, "`)`")?.span;
                if elems.len() == 1 {
                    Ok(elems.into_iter().next().unwrap())
                } else {
                    Ok(TypeExpr::Tuple {
                        elems,
                        span: start.merge(end),
                    })
                }
            }
            TokenKind::LBracket => {
                self.bump();
                let elem = self.parse_type_expr()?;
                let end = self.expect(&TokenKind::RBracket, "`]`")?.span;
                Ok(TypeExpr::List {
                    elem: Box::new(elem),
                    span: start.merge(end),
                })
            }
            TokenKind::Fn => {
                self.bump();
                self.expect(&TokenKind::LParen, "`(`")?;
                let mut params = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                    params.push(self.parse_type_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, "`)`")?;
                self.expect(&TokenKind::Arrow, "`->`")?;
                let ret = self.parse_type_expr()?;
                let end = ret.span();
                Ok(TypeExpr::Fn {
                    params,
                    ret: Box::new(ret),
                    span: start.merge(end),
                })
            }
            TokenKind::IntLit(val) => {
                self.bump();
                if self.eat(&TokenKind::DotDot) {
                    let (end_val, end_span) = self.expect_signed_int()?;
                    Ok(TypeExpr::Range {
                        start: val,
                        end: end_val,
                        span: start.merge(end_span),
                    })
                } else {
                    Ok(TypeExpr::ConstInt {
                        value: val,
                        span: start,
                    })
                }
            }
            TokenKind::Minus => {
                let (val, end_span) = self.expect_signed_int()?;
                if self.eat(&TokenKind::DotDot) {
                    let (end_val, r_end) = self.expect_signed_int()?;
                    Ok(TypeExpr::Range {
                        start: val,
                        end: end_val,
                        span: start.merge(r_end),
                    })
                } else {
                    Ok(TypeExpr::ConstInt {
                        value: val,
                        span: start.merge(end_span),
                    })
                }
            }
            TokenKind::Ident(first) => {
                self.bump();
                let mut path = vec![first];
                let mut end = start;
                while matches!(self.peek().kind, TokenKind::Dot | TokenKind::ColonColon) {
                    self.bump();
                    let (seg, sspan) = self.expect_plain_ident()?;
                    path.push(seg);
                    end = sspan;
                }
                let mut args = Vec::new();
                if self.eat(&TokenKind::Lt) {
                    while !matches!(self.peek().kind, TokenKind::Gt | TokenKind::Eof) {
                        args.push(self.parse_type_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    end = self.expect(&TokenKind::Gt, "`>`")?.span;
                }
                Ok(TypeExpr::Named {
                    path,
                    args,
                    span: start.merge(end),
                })
            }
            _ => {
                let tok = self.peek();
                Err(ParseError::UnexpectedToken {
                    expected: "type expression".to_string(),
                    found: format!("{:?}", tok.kind),
                    span: tok.span,
                })
            }
        }
    }

    fn expect_signed_int(&mut self) -> Result<(i128, Span), ParseError> {
        let neg = self.eat(&TokenKind::Minus);
        let start = if neg {
            self.tokens[self.pos - 1].span
        } else {
            self.peek().span
        };
        match self.peek().kind.clone() {
            TokenKind::IntLit(v) => {
                let end = self.bump().span;
                Ok((if neg { -v } else { v }, start.merge(end)))
            }
            _ => {
                let tok = self.peek();
                Err(ParseError::UnexpectedToken {
                    expected: "integer literal".to_string(),
                    found: format!("{:?}", tok.kind),
                    span: tok.span,
                })
            }
        }
    }

    fn parse_block(&mut self) -> Result<Block, ParseError> {
        let start = self.expect(&TokenKind::LBrace, "`{`")?.span;
        let mut stmts = Vec::new();
        let mut tail = None;

        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            if self.eat(&TokenKind::Semi) {
                continue;
            }
            match self.peek().kind {
                TokenKind::Let => stmts.push(self.parse_let_stmt()?),
                TokenKind::Return => stmts.push(self.parse_return_stmt()?),
                TokenKind::While => stmts.push(self.parse_while_stmt()?),
                TokenKind::For => stmts.push(self.parse_for_stmt()?),
                TokenKind::Break => {
                    let s = self.bump().span;
                    let end = if self.eat(&TokenKind::Semi) {
                        self.tokens[self.pos - 1].span
                    } else {
                        s
                    };
                    stmts.push(Stmt::Break {
                        span: s.merge(end),
                    });
                }
                TokenKind::Continue => {
                    let s = self.bump().span;
                    let end = if self.eat(&TokenKind::Semi) {
                        self.tokens[self.pos - 1].span
                    } else {
                        s
                    };
                    stmts.push(Stmt::Continue {
                        span: s.merge(end),
                    });
                }
                TokenKind::Defer => stmts.push(self.parse_defer_stmt()?),
                _ => {
                    let expr = self.parse_expr(true)?;
                    if self.eat(&TokenKind::Eq) {
                        let value = self.parse_expr(true)?;
                        let end = if self.eat(&TokenKind::Semi) {
                            self.tokens[self.pos - 1].span
                        } else {
                            value.span()
                        };
                        let span = expr.span().merge(end);
                        stmts.push(Stmt::Assign {
                            target: expr,
                            value,
                            span,
                        });
                    } else if self.eat(&TokenKind::Semi) {
                        let end = self.tokens[self.pos - 1].span;
                        let span = expr.span().merge(end);
                        stmts.push(Stmt::Expr {
                            expr,
                            has_semi: true,
                            span,
                        });
                    } else if matches!(self.peek().kind, TokenKind::RBrace) {
                        tail = Some(Box::new(expr));
                        break;
                    } else if expr_ends_with_block(&expr) {
                        let span = expr.span();
                        stmts.push(Stmt::Expr {
                            expr,
                            has_semi: false,
                            span,
                        });
                    } else {
                        let tok = self.peek();
                        return Err(ParseError::UnexpectedToken {
                            expected: "`;`, `=`, or `}`".to_string(),
                            found: format!("{:?}", tok.kind),
                            span: tok.span,
                        });
                    }
                }
            }
        }

        let end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        Ok(Block {
            stmts,
            tail,
            span: start.merge(end),
        })
    }

    fn parse_let_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::Let, "`let`")?.span;
        let is_mut = self.eat(&TokenKind::Mut);
        let pattern = self.parse_pattern()?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "`=`")?;
        let value = self.parse_expr(true)?;
        let end = if self.eat(&TokenKind::Semi) {
            self.tokens[self.pos - 1].span
        } else {
            value.span()
        };
        Ok(Stmt::Let {
            is_mut,
            pattern,
            ty,
            value,
            span: start.merge(end),
        })
    }

    fn parse_return_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::Return, "`return`")?.span;
        let value = if matches!(self.peek().kind, TokenKind::Semi | TokenKind::RBrace) {
            None
        } else {
            Some(self.parse_expr(true)?)
        };
        let end = if self.eat(&TokenKind::Semi) {
            self.tokens[self.pos - 1].span
        } else {
            value.as_ref().map(|e| e.span()).unwrap_or(start)
        };
        Ok(Stmt::Return {
            value,
            span: start.merge(end),
        })
    }

    fn parse_while_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::While, "`while`")?.span;
        let cond = self.parse_expr(false)?;
        let body = self.parse_block()?;
        let span = start.merge(body.span);
        Ok(Stmt::While { cond, body, span })
    }

    fn parse_for_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::For, "`for`")?.span;
        let pattern = self.parse_pattern()?;
        self.expect(&TokenKind::In, "`in`")?;
        let iter = self.parse_expr(false)?;
        let body = self.parse_block()?;
        let span = start.merge(body.span);
        Ok(Stmt::For {
            pattern,
            iter,
            body,
            span,
        })
    }

    fn parse_defer_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start = self.expect(&TokenKind::Defer, "`defer`")?.span;
        let body = if matches!(self.peek().kind, TokenKind::LBrace) {
            self.parse_block()?
        } else {
            let expr = self.parse_expr(true)?;
            let end = if self.eat(&TokenKind::Semi) {
                self.tokens[self.pos - 1].span
            } else {
                expr.span()
            };
            let span = expr.span().merge(end);
            Block {
                stmts: vec![Stmt::Expr {
                    expr,
                    has_semi: true,
                    span,
                }],
                tail: None,
                span,
            }
        };
        let span = start.merge(body.span);
        Ok(Stmt::Defer { body, span })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, ParseError> {
        let start = self.peek().span;
        match self.peek().kind.clone() {
            TokenKind::LParen => {
                self.bump();
                let mut elems = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                    elems.push(self.parse_pattern()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RParen, "`)`")?.span;
                Ok(Pattern::Tuple {
                    elems,
                    span: start.merge(end),
                })
            }
            TokenKind::IntLit(v) => {
                self.bump();
                Ok(Pattern::Lit {
                    lit: Literal::Int(v),
                    span: start,
                })
            }
            TokenKind::Minus => {
                self.bump();
                match self.peek().kind.clone() {
                    TokenKind::IntLit(v) => {
                        let end = self.bump().span;
                        Ok(Pattern::Lit {
                            lit: Literal::Int(-v),
                            span: start.merge(end),
                        })
                    }
                    TokenKind::FloatLit(f) => {
                        let end = self.bump().span;
                        Ok(Pattern::Lit {
                            lit: Literal::Float(-f),
                            span: start.merge(end),
                        })
                    }
                    _ => Err(ParseError::UnexpectedToken {
                        expected: "number in pattern".to_string(),
                        found: format!("{:?}", self.peek().kind),
                        span: self.peek().span,
                    }),
                }
            }
            TokenKind::FloatLit(f) => {
                self.bump();
                Ok(Pattern::Lit {
                    lit: Literal::Float(f),
                    span: start,
                })
            }
            TokenKind::DecimalLit(d) => {
                self.bump();
                Ok(Pattern::Lit {
                    lit: Literal::Decimal(d),
                    span: start,
                })
            }
            TokenKind::StrLit(s) => {
                self.bump();
                Ok(Pattern::Lit {
                    lit: Literal::Str(s),
                    span: start,
                })
            }
            TokenKind::CharLit(c) => {
                self.bump();
                Ok(Pattern::Lit {
                    lit: Literal::Char(c),
                    span: start,
                })
            }
            TokenKind::True => {
                self.bump();
                Ok(Pattern::Lit {
                    lit: Literal::Bool(true),
                    span: start,
                })
            }
            TokenKind::False => {
                self.bump();
                Ok(Pattern::Lit {
                    lit: Literal::Bool(false),
                    span: start,
                })
            }
            TokenKind::Ident(name) => {
                self.bump();
                if name == "_" {
                    return Ok(Pattern::Wildcard(start));
                }
                let mut path = vec![name.clone()];
                let mut end = start;
                let mut is_path = false;
                while self.eat(&TokenKind::ColonColon) {
                    is_path = true;
                    let (seg, sspan) = self.expect_plain_ident()?;
                    path.push(seg);
                    end = sspan;
                }
                if self.eat(&TokenKind::LParen) {
                    let mut fields = Vec::new();
                    while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                        fields.push(self.parse_pattern()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    end = self.expect(&TokenKind::RParen, "`)`")?.span;
                    Ok(Pattern::Variant {
                        path,
                        fields: PatternFields::Tuple(fields),
                        span: start.merge(end),
                    })
                } else if self.eat(&TokenKind::LBrace) {
                    let mut fields = Vec::new();
                    while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
                        let (fname, fspan) = self.expect_plain_ident()?;
                        let pat = if self.eat(&TokenKind::Colon) {
                            self.parse_pattern()?
                        } else {
                            Pattern::Ident {
                                name: fname.clone(),
                                span: fspan,
                            }
                        };
                        fields.push((fname, pat));
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    end = self.expect(&TokenKind::RBrace, "`}`")?.span;
                    Ok(Pattern::Variant {
                        path,
                        fields: PatternFields::Struct(fields),
                        span: start.merge(end),
                    })
                } else if is_path {
                    Ok(Pattern::Variant {
                        path,
                        fields: PatternFields::Unit,
                        span: start.merge(end),
                    })
                } else {
                    Ok(Pattern::Ident { name, span: start })
                }
            }
            _ => {
                let tok = self.peek();
                Err(ParseError::UnexpectedToken {
                    expected: "pattern".to_string(),
                    found: format!("{:?}", tok.kind),
                    span: tok.span,
                })
            }
        }
    }

    fn parse_expr(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        self.parse_or(allow_struct_lit)
    }

    fn parse_or(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_and(allow_struct_lit)?;
        while self.eat(&TokenKind::OrOr) {
            let rhs = self.parse_and(allow_struct_lit)?;
            let span = lhs.span().merge(rhs.span());
            lhs = Expr::Binary {
                op: BinOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_cmp(allow_struct_lit)?;
        while self.eat(&TokenKind::AndAnd) {
            let rhs = self.parse_cmp(allow_struct_lit)?;
            let span = lhs.span().merge(rhs.span());
            lhs = Expr::Binary {
                op: BinOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_cmp(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_range(allow_struct_lit)?;
        loop {
            let op = match self.peek().kind {
                TokenKind::EqEq => BinOp::Eq,
                TokenKind::BangEq => BinOp::Neq,
                TokenKind::Lt => BinOp::Lt,
                TokenKind::LtEq => BinOp::LtEq,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::GtEq => BinOp::GtEq,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_range(allow_struct_lit)?;
            let span = lhs.span().merge(rhs.span());
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_range(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        let lhs = self.parse_add(allow_struct_lit)?;
        if self.eat(&TokenKind::DotDot) {
            let rhs = self.parse_add(allow_struct_lit)?;
            let span = lhs.span().merge(rhs.span());
            return Ok(Expr::Range {
                start: Box::new(lhs),
                end: Box::new(rhs),
                span,
            });
        }
        Ok(lhs)
    }

    fn parse_add(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_mul(allow_struct_lit)?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_mul(allow_struct_lit)?;
            let span = lhs.span().merge(rhs.span());
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_unary(allow_struct_lit)?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Mod,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_unary(allow_struct_lit)?;
            let span = lhs.span().merge(rhs.span());
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        match self.peek().kind {
            TokenKind::Minus => {
                let start = self.bump().span;
                let expr = self.parse_unary(allow_struct_lit)?;
                let span = start.merge(expr.span());
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(expr),
                    span,
                })
            }
            TokenKind::Bang => {
                let start = self.bump().span;
                let expr = self.parse_unary(allow_struct_lit)?;
                let span = start.merge(expr.span());
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(expr),
                    span,
                })
            }
            _ => self.parse_postfix(allow_struct_lit),
        }
    }

    /// Attempts to parse `<Type1, Type2, ...>` only when followed by `(` or (if `allow_struct_lit`) `{`.
    /// On failure, rewinds parser state cleanly so `<` stays a binary comparison operator.
    fn try_parse_type_args(&mut self, allow_struct_lit: bool) -> Option<Vec<TypeExpr>> {
        if !matches!(self.peek().kind, TokenKind::Lt) {
            return None;
        }
        let saved = self.pos;
        self.bump();
        let mut args = Vec::new();
        loop {
            match self.parse_type_expr() {
                Ok(ty) => args.push(ty),
                Err(_) => {
                    self.pos = saved;
                    return None;
                }
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
            if matches!(self.peek().kind, TokenKind::Gt) {
                break;
            }
        }
        if !self.eat(&TokenKind::Gt) {
            self.pos = saved;
            return None;
        }
        let next_ok = matches!(self.peek().kind, TokenKind::LParen)
            || (allow_struct_lit && matches!(self.peek().kind, TokenKind::LBrace));
        if !next_ok || args.is_empty() {
            self.pos = saved;
            return None;
        }
        Some(args)
    }

    fn parse_call_args(&mut self) -> Result<(Vec<Expr>, Span), ParseError> {
        self.expect(&TokenKind::LParen, "`(`")?;
        let mut args = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
            args.push(self.parse_expr(true)?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let end = self.expect(&TokenKind::RParen, "`)`")?.span;
        Ok((args, end))
    }

    fn parse_struct_lit_fields(&mut self) -> Result<(Vec<StructLitField>, Span), ParseError> {
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let (name, fstart) = self.expect_plain_ident()?;
            let (value, fend) = if self.eat(&TokenKind::Colon) {
                let v = self.parse_expr(true)?;
                let e = v.span();
                (v, e)
            } else {
                // Shorthand field init: `Foo { x }` -> `Foo { x: x }`
                (
                    Expr::Ident {
                        name: name.clone(),
                        span: fstart,
                    },
                    fstart,
                )
            };
            fields.push(StructLitField {
                name,
                value,
                span: fstart.merge(fend),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        Ok((fields, end))
    }

    fn parse_postfix(&mut self, allow_struct_lit: bool) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary(allow_struct_lit)?;

        loop {
            match self.peek().kind {
                TokenKind::Dot => {
                    self.bump();
                    let (member, mspan) = self.expect_plain_ident()?;
                    if let Some(type_args) = self.try_parse_type_args(false) {
                        let (args, end) = self.parse_call_args()?;
                        let span = expr.span().merge(end);
                        expr = Expr::MethodCall {
                            receiver: Box::new(expr),
                            method: member,
                            type_args,
                            args,
                            span,
                        };
                    } else if matches!(self.peek().kind, TokenKind::LParen) {
                        let (args, end) = self.parse_call_args()?;
                        let span = expr.span().merge(end);
                        expr = Expr::MethodCall {
                            receiver: Box::new(expr),
                            method: member,
                            type_args: Vec::new(),
                            args,
                            span,
                        };
                    } else {
                        let span = expr.span().merge(mspan);
                        expr = Expr::Field {
                            object: Box::new(expr),
                            field: member,
                            span,
                        };
                    }
                }
                TokenKind::LParen => {
                    let (args, end) = self.parse_call_args()?;
                    let span = expr.span().merge(end);
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        type_args: Vec::new(),
                        args,
                        span,
                    };
                }
                TokenKind::Lt if matches!(expr, Expr::Ident { .. } | Expr::Path { .. }) => {
                    if let Some(type_args) = self.try_parse_type_args(allow_struct_lit) {
                        if matches!(self.peek().kind, TokenKind::LParen) {
                            let (args, end) = self.parse_call_args()?;
                            let span = expr.span().merge(end);
                            expr = Expr::Call {
                                callee: Box::new(expr),
                                type_args,
                                args,
                                span,
                            };
                        } else if allow_struct_lit && matches!(self.peek().kind, TokenKind::LBrace)
                        {
                            let (path, start) = match expr {
                                Expr::Ident { name, span } => (vec![name], span),
                                Expr::Path { segments, span } => (segments, span),
                                _ => unreachable!(),
                            };
                            let (fields, end) = self.parse_struct_lit_fields()?;
                            expr = Expr::StructLit {
                                path,
                                type_args,
                                fields,
                                span: start.merge(end),
                            };
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                TokenKind::LBrace
                    if allow_struct_lit
                        && matches!(expr, Expr::Ident { .. } | Expr::Path { .. }) =>
                {
                    let (path, start) = match expr {
                        Expr::Ident { name, span } => (vec![name], span),
                        Expr::Path { segments, span } => (segments, span),
                        _ => unreachable!(),
                    };
                    let (fields, end) = self.parse_struct_lit_fields()?;
                    expr = Expr::StructLit {
                        path,
                        type_args: Vec::new(),
                        fields,
                        span: start.merge(end),
                    };
                }
                TokenKind::LBracket => {
                    self.bump();
                    let index = self.parse_expr(true)?;
                    let end = self.expect(&TokenKind::RBracket, "`]`")?.span;
                    let span = expr.span().merge(end);
                    expr = Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(index),
                        span,
                    };
                }
                TokenKind::Question => {
                    let end = self.bump().span;
                    let span = expr.span().merge(end);
                    expr = Expr::Try {
                        expr: Box::new(expr),
                        span,
                    };
                }
                _ => break,
            }
        }

        Ok(expr)
    }

    fn parse_optional_timeout(&mut self) -> Result<Option<(Box<Expr>, Span)>, ParseError> {
        if self.eat(&TokenKind::Timeout) {
            self.expect(&TokenKind::LParen, "`(`")?;
            let expr = self.parse_expr(true)?;
            let end = self.expect(&TokenKind::RParen, "`)`")?.span;
            Ok(Some((Box::new(expr), end)))
        } else {
            Ok(None)
        }
    }

    fn parse_primary(&mut self, _allow_struct_lit: bool) -> Result<Expr, ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::IntLit(v) => {
                self.bump();
                Ok(Expr::Lit {
                    lit: Literal::Int(v),
                    span: tok.span,
                })
            }
            TokenKind::FloatLit(v) => {
                self.bump();
                Ok(Expr::Lit {
                    lit: Literal::Float(v),
                    span: tok.span,
                })
            }
            TokenKind::DecimalLit(d) => {
                self.bump();
                Ok(Expr::Lit {
                    lit: Literal::Decimal(d),
                    span: tok.span,
                })
            }
            TokenKind::DurationLit(ns) => {
                self.bump();
                Ok(Expr::Lit {
                    lit: Literal::Duration(ns),
                    span: tok.span,
                })
            }
            TokenKind::StrLit(s) => {
                self.bump();
                Ok(Expr::Lit {
                    lit: Literal::Str(s),
                    span: tok.span,
                })
            }
            TokenKind::CharLit(c) => {
                self.bump();
                Ok(Expr::Lit {
                    lit: Literal::Char(c),
                    span: tok.span,
                })
            }
            TokenKind::True => {
                self.bump();
                Ok(Expr::Lit {
                    lit: Literal::Bool(true),
                    span: tok.span,
                })
            }
            TokenKind::False => {
                self.bump();
                Ok(Expr::Lit {
                    lit: Literal::Bool(false),
                    span: tok.span,
                })
            }
            TokenKind::TaggedStr { tag, segments } => {
                self.bump();
                let mut parts = Vec::with_capacity(segments.len());
                for seg in segments {
                    match seg {
                        TaggedStrSegment::Lit(s) => parts.push(TaggedInterpPart::Lit(s)),
                        TaggedStrSegment::ExprSrc {
                            src,
                            offset,
                            line,
                            col,
                        } => {
                            let sub_tokens =
                                Lexer::with_offset(&src, self.file_id, offset, line, col)
                                    .tokenize()?;
                            let mut sub_parser = Parser::new(sub_tokens, self.file_id);
                            let sub_expr = sub_parser.parse_expr(true)?;
                            if !sub_parser.check_eof() {
                                let bad = sub_parser.peek();
                                return Err(ParseError::UnexpectedToken {
                                    expected: "end of interpolation expression".to_string(),
                                    found: format!("{:?}", bad.kind),
                                    span: bad.span,
                                });
                            }
                            parts.push(TaggedInterpPart::Expr(sub_expr));
                        }
                    }
                }
                Ok(Expr::TaggedStr {
                    tag,
                    parts,
                    span: tok.span,
                })
            }
            TokenKind::SelfLower => {
                self.bump();
                Ok(Expr::Ident {
                    name: "self".to_string(),
                    span: tok.span,
                })
            }
            TokenKind::Ident(first) => {
                self.bump();
                if matches!(self.peek().kind, TokenKind::ColonColon) {
                    let mut segments = vec![first];
                    let mut end = tok.span;
                    while self.eat(&TokenKind::ColonColon) {
                        let (seg, sspan) = self.expect_plain_ident()?;
                        segments.push(seg);
                        end = sspan;
                    }
                    Ok(Expr::Path {
                        segments,
                        span: tok.span.merge(end),
                    })
                } else {
                    Ok(Expr::Ident {
                        name: first,
                        span: tok.span,
                    })
                }
            }
            TokenKind::LParen => {
                self.bump();
                if self.eat(&TokenKind::RParen) {
                    let end = self.tokens[self.pos - 1].span;
                    return Ok(Expr::Tuple {
                        elems: Vec::new(),
                        span: tok.span.merge(end),
                    });
                }
                let first = self.parse_expr(true)?;
                if self.eat(&TokenKind::Comma) {
                    let mut elems = vec![first];
                    while !matches!(self.peek().kind, TokenKind::RParen | TokenKind::Eof) {
                        elems.push(self.parse_expr(true)?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let end = self.expect(&TokenKind::RParen, "`)`")?.span;
                    Ok(Expr::Tuple {
                        elems,
                        span: tok.span.merge(end),
                    })
                } else {
                    self.expect(&TokenKind::RParen, "`)`")?;
                    Ok(first)
                }
            }
            TokenKind::LBracket => {
                self.bump();
                let mut elems = Vec::new();
                while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
                    elems.push(self.parse_expr(true)?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RBracket, "`]`")?.span;
                Ok(Expr::List {
                    elems,
                    span: tok.span.merge(end),
                })
            }
            TokenKind::LBrace => {
                let block = self.parse_block()?;
                Ok(Expr::Block(block))
            }
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Match => self.parse_match_expr(),
            TokenKind::Fn => self.parse_closure_expr(),
            TokenKind::Decide => self.parse_decide_expr(),
            TokenKind::Answer => self.parse_answer_expr(),
            TokenKind::Par => self.parse_par_expr(),
            TokenKind::ParMap => self.parse_par_map_expr(),
            TokenKind::Race => self.parse_race_expr(),
            _ => Err(ParseError::UnexpectedToken {
                expected: "expression".to_string(),
                found: format!("{:?}", tok.kind),
                span: tok.span,
            }),
        }
    }

    fn parse_if_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::If, "`if`")?.span;
        let cond = self.parse_expr(false)?;
        let then_branch = self.parse_block()?;
        let mut end = then_branch.span;
        let else_branch = if self.eat(&TokenKind::Else) {
            if matches!(self.peek().kind, TokenKind::If) {
                let e = self.parse_if_expr()?;
                end = e.span();
                Some(Box::new(e))
            } else {
                let b = self.parse_block()?;
                end = b.span;
                Some(Box::new(Expr::Block(b)))
            }
        } else {
            None
        };
        Ok(Expr::If {
            cond: Box::new(cond),
            then_branch,
            else_branch,
            span: start.merge(end),
        })
    }

    fn parse_match_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Match, "`match`")?.span;
        let scrutinee = self.parse_expr(false)?;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut arms = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let pstart = self.peek().span;
            let pattern = self.parse_pattern()?;
            let guard = if self.eat(&TokenKind::If) {
                Some(self.parse_expr(false)?)
            } else {
                None
            };
            self.expect(&TokenKind::FatArrow, "`=>`")?;
            let body = self.parse_expr(true)?;
            let bend = body.span();
            let block_body = expr_ends_with_block(&body);
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span: pstart.merge(bend),
            });
            if !self.eat(&TokenKind::Comma) && !block_body {
                if !matches!(self.peek().kind, TokenKind::RBrace) {
                    let tok = self.peek();
                    return Err(ParseError::UnexpectedToken {
                        expected: "`,` or `}`".to_string(),
                        found: format!("{:?}", tok.kind),
                        span: tok.span,
                    });
                }
            }
        }
        let end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        Ok(Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms,
            span: start.merge(end),
        })
    }

    fn parse_closure_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Fn, "`fn`")?.span;
        let params = self.parse_param_list()?;
        let ret_type = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        let body = self.parse_block()?;
        let span = start.merge(body.span);
        Ok(Expr::Closure {
            params,
            ret_type,
            body,
            span,
        })
    }

    fn parse_decide_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Decide, "`decide`")?.span;
        self.expect(&TokenKind::Lt, "`<`")?;
        let type_arg = self.parse_type_expr()?;
        self.expect(&TokenKind::Gt, "`>`")?;
        self.expect(&TokenKind::LParen, "`(`")?;
        let context = self.parse_expr(true)?;
        self.expect(&TokenKind::Comma, "`,`")?;
        let question = self.parse_expr(true)?;
        self.eat(&TokenKind::Comma);
        let end = self.expect(&TokenKind::RParen, "`)`")?.span;
        Ok(Expr::Decide {
            type_arg,
            context: Box::new(context),
            question: Box::new(question),
            span: start.merge(end),
        })
    }

    fn parse_answer_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Answer, "`answer`")?.span;
        self.expect(&TokenKind::Lt, "`<`")?;
        let type_arg = self.parse_type_expr()?;
        self.expect(&TokenKind::Gt, "`>`")?;
        self.expect(&TokenKind::LParen, "`(`")?;
        let context = self.parse_expr(true)?;
        self.expect(&TokenKind::Comma, "`,`")?;
        let prompt = self.parse_expr(true)?;
        self.eat(&TokenKind::Comma);
        let end = self.expect(&TokenKind::RParen, "`)`")?.span;
        Ok(Expr::Answer {
            type_arg,
            context: Box::new(context),
            prompt: Box::new(prompt),
            span: start.merge(end),
        })
    }

    fn parse_par_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Par, "`par`")?.span;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let (name, fstart) = self.expect_plain_ident()?;
            self.expect(&TokenKind::Colon, "`:`")?;
            let expr = self.parse_expr(true)?;
            let fend = expr.span();
            fields.push(ParField {
                name,
                expr,
                span: fstart.merge(fend),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let mut end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        let timeout = if let Some((t, tend)) = self.parse_optional_timeout()? {
            end = tend;
            Some(t)
        } else {
            None
        };
        Ok(Expr::Par {
            fields,
            timeout,
            span: start.merge(end),
        })
    }

    fn parse_par_map_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::ParMap, "`par_map`")?.span;
        self.expect(&TokenKind::LParen, "`(`")?;
        let list = self.parse_expr(true)?;
        let mut limit = None;
        let mut timeout = None;
        let mut mapper = None;

        while self.eat(&TokenKind::Comma) {
            if matches!(self.peek().kind, TokenKind::RParen) {
                break;
            }
            if self.eat(&TokenKind::Limit) {
                self.expect(&TokenKind::Colon, "`:`")?;
                limit = Some(Box::new(self.parse_expr(true)?));
            } else if self.eat(&TokenKind::Timeout) {
                self.expect(&TokenKind::Colon, "`:`")?;
                timeout = Some(Box::new(self.parse_expr(true)?));
            } else {
                mapper = Some(Box::new(self.parse_expr(true)?));
            }
        }
        let end = self.expect(&TokenKind::RParen, "`)`")?.span;
        let Some(mapper) = mapper else {
            return Err(ParseError::InvalidSyntax {
                message: "`par_map` requires a mapper closure argument".to_string(),
                span: start.merge(end),
            });
        };

        Ok(Expr::ParMap {
            list: Box::new(list),
            limit,
            timeout,
            mapper,
            span: start.merge(end),
        })
    }

    fn parse_race_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Race, "`race`")?.span;
        self.expect(&TokenKind::LBrace, "`{`")?;
        let mut branches = Vec::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            branches.push(self.parse_expr(true)?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let mut end = self.expect(&TokenKind::RBrace, "`}`")?.span;
        let timeout = if let Some((t, tend)) = self.parse_optional_timeout()? {
            end = tend;
            Some(t)
        } else {
            None
        };
        Ok(Expr::Race {
            branches,
            timeout,
            span: start.merge(end),
        })
    }
}

fn expr_ends_with_block(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Block(_) | Expr::If { .. } | Expr::Match { .. }
    )
}

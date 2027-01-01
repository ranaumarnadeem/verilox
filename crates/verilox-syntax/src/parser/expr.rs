// SPDX-License-Identifier: Apache-2.0
use super::stmt::skip_balanced;
use super::types::{at_built_in_type, at_typed_value, data_type, is_type_keyword};
use super::{at_name, is_name_kind, skip_group, CompletedMarker, Marker, Nest, Parser};
use crate::kind::SyntaxKind::{self, *};

const UNARY_BP: u8 = 27;
const COND_BP: u8 = 4;

// LRM 11.3.2 (Table 11-2): ** and all binary operators are left-associative;
// -> and <-> are right-associative.
fn infix_bp(k: SyntaxKind) -> Option<(u8, u8)> {
    Some(match k {
        Arrow | DoubleArrow => (2, 1),
        PipePipe => (5, 6),
        AmpAmp => (7, 8),
        Pipe => (9, 10),
        Caret | TildeCaret | CaretTilde => (11, 12),
        Amp => (13, 14),
        EqEq | BangEq | EqEqEq | BangEqEq | EqEqQuestion | BangEqQuestion => (15, 16),
        Lt | Le | Gt | Ge => (17, 18),
        Shl | Shr | AShl | AShr => (19, 20),
        Plus | Minus => (21, 22),
        Star | Slash | Percent => (23, 24),
        StarStar => (25, 26),
        _ => return None,
    })
}

fn is_unary(k: SyntaxKind) -> bool {
    matches!(
        k,
        Plus | Minus
            | Bang
            | Tilde
            | Amp
            | TildeAmp
            | Pipe
            | TildePipe
            | Caret
            | TildeCaret
            | CaretTilde
            | PlusPlus
            | MinusMinus
    )
}

pub(crate) fn expr(p: &mut Parser) -> Option<CompletedMarker> {
    expr_bp(p, 0)
}

/// Expression, or reports a missing one and leaves an empty error node in
/// its place, so operand positions stay fixed.
/// Operators of an assignment inside an expression; `<=` there is a
/// comparison.
const EXPR_ASSIGN_OPS: &[SyntaxKind] = &[
    Eq, PlusEq, MinusEq, StarEq, SlashEq, PercentEq, AmpEq, PipeEq, CaretEq, ShlEq, ShrEq, AShlEq,
    AShrEq,
];

/// The value of a parameter: an expression, or `min:typ:max` ones
/// (LRM A.2.4).
pub(crate) fn expect_param_value(p: &mut Parser) {
    match expr(p) {
        Some(min) if p.at(Colon) => {
            let m = min.precede(p);
            p.bump();
            expect_expr(p);
            p.expect(Colon);
            expect_expr(p);
            m.complete(p, MinTypMaxExpr);
        }
        Some(_) => {}
        None => missing_expr(p),
    }
}

pub(crate) fn expect_expr(p: &mut Parser) {
    if expr(p).is_none() {
        missing_expr(p);
    }
}

fn missing_expr(p: &mut Parser) {
    p.error_expected("expression");
    let m = p.start();
    m.complete(p, Error);
}

pub(crate) fn attributes(p: &mut Parser) {
    while p.at(AttrOpen) {
        let m = p.start();
        p.bump();
        while !p.at(AttrClose) && !p.at(Eof) && !p.at(Semi) {
            if at_name(p) {
                attr_spec(p);
            } else {
                p.bump();
            }
        }
        p.expect(AttrClose);
        m.complete(p, Attribute);
    }
}

fn attr_spec(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.eat(Eq) {
        expr(p);
    }
    m.complete(p, AttrSpec);
}

fn expr_bp(p: &mut Parser, min_bp: u8) -> Option<CompletedMarker> {
    if !p.descend() {
        return p.skip_nested(Nest::Expr);
    }
    let Some(mut lhs) = unary(p) else {
        p.ascend();
        return None;
    };
    // `a ? b : c ? d : e` nests in its last operand, so that a long chain
    // would reach the nesting limit.
    let mut open: Vec<Marker> = Vec::new();
    loop {
        let bp = if open.is_empty() { min_bp } else { COND_BP };
        lhs = operators(p, lhs, bp);
        if p.at(Question) && COND_BP >= bp {
            let m = lhs.precede(p);
            p.bump();
            attributes(p);
            expect_expr(p);
            p.expect(Colon);
            if let Some(last) = unary(p) {
                open.push(m);
                lhs = last;
            } else {
                missing_expr(p);
                lhs = m.complete(p, ConditionalExpr);
            }
            continue;
        }
        let Some(m) = open.pop() else {
            break;
        };
        lhs = m.complete(p, ConditionalExpr);
    }
    p.ascend();
    Some(lhs)
}

/// The binary operators that bind at least as tightly as `min_bp`, up to a
/// `?`.
fn operators(p: &mut Parser, mut lhs: CompletedMarker, min_bp: u8) -> CompletedMarker {
    loop {
        let k = p.current();
        // LRM 12.6: `e matches pattern` and `&&&` form the condition of an
        // if statement or of a conditional operator.
        if k == KwMatches {
            if COND_BP < min_bp {
                break;
            }
            let m = lhs.precede(p);
            p.bump();
            pattern(p);
            lhs = m.complete(p, MatchesExpr);
            continue;
        }
        if k == AmpAmpAmp {
            if COND_BP < min_bp {
                break;
            }
            let m = lhs.precede(p);
            p.bump();
            match expr_bp(p, COND_BP + 1) {
                Some(rhs) if p.at(KwMatches) => {
                    let r = rhs.precede(p);
                    p.bump();
                    pattern(p);
                    r.complete(p, MatchesExpr);
                }
                Some(_) => {}
                None => missing_expr(p),
            }
            lhs = m.complete(p, BinaryExpr);
            continue;
        }
        if matches!(k, KwInside | KwDist) {
            if 17 < min_bp {
                break;
            }
            let m = lhs.precede(p);
            p.bump();
            range_list(p);
            lhs = m.complete(p, InsideExpr);
            continue;
        }
        let Some((l, r)) = infix_bp(k) else {
            break;
        };
        if l < min_bp {
            break;
        }
        let m = lhs.precede(p);
        p.bump();
        attributes(p);
        if expr_bp(p, r).is_none() {
            missing_expr(p);
        }
        lhs = m.complete(p, BinaryExpr);
    }
    lhs
}

fn unary(p: &mut Parser) -> Option<CompletedMarker> {
    if is_unary(p.current()) {
        let kind = match p.current() {
            PlusPlus | MinusMinus => IncDecExpr,
            _ => UnaryExpr,
        };
        let m = p.start();
        p.bump();
        attributes(p);
        if expr_bp(p, UNARY_BP).is_none() {
            missing_expr(p);
        }
        return Some(m.complete(p, kind));
    }
    postfix(p)
}

/// `{ value, [lo:hi], ... }` after `inside` or `dist`.
fn range_list(p: &mut Parser) {
    if !p.expect(LBrace) {
        return;
    }
    loop {
        if p.at(LBracket) {
            range(p);
        } else {
            expect_expr(p);
        }
        while p.at_any(&[ColonEq, ColonSlash]) {
            p.bump();
            expect_expr(p);
        }
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(RBrace);
}

/// `[lo:hi]` value range.
pub(crate) fn range(p: &mut Parser) {
    let m = p.start();
    p.bump();
    expect_expr(p);
    p.expect(Colon);
    expect_expr(p);
    p.expect(RBracket);
    m.complete(p, RangeExpr);
}

pub(crate) fn postfix(p: &mut Parser) -> Option<CompletedMarker> {
    let mut lhs = primary(p)?;
    let mut member = false;
    loop {
        let was_member = std::mem::take(&mut member);
        match p.current() {
            LBracket => {
                let is_new = lhs.kind(p) == NewExpr;
                let m = lhs.precede(p);
                p.bump();
                expect_expr(p);
                if p.at_any(&[Colon, PlusColon, MinusColon]) {
                    p.bump();
                    expect_expr(p);
                }
                p.expect(RBracket);
                // LRM 7.5.1: `new[n](a)` starts with the elements of `a`.
                if is_new && p.at(LParen) {
                    arg_list(p);
                }
                lhs = m.complete(p, SelectExpr);
            }
            Dot if is_name_kind(p.nth(1)) || is_method_keyword(p.nth(1)) => {
                let m = lhs.precede(p);
                p.bump();
                if is_method_keyword(p.current()) {
                    let n = p.start();
                    p.bump();
                    n.complete(p, Name);
                } else {
                    super::name(p);
                }
                lhs = m.complete(p, MemberExpr);
                member = true;
                if at_inline_constraint(p) {
                    let m = lhs.precede(p);
                    inline_constraint(p);
                    lhs = m.complete(p, CallExpr);
                    member = false;
                } else if at_with_clause(p) {
                    let m = lhs.precede(p);
                    with_clause(p);
                    lhs = m.complete(p, CallExpr);
                    member = false;
                }
            }
            LParen if was_member => {
                let m = lhs.precede(p);
                arg_list(p);
                if at_inline_constraint(p) {
                    inline_constraint(p);
                } else if at_with_clause(p) {
                    with_clause(p);
                }
                lhs = m.complete(p, CallExpr);
            }
            Apostrophe if p.nth(1) == LParen => {
                let m = lhs.precede(p);
                p.bump();
                p.bump();
                expect_expr(p);
                p.expect(RParen);
                lhs = m.complete(p, CastExpr);
            }
            // LRM 10.9: the type in front of an assignment pattern.
            ApostropheBrace if matches!(lhs.kind(p), NameExpr | TypeRefExpr) => {
                let m = lhs.precede(p);
                assignment_pattern(p);
                lhs = m.complete(p, CastExpr);
            }
            PlusPlus | MinusMinus => {
                let m = lhs.precede(p);
                p.bump();
                lhs = m.complete(p, IncDecExpr);
            }
            _ => break,
        }
    }
    Some(lhs)
}

/// LRM 7.12: array methods named by a keyword.
fn is_method_keyword(k: SyntaxKind) -> bool {
    matches!(k, KwAnd | KwOr | KwXor | KwUnique)
}

/// LRM 18.7: `with {...}` or `with (names) {...}` after `randomize`.
fn at_inline_constraint(p: &Parser) -> bool {
    p.at(KwWith) && p.nth(skip_group(p, 1, LParen, RParen)) == LBrace
}

fn inline_constraint(p: &mut Parser) {
    let m = p.start();
    p.verif_skip("inline constraint");
    p.bump();
    skip_balanced(p, LParen, RParen);
    skip_balanced(p, LBrace, RBrace);
    m.complete(p, VerifSkip);
}

fn at_with_clause(p: &Parser) -> bool {
    p.at(KwWith) && p.nth(1) == LParen
}

fn with_clause(p: &mut Parser) {
    let m = p.start();
    p.bump();
    p.bump();
    expect_expr(p);
    p.expect(RParen);
    m.complete(p, WithClause);
}

fn literal(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    match p.current() {
        IntLiteral => {
            p.bump();
            if p.at(IntegerBase) {
                p.bump();
                based_digits(p);
            }
        }
        IntegerBase => {
            p.bump();
            based_digits(p);
        }
        _ => p.bump(),
    }
    m.complete(p, LiteralExpr)
}

/// Digits after a base. Digits that come from macro text were lexed without
/// the base, so `0000_00FF` may arrive as a number and an identifier.
fn based_digits(p: &mut Parser) {
    if !p.at_any(&[BasedDigits, IntLiteral, Ident, RealLiteral]) {
        p.error_expected("digits");
        return;
    }
    p.bump();
    while p.at_any(&[BasedDigits, IntLiteral, Ident]) && p.joined_to_previous() {
        p.bump();
    }
}

fn primary(p: &mut Parser) -> Option<CompletedMarker> {
    let k = p.current();
    Some(match k {
        IntLiteral if p.nth(1) == Apostrophe => {
            let m = p.start();
            let size = p.start();
            p.bump();
            size.complete(p, LiteralExpr);
            p.bump();
            p.expect(LParen);
            expect_expr(p);
            p.expect(RParen);
            m.complete(p, CastExpr)
        }
        IntLiteral | IntegerBase | UnbasedUnsized | RealLiteral | TimeLiteral | StringLiteral
        | Dollar | KwNull | KwThis | KwSuper => literal(p),
        Ident | EscapedIdent => name_ref(p),
        // LRM 23.8: `$unit::name`.
        SystemIdent if p.nth(1) == ColonColon => name_ref(p),
        SystemIdent => {
            let m = p.start();
            p.bump();
            if p.at(LParen) {
                arg_list(p);
            }
            m.complete(p, SystemCallExpr)
        }
        LParen => {
            let m = p.start();
            p.bump();
            let inner = expr(p);
            if inner.is_none() {
                missing_expr(p);
            }
            // LRM 11.3.6: an assignment in an expression, in parentheses.
            if let (Some(lhs), true) = (inner, p.at_any(EXPR_ASSIGN_OPS)) {
                let a = lhs.precede(p);
                p.bump();
                expect_expr(p);
                a.complete(p, AssignExpr);
            }
            if p.at(Colon) {
                p.bump();
                expect_expr(p);
                p.expect(Colon);
                expect_expr(p);
                p.expect(RParen);
                return Some(m.complete(p, MinTypMaxExpr));
            }
            p.expect(RParen);
            m.complete(p, ParenExpr)
        }
        LBrace => concat(p),
        ApostropheBrace => assignment_pattern(p),
        // LRM 11.9: `tagged member` with an optional value.
        KwTagged => {
            let m = p.start();
            p.bump();
            super::name(p);
            if starts_tagged_value(p.current()) && unary(p).is_none() {
                missing_expr(p);
            }
            m.complete(p, TaggedExpr)
        }
        // LRM 6.23: `type(...)` as an operand of a type comparison.
        KwType if p.nth(1) == LParen => {
            let m = p.start();
            data_type(p);
            m.complete(p, TypeRefExpr)
        }
        KwNew => {
            let m = p.start();
            p.bump();
            // LRM 8.12: `new h` copies the object `h`.
            if is_name_kind(p.current()) {
                p.bump();
            } else if p.at(LParen) {
                arg_list(p);
            }
            m.complete(p, NewExpr)
        }
        _ if (is_type_keyword(k) || matches!(k, KwSigned | KwUnsigned | KwConst))
            && at_typed_value(p) =>
        {
            let m = p.start();
            let ty = p.start();
            p.bump();
            ty.complete(p, DataType);
            if p.at(ApostropheBrace) {
                assignment_pattern(p);
                return Some(m.complete(p, CastExpr));
            }
            p.bump();
            p.expect(LParen);
            expect_expr(p);
            p.expect(RParen);
            m.complete(p, CastExpr)
        }
        _ => return None,
    })
}

/// A name, scoped name or call: `a`, `pkg::a`, `f(x)`, `pkg::f(x)`.
fn starts_tagged_value(k: SyntaxKind) -> bool {
    matches!(
        k,
        LParen
            | LBrace
            | ApostropheBrace
            | KwTagged
            | IntLiteral
            | IntegerBase
            | UnbasedUnsized
            | RealLiteral
            | StringLiteral
            | Ident
            | EscapedIdent
    )
}

/// LRM 12.6: `.name`, `.*`, `tagged member [pattern]`, `'{p, ...}`,
/// `'{member: p, ...}` or a constant expression.
pub(crate) fn pattern(p: &mut Parser) {
    match p.current() {
        DotStar => {
            let m = p.start();
            p.bump();
            m.complete(p, WildcardPattern);
        }
        Dot if p.nth(1) == Star => {
            let m = p.start();
            p.bump();
            p.bump();
            m.complete(p, WildcardPattern);
        }
        Dot => {
            let m = p.start();
            p.bump();
            if !super::name(p) {
                p.error_expected("pattern variable name");
            }
            m.complete(p, VarPattern);
        }
        KwTagged => {
            let m = p.start();
            p.bump();
            if !super::name(p) {
                p.error_expected("member name");
            }
            if matches!(p.current(), Dot | DotStar | KwTagged | ApostropheBrace)
                || starts_tagged_value(p.current())
            {
                pattern(p);
            }
            m.complete(p, TaggedPattern);
        }
        ApostropheBrace => {
            let m = p.start();
            p.bump();
            while !p.at_any(&[RBrace, Eof, Semi]) {
                let before = p.position();
                if is_name_kind(p.current()) && p.nth(1) == Colon {
                    let item = p.start();
                    super::name(p);
                    p.bump();
                    pattern(p);
                    item.complete(p, MemberPattern);
                } else {
                    pattern(p);
                }
                if !p.eat(Comma) {
                    break;
                }
                if p.position() == before {
                    break;
                }
            }
            p.expect(RBrace);
            m.complete(p, StructPattern);
        }
        _ => {
            if expr_bp(p, COND_BP + 1).is_none() {
                missing_expr(p);
            }
        }
    }
}

fn name_ref(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    // LRM 8.25.1: `C #(...)::name` names a member of a class specialization.
    let class_params = p.nth(1) == Hash && p.nth(skip_group(p, 2, LParen, RParen)) == ColonColon;
    if p.nth(1) == ColonColon || class_params {
        let s = p.start();
        p.bump();
        if class_params {
            p.bump();
            skip_balanced(p, LParen, RParen);
        }
        while p.at(ColonColon) {
            p.bump();
            if is_name_kind(p.current()) || p.at(KwNew) {
                p.bump();
            } else {
                p.error_expected("identifier");
                break;
            }
        }
        s.complete(p, ScopedName);
    } else {
        p.bump();
    }
    let done = m.complete(p, NameExpr);
    // LRM 5.12: attributes between the name of a function and its arguments.
    let args = skip_group(p, 0, AttrOpen, AttrClose);
    if p.nth(args) == LParen {
        let c = done.precede(p);
        attributes(p);
        arg_list(p);
        if at_inline_constraint(p) {
            inline_constraint(p);
        }
        return c.complete(p, CallExpr);
    }
    done
}

fn concat(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if p.at_any(&[Shl, Shr]) {
        p.bump();
        if !p.at(LBrace) {
            if at_built_in_type(p) {
                data_type(p);
            } else {
                expect_expr(p);
            }
        }
        if p.expect(LBrace) {
            loop {
                expect_expr(p);
                if !p.eat(Comma) {
                    break;
                }
            }
            p.expect(RBrace);
        }
        p.expect(RBrace);
        return m.complete(p, StreamingExpr);
    }
    if p.eat(RBrace) {
        return m.complete(p, ConcatExpr);
    }
    expect_expr(p);
    if p.at(LBrace) {
        // Nests a concatenation directly, without passing through `expr_bp`.
        if p.descend() {
            concat(p);
            p.ascend();
        } else {
            p.skip_nested(Nest::Expr);
        }
        p.expect(RBrace);
        return m.complete(p, ReplicationExpr);
    }
    while p.eat(Comma) {
        expect_expr(p);
    }
    p.expect(RBrace);
    m.complete(p, ConcatExpr)
}

fn assignment_pattern(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if !p.at(RBrace) {
        let mut first = true;
        loop {
            let item = p.start();
            if p.at(KwDefault) {
                p.bump();
            } else if at_built_in_type(p) {
                data_type(p);
            } else {
                expect_expr(p);
            }
            if first && p.at(LBrace) {
                item.abandon(p);
                concat(p);
                p.expect(RBrace);
                return m.complete(p, AssignPatternExpr);
            }
            first = false;
            pattern_rest(p, item);
            if !p.eat(Comma) {
                break;
            }
        }
    }
    p.expect(RBrace);
    m.complete(p, AssignPatternExpr)
}

fn pattern_rest(p: &mut Parser, item: super::Marker) {
    if p.eat(Colon) {
        expect_expr(p);
        item.complete(p, PatternItem);
    } else {
        item.abandon(p);
    }
}

/// `( args )` with ordered, named (`.a(x)`, `.a`) and wildcard (`.*`)
/// arguments; an argument may be empty or a data type.
pub(crate) fn arg_list(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if !p.at(RParen) {
        loop {
            arg(p);
            if !p.eat(Comma) {
                break;
            }
        }
    }
    p.expect(RParen);
    m.complete(p, ArgList);
}

fn arg(p: &mut Parser) {
    let m = p.start();
    attributes(p);
    match p.current() {
        DotStar => {
            p.bump();
            m.complete(p, WildcardArg);
        }
        Dot => {
            p.bump();
            super::name(p);
            if p.eat(LParen) {
                if !p.at(RParen) {
                    expr_or_type(p);
                }
                p.expect(RParen);
            }
            m.complete(p, NamedArg);
        }
        Comma | RParen => {
            m.complete(p, OrderedArg);
        }
        _ => {
            expr_or_type(p);
            m.complete(p, OrderedArg);
        }
    }
}

pub(crate) fn expr_or_type(p: &mut Parser) {
    if at_built_in_type(p) {
        data_type(p);
    } else {
        expect_expr(p);
    }
}

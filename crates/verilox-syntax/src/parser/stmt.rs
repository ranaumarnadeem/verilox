// SPDX-License-Identifier: Apache-2.0
use super::expr::{attributes, expect_expr, expr, postfix, range};
use super::items::{block_decl, is_decl_start, skip_region};
use super::types::data_type;
use super::{at_name, end_label, is_name_kind, name, Nest, Parser, END_KEYWORDS};
use crate::kind::SyntaxKind::{self, *};

const ASSIGN_OPS: &[SyntaxKind] = &[
    Eq, Le, PlusEq, MinusEq, StarEq, SlashEq, PercentEq, AmpEq, PipeEq, CaretEq, ShlEq, ShrEq,
    AShlEq, AShrEq,
];

const STMT_SYNC: &[SyntaxKind] = &[
    KwIf, KwCase, KwCasex, KwCasez, KwFor, KwForeach, KwWhile, KwDo, KwRepeat, KwForever, KwBegin,
    KwFork, KwReturn, KwBreak, KwContinue, KwUnique, KwUnique0, KwPriority,
];

// LRM 21.2 and similar: tasks that only make sense in simulation.
const SIM_TASKS: &[&str] = &[
    "$display",
    "$displayb",
    "$displayh",
    "$displayo",
    "$write",
    "$writeb",
    "$writeh",
    "$writeo",
    "$strobe",
    "$monitor",
    "$finish",
    "$stop",
    "$fopen",
    "$fclose",
    "$fdisplay",
    "$fwrite",
    "$fstrobe",
    "$fmonitor",
    "$dumpfile",
    "$dumpvars",
    "$dumpon",
    "$dumpoff",
    "$error",
    "$warning",
    "$info",
    "$fatal",
];

/// Declarations, then statements, until one of `ends`.
pub(crate) fn block_items(p: &mut Parser, ends: &[SyntaxKind]) {
    while !p.at(Eof) && !p.at_any(ends) && !p.at_any(END_KEYWORDS) {
        let before = p.position();
        let errors = p.error_count();
        attributes(p);
        if is_decl_start(p) {
            block_decl(p);
        } else {
            statement(p);
        }
        if p.position() == before {
            p.error_bump("statement");
        } else if p.error_count() > errors {
            p.recover(STMT_SYNC);
        }
    }
}

pub(crate) fn statement_or_null(p: &mut Parser) {
    if p.at(Semi) {
        let m = p.start();
        p.bump();
        m.complete(p, NullStmt);
    } else {
        statement(p);
    }
}

pub(crate) fn statement(p: &mut Parser) {
    if !p.descend() {
        p.skip_nested(Nest::Stmt);
        return;
    }
    attributes(p);
    let k = p.current();
    match k {
        _ if at_name(p) && p.nth(1) == Colon && is_assertion(p.nth(2)) => skip_assertion(p),
        _ if at_name(p) && p.nth(1) == Colon => {
            let m = p.start();
            name(p);
            p.bump();
            statement(p);
            m.complete(p, LabeledStmt);
        }
        KwBegin => seq_block(p),
        KwFork => par_block(p),
        KwRandcase => skip_randcase(p),
        KwRandsequence => skip_region(p, KwRandsequence, KwEndsequence, "randsequence"),
        KwIf => if_stmt(p),
        KwUnique | KwUnique0 | KwPriority => match p.nth(1) {
            KwIf => if_stmt(p),
            KwCase | KwCasex | KwCasez => case_stmt(p),
            _ => p.error_bump("'if' or 'case'"),
        },
        KwCase | KwCasex | KwCasez => case_stmt(p),
        KwFor => for_stmt(p),
        KwWhile => {
            let m = p.start();
            p.bump();
            paren_expr(p);
            statement_or_null(p);
            m.complete(p, WhileStmt);
        }
        KwDo => {
            let m = p.start();
            p.bump();
            statement_or_null(p);
            p.expect(KwWhile);
            paren_expr(p);
            p.expect(Semi);
            m.complete(p, DoWhileStmt);
        }
        KwRepeat => {
            let m = p.start();
            p.bump();
            paren_expr(p);
            statement_or_null(p);
            m.complete(p, RepeatStmt);
        }
        KwForever => {
            let m = p.start();
            p.bump();
            statement_or_null(p);
            m.complete(p, ForeverStmt);
        }
        KwForeach => foreach_stmt(p),
        KwReturn => {
            let m = p.start();
            p.bump();
            if !p.at(Semi) {
                expect_expr(p);
            }
            p.expect(Semi);
            m.complete(p, ReturnStmt);
        }
        KwBreak | KwContinue => {
            let m = p.start();
            p.bump();
            p.expect(Semi);
            m.complete(
                p,
                if k == KwBreak {
                    BreakStmt
                } else {
                    ContinueStmt
                },
            );
        }
        At => {
            let m = p.start();
            event_control(p);
            statement_or_null(p);
            m.complete(p, TimingStmt);
        }
        Hash => {
            let m = p.start();
            p.note_nonsynth("delay", "delay control is kept but ignored by analysis");
            delay_control(p);
            statement_or_null(p);
            m.complete(p, TimingStmt);
        }
        KwWait => {
            let m = p.start();
            p.note_nonsynth("wait", "wait statement is kept but ignored by analysis");
            p.bump();
            if p.eat(KwFork) {
                p.expect(Semi);
            } else {
                paren_expr(p);
                statement_or_null(p);
            }
            m.complete(p, WaitStmt);
        }
        KwDisable => {
            let m = p.start();
            p.bump();
            if !p.eat(KwFork) {
                expect_expr(p);
            }
            p.expect(Semi);
            m.complete(p, DisableStmt);
        }
        Arrow | ArrowArrow => {
            let m = p.start();
            p.bump();
            expect_expr(p);
            p.expect(Semi);
            m.complete(p, EventTriggerStmt);
        }
        KwAssign | KwDeassign | KwForce | KwRelease => {
            let m = p.start();
            p.bump();
            expect_expr(p);
            if p.eat(Eq) {
                expect_expr(p);
            }
            p.expect(Semi);
            m.complete(p, ProcAssignStmt);
        }
        _ if is_assertion(k) => skip_assertion(p),
        Semi => {
            let m = p.start();
            p.bump();
            m.complete(p, NullStmt);
        }
        PlusPlus | MinusMinus => {
            let m = p.start();
            let e = p.start();
            p.bump();
            expect_expr(p);
            e.complete(p, IncDecExpr);
            p.expect(Semi);
            m.complete(p, ExprStmt);
        }
        SystemIdent if p.nth(1) != ColonColon => {
            if SIM_TASKS.contains(&p.nth_text(0)) {
                p.note_nonsynth(
                    "simtask",
                    "simulation system tasks are kept but ignored by analysis",
                );
            }
            simple_statement(p);
        }
        _ => simple_statement(p),
    }
    p.ascend();
}

/// Assignment, increment, or subroutine call.
fn simple_statement(p: &mut Parser) {
    let m = p.start();
    if postfix(p).is_none() {
        p.error_expected("statement");
        m.abandon(p);
        return;
    }
    if p.at_any(ASSIGN_OPS) {
        p.bump();
        if p.at(Hash) {
            p.note_nonsynth("delay", "delay control is kept but ignored by analysis");
            // LRM A.2.2.3: a delay has no base, so `#1 'd5` is 1 before 5.
            let is_value = !starts_operand(p.nth(4));
            match matches!(p.nth(1), IntLiteral) && p.nth(2) == IntegerBase && is_value {
                true => short_delay(p),
                false => delay_control(p),
            }
        } else if p.at(At) {
            event_control(p);
        } else if p.at(KwRepeat) {
            p.bump();
            paren_expr(p);
            event_control(p);
        }
        expect_expr(p);
        p.expect(Semi);
        m.complete(p, AssignStmt);
    } else {
        p.expect(Semi);
        m.complete(p, ExprStmt);
    }
}

fn paren_expr(p: &mut Parser) {
    if p.expect(LParen) {
        expect_expr(p);
        p.expect(RParen);
    }
}

fn seq_block(p: &mut Parser) {
    let m = p.start();
    p.bump();
    block_label(p);
    block_items(p, &[KwEnd]);
    p.expect(KwEnd);
    end_label(p);
    m.complete(p, SeqBlock);
}

fn par_block(p: &mut Parser) {
    let m = p.start();
    p.note_nonsynth("fork", "fork-join block is kept but ignored by analysis");
    p.bump();
    block_label(p);
    block_items(p, &[KwJoin, KwJoinAny, KwJoinNone]);
    if !p.eat(KwJoin) && !p.eat(KwJoinAny) && !p.eat(KwJoinNone) {
        p.error_expected("'join'");
    }
    end_label(p);
    m.complete(p, ParBlock);
}

fn block_label(p: &mut Parser) {
    if p.at(Colon) && is_name_kind(p.nth(1)) {
        p.bump();
        name(p);
    }
}

fn if_stmt(p: &mut Parser) {
    let m = p.start();
    p.eat(KwUnique);
    p.eat(KwUnique0);
    p.eat(KwPriority);
    // `else if` nests in the last branch, so that a long chain would reach
    // the nesting limit.
    let mut open = vec![m];
    loop {
        p.bump();
        paren_expr(p);
        statement_or_null(p);
        if !p.eat(KwElse) {
            break;
        }
        if !p.at(KwIf) {
            statement_or_null(p);
            break;
        }
        open.push(p.start());
    }
    while let Some(m) = open.pop() {
        m.complete(p, IfStmt);
    }
}

fn case_stmt(p: &mut Parser) {
    let m = p.start();
    p.eat(KwUnique);
    p.eat(KwUnique0);
    p.eat(KwPriority);
    p.bump();
    paren_expr(p);
    let inside = p.eat(KwInside);
    let matches = p.eat(KwMatches);
    let mut default = false;
    while !p.at(KwEndcase) && !p.at(Eof) && !p.at_any(END_KEYWORDS) {
        let before = p.position();
        if p.at(KwDefault) {
            if default {
                p.error_expected("a label, as this case has a default");
            }
            default = true;
        }
        if matches {
            case_pattern_item(p);
        } else {
            case_item(p, inside);
        }
        if p.position() == before {
            p.error_bump("case item");
        }
    }
    p.expect(KwEndcase);
    m.complete(p, CaseStmt);
}

/// LRM 12.6.1: `pattern [&&& expression] : statement` or `default`.
fn case_pattern_item(p: &mut Parser) {
    let m = p.start();
    attributes(p);
    if p.eat(KwDefault) {
        p.eat(Colon);
    } else {
        super::expr::pattern(p);
        if p.eat(AmpAmpAmp) {
            expect_expr(p);
        }
        p.expect(Colon);
    }
    statement_or_null(p);
    m.complete(p, CaseItem);
}

fn case_item(p: &mut Parser, inside: bool) {
    let m = p.start();
    attributes(p);
    if p.eat(KwDefault) {
        p.eat(Colon);
    } else {
        loop {
            if inside && p.at(LBracket) {
                range(p);
            } else {
                expect_expr(p);
            }
            if !p.eat(Comma) {
                break;
            }
        }
        p.expect(Colon);
    }
    statement_or_null(p);
    m.complete(p, CaseItem);
}

fn for_stmt(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.expect(LParen) {
        if !p.at(Semi) {
            let mut declares = for_init(p, false);
            while p.eat(Comma) {
                declares = for_init(p, declares);
            }
        }
        p.expect(Semi);
        if !p.at(Semi) {
            expect_expr(p);
        }
        p.expect(Semi);
        if !p.at(RParen) {
            loop {
                step(p);
                if !p.eat(Comma) {
                    break;
                }
            }
        }
        p.expect(RParen);
    }
    statement_or_null(p);
    m.complete(p, ForStmt);
}

/// One entry of a loop header; whether it declares its variable. After one
/// that does, the type holds for the names that follow (LRM 12.7.1).
fn for_init(p: &mut Parser, typed: bool) -> bool {
    let m = p.start();
    p.eat(KwVar);
    let has_type = super::types::is_type_keyword(p.current()) || super::types::at_user_type_decl(p);
    if has_type {
        data_type(p);
    }
    if has_type || typed {
        name(p);
    } else {
        expect_expr(p);
    }
    if p.expect(Eq) {
        expect_expr(p);
    }
    m.complete(p, ForInit);
    has_type || typed
}

/// Loop step or generate iteration: `i++`, `++i`, `i += 2`, `i = i + 1`.
pub(crate) fn step(p: &mut Parser) {
    let m = p.start();
    if p.at_any(&[PlusPlus, MinusMinus]) {
        p.bump();
        expect_expr(p);
        m.complete(p, IncDecExpr);
        return;
    }
    if postfix(p).is_none() {
        p.error_expected("expression");
        m.abandon(p);
        return;
    }
    if p.at_any(ASSIGN_OPS) {
        p.bump();
        expect_expr(p);
        m.complete(p, AssignExpr);
    } else {
        m.abandon(p);
    }
}

fn foreach_stmt(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.expect(LParen) {
        let v = p.start();
        name_path(p);
        if p.expect(LBracket) {
            loop {
                if at_name(p) {
                    name(p);
                }
                if !p.eat(Comma) {
                    break;
                }
            }
            p.expect(RBracket);
        }
        v.complete(p, ForeachVars);
        p.expect(RParen);
    }
    statement_or_null(p);
    m.complete(p, ForeachStmt);
}

fn name_path(p: &mut Parser) {
    if !at_name(p) {
        p.error_expected("identifier");
        return;
    }
    let m = p.start();
    p.bump();
    let mut done = m.complete(p, NameExpr);
    while p.at(Dot) && is_name_kind(p.nth(1)) {
        let e = done.precede(p);
        p.bump();
        name(p);
        done = e.complete(p, MemberExpr);
    }
}

/// `@*`, `@(*)`, `@name` or `@(event or event, ...)`.
pub(crate) fn event_control(p: &mut Parser) {
    let m = p.start();
    p.bump();
    let star = p.at(Star);
    let paren_star = p.at(LParen) && p.nth(1) == Star && p.nth(2) == RParen;
    if star {
        p.bump();
    } else if paren_star {
        p.bump();
        p.bump();
        p.bump();
    } else if p.eat(LParen) {
        loop {
            let e = p.start();
            if p.at_any(&[KwPosedge, KwNegedge, KwEdge]) {
                p.bump();
            }
            expect_expr(p);
            if p.eat(KwIff) {
                expect_expr(p);
            }
            e.complete(p, EventExpr);
            if !p.eat(KwOr) && !p.eat(Comma) {
                break;
            }
        }
        p.expect(RParen);
    } else if expr(p).is_none() {
        p.error_expected("event");
    }
    m.complete(p, EventControl);
}

/// A delay that is one number, without the base after it.
fn short_delay(p: &mut Parser) {
    let m = p.start();
    p.bump();
    let v = p.start();
    p.bump();
    v.complete(p, LiteralExpr);
    m.complete(p, DelayControl);
}

/// Whether `k` can only be the start of an operand.
fn starts_operand(k: SyntaxKind) -> bool {
    matches!(
        k,
        IntLiteral
            | IntegerBase
            | RealLiteral
            | StringLiteral
            | UnbasedUnsized
            | Ident
            | EscapedIdent
            | SystemIdent
            | LParen
            | LBrace
    )
}

/// `#value`, `#(value, ...)` or `#(min:typ:max)`.
pub(crate) fn delay_control(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.eat(LParen) {
        loop {
            expect_expr(p);
            if p.eat(Colon) {
                expect_expr(p);
                p.expect(Colon);
                expect_expr(p);
            }
            if !p.eat(Comma) {
                break;
            }
        }
        p.expect(RParen);
    } else if p.at_any(&[IntLiteral, RealLiteral, TimeLiteral]) {
        let v = p.start();
        p.bump();
        if p.at(IntegerBase) {
            p.bump();
            p.eat(BasedDigits);
        }
        v.complete(p, LiteralExpr);
    } else if at_name(p) {
        let v = p.start();
        p.bump();
        v.complete(p, NameExpr);
    } else {
        p.error_expected("delay value");
    }
    m.complete(p, DelayControl);
}

/// LRM 18.16: `randcase` up to its `endcase`, with any case in its arms.
fn skip_randcase(p: &mut Parser) {
    let m = p.start();
    p.verif_skip("randcase");
    let mut depth = 0usize;
    while !p.at(Eof) {
        let k = p.current();
        p.bump();
        match k {
            KwRandcase | KwCase | KwCasex | KwCasez => depth += 1,
            KwEndcase => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    m.complete(p, VerifSkip);
}

pub(crate) fn is_assertion(k: SyntaxKind) -> bool {
    matches!(k, KwAssert | KwAssume | KwCover | KwRestrict | KwExpect)
}

/// Immediate, deferred or concurrent assertion, with an optional label and
/// its action blocks, as one skipped region.
pub(crate) fn skip_assertion(p: &mut Parser) {
    let m = p.start();
    let label = at_name(p);
    if label {
        p.bump();
        p.bump();
    }
    let what = if p.nth(1) == KwProperty || p.nth(1) == KwSequence {
        "concurrent assertion"
    } else {
        "immediate assertion"
    };
    p.verif_skip(what);
    p.bump();
    while p.at_any(&[KwProperty, KwSequence, KwFinal, Hash]) {
        p.bump();
        if p.at(IntLiteral) {
            p.bump();
        }
    }
    skip_balanced(p, LParen, RParen);
    if !p.at(KwElse) {
        skip_action(p);
    }
    if p.eat(KwElse) {
        skip_action(p);
    }
    m.complete(p, VerifSkip);
}

fn skip_action(p: &mut Parser) {
    if p.at(KwBegin) {
        skip_balanced(p, KwBegin, KwEnd);
        end_label(p);
    } else {
        skip_to_semi(p);
    }
}

/// Skips a balanced `open ... close` group starting at `open`.
pub(crate) fn skip_balanced(p: &mut Parser, open: SyntaxKind, close: SyntaxKind) {
    if !p.at(open) {
        return;
    }
    let mut depth = 0usize;
    while !p.at(Eof) {
        let k = p.current();
        p.bump();
        if k == open {
            depth += 1;
        } else if k == close {
            depth -= 1;
            if depth == 0 {
                return;
            }
        }
    }
}

/// Skips to and over the next `;` outside parentheses, brackets and braces.
pub(crate) fn skip_to_semi(p: &mut Parser) {
    let mut depth = 0usize;
    while !p.at(Eof) {
        let k = p.current();
        if depth == 0 && k == Semi {
            p.bump();
            return;
        }
        if depth == 0
            && matches!(
                k,
                KwEndmodule | KwEndinterface | KwEndpackage | KwEndprogram
            )
        {
            return;
        }
        match k {
            LParen | LBracket | LBrace | ApostropheBrace => depth += 1,
            RParen | RBracket | RBrace => depth = depth.saturating_sub(1),
            _ => {}
        }
        p.bump();
    }
}

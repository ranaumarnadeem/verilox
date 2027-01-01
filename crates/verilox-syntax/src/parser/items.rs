// SPDX-License-Identifier: Apache-2.0
use super::expr::{arg_list, attributes, expect_expr, postfix};
use super::stmt::{
    block_items, delay_control, is_assertion, skip_assertion, skip_balanced, skip_to_semi,
    statement, step,
};
use super::types::{
    at_strength, at_typed_value, at_user_type_decl, data_type, data_type_or_implicit, declarators,
    is_direction, is_net_type, is_type_keyword, strength, unpacked_dims,
};
use super::{
    at_name, end_label, is_name_kind, name, skip_dims, skip_group, Nest, Parser, END_KEYWORDS,
};
use crate::kind::SyntaxKind::{self, *};

const ITEM_SYNC: &[SyntaxKind] = &[
    KwModule,
    KwMacromodule,
    KwInterface,
    KwPackage,
    KwPrimitive,
    KwProgram,
    KwClass,
    KwInput,
    KwOutput,
    KwInout,
    KwAssign,
    KwAlways,
    KwAlwaysComb,
    KwAlwaysFf,
    KwAlwaysLatch,
    KwInitial,
    KwFinal,
    KwGenerate,
    KwGenvar,
    KwFunction,
    KwTask,
    KwParameter,
    KwLocalparam,
    KwTypedef,
    KwImport,
    KwExport,
    KwModport,
    KwDefparam,
    KwSpecify,
    KwProperty,
    KwSequence,
    KwCovergroup,
    KwClocking,
    KwLogic,
    KwBit,
    KwReg,
    KwInt,
    KwInteger,
    KwWire,
];

fn is_gate(k: SyntaxKind) -> bool {
    matches!(
        k,
        KwAnd
            | KwNand
            | KwOr
            | KwNor
            | KwXor
            | KwXnor
            | KwBuf
            | KwNot
            | KwBufif0
            | KwBufif1
            | KwNotif0
            | KwNotif1
            | KwNmos
            | KwPmos
            | KwRnmos
            | KwRpmos
            | KwCmos
            | KwRcmos
            | KwTran
            | KwRtran
            | KwTranif0
            | KwTranif1
            | KwRtranif0
            | KwRtranif1
            | KwPullup
            | KwPulldown
    )
}

pub(crate) fn source_file(p: &mut Parser) {
    let m = p.start();
    while !p.at(Eof) {
        let before = p.position();
        let errors = p.error_count();
        top_item(p);
        if p.position() == before {
            p.error_bump("a module, interface, package or declaration");
        } else if p.error_count() > errors {
            p.recover(ITEM_SYNC);
        }
    }
    m.complete(p, SourceFile);
}

fn top_item(p: &mut Parser) {
    attributes(p);
    match p.current() {
        KwModule | KwMacromodule => module_like(p, ModuleDecl, KwEndmodule),
        KwInterface if p.nth(1) != KwClass => module_like(p, InterfaceDecl, KwEndinterface),
        KwPackage => package(p),
        KwPrimitive => primitive(p),
        KwConfig => {
            let m = p.start();
            p.note_nonsynth("config", "config block is kept but ignored by analysis");
            while !p.at(Eof) && !p.at(KwEndconfig) {
                p.bump();
            }
            p.expect(KwEndconfig);
            m.complete(p, ConfigDecl);
        }
        _ => module_item(p),
    }
}

fn module_like(p: &mut Parser, kind: SyntaxKind, end: SyntaxKind) {
    let m = p.start();
    p.bump();
    p.eat(KwStatic);
    p.eat(KwAutomatic);
    name(p);
    while p.at(KwImport) {
        import_decl(p);
    }
    if p.at(Hash) {
        param_port_list(p);
    }
    if p.at(LParen) {
        port_list(p);
    }
    p.expect(Semi);
    items(p, end);
    p.expect(end);
    end_label(p);
    m.complete(p, kind);
}

fn package(p: &mut Parser) {
    let m = p.start();
    p.bump();
    p.eat(KwStatic);
    p.eat(KwAutomatic);
    name(p);
    p.expect(Semi);
    items(p, KwEndpackage);
    p.expect(KwEndpackage);
    end_label(p);
    m.complete(p, PackageDecl);
}

/// Items until `end`, recovering at item boundaries after errors.
fn items(p: &mut Parser, end: SyntaxKind) {
    while !p.at(Eof) && !p.at(end) && !p.at_any(END_KEYWORDS) {
        if p.at_any(&[KwModule, KwMacromodule, KwPackage, KwPrimitive]) {
            break;
        }
        let before = p.position();
        let errors = p.error_count();
        module_item(p);
        if p.position() == before {
            p.error_bump("a module item");
        } else if p.error_count() > errors {
            p.recover(ITEM_SYNC);
        }
    }
}

pub(crate) fn module_item(p: &mut Parser) {
    if !p.descend() {
        p.skip_nested(Nest::Item);
        return;
    }
    attributes(p);
    let k = p.current();
    match k {
        Semi => {
            let m = p.start();
            p.bump();
            m.complete(p, NullStmt);
        }
        _ if is_direction(k) => port_decl(p),
        KwParameter | KwLocalparam | KwSpecparam => param_decl(p, true),
        KwTypedef => typedef(p),
        KwNettype => nettype_decl(p),
        KwImport if p.nth(1) == StringLiteral => skip_statement(p, "DPI import"),
        KwExport if p.nth(1) == StringLiteral => skip_statement(p, "DPI export"),
        KwImport => import_decl(p),
        KwExport => export_decl(p),
        KwAssign => continuous_assign(p),
        KwAlias => net_alias(p),
        KwAlways | KwAlwaysComb | KwAlwaysFf | KwAlwaysLatch => {
            let m = p.start();
            p.bump();
            statement(p);
            m.complete(p, AlwaysConstruct);
        }
        KwInitial => {
            let m = p.start();
            p.note_nonsynth(
                "initial",
                "initial block is kept, analysis uses only the values it sets",
            );
            p.bump();
            statement(p);
            m.complete(p, InitialConstruct);
        }
        KwFinal => {
            let m = p.start();
            p.note_nonsynth("final", "final block is kept but ignored by analysis");
            p.bump();
            statement(p);
            m.complete(p, FinalConstruct);
        }
        KwGenvar => {
            let m = p.start();
            p.bump();
            loop {
                name(p);
                if !p.eat(Comma) {
                    break;
                }
            }
            p.expect(Semi);
            m.complete(p, GenvarDecl);
        }
        KwGenerate => {
            let m = p.start();
            p.bump();
            items(p, KwEndgenerate);
            p.expect(KwEndgenerate);
            m.complete(p, GenerateRegion);
        }
        KwFor => loop_generate(p),
        KwIf => if_generate(p),
        KwCase => case_generate(p),
        KwBegin => generate_block(p),
        KwFunction | KwTask if out_of_block_method(p) => {
            let end = if k == KwFunction {
                KwEndfunction
            } else {
                KwEndtask
            };
            skip_region(p, k, end, "class method");
        }
        KwFunction => function_decl(p),
        KwTask => task_decl(p),
        KwConstraint => skip_constraint(p),
        KwDefparam => defparam(p),
        KwModport => modport(p),
        KwTimeunit | KwTimeprecision => {
            let m = p.start();
            p.bump();
            p.expect(TimeLiteral);
            if p.eat(Slash) {
                p.expect(TimeLiteral);
            }
            p.expect(Semi);
            m.complete(p, TimeunitDecl);
        }
        KwSpecify => {
            let m = p.start();
            p.note_nonsynth("specify", "specify block is kept but ignored by analysis");
            p.bump();
            while !p.at(Eof) && !p.at(KwEndspecify) && !p.at(KwEndmodule) {
                match p.at(KwSpecparam) && has_plain_values(p) {
                    true => param_decl(p, true),
                    false => p.bump(),
                }
            }
            p.expect(KwEndspecify);
            m.complete(p, SpecifyBlock);
        }
        _ if is_net_type(k) => net_decl(p),
        _ if is_gate(k) => gate_instantiation(p),
        KwClass => skip_region(p, KwClass, KwEndclass, "class declaration"),
        KwVirtual | KwInterface if p.nth(1) == KwClass => {
            skip_region(p, KwClass, KwEndclass, "class declaration")
        }
        KwCovergroup => skip_region(p, KwCovergroup, KwEndgroup, "covergroup declaration"),
        KwProperty => skip_region(p, KwProperty, KwEndproperty, "property declaration"),
        KwSequence => skip_region(p, KwSequence, KwEndsequence, "sequence declaration"),
        KwProgram => skip_region(p, KwProgram, KwEndprogram, "program declaration"),
        KwChecker => skip_region(p, KwChecker, KwEndchecker, "checker declaration"),
        KwClocking => skip_region(p, KwClocking, KwEndclocking, "clocking block"),
        KwDefault | KwGlobal if p.nth(1) == KwClocking => {
            if is_name_kind(p.nth(2)) && p.nth(3) == Semi {
                skip_statement(p, "clocking block");
            } else {
                skip_region(p, KwClocking, KwEndclocking, "clocking block");
            }
        }
        KwDefault if p.nth(1) == KwDisable => skip_statement(p, "default disable"),
        KwBind => skip_statement(p, "verification statement"),
        KwLet => let_decl(p),
        _ if is_assertion(k) => skip_assertion(p),
        _ if at_name(p) && p.nth(1) == Colon && is_assertion(p.nth(2)) => skip_assertion(p),
        // LRM 20.11: elaboration system tasks are module items.
        SystemIdent if p.nth(1) != ColonColon => {
            let m = p.start();
            if postfix_expr_or_error(p) {
                p.expect(Semi);
            }
            m.complete(p, ExprStmt);
        }
        KwConst | KwVar | KwStatic | KwAutomatic | KwSigned | KwUnsigned => data_decl(p),
        _ if is_type_keyword(k) => data_decl(p),
        _ if at_name(p) => ident_item(p),
        _ => p.error_bump("a module item"),
    }
    p.ascend();
}

fn postfix_expr_or_error(p: &mut Parser) -> bool {
    if postfix(p).is_some() {
        true
    } else {
        p.error_expected("expression");
        false
    }
}

/// An item starting with an identifier: an instantiation or a declaration
/// with a user-defined type.
fn ident_item(p: &mut Parser) {
    match p.nth(1) {
        Hash if class_scope(p) => skip_statement(p, "class scope declaration"),
        Hash if class_variable(p) => data_decl(p),
        Hash | LParen => instantiation(p),
        Ident | EscapedIdent => {
            let after = skip_dims(p, 2);
            if p.nth(after) == LParen {
                instantiation(p);
            } else {
                data_decl(p);
            }
        }
        Dot if is_name_kind(p.nth(2)) && is_name_kind(p.nth(3)) => {
            let m = p.start();
            interface_modport(p);
            declarators(p);
            p.expect(Semi);
            m.complete(p, PortDecl);
        }
        _ if at_user_type_decl(p) => data_decl(p),
        _ => p.error_bump("a module item"),
    }
}

/// `bus.slave` as the type of an interface port.
fn interface_modport(p: &mut Parser) {
    let t = p.start();
    name(p);
    p.bump();
    name(p);
    t.complete(p, InterfacePortType);
}

/// A declaration inside a block, function or task.
pub(crate) fn block_decl(p: &mut Parser) {
    match p.current() {
        KwParameter | KwLocalparam => param_decl(p, true),
        KwTypedef => typedef(p),
        KwImport => import_decl(p),
        KwLet => let_decl(p),
        k if is_direction(k) => port_decl(p),
        KwConst if p.nth(1) == KwRef => port_decl(p),
        _ => data_decl(p),
    }
}

/// Whether a block-level declaration starts here rather than a statement.
pub(crate) fn is_decl_start(p: &Parser) -> bool {
    let k = p.current();
    if is_type_keyword(k) {
        return !at_typed_value(p);
    }
    matches!(
        k,
        KwConst
            | KwVar
            | KwStatic
            | KwAutomatic
            | KwParameter
            | KwLocalparam
            | KwTypedef
            | KwImport
            | KwLet
            | KwInput
            | KwOutput
            | KwInout
            | KwRef
            | KwSigned
            | KwUnsigned
    ) || at_user_type_decl(p)
}

fn data_decl(p: &mut Parser) {
    let m = p.start();
    while p.at_any(&[KwConst, KwVar, KwStatic, KwAutomatic]) {
        p.bump();
    }
    data_type_or_implicit(p);
    declarators(p);
    p.expect(Semi);
    m.complete(p, DataDecl);
}

/// Whether the specparams of the declaration at `p` have one value each, other
/// than a pulse limit (LRM 30.7.1).
fn has_plain_values(p: &Parser) -> bool {
    let end = (1..).find(|&i| matches!(p.nth(i), Semi | KwEndspecify | KwEndmodule | Eof));
    let mut brackets = 0;
    (1..end.unwrap_or(1)).all(|i| match p.nth(i) {
        LBracket => {
            brackets += 1;
            true
        }
        RBracket => {
            brackets -= 1;
            true
        }
        Colon => brackets > 0,
        Ident => !p.nth_text(i).starts_with("PATHPULSE$"),
        _ => true,
    })
}

fn net_decl(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if at_strength(p) {
        strength(p);
    }
    if p.at_any(&[KwVectored, KwScalared]) {
        p.bump();
    }
    data_type_or_implicit(p);
    if p.at(Hash) {
        delay_control(p);
    }
    declarators(p);
    p.expect(Semi);
    m.complete(p, NetDecl);
}

fn port_decl(p: &mut Parser) {
    let m = p.start();
    direction(p);
    if is_net_type(p.current()) || p.at(KwVar) {
        p.bump();
    }
    data_type_or_implicit(p);
    declarators(p);
    p.expect(Semi);
    m.complete(p, PortDecl);
}

/// LRM A.2.7: `input`, `output`, `inout` or `[const] ref [static]`.
fn direction(p: &mut Parser) {
    if p.at(KwConst) && p.nth(1) == KwRef {
        p.bump();
    }
    if p.at(KwRef) {
        p.bump();
        p.eat(KwStatic);
    } else if is_direction(p.current()) {
        p.bump();
    }
}

/// LRM 6.6.7: `nettype data_type name [with resolution_function];`, where
/// the data type may also name another nettype.
fn nettype_decl(p: &mut Parser) {
    let m = p.start();
    p.bump();
    data_type(p);
    name(p);
    if p.at(KwWith) {
        p.note_nonsynth(
            "nettype resolution",
            "nettype resolution functions are kept but ignored by analysis",
        );
        p.bump();
        expect_expr(p);
    }
    p.expect(Semi);
    m.complete(p, NettypeDecl);
}

fn typedef(p: &mut Parser) {
    let m = p.start();
    p.bump();
    let forward = (p.at_any(&[KwEnum, KwStruct, KwUnion, KwClass])
        && is_name_kind(p.nth(1))
        && p.nth(2) == Semi)
        || (at_name(p) && p.nth(1) == Semi);
    if forward {
        if !at_name(p) {
            p.bump();
        }
        name(p);
    } else {
        if at_port_type(p) {
            let ty = p.start();
            expect_expr(p);
            ty.complete(p, DataType);
        } else {
            data_type(p);
        }
        name(p);
        unpacked_dims(p);
    }
    p.expect(Semi);
    m.complete(p, TypedefDecl);
}

/// LRM 6.18: `b.t` or `b[0].t`, a type of the interface behind port `b`.
fn at_port_type(p: &Parser) -> bool {
    let mut at = 1;
    let mut open = 0;
    while at_name(p) && at < 64 {
        match p.nth(at) {
            LBracket => open += 1,
            RBracket if open > 0 => open -= 1,
            Dot if open == 0 => return true,
            _ if open == 0 => return false,
            _ => {}
        }
        at += 1;
    }
    false
}

/// `parameter`, `localparam` or `specparam` declaration. In a parameter
/// port list `terminated` is false and the declaration ends at `,` or `)`.
/// LRM 11.12: `let name(ports) = expression;`.
pub(crate) fn let_decl(p: &mut Parser) {
    let m = p.start();
    p.bump();
    name(p);
    if p.at(LParen) {
        let l = p.start();
        p.bump();
        while !p.at_any(&[RParen, Eof, Semi]) {
            let port = p.start();
            if !p.eat(KwUntyped) {
                param_type(p);
            }
            name(p);
            unpacked_dims(p);
            if p.eat(Eq) {
                crate::parser::expr::expect_expr(p);
            }
            port.complete(p, LetPort);
            if !p.eat(Comma) {
                break;
            }
        }
        p.expect(RParen);
        l.complete(p, LetPortList);
    }
    p.expect(Eq);
    crate::parser::expr::expect_expr(p);
    p.expect(Semi);
    m.complete(p, LetDecl);
}

pub(crate) fn param_decl(p: &mut Parser, terminated: bool) {
    let m = p.start();
    p.bump();
    let is_type = p.eat(KwType);
    if !is_type {
        param_type(p);
    }
    param_assigns(p, is_type, terminated);
    if terminated {
        p.expect(Semi);
    }
    m.complete(p, ParamDecl);
}

fn param_type(p: &mut Parser) {
    if is_type_keyword(p.current()) || p.at_any(&[KwSigned, KwUnsigned, LBracket]) {
        data_type_or_implicit(p);
    } else if at_name(p) {
        let after = skip_dims(p, 1);
        let typed = if after == 1 {
            !matches!(p.nth(1), Eq | Comma | RParen | Semi)
        } else {
            is_name_kind(p.nth(after))
        };
        if typed {
            data_type(p);
        }
    }
}

fn param_assigns(p: &mut Parser, is_type: bool, terminated: bool) {
    loop {
        param_assign(p, is_type);
        if !terminated || !p.eat(Comma) {
            return;
        }
    }
}

fn param_assign(p: &mut Parser, is_type: bool) {
    let m = p.start();
    name(p);
    unpacked_dims(p);
    if p.eat(Eq) {
        if is_type {
            data_type(p);
        } else {
            crate::parser::expr::expect_param_value(p);
        }
    }
    m.complete(p, ParamAssign);
}

/// Whether token `i` is a type name with packed dimensions before a name:
/// `T [N-1:0] INIT`.
fn type_with_dims(p: &Parser, i: usize) -> bool {
    is_name_kind(p.nth(i)) && p.nth(i + 1) == LBracket && is_name_kind(p.nth(skip_dims(p, i + 1)))
}

fn param_port_list(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.expect(LParen) {
        let mut type_mode = false;
        if !p.at(RParen) {
            loop {
                let d = p.start();
                if p.at_any(&[KwParameter, KwLocalparam]) {
                    p.bump();
                    type_mode = p.eat(KwType);
                    if !type_mode {
                        param_type(p);
                    }
                } else if p.eat(KwType) {
                    type_mode = true;
                } else if is_type_keyword(p.current())
                    || p.at_any(&[KwSigned, KwUnsigned, LBracket])
                    || (at_name(p) && !matches!(p.nth(1), Eq | Comma | RParen | LBracket))
                    || type_with_dims(p, 0)
                {
                    type_mode = false;
                    param_type(p);
                }
                param_assign(p, type_mode);
                // `X = 2` after `int W = 8` continues the same declaration.
                while p.at(Comma)
                    && is_name_kind(p.nth(1))
                    && matches!(p.nth(2), Eq | Comma | RParen | LBracket)
                    && !type_with_dims(p, 1)
                {
                    p.bump();
                    param_assign(p, type_mode);
                }
                d.complete(p, ParamDecl);
                if !p.eat(Comma) {
                    break;
                }
            }
        }
        p.expect(RParen);
    }
    m.complete(p, ParamPortList);
}

fn port_list(p: &mut Parser) {
    let k1 = p.nth(1);
    let non_ansi = match k1 {
        Dot | LBrace => true,
        Ident | EscapedIdent => {
            let after = skip_dims(p, 2);
            matches!(p.nth(2), Comma | RParen)
                || (p.nth(2) == LBracket && !is_name_kind(p.nth(after)))
        }
        _ => false,
    };
    let m = p.start();
    p.bump();
    if non_ansi {
        if !p.at(RParen) {
            loop {
                non_ansi_port(p);
                if !p.eat(Comma) {
                    break;
                }
            }
        }
        p.expect(RParen);
        m.complete(p, NonAnsiPortList);
    } else {
        if !p.at(RParen) {
            loop {
                ansi_port(p);
                if !p.eat(Comma) {
                    break;
                }
            }
        }
        p.expect(RParen);
        m.complete(p, PortList);
    }
}

fn non_ansi_port(p: &mut Parser) {
    let m = p.start();
    if p.eat(Dot) {
        name(p);
        if p.expect(LParen) {
            if !p.at(RParen) {
                expect_expr(p);
            }
            p.expect(RParen);
        }
    } else if !p.at_any(&[Comma, RParen]) {
        expect_expr(p);
    }
    m.complete(p, NonAnsiPort);
}

fn ansi_port(p: &mut Parser) {
    let m = p.start();
    attributes(p);
    if is_direction(p.current()) {
        p.bump();
    }
    if is_net_type(p.current()) || p.at(KwVar) {
        p.bump();
    }
    if p.at(KwInterface) {
        let t = p.start();
        p.bump();
        if p.eat(Dot) {
            name(p);
        }
        t.complete(p, InterfacePortType);
    } else if at_name(p) && p.nth(1) == Dot && is_name_kind(p.nth(2)) && is_name_kind(p.nth(3)) {
        interface_modport(p);
    } else {
        data_type_or_implicit(p);
    }
    name(p);
    unpacked_dims(p);
    if p.eat(Eq) {
        expect_expr(p);
    }
    m.complete(p, AnsiPort);
}

fn import_decl(p: &mut Parser) {
    let m = p.start();
    p.bump();
    loop {
        let i = p.start();
        name(p);
        p.expect(ColonColon);
        if !p.eat(Star) {
            name(p);
        }
        i.complete(p, ImportItem);
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(Semi);
    m.complete(p, ImportDecl);
}

fn export_decl(p: &mut Parser) {
    let m = p.start();
    p.bump();
    loop {
        let i = p.start();
        if !p.eat(Star) {
            name(p);
        }
        p.expect(ColonColon);
        if !p.eat(Star) {
            name(p);
        }
        i.complete(p, ImportItem);
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(Semi);
    m.complete(p, ExportDecl);
}

fn continuous_assign(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if at_strength(p) {
        strength(p);
    }
    if p.at(Hash) {
        delay_control(p);
    }
    loop {
        let a = p.start();
        expect_expr(p);
        if p.expect(Eq) {
            expect_expr(p);
        }
        a.complete(p, AssignItem);
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(Semi);
    m.complete(p, ContinuousAssign);
}

/// LRM 10.11: `alias a = b = c;`.
fn net_alias(p: &mut Parser) {
    let m = p.start();
    p.bump();
    expect_expr(p);
    if p.expect(Eq) {
        expect_expr(p);
    }
    while p.eat(Eq) {
        expect_expr(p);
    }
    p.expect(Semi);
    m.complete(p, NetAlias);
}

pub(crate) fn param_value_assign(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.at(LParen) {
        arg_list(p);
    } else if postfix(p).is_none() {
        p.error_expected("parameter value");
    }
    m.complete(p, ParamValueAssign);
}

fn instantiation(p: &mut Parser) {
    let m = p.start();
    let t = p.start();
    p.bump();
    t.complete(p, TypeName);
    if at_strength(p) {
        strength(p);
    }
    if p.at(Hash) {
        param_value_assign(p);
    }
    loop {
        let h = p.start();
        // LRM 29.8: an instance of a primitive needs no name.
        if !p.at(LParen) {
            name(p);
            unpacked_dims(p);
        }
        if p.at(LParen) {
            arg_list(p);
        } else {
            p.expect(LParen);
        }
        h.complete(p, HierInstance);
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(Semi);
    m.complete(p, Instantiation);
}

fn gate_instantiation(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if at_strength(p) {
        strength(p);
    }
    if p.at(Hash) {
        delay_control(p);
    }
    loop {
        let g = p.start();
        if at_name(p) {
            name(p);
            unpacked_dims(p);
        }
        if p.expect(LParen) {
            loop {
                expect_expr(p);
                if !p.eat(Comma) {
                    break;
                }
            }
            p.expect(RParen);
        }
        g.complete(p, GateInstance);
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(Semi);
    m.complete(p, GateInstantiation);
}

fn generate_block(p: &mut Parser) {
    let m = p.start();
    if at_name(p) && p.nth(1) == Colon && p.nth(2) == KwBegin {
        name(p);
        p.bump();
    }
    if p.eat(KwBegin) {
        if p.at(Colon) && is_name_kind(p.nth(1)) {
            p.bump();
            name(p);
        }
        items(p, KwEnd);
        p.expect(KwEnd);
        end_label(p);
    } else {
        module_item(p);
    }
    m.complete(p, GenerateBlock);
}

fn loop_generate(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.expect(LParen) {
        let init = p.start();
        p.eat(KwGenvar);
        name(p);
        if p.expect(Eq) {
            expect_expr(p);
        }
        init.complete(p, GenvarInit);
        p.expect(Semi);
        expect_expr(p);
        p.expect(Semi);
        step(p);
        p.expect(RParen);
    }
    generate_block(p);
    m.complete(p, LoopGenerate);
}

fn if_generate(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.expect(LParen) {
        expect_expr(p);
        p.expect(RParen);
    }
    generate_block(p);
    if p.eat(KwElse) {
        generate_block(p);
    }
    m.complete(p, IfGenerate);
}

fn case_generate(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.expect(LParen) {
        expect_expr(p);
        p.expect(RParen);
    }
    while !p.at(KwEndcase) && !p.at(Eof) && !p.at_any(END_KEYWORDS) {
        let before = p.position();
        let item = p.start();
        if p.eat(KwDefault) {
            p.eat(Colon);
        } else {
            loop {
                expect_expr(p);
                if !p.eat(Comma) {
                    break;
                }
            }
            p.expect(Colon);
        }
        generate_block(p);
        item.complete(p, CaseGenerateItem);
        if p.position() == before {
            p.error_bump("case item");
        }
    }
    p.expect(KwEndcase);
    m.complete(p, CaseGenerate);
}

fn subroutine_header(p: &mut Parser) {
    p.eat(KwStatic);
    p.eat(KwAutomatic);
    let k = p.current();
    let has_type = if is_type_keyword(k) || matches!(k, KwSigned | KwUnsigned | LBracket) {
        true
    } else if at_name(p) {
        let after = super::skip_type_name(p, 0);
        let after = skip_dims(p, after);
        is_name_kind(p.nth(after))
    } else {
        false
    };
    if has_type && !data_type_or_implicit(p) {
        data_type(p);
    }
    name(p);
    if p.at(LParen) {
        tf_port_list(p);
    }
    p.expect(Semi);
}

fn function_decl(p: &mut Parser) {
    let m = p.start();
    p.bump();
    subroutine_header(p);
    block_items(p, &[KwEndfunction]);
    p.expect(KwEndfunction);
    end_label(p);
    m.complete(p, FunctionDecl);
}

fn task_decl(p: &mut Parser) {
    let m = p.start();
    p.bump();
    p.eat(KwStatic);
    p.eat(KwAutomatic);
    name(p);
    if p.at(LParen) {
        tf_port_list(p);
    }
    p.expect(Semi);
    block_items(p, &[KwEndtask]);
    p.expect(KwEndtask);
    end_label(p);
    m.complete(p, TaskDecl);
}

fn tf_port_list(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if !p.at(RParen) {
        loop {
            let t = p.start();
            attributes(p);
            direction(p);
            p.eat(KwVar);
            data_type_or_implicit(p);
            name(p);
            unpacked_dims(p);
            if p.eat(Eq) {
                expect_expr(p);
            }
            t.complete(p, TfPort);
            if !p.eat(Comma) {
                break;
            }
        }
    }
    p.expect(RParen);
    m.complete(p, TfPortList);
}

fn defparam(p: &mut Parser) {
    let m = p.start();
    p.bump();
    loop {
        let a = p.start();
        if postfix(p).is_none() {
            p.error_expected("parameter name");
        }
        if p.expect(Eq) {
            expect_expr(p);
        }
        a.complete(p, DefparamAssign);
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(Semi);
    m.complete(p, DefparamDecl);
}

fn modport(p: &mut Parser) {
    let m = p.start();
    p.bump();
    loop {
        let item = p.start();
        name(p);
        if p.expect(LParen) {
            loop {
                let port = p.start();
                attributes(p);
                if is_direction(p.current()) || p.at_any(&[KwImport, KwExport, KwClocking]) {
                    p.bump();
                }
                if p.eat(Dot) {
                    name(p);
                    if p.expect(LParen) {
                        if !p.at(RParen) {
                            expect_expr(p);
                        }
                        p.expect(RParen);
                    }
                } else {
                    name(p);
                }
                port.complete(p, ModportPort);
                if !p.eat(Comma) {
                    break;
                }
            }
            p.expect(RParen);
        }
        item.complete(p, ModportItem);
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(Semi);
    m.complete(p, ModportDecl);
}

fn primitive(p: &mut Parser) {
    let m = p.start();
    p.bump();
    name(p);
    if p.at(LParen) {
        let l = p.start();
        p.bump();
        while !p.at(RParen) && !p.at(Eof) && !p.at(Semi) {
            p.bump();
        }
        p.expect(RParen);
        l.complete(p, UdpPortList);
    }
    p.expect(Semi);
    while !p.at(Eof) && !p.at(KwTable) && !p.at(KwEndprimitive) {
        let before = p.position();
        if p.at(KwInitial) {
            let i = p.start();
            skip_to_semi(p);
            i.complete(p, UdpInitial);
        } else {
            module_item(p);
        }
        if p.position() == before {
            p.error_bump("a primitive declaration");
        }
    }
    if p.at(KwTable) {
        let t = p.start();
        p.bump();
        while !p.at(Eof) && !p.at(KwEndtable) && !p.at(KwEndprimitive) {
            let e = p.start();
            while !p.at(Eof) && !p.at(Semi) && !p.at(KwEndtable) {
                p.bump();
            }
            p.expect(Semi);
            e.complete(p, UdpEntry);
        }
        p.expect(KwEndtable);
        t.complete(p, UdpTable);
    }
    p.expect(KwEndprimitive);
    end_label(p);
    m.complete(p, PrimitiveDecl);
}

/// LRM 8.24: `function C::f(...)` defines a method of class `C` outside it.
fn out_of_block_method(p: &Parser) -> bool {
    let mut i = 1;
    while i < 64 {
        match p.nth(i) {
            Hash => i = skip_group(p, i + 1, LParen, RParen),
            LBracket => i = skip_dims(p, i),
            ColonColon
                if matches!(p.nth(i + 1), Ident | EscapedIdent | KwNew)
                    && matches!(p.nth(i + 2), LParen | Semi) =>
            {
                return true
            }
            LParen | Semi | Eof => return false,
            _ => i += 1,
        }
    }
    false
}

/// `C #(...) x;`: an instance always has a port list, so this declares a
/// variable of a parameterized class.
fn class_variable(p: &Parser) -> bool {
    let i = skip_group(p, 2, LParen, RParen);
    p.nth(2) == LParen
        && is_name_kind(p.nth(i))
        && matches!(p.nth(skip_dims(p, i + 1)), Semi | Comma | Eq)
}

/// `C #(...)::t x;` names a type inside a class specialization.
fn class_scope(p: &Parser) -> bool {
    p.nth(2) == LParen && p.nth(skip_group(p, 2, LParen, RParen)) == ColonColon
}

/// LRM 18.5.1: a constraint of a class declared outside it.
fn skip_constraint(p: &mut Parser) {
    let m = p.start();
    p.verif_skip("constraint declaration");
    while !p.at(Eof) && !p.at(LBrace) && !p.at(Semi) {
        p.bump();
    }
    if p.at(LBrace) {
        skip_balanced(p, LBrace, RBrace);
    } else {
        p.eat(Semi);
    }
    m.complete(p, VerifSkip);
}

/// Skips from `begin` to its matching `end`, counting nested pairs, and
/// warns that the construct was skipped.
pub(crate) fn skip_region(p: &mut Parser, begin: SyntaxKind, end: SyntaxKind, what: &str) {
    let m = p.start();
    while p.at_any(&[KwVirtual, KwInterface, KwDefault, KwGlobal]) && !p.at(begin) {
        p.bump();
    }
    p.verif_skip(what);
    let mut depth = 0usize;
    let mut prev = Eof;
    while !p.at(Eof) {
        let k = p.current();
        if k == begin && prev != KwTypedef {
            depth += 1;
        } else if k == end {
            depth = depth.saturating_sub(1);
        }
        prev = k;
        p.bump();
        if depth == 0 {
            break;
        }
    }
    end_label(p);
    m.complete(p, VerifSkip);
}

fn skip_statement(p: &mut Parser, what: &str) {
    let m = p.start();
    p.verif_skip(what);
    skip_to_semi(p);
    m.complete(p, VerifSkip);
}

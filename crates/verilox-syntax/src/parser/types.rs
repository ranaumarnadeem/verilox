// SPDX-License-Identifier: Apache-2.0
use super::expr::expr;
use super::{at_name, name, user_type_then_name, Nest, Parser};
use crate::kind::SyntaxKind::{self, *};

pub(crate) fn is_integer_vector(k: SyntaxKind) -> bool {
    matches!(k, KwLogic | KwBit | KwReg)
}

pub(crate) fn is_integer_atom(k: SyntaxKind) -> bool {
    matches!(
        k,
        KwByte | KwShortint | KwInt | KwLongint | KwInteger | KwTime
    )
}

pub(crate) fn is_type_keyword(k: SyntaxKind) -> bool {
    is_integer_vector(k)
        || is_integer_atom(k)
        || matches!(
            k,
            KwReal
                | KwShortreal
                | KwRealtime
                | KwString
                | KwChandle
                | KwEvent
                | KwVoid
                | KwStruct
                | KwUnion
                | KwEnum
                | KwType
                | KwVirtual
        )
}

pub(crate) fn is_net_type(k: SyntaxKind) -> bool {
    matches!(
        k,
        KwWire
            | KwTri
            | KwTri0
            | KwTri1
            | KwWand
            | KwTriand
            | KwWor
            | KwTrior
            | KwTrireg
            | KwUwire
            | KwSupply0
            | KwSupply1
            | KwInterconnect
    )
}

pub(crate) fn is_direction(k: SyntaxKind) -> bool {
    matches!(k, KwInput | KwOutput | KwInout | KwRef)
}

pub(crate) fn is_strength(k: SyntaxKind) -> bool {
    matches!(
        k,
        KwSupply0
            | KwStrong0
            | KwPull0
            | KwWeak0
            | KwHighz0
            | KwSupply1
            | KwStrong1
            | KwPull1
            | KwWeak1
            | KwHighz1
            | KwSmall
            | KwMedium
            | KwLarge
    )
}

fn signing(p: &mut Parser) {
    if p.at_any(&[KwSigned, KwUnsigned]) {
        p.bump();
    }
}

/// `[...]` dimension of kind `PackedDim` or `UnpackedDim`.
pub(crate) fn dimension(p: &mut Parser, kind: SyntaxKind) {
    let m = p.start();
    p.bump();
    if p.at(Star) && p.nth(1) == RBracket {
        p.bump();
    } else if !p.at(RBracket) {
        if super::types::is_type_keyword(p.current()) {
            data_type(p);
        } else if expr(p).is_none() {
            p.error_expected("expression");
        }
        if p.at_any(&[Colon, PlusColon, MinusColon]) {
            p.bump();
            if expr(p).is_none() {
                p.error_expected("expression");
            }
        }
    }
    p.expect(RBracket);
    m.complete(p, kind);
}

pub(crate) fn packed_dims(p: &mut Parser) {
    while p.at(LBracket) {
        dimension(p, PackedDim);
    }
}

pub(crate) fn unpacked_dims(p: &mut Parser) {
    while p.at(LBracket) {
        dimension(p, UnpackedDim);
    }
}

/// A data type, or nothing when the next tokens are a declared name. Returns
/// whether a type was parsed.
pub(crate) fn data_type_or_implicit(p: &mut Parser) -> bool {
    let k = p.current();
    if is_type_keyword(k) && p.nth(1) != Apostrophe {
        data_type(p);
        true
    } else if matches!(k, KwSigned | KwUnsigned | LBracket) {
        let m = p.start();
        signing(p);
        packed_dims(p);
        m.complete(p, DataType);
        true
    } else if user_type_then_name(p) {
        data_type(p);
        true
    } else {
        false
    }
}

pub(crate) fn data_type(p: &mut Parser) {
    if !p.descend() {
        p.skip_nested(Nest::Type);
        return;
    }
    let m = p.start();
    let k = p.current();
    match k {
        KwStruct | KwUnion => struct_type(p),
        KwEnum => enum_type(p),
        _ if is_integer_vector(k) => {
            p.bump();
            signing(p);
        }
        _ if is_integer_atom(k) => {
            p.bump();
            signing(p);
        }
        KwReal | KwShortreal | KwRealtime | KwString | KwChandle | KwEvent | KwVoid => p.bump(),
        KwType => {
            p.bump();
            if p.eat(LParen) {
                if is_type_keyword(p.current()) {
                    data_type(p);
                } else if expr(p).is_none() {
                    p.error_expected("expression or type");
                }
                p.expect(RParen);
            }
        }
        KwVirtual => {
            p.bump();
            p.eat(KwInterface);
            type_name(p);
        }
        _ if at_name(p) => type_name(p),
        _ => p.error_expected("data type"),
    }
    packed_dims(p);
    m.complete(p, DataType);
    p.ascend();
}

/// `name`, `pkg::name`, `name#(...)` or `name.modport` as a type.
pub(crate) fn type_name(p: &mut Parser) {
    let m = p.start();
    if p.nth(1) == ColonColon {
        let s = p.start();
        p.bump();
        while p.at(ColonColon) && super::is_name_kind(p.nth(1)) {
            p.bump();
            p.bump();
        }
        s.complete(p, ScopedName);
    } else {
        p.bump();
    }
    if p.at(Hash) && p.nth(1) == LParen {
        super::items::param_value_assign(p);
    }
    m.complete(p, TypeName);
}

fn struct_type(p: &mut Parser) {
    let m = p.start();
    p.bump();
    p.eat(KwTagged);
    if p.eat(KwPacked) {
        signing(p);
    }
    if p.expect(LBrace) {
        while !p.at(RBrace) && !p.at(Eof) && !p.at_any(super::END_KEYWORDS) {
            let before = p.position();
            struct_member(p);
            if p.position() == before {
                p.error_bump("struct member");
            }
        }
        p.expect(RBrace);
    }
    m.complete(p, StructType);
}

fn struct_member(p: &mut Parser) {
    let m = p.start();
    while p.at_any(&[KwRand, KwRandc]) {
        p.bump();
    }
    if !data_type_or_implicit(p) {
        if at_name(p) && p.nth(1) != Semi {
            data_type(p);
        } else {
            p.error_expected("data type");
        }
    }
    declarators(p);
    p.expect(Semi);
    m.complete(p, StructMember);
}

fn enum_type(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if !p.at(LBrace) {
        data_type(p);
    }
    if p.expect(LBrace) {
        loop {
            let e = p.start();
            if !name(p) {
                e.abandon(p);
                break;
            }
            if p.eat(LBracket) {
                expr(p);
                if p.eat(Colon) {
                    expr(p);
                }
                p.expect(RBracket);
            }
            if p.eat(Eq) && expr(p).is_none() {
                p.error_expected("expression");
            }
            e.complete(p, Enumerator);
            if !p.eat(Comma) {
                break;
            }
        }
        p.expect(RBrace);
    }
    m.complete(p, EnumType);
}

/// `name dims [= expr]` declarators separated by commas. A keyword in the
/// name position is reported and kept inside the declarator.
pub(crate) fn declarators(p: &mut Parser) {
    loop {
        let m = p.start();
        if p.current().is_keyword() && matches!(p.nth(1), Semi | Comma | Eq | LBracket) {
            p.error_expected("identifier");
            let e = p.start();
            p.bump();
            e.complete(p, Error);
        } else if !name(p) {
            m.abandon(p);
            return;
        }
        unpacked_dims(p);
        if p.eat(Eq) && expr(p).is_none() {
            p.error_expected("expression");
        }
        m.complete(p, Declarator);
        if !p.eat(Comma) {
            return;
        }
    }
}

/// `(strong0, weak1)`, `(small)` and similar strength specifications.
pub(crate) fn strength(p: &mut Parser) {
    let m = p.start();
    p.bump();
    while is_strength(p.current()) || p.at(Comma) {
        p.bump();
    }
    p.expect(RParen);
    m.complete(p, Strength);
}

pub(crate) fn at_strength(p: &Parser) -> bool {
    p.at(LParen) && is_strength(p.nth(1))
}

/// Whether a declaration of a user-defined type starts here: a type name
/// (possibly scoped or parameterized) with dims, then a name.
pub(crate) fn at_user_type_decl(p: &Parser) -> bool {
    user_type_then_name(p)
}

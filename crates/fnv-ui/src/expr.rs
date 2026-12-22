//! Trait expressions: the operator elements inside a trait (`<copy>`, `<add>`,
//! `<onlyif>` …) read into a list of [`Op`]s (docs/spec-notes/menu-xml.md §4).

use crate::value::Value;
use crate::xml::{Element, Node};

// The stock XML mostly spells operators and sources in lower case.
fn ascii_tag(tag: &str) -> std::borrow::Cow<'_, str> {
    if tag.as_bytes().iter().any(u8::is_ascii_uppercase) {
        std::borrow::Cow::Owned(tag.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(tag)
    }
}

/// Which tile an operator reads from: its `src` attribute (menu-xml.md §4.2).
#[derive(Clone, Debug, PartialEq)]
pub enum Src {
    /// `me()`: the tile the trait is on.
    Me,
    /// `parent()`.
    Parent,
    /// `grandparent()`.
    Grandparent,
    /// `parent(name)`: the nearest enclosing tile of that name [hypothesis].
    Ancestor(String),
    /// `child(name)`; `child()` the first child [hypothesis].
    Child(Option<String>),
    /// `sibling(name)`; `sibling()` the tile just before this one [hypothesis].
    Sibling(Option<String>),
    /// `screen()`: the view (its traits set by the engine).
    Screen,
    /// `globals()`: the tile `menus\globals.xml` builds.
    Globals,
    /// `io()`: the menu the tile is in, whose traits the game's code reads and writes
    /// [hypothesis: barter_menu.xml reads `io()`'s `_IsContainerListSelected`, which its
    /// `<menu>` element declares].
    Io,
    /// `strings()`: the interface's strings [hypothesis: which ones is not known].
    Strings,
    /// A tile named in the attribute without brackets: the first tile of that name in
    /// the same menu, else the menu of that name [hypothesis].
    Named(String),
}

impl Src {
    pub fn parse(s: &str) -> Src {
        let t = s.trim();
        let Some(open) = t.find('(') else {
            return Src::Named(t.to_string());
        };
        let head = ascii_tag(t[..open].trim());
        let inner = t[open + 1..].trim_end().trim_end_matches(')').trim();
        let arg = (!inner.is_empty()).then(|| inner.to_string());
        match (head.as_ref(), arg) {
            ("me", _) => Src::Me,
            ("parent", None) => Src::Parent,
            ("parent", Some(a)) => Src::Ancestor(a),
            ("grandparent", _) => Src::Grandparent,
            ("child", a) => Src::Child(a),
            ("sibling", a) => Src::Sibling(a),
            ("screen", _) => Src::Screen,
            // One vanilla file writes `gloabls()` [observed]; read as meant.
            ("globals" | "gloabls", _) => Src::Globals,
            ("io", _) => Src::Io,
            ("strings", _) => Src::Strings,
            _ => Src::Named(t.to_string()),
        }
    }
}

/// What an operator works with.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    /// Nothing written: `<floor/>`.
    None,
    /// A literal or constant: `<add> 2 </add>`, `<eq> &center; </eq>`.
    Const(Value),
    /// A trait of another tile: `<copy src="parent()" trait="width"/>`.
    Ref { src: Src, name: String },
    /// Operators nested inside: `<sub> <copy …/> <div> 2 </div> </sub>`, worked out on
    /// their own first.
    Seq(Vec<Op>),
}

pub const PLAYER_TEXT_CODES: [&str; 5] = [
    "&PCName;", "&PCRace;", "&PCSex;", "&PCSexPronoun;", "&PCSexPossessive;",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Copy,
    /// Internal concatenation for XML text containing player character codes.
    AppendText,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Min,
    Max,
    Floor,
    Ceil,
    Round,
    Trunc,
    Abs,
    /// UIO argument negation: replace the accumulator with `-argument`.
    Neg,
    /// UIO extra argument operators (uio-four-operators.md).
    Sin,
    Cos,
    Log,
    Pow,
    /// UIO accumulated bit test (ui-bit-test-operator.md).
    BitTest,
    /// Bounded exact-integer operations (mcm-rgb-integer-consumers.md).
    BitAnd,
    ShiftLeft,
    ShiftRight,
    Rand,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
    Not,
    OnlyIf,
    OnlyIfNot,
    /// `<ref>`: a live link to another tile's trait, read as `copy` [hypothesis].
    Ref,
}

impl OpKind {
    /// The operator a tag names; None for a tag that is not one.
    pub fn from_tag(tag: &str) -> Option<OpKind> {
        Some(match ascii_tag(tag).as_ref() {
            "copy" => OpKind::Copy,
            "add" => OpKind::Add,
            "sub" => OpKind::Sub,
            // Both spellings are in the vanilla files [observed: 193 `mul`, 120 `mult`].
            "mul" | "mult" => OpKind::Mul,
            "div" => OpKind::Div,
            "mod" => OpKind::Mod,
            "min" => OpKind::Min,
            "max" => OpKind::Max,
            "floor" => OpKind::Floor,
            "ceil" => OpKind::Ceil,
            "round" => OpKind::Round,
            "trunc" => OpKind::Trunc,
            "abs" => OpKind::Abs,
            "neg" => OpKind::Neg,
            "sin" => OpKind::Sin,
            "cos" => OpKind::Cos,
            "log" => OpKind::Log,
            "pow" => OpKind::Pow,
            "bt" => OpKind::BitTest,
            "land" => OpKind::BitAnd,
            "shl" => OpKind::ShiftLeft,
            "shr" => OpKind::ShiftRight,
            "rand" => OpKind::Rand,
            "eq" => OpKind::Eq,
            "neq" => OpKind::Neq,
            "lt" => OpKind::Lt,
            "lte" => OpKind::Lte,
            "gt" => OpKind::Gt,
            "gte" => OpKind::Gte,
            "and" => OpKind::And,
            "or" => OpKind::Or,
            "not" => OpKind::Not,
            "onlyif" => OpKind::OnlyIf,
            // `onlynotif` is in three vanilla files [observed]; read as `onlyifnot`.
            "onlyifnot" | "onlynotif" => OpKind::OnlyIfNot,
            "ref" => OpKind::Ref,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Op {
    pub kind: OpKind,
    pub arg: Arg,
}

// The 94 unprefixed constants in the 121 stock menu XML files
// [observed: Fallout - Misc.bsa, docs/spec-notes/menu-xml.md §2.3].
const STOCK_XML_SYMBOLS: &[&str] = &[
    "_cancelbutton", "_listcontents", "_listitem", "_savedpicture", "bartermenu",
    "blackjackmenu", "bookmenu", "breathmenu", "caravanmenu", "center",
    "chargenmenu", "companionwheelmenu", "computersmenu", "console", "containermenu",
    "creditsmenu", "default_accept", "dialogmenu", "does_not_stack", "down",
    "false", "generic", "genericmenu", "glow_branch", "hackingmenu",
    "highdef", "hudalt", "hudmain", "hudmainmenu", "inventorymenu",
    "itemmodmenu", "left", "levelupmenu", "loadgamemenu", "loadingmenu",
    "lockpickmenu", "lovetestermenu", "main", "mainmenu", "mapmenu",
    "messagemenu", "next", "no_click_past", "noglow_branch", "nosound",
    "nosystemcolor", "pausemenu", "pipboy", "pipboymenu", "prev",
    "quantitymenu", "quickkeysmenu", "racesexmenu", "recipemenu", "repairmenu",
    "repairservicesmenu", "reputationmenu", "right", "roulettemenu", "savegamemenu",
    "scale", "selectmenu", "sleepwaitmenu", "slotmachinemenu", "specialbookmenu",
    "startmenu", "statsmenu", "surgerymenu", "system", "terminal",
    "texteditmenu", "traitmenu", "traitselectmenu", "true", "tutorialmenu",
    "up", "uselocalcolor", "vatsmenu", "xbox", "xboxhint",
    "xbuttona", "xbuttonb", "xbuttonl", "xbuttonlb", "xbuttonls",
    "xbuttonlt", "xbuttonr", "xbuttonrb", "xbuttonrt", "xbuttonx",
    "xbuttony", "xenon", "xitem", "xlist",
];

/// A literal from text and entities: a lone entity is its constant, or the game string
/// it names (`&-sName;`, or an unprefixed `&sName;` when not a numeric/menu-class
/// constant and `string` answers it); otherwise the text with any game strings put in.
pub fn literal(nodes: &[Node], string: &dyn Fn(&str) -> Option<String>) -> Value {
    literal_with(nodes, &|name, _| string(name), false)
}

/// Like [`literal`], telling `string` whether the entity carried the explicit `&-`
/// game-string prefix so callers can record explicit misses without polluting missing-read
/// tables with ordinary UI constants (`&center;`, `&scale;`, …).
fn literal_with(nodes: &[Node], string: &dyn Fn(&str, bool) -> Option<String>, string_trait: bool) -> Value {
    if let [Node::Text(t)] = nodes {
        return Value::literal(t);
    }
    let mut pieces = nodes.iter().filter(|n| !matches!(n, Node::Text(t) if t.trim().is_empty()));
    if let (Some(Node::Entity(e)), None) = (pieces.next(), pieces.next()) {
        if !e.starts_with('-') {
            if let Some(found) = unprefixed_string(e, string) {
                return Value::literal(&found);
            }
            let name = e.to_ascii_lowercase();
            return if string_trait && STOCK_XML_SYMBOLS.binary_search(&name.as_str()).is_err()
                && crate::value::sym_number(&name).is_none()
            {
                Value::Str(format!("&{e};"))
            } else {
                Value::Sym(name)
            };
        }
    }
    Value::literal(&literal_text(nodes, string))
}

fn unprefixed_string(entity: &str, string: &dyn Fn(&str, bool) -> Option<String>) -> Option<String> {
    if crate::value::sym_number(&entity.to_ascii_lowercase()).is_some() {
        return None;
    }
    string(entity, false)
}

fn literal_text(nodes: &[Node], string: &dyn Fn(&str, bool) -> Option<String>) -> String {
    let mut text = String::new();
    for node in nodes {
        match node {
            Node::Text(t) => text.push_str(t),
            Node::Entity(e) => match e.strip_prefix('-') {
                Some(name) => text.push_str(&string(name, true).unwrap_or_default()),
                None => match unprefixed_string(e, string) {
                    Some(found) => text.push_str(&found),
                    None => {
                        text.push('&');
                        text.push_str(e);
                        text.push(';');
                    }
                },
            },
            Node::Element(_) => {}
        }
    }
    text
}

pub(crate) fn literal_arg(nodes: &[Node], string: &dyn Fn(&str, bool) -> Option<String>, string_trait: bool) -> Arg {
    if string_trait {
        let codes = nodes.iter().enumerate().filter_map(|(index, node)| {
            let Node::Entity(entity) = node else { return None };
            PLAYER_TEXT_CODES.into_iter().find(|code| code[1..code.len() - 1].eq_ignore_ascii_case(entity)).map(|code| (index, code))
        });
        let mut ops = Vec::new();
        let mut start = 0;
        for (index, code) in codes {
            let text = literal_text(&nodes[start..index], string);
            if start == 0 {
                ops.push(Op { kind: OpKind::Copy, arg: Arg::Const(Value::Str(text.trim_start().to_owned())) });
            } else if !text.is_empty() {
                ops.push(Op { kind: OpKind::AppendText, arg: Arg::Const(Value::Str(text)) });
            }
            ops.push(Op { kind: OpKind::AppendText, arg: Arg::Ref { src: Src::Strings, name: code.into() } });
            start = index + 1;
        }
        if start != 0 {
            let text = literal_text(&nodes[start..], string);
            let text = text.trim_end();
            if !text.is_empty() {
                ops.push(Op { kind: OpKind::AppendText, arg: Arg::Const(Value::Str(text.to_owned())) });
            }
            return Arg::Seq(ops);
        }
    }
    Arg::Const(literal_with(nodes, string, string_trait))
}

/// The operators of an element's content, with `warn` told of any element that is no
/// operator. Text before the first operator is a starting `copy` [hypothesis: the files
/// always start with an explicit `<copy>`].
pub fn ops_of(nodes: &[Node], string: &dyn Fn(&str) -> Option<String>, warn: &mut dyn FnMut(String)) -> Vec<Op> {
    ops_of_with(nodes, &|name, _| string(name), warn, false)
}

pub(crate) fn ops_of_with(nodes: &[Node], string: &dyn Fn(&str, bool) -> Option<String>, warn: &mut dyn FnMut(String), string_trait: bool) -> Vec<Op> {
    let first_op = nodes.iter().position(|n| matches!(n, Node::Element(_))).unwrap_or(nodes.len());
    let (lead, rest) = nodes.split_at(first_op);
    let has_lead = lead.iter().any(|n| match n {
        Node::Text(t) => !t.trim().is_empty(),
        _ => true,
    });
    // Many menu traits have just one operator. Keep the backing storage
    // proportional to the expression, even on a heavily repeated template.
    let n = (rest.len() + usize::from(has_lead)).min(4);
    let mut ops = Vec::with_capacity(n);
    if has_lead {
        ops.push(Op { kind: OpKind::Copy, arg: literal_arg(lead, string, string_trait) });
    }
    for n in rest {
        let Node::Element(e) = n else { continue };
        match OpKind::from_tag(&e.name) {
            Some(kind) => ops.push(Op { kind, arg: arg_of_with(e, string, warn, string_trait) }),
            None => warn(format!("line {}: <{}> is no operator; ignored", e.line, e.name)),
        }
    }
    ops
}

fn arg_of_with(e: &Element, string: &dyn Fn(&str, bool) -> Option<String>, warn: &mut dyn FnMut(String), string_trait: bool) -> Arg {
    if let Some(src) = e.attr("src") {
        return Arg::Ref { src: Src::parse(src), name: e.attr("trait").unwrap_or("").to_string() };
    }
    if e.elements().next().is_some() {
        return Arg::Seq(ops_of_with(&e.children, string, warn, string_trait));
    }
    let blank = e.children.iter().all(|n| matches!(n, Node::Text(t) if t.trim().is_empty()));
    if blank {
        Arg::None
    } else {
        literal_arg(&e.children, string, string_trait)
    }
}

/// Whether a trait's content holds operators (else it is a plain value).
pub fn has_ops(e: &Element) -> bool {
    e.elements().next().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml::parse;

    fn first(src: &str) -> Element {
        match parse(src).nodes.into_iter().next() {
            Some(Node::Element(e)) => e,
            other => panic!("{other:?}"),
        }
    }

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn string_literals_preserve_unknown_entity_spelling_and_stock_symbols() {
        let unknown = first("<string> &NoSuchCode; </string>");
        assert_eq!(literal_arg(&unknown.children, &|_, _| None, true),
                   Arg::Const(Value::Str("&NoSuchCode;".into())));
        for name in STOCK_XML_SYMBOLS {
            let xml = first(&format!("<string>&{name};</string>"));
            assert_eq!(literal_arg(&xml.children, &|_, _| None, true),
                       Arg::Const(Value::Sym((*name).into())), "{name}");
        }
        let other_trait = first("<_mode>&ModEntity;</_mode>");
        assert_eq!(literal_arg(&other_trait.children, &|_, _| None, false),
                   Arg::Const(Value::Sym("modentity".into())));
    }

    #[test]
    fn mixed_case_ops_keep_their_leading_literal_and_ignored_whitespace() {
        let e = first("<x> 2 <aDd src=\"PaReNt()\" trait=\"Foo\"/><mul>3</mul></x>");
        let ops = ops_of(&e.children, &none, &mut |w| panic!("{w}"));
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0].kind, OpKind::Copy);
        assert_eq!(ops[0].arg, Arg::Const(Value::Num(2.0)));
        assert_eq!(ops[1].kind, OpKind::Add);
        assert_eq!(ops[1].arg, Arg::Ref { src: Src::Parent, name: "Foo".into() });
        assert_eq!(ops[2].arg, Arg::Const(Value::Num(3.0)));
        let e = first("<x>   <COPY> &True; </COPY></x>");
        let ops = ops_of(&e.children, &none, &mut |w| panic!("{w}"));
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].arg, Arg::Const(Value::Sym("true".into())));
    }

    #[test]
    fn sources() {
        assert_eq!(Src::parse("parent()"), Src::Parent);
        assert_eq!(Src::parse("sibling(MeterBackground)"), Src::Sibling(Some("MeterBackground".into())));
        assert_eq!(Src::parse("child()"), Src::Child(None));
        assert_eq!(Src::parse("parent(CWM_MainRect)"), Src::Ancestor("CWM_MainRect".into()));
        assert_eq!(Src::parse("gloabls()"), Src::Globals);
        assert_eq!(Src::parse("StatsMenu"), Src::Named("StatsMenu".into()));
    }

    #[test]
    fn nested_operators() {
        let e = first(
            "<x><copy> 0 </copy><sub><copy src=\"parent()\" trait=\"width\"/><div> 2 </div>\
             <onlyif><copy src=\"parent()\" trait=\"justify\"/><eq> &center; </eq></onlyif></sub></x>",
        );
        let mut warns = Vec::new();
        let ops = ops_of(&e.children, &none, &mut |w| warns.push(w));
        assert!(warns.is_empty());
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0], Op { kind: OpKind::Copy, arg: Arg::Const(Value::Num(0.0)) });
        let Arg::Seq(inner) = &ops[1].arg else { panic!() };
        assert_eq!(inner.len(), 3);
        assert_eq!(inner[0].arg, Arg::Ref { src: Src::Parent, name: "width".into() });
        let Arg::Seq(cond) = &inner[2].arg else { panic!() };
        assert_eq!(cond[1], Op { kind: OpKind::Eq, arg: Arg::Const(Value::Sym("center".into())) });
    }

    #[test]
    fn game_strings_and_constants() {
        let s = |n: &str| match n.to_ascii_lowercase().as_str() {
            "showmany" => Some("How many?".to_string()),
            "saccept" => Some("Accept".to_string()),
            "scancel" => Some("Cancel".to_string()),
            "true" => Some("bogus".to_string()),
            _ => None,
        };
        let e = first("<string> &-sHowMany; </string>");
        assert_eq!(literal(&e.children, &s), Value::Str("How many?".into()));
        let e = first("<string> &sAccept; </string>");
        assert_eq!(literal(&e.children, &s), Value::Str("Accept".into()));
        let e = first("<string> &sAccept; / &sCancel; </string>");
        assert_eq!(literal(&e.children, &s), Value::Str("Accept / Cancel".into()));
        let e = first("<visible>&false;</visible>");
        assert_eq!(literal(&e.children, &s), Value::Sym("false".into()));
        let e = first("<visible>&true;</visible>");
        assert_eq!(literal(&e.children, &s), Value::Sym("true".into()));
        let e = first("<a> x &true; </a>");
        assert_eq!(literal(&e.children, &s), Value::Str("x &true;".into()));
        let e = first("<justify> &center; </justify>");
        assert_eq!(literal(&e.children, &s), Value::Sym("center".into()));
    }
}

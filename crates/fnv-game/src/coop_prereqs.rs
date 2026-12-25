//! Quest prerequisites read from the data, for joint progression's first claim of a
//! quest (coop-shared-progress.md §3.3; `crate::coop_joint`).
//!
//! [design] The reading: a quest's ways in are the dialogue lines whose result script
//! starts it (`StartQuest Q`, or `SetStage Q <its first stage>`). What each line's
//! conditions ask of *other* quests is what that way in asks: `GetQuestCompleted X == 1`,
//! `GetStageDone X s == 1`, `GetStage X >= s` (and `> s`). Conditions joined with OR form
//! one group that any member satisfies; a group with anything else in it (an actor value,
//! a global, a test of Q itself, a negative test) can be met some other way, so it asks
//! nothing. The guest's own game meets a quest's prerequisites when any way in has all its
//! groups met.
//!
//! [design] A second kind of way in: another quest's stage whose result script starts Q
//! the same way (`StartQuest Q`, `SetStage Q <its first stage>`). That way asks that the
//! other quest has done that stage (its own conditions on the stage entry, read as a
//! line's are, come with it). A quest that nothing here starts (a trigger, an object's
//! script, a quest's own script, the start of the game) asks nothing beyond the
//! continuity rules of [`crate::coop_joint::check`].
//!
//! [design] A need holds when the guest's own game as it joined has it done, **or** when the
//! stage was claimed together with the host in this or an earlier session and waits in the
//! character's ledger (`crate::coop_joint::ClaimLedger`): the own game replays those claims
//! on its next load, in the order they were claimed, so the guest's own story reaches the
//! quest the same way the host's did.
//!
//! `fnvtool coop prereqs` prints the table for review.

use crate::cond::{Cmp, Condition, Operand};
use crate::coop_joint::ClaimLedger;
use crate::data::GameData;
use crate::quest::QuestState;
use fnv_script::ir::{Arg, Expr, Stmt, Token};
use fnv_script::unit::RefSlot;
use fnv_script::vm::{ArgValue, Value};
use fnv_script::ScriptUnit;
use fnv_sim::form_table::FormTable;
use fnv_sim::FormId;
use std::collections::{BTreeMap, BTreeSet};

/// One thing a way in asks of another quest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    StageDone { quest: FormId, stage: i32 },
    /// `GetStage X >= stage`: a stage at or past it done (or the quest ended).
    StageAtLeast { quest: FormId, stage: i32 },
    Completed { quest: FormId },
}

impl Need {
    /// Whether the guest's own game `own`, with the stages its `ledger` claimed, has what
    /// this asks. `completing` is each quest's stages that complete it
    /// ([`Prereqs::completing`]): a claimed one completes the quest in the own game once
    /// replayed.
    pub fn holds(&self, own: &FormTable<QuestState>, ledger: &ClaimLedger, completing: &BTreeMap<FormId, BTreeSet<i32>>) -> bool {
        match self {
            Need::StageDone { quest, stage } => own.get(quest).is_some_and(|s| s.stages_done.contains(stage)) || ledger.claimed(*quest, *stage),
            Need::StageAtLeast { quest, stage } => own.get(quest).is_some_and(|s| s.completed || s.stages_done.iter().any(|d| d >= stage)) || ledger.claimed_from(*quest, *stage),
            Need::Completed { quest } => own.get(quest).is_some_and(|s| s.completed) || completing.get(quest).is_some_and(|c| c.iter().any(|s| ledger.claimed(*quest, *s))),
        }
    }
}

/// A way in: groups that must all hold, each met by any of its needs.
pub type Way = Vec<Vec<Need>>;

/// Every quest's ways in that ask something (a quest absent asks nothing).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prereqs {
    pub ways: BTreeMap<FormId, Vec<Way>>,
    /// Quests with a starting line but whose lines ask nothing: met by anyone.
    pub open: BTreeSet<FormId>,
    /// Each quest's stages that complete it (the stage entry's "Complete Quest" flag).
    pub completing: BTreeMap<FormId, BTreeSet<i32>>,
}

impl Prereqs {
    /// Whether the guest's own game `own`, with the stages its `ledger` claimed, meets
    /// `q`'s prerequisites.
    pub fn met(&self, q: FormId, own: &FormTable<QuestState>, ledger: &ClaimLedger) -> bool {
        if self.open.contains(&q) {
            return true;
        }
        match self.ways.get(&q) {
            None => true,
            Some(ways) => ways.iter().any(|w| w.iter().all(|g| g.iter().any(|n| n.holds(own, ledger, &self.completing)))),
        }
    }
}

/// The quests a unit's calls start (`StartQuest Q`, `SetStage Q <first stage>`).
pub(crate) fn starts(data: &GameData, unit: &ScriptUnit, program: &fnv_script::Program, out: &mut BTreeSet<FormId>) {
    fn call(data: &GameData, unit: &ScriptUnit, c: &fnv_script::ir::Call, out: &mut BTreeSet<FormId>) {
        let Some(name) = data.table.get(c.opcode).map(|f| f.name.as_str()) else { return };
        let set_stage = name.eq_ignore_ascii_case("SetStage");
        if !set_stage && !name.eq_ignore_ascii_case("StartQuest") {
            return;
        }
        let Some(Arg::Ref(r)) = c.args.first() else { return };
        let Some(RefSlot::Form(f)) = unit.slot(*r) else { return };
        let q = FormId(f);
        let Some(def) = data.quests.get(&q) else { return };
        if set_stage {
            let first = def.stages.keys().next().copied();
            let stage = match c.args.get(1) {
                Some(Arg::Int(s)) => Some(*s),
                Some(Arg::Float(s)) => Some(*s as i32),
                _ => None,
            };
            if stage.is_none() || stage != first {
                return;
            }
        }
        out.insert(q);
    }
    fn expr(data: &GameData, unit: &ScriptUnit, e: &Expr, out: &mut BTreeSet<FormId>) {
        for t in &e.0 {
            if let Token::Call { call: c } = t {
                call(data, unit, c, out);
            }
        }
    }
    fn stmts(data: &GameData, unit: &ScriptUnit, body: &[Stmt], out: &mut BTreeSet<FormId>) {
        for s in body {
            match s {
                Stmt::Call { call: c } => call(data, unit, c, out),
                Stmt::Set { expr: e, .. } => expr(data, unit, e, out),
                Stmt::If { arms, otherwise } => {
                    for a in arms {
                        expr(data, unit, &a.cond, out);
                        stmts(data, unit, &a.body, out);
                    }
                    if let Some(o) = otherwise {
                        stmts(data, unit, o, out);
                    }
                }
                Stmt::While { body, .. } | Stmt::ForEach { body, .. } => stmts(data, unit, body, out),
                _ => {}
            }
        }
    }
    stmts(data, unit, &program.top, out);
    for b in &program.blocks {
        stmts(data, unit, &b.body, out);
    }
}

/// What one condition asks of another quest; `None` when it is not such a need.
fn need(data: &GameData, c: &Condition, started: &BTreeSet<FormId>) -> Option<Need> {
    let name = data.table.get(c.opcode())?.name.as_str();
    let Operand::Value(v) = c.rhs else { return None };
    let quest = match c.params.first()? {
        ArgValue::Value(Value::Ref(q)) if *q != 0 => FormId(*q),
        _ => return None,
    };
    if started.contains(&quest) {
        return None;
    }
    let stage = || match c.params.get(1) {
        Some(ArgValue::Value(Value::Num(s))) => Some(*s as i32),
        _ => None,
    };
    // "Is 1" in the forms the masters write it.
    let true_test = matches!((c.cmp, v), (Cmp::Eq, v) if v == 1.0) || matches!((c.cmp, v), (Cmp::Ne, v) if v == 0.0) || matches!((c.cmp, v), (Cmp::Ge, v) if v == 1.0) || matches!((c.cmp, v), (Cmp::Gt, v) if v == 0.0);
    if name.eq_ignore_ascii_case("GetQuestCompleted") && true_test {
        Some(Need::Completed { quest })
    } else if name.eq_ignore_ascii_case("GetStageDone") && true_test {
        Some(Need::StageDone { quest, stage: stage()? })
    } else if name.eq_ignore_ascii_case("GetStage") {
        match c.cmp {
            Cmp::Ge if v > 0.0 => Some(Need::StageAtLeast { quest, stage: v as i32 }),
            Cmp::Gt => Some(Need::StageAtLeast { quest, stage: v as i32 + 1 }),
            Cmp::Eq if v > 0.0 => Some(Need::StageAtLeast { quest, stage: v as i32 }),
            _ => None,
        }
    } else {
        None
    }
}

/// A line's conditions as a way in (module notes).
fn way(data: &GameData, conditions: &[Condition], started: &BTreeSet<FormId>) -> Way {
    let mut out = Vec::new();
    let mut group: Vec<Option<Need>> = Vec::new();
    for c in conditions {
        group.push(need(data, c, started));
        if !c.or {
            if !group.is_empty() && group.iter().all(Option::is_some) {
                out.push(group.drain(..).flatten().collect());
            }
            group.clear();
        }
    }
    if !group.is_empty() && group.iter().all(Option::is_some) {
        out.push(group.into_iter().flatten().collect());
    }
    out
}

/// The way in a quest's stage gives: the stage entry's own conditions, then the stage
/// itself done.
fn stage_way(quest: FormId, stage: i32, mut conditions: Way) -> Way {
    conditions.push(vec![Need::StageDone { quest, stage }]);
    conditions
}

/// The load order's prerequisites (module notes). Pure: the same data gives the same
/// table.
pub fn compute(data: &GameData) -> Prereqs {
    let mut p = Prereqs::default();
    let mut started = BTreeSet::new();
    for d in data.infos.values() {
        started.clear();
        for u in [d.begin, d.end].into_iter().flatten() {
            if let Some(c) = data.units.get(u) {
                starts(data, &c.unit, &c.program, &mut started);
            }
        }
        if started.is_empty() {
            continue;
        }
        let w = way(data, &d.conditions, &started);
        for q in &started {
            if w.is_empty() {
                p.open.insert(*q);
            } else {
                p.ways.entry(*q).or_default().push(w.clone());
            }
        }
    }
    // The stages whose result scripts start a quest (module notes).
    for (x, def) in &data.quests {
        for (stage, entries) in &def.stages {
            for e in entries {
                if e.flags & crate::quest::STAGE_COMPLETE != 0 {
                    p.completing.entry(*x).or_default().insert(*stage);
                }
                let Some(c) = e.unit.and_then(|u| data.units.get(u)) else { continue };
                started.clear();
                starts(data, &c.unit, &c.program, &mut started);
                // A quest's stage that sets a stage of the same quest asks nothing of it.
                started.remove(x);
                if started.is_empty() {
                    continue;
                }
                let w = stage_way(*x, *stage, way(data, &e.conditions, &started));
                for q in &started {
                    p.ways.entry(*q).or_default().push(w.clone());
                }
            }
        }
    }
    for q in &p.open {
        p.ways.remove(q);
    }
    for ways in p.ways.values_mut() {
        ways.sort();
        ways.dedup();
    }
    p
}

impl crate::game::Game<'_> {
    /// This load order's quest prerequisites, read on first use.
    pub fn coop_prereqs(&self) -> &Prereqs {
        self.coop_prereqs_cache.get_or_init(|| compute(self.data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(stages: &[(u32, &[i32], bool)]) -> FormTable<QuestState> {
        stages
            .iter()
            .map(|(q, s, done)| (FormId(*q), QuestState { stages_done: s.iter().copied().collect(), completed: *done, ..QuestState::default() }))
            .collect()
    }

    #[test]
    fn a_way_in_is_met_when_each_group_has_one_need_met() {
        const Q: FormId = FormId(0x100);
        let none = ClaimLedger::default();
        let mut p = Prereqs::default();
        // One way: (X completed) and (Y stage 20 done or Z at stage 30+); another: W completed.
        p.ways.insert(
            Q,
            vec![
                vec![vec![Need::Completed { quest: FormId(0x10) }], vec![Need::StageDone { quest: FormId(0x20), stage: 20 }, Need::StageAtLeast { quest: FormId(0x30), stage: 30 }]],
                vec![vec![Need::Completed { quest: FormId(0x40) }]],
            ],
        );
        assert!(!p.met(Q, &own(&[]), &none));
        assert!(!p.met(Q, &own(&[(0x10, &[], true)]), &none), "the second group is not met");
        assert!(p.met(Q, &own(&[(0x10, &[], true), (0x30, &[10, 40], false)]), &none));
        assert!(p.met(Q, &own(&[(0x10, &[], true), (0x20, &[20], false)]), &none));
        assert!(p.met(Q, &own(&[(0x40, &[], true)]), &none), "any way in will do");
        // A quest with no way that asks anything, or an open line: met by anyone.
        assert!(p.met(FormId(0x999), &own(&[]), &none));
        p.open.insert(Q);
        assert!(p.met(Q, &own(&[]), &none));
    }

    fn claim(l: &mut ClaimLedger, q: u32, stage: i32) {
        l.stages.entry(FormId(q)).or_default().push(crate::coop_joint::ClaimedStage { stage, line: None });
    }

    /// The rule (module notes): the solo save holds a claimed quest only when what the quest
    /// needs is done there too, and what was claimed together counts as done there (it
    /// is replayed before the quest's own stages).
    #[test]
    fn what_was_claimed_together_counts_for_a_later_quests_prerequisite() {
        const Q: FormId = FormId(0x100);
        const X: u32 = 0x10;
        let mut p = Prereqs::default();
        // Q is started by stage 30 of X's result script, and X's stage 90 completes X.
        p.ways.insert(Q, vec![stage_way(FormId(X), 30, Vec::new()), vec![vec![Need::Completed { quest: FormId(X) }]]]);
        p.completing.entry(FormId(X)).or_default().insert(90);
        let mut ledger = ClaimLedger::default();
        assert!(!p.met(Q, &own(&[]), &ledger), "neither the own game nor a claim has X's stage 30");
        // A claim of another stage of X is not stage 30.
        claim(&mut ledger, X, 10);
        assert!(!p.met(Q, &own(&[]), &ledger));
        // Claimed together: stage 30 is done in the own game once replayed.
        claim(&mut ledger, X, 30);
        assert!(p.met(Q, &own(&[]), &ledger));
        // The own game alone does as well.
        assert!(p.met(Q, &own(&[(X, &[30], false)]), &ClaimLedger::default()));
        // "X completed" is met by the claim of X's completing stage, and by nothing less.
        let only_done = Prereqs { ways: [(Q, vec![vec![vec![Need::Completed { quest: FormId(X) }]]])].into(), completing: p.completing.clone(), ..Prereqs::default() };
        let mut l = ClaimLedger::default();
        claim(&mut l, X, 80);
        assert!(!only_done.met(Q, &own(&[]), &l));
        claim(&mut l, X, 90);
        assert!(only_done.met(Q, &own(&[]), &l));
        // "X at stage 40+": a claimed stage past it counts, one before it does not.
        let late = Prereqs { ways: [(Q, vec![vec![vec![Need::StageAtLeast { quest: FormId(X), stage: 40 }]]])].into(), ..Prereqs::default() };
        let mut l = ClaimLedger::default();
        claim(&mut l, X, 30);
        assert!(!late.met(Q, &own(&[]), &l));
        claim(&mut l, X, 50);
        assert!(late.met(Q, &own(&[]), &l));
        // A stage already replayed (kept in `done`) counts the same.
        let mut replayed = ClaimLedger::default();
        replayed.done.entry(FormId(X)).or_default().insert(50);
        assert!(late.met(Q, &own(&[]), &replayed));
    }

    #[test]
    fn a_stage_way_asks_its_entrys_conditions_and_the_stage() {
        let w = stage_way(FormId(0x10), 30, vec![vec![Need::Completed { quest: FormId(0x20) }]]);
        assert_eq!(w, vec![vec![Need::Completed { quest: FormId(0x20) }], vec![Need::StageDone { quest: FormId(0x10), stage: 30 }]]);
    }
}

//! Turrets blow up on death (docs/spec-notes/turret-death.md, issue #8149): a killed
//! turret does not fall as a body. It explodes, throws robot debris and is gone, leaving
//! no ragdoll and no corpse to search [observed: owner, 2026-12-14, #8149].
//!
//! Which actors: a creature that is a Robot (CREA `DATA` type 6), Immobile (ACBS bit 23)
//! and armed (a weapon in its inventory or among its base's items) [hypothesis: the data
//! names no death explosion a floor turret could take, see the spec note; in the masters
//! the Immobile robots that carry a weapon are the turrets, the unarmed ones Mr. House's
//! screens and chamber, Festus and the penthouse computer, `fixtures_data` and
//! `turret_death_data` in this crate's tests].
//!
//! The game decides at the death and asks the engine ([`CombatRequest::BlowUp`]); the
//! engine sets off the explosion and throws the debris (the body part data's, else the
//! robot kind's, `fnv_combat::dismember::death_blast`) and then removes the turret
//! ([`Game::remove_blown_up`]).

use crate::combat::CombatRequest;
use crate::companion_wheel::ROBOT;
use crate::game::Game;
use fnv_sim::FormId;

impl Game<'_> {
    /// Whether `r` blows up and is removed when it dies: an Immobile Robot creature that
    /// carries a weapon (a turret, module docs). Never the player.
    pub fn blows_up_on_death(&self, r: FormId) -> bool {
        r != FormId::PLAYER_REF && self.creature_type(r) == Some(ROBOT) && self.is_immobile(r) && self.carries_weapon(r)
    }

    /// At a death (`record_death`): a turret asks the engine to blow it up.
    pub(crate) fn blow_up_if_turret(&mut self, r: FormId, killer: Option<FormId>) {
        if self.blows_up_on_death(r) {
            tracing::info!("turret death: {} {r} blows up on death (an Immobile robot with a weapon)", self.data.name(crate::functions::base_of(self, r).unwrap_or(r)));
            self.combat_requests.push(CombatRequest::BlowUp { actor: r, by: killer });
        }
    }

    /// The engine has set off a dead turret's explosion: the turret is removed, as by a
    /// plain Disable (no fade), with what it carried. It stays dead (GetDead 1) and keeps
    /// its time of death, which a script's Disable clears [design: the original's removal
    /// is not a script's, so GetTimeDead is left as the death set it]. Nothing for a
    /// living or already disabled actor.
    pub fn remove_blown_up(&mut self, r: FormId) -> bool {
        if !self.is_dead(r) || !self.world.is_enabled(r).unwrap_or(false) {
            return false;
        }
        let day = self.extra.get(&r).and_then(|e| e.died_day);
        if let Err(e) = crate::functions::refs::disable_ref(self, r, false) {
            tracing::warn!("turret death: {r} could not be removed: {e}");
            return false;
        }
        if let Some(e) = self.extra.get_mut(&r) {
            e.died_day = day;
        }
        true
    }

    /// Whether `r` is armed: a weapon in its inventory, or, before it has one (not loaded
    /// yet), a weapon or leveled item list among its base's items (CNTO, from the
    /// definition supplying its inventory): the turrets carry their guns so.
    pub(crate) fn carries_weapon(&self, r: FormId) -> bool {
        match self.world.peek(r).and_then(|s| s.inventory.as_ref()) {
            Some(inv) => inv.iter().any(|(item, n)| n > 0 && self.data.sig(item).as_ref() == Some(b"WEAP")),
            None => crate::functions::base_of(self, r)
                .and_then(|b| self.template_source(b, r, |d| d.template_inventory))
                .and_then(|(id, _)| self.world.forms.entries(id))
                .is_some_and(|items| items.iter().any(|e| matches!(self.data.sig(e.item).as_ref(), Some(b"WEAP") | Some(b"LVLI")))),
        }
    }
}

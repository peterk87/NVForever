//! How an actor fights in close combat while it swims (#7535). Headless; the engine asks
//! [`melee_in_water`] each time an NPC's melee decision picks a blow.
//!
//! - **The rule** [design, #7535]: an actor whose character swims (its feet off the bed,
//!   deeper than wading: docs/spec-notes/physics.md §6.6) makes no power attack, neither
//!   a creature's nor a person's, nor a creature's lunge on the run, and waits
//!   [`SWIM_STRIKE_SLOWDOWN`] times as long between its ordinary blows. Once it wades or
//!   stands again it fights as on land. Combat is not a strict parity target (owner: combat
//!   may use modern design), so this stands until observer check
//!   7535-melee-while-swimming says how the original's melee actors attack in deep water.
//! - **Why**: a swimmer treads water with its arms and legs and has nothing to push off
//!   for a power blow; many swim on their standing clips (Vault 34's ghouls have no
//!   swimming clips), so a full-rate melee from them read as a bug in a player's report
//!   (R-VK2Q8SCS: six blows of 22.5 in six seconds and a forward power attack while the
//!   player swam) [observed: the report]. Creatures flagged No Combat in Water do not
//!   attack at all (`npc_combat.rs`) [documented: GECK wiki Animation Tab]; this is the
//!   milder rule for every other melee actor.

/// How many times as long a swimming actor waits between ordinary melee blows as on land
/// [design, #7535]. 2.5 turns the base 1.2 s between blows into 3 s: a swimmer next to
/// the player still threatens (a blow every few seconds, so it is no harmless float) but
/// no longer out-hits a player who swims away, and the player has time to get out of the
/// water or turn and fight; the report's 1 s blows become one in 2.5–3 s.
pub const SWIM_STRIKE_SLOWDOWN: f32 = 2.5;

/// What a melee actor may do this blow, by whether it swims.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeInWater {
    /// Whether the blow may be a power attack (a creature's or a person's, a lunge
    /// included).
    pub power_attacks: bool,
    /// The factor on the wait before its next blow (1 on land).
    pub strike_mult: f32,
}

/// The close-combat rule for an actor that swims (`swims`) or does not (module notes)
/// [design, #7535].
pub fn melee_in_water(swims: bool) -> MeleeInWater {
    if swims {
        MeleeInWater { power_attacks: false, strike_mult: SWIM_STRIKE_SLOWDOWN }
    } else {
        MeleeInWater { power_attacks: true, strike_mult: 1.0 }
    }
}

/// The wait before the next blow: `seconds`, the wait on land, by [`melee_in_water`].
pub fn strike_wait(seconds: f32, swims: bool) -> f32 {
    seconds * melee_in_water(swims).strike_mult
}

/// The wait before the next blow once its clip's timing is known: `by_clip`, the wait its
/// clip's `a:` key or end gives (which may bring a person's next blow forward, a combo),
/// and `base_left`, what is left of the wait set at the blow. A swimmer's is never brought
/// forward, so a combo key cannot undo [`strike_wait`]; on land the clip's wait stands
/// [design, #7535].
pub fn ready_wait(by_clip: f32, base_left: f32, swims: bool) -> f32 {
    if swims { by_clip.max(base_left) } else { by_clip }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_swimmer_never_power_attacks() {
        assert!(!melee_in_water(true).power_attacks);
    }

    #[test]
    fn a_swimmer_waits_longer_between_blows() {
        let land = strike_wait(1.2, false);
        let water = strike_wait(1.2, true);
        assert_eq!(land, 1.2);
        assert!(water > land * 2.0, "{water}");
        assert!((water - 3.0).abs() < 1e-5, "{water}");
    }

    #[test]
    fn wading_or_standing_fights_as_on_land() {
        assert_eq!(melee_in_water(false), MeleeInWater { power_attacks: true, strike_mult: 1.0 });
    }

    #[test]
    fn a_combo_key_does_not_shorten_a_swimmers_wait() {
        // On land an `a:` key at 0.5 s brings the next blow forward from 1.2 s.
        assert_eq!(ready_wait(0.5, 1.2, false), 0.5);
        // Swimming, the 3 s wait stands; a clip that ends later still holds it longer.
        assert_eq!(ready_wait(0.5, 3.0, true), 3.0);
        assert_eq!(ready_wait(3.4, 3.0, true), 3.4);
    }

    #[test]
    fn a_fast_weapon_still_strikes_slower_in_water() {
        // A weapon twice as fast on land (0.6 s) is still slower in water than the base.
        assert!(strike_wait(0.6, true) > 1.2);
    }
}

//! When the shared world stops in co-op (#5225): never for one player's menu.
//!
//! In a co-op game a menu, the Pip-Boy, the pause menu, a conversation or the console of one
//! player does not stop the world while another player is still in play. It stops only when
//! every player is in a menu at the same moment, and then each player sees a pause symbol in
//! the top left. It runs again as soon as one player leaves their menu. Single player keeps
//! the game's own pausing.
//!
//! `nvforever`'s `coop.rs` sends whether this player is in a menu (`more_flag::IN_MENU`) and
//! writes [`CoopHold`] from what the others sent; this module holds what the engine does
//! with it: the clock ([`crate::pause`]), the game clock ([`crate::sim`]), the scripts and
//! the actors' AI keep going, and the symbol is drawn.

use crate::interface::{amber, at};
use crate::PlaySet;
use bevy::prelude::*;

/// What the other players are doing, as far as the shared world's pause goes.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CoopHold {
    /// A co-op game with at least one other player present.
    pub active: bool,
    /// At least one other player is in play (not in a menu).
    pub others_in_play: bool,
    /// This player is in a menu (the pause menu, a menu, a conversation).
    pub me_in_menu: bool,
}

impl CoopHold {
    /// A menu of this player does not stop the world: another player is in play.
    pub fn world_runs(&self) -> bool {
        self.active && self.others_in_play
    }

    /// Every player is in a menu: the world is stopped for all and the symbol shows.
    pub fn all_paused(&self) -> bool {
        self.active && !self.others_in_play && self.me_in_menu
    }

    /// The state from what each player is doing: `others` is each other player's "in a menu".
    pub fn of(others: &[bool], me_in_menu: bool) -> CoopHold {
        CoopHold { active: !others.is_empty(), others_in_play: others.iter().any(|&in_menu| !in_menu), me_in_menu }
    }
}

/// Whether this player's game counts as in a menu for the others: the pause menu, any menu or
/// a conversation. Photo mode and the free camera are not (they never stop the shared world).
pub fn in_menu(paused: bool, state: crate::PlayState, view_only: bool) -> bool {
    !view_only && (paused || matches!(state, crate::PlayState::Menu | crate::PlayState::Dialogue))
}

/// Whether the shared world's bodies and fights step this frame: the player is playing, or is
/// in a menu or a conversation of their own while another player is in play. A loading screen
/// never steps them.
pub fn world_goes_on(state: crate::PlayState, hold: CoopHold) -> bool {
    state == crate::PlayState::Playing || (matches!(state, crate::PlayState::Menu | crate::PlayState::Dialogue) && hold.world_runs())
}

/// [`world_goes_on`] as a run condition (without co-op: playing only).
pub fn world_steps(state: Res<State<crate::PlayState>>, hold: Option<Res<CoopHold>>) -> bool {
    world_goes_on(*state.get(), hold.as_deref().copied().unwrap_or_default())
}

/// The pause symbol's root.
#[derive(Component)]
pub struct PauseSymbol;

/// The symbol over the game and the HUD, under the loading screen (200).
const SYMBOL_Z: i32 = 180;

fn symbol(mut commands: Commands, hold: Res<CoopHold>, shown: Query<Entity, With<PauseSymbol>>) {
    let want = hold.all_paused();
    match (want, shown.single().ok()) {
        (true, None) => {
            commands
                .spawn((PauseSymbol, at(24.0, 20.0, 26.0, 30.0), GlobalZIndex(SYMBOL_Z), Name::new("co-op pause symbol")))
                .with_children(|r| {
                    for left in [0.0, 16.0] {
                        r.spawn((at(left, 0.0, 10.0, 30.0), BackgroundColor(amber(1.0))));
                    }
                });
            info!("co-op: every player is in a menu: the world is paused, the symbol is up");
        }
        (false, Some(e)) => {
            commands.entity(e).despawn();
            info!("co-op: the world runs again (the symbol is down)");
        }
        _ => {}
    }
}

pub struct CoopHoldPlugin;

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct CoopHoldSet;

impl Plugin for CoopHoldPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CoopHold>().add_systems(Update, symbol.after(PlaySet::Ui).in_set(CoopHoldSet));
        nvf_assets::gate_set(app, Update, CoopHoldSet, resource_changed::<CoopHold>);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PlayState;

    #[test]
    fn single_player_never_holds_back_a_pause() {
        let h = CoopHold::of(&[], true);
        assert!(!h.active && !h.world_runs() && !h.all_paused());
    }

    #[test]
    fn one_player_in_a_menu_leaves_the_world_running() {
        let h = CoopHold::of(&[false], true);
        assert!(h.world_runs() && !h.all_paused());
        let h = CoopHold::of(&[true, false], true);
        assert!(h.world_runs() && !h.all_paused());
    }

    #[test]
    fn the_world_stops_only_when_every_player_is_in_a_menu() {
        let h = CoopHold::of(&[true], true);
        assert!(!h.world_runs() && h.all_paused());
        let h = CoopHold::of(&[true, true], true);
        assert!(h.all_paused());
        // This player is the one in play: the others' menus stop nothing.
        let h = CoopHold::of(&[true, true], false);
        assert!(!h.all_paused() && !h.world_runs());
    }

    #[test]
    fn bodies_and_fights_step_behind_a_menu_only_while_another_player_is_in_play() {
        let alone = CoopHold::default();
        let others_play = CoopHold::of(&[false], true);
        let all_in_menus = CoopHold::of(&[true], true);
        for menu in [PlayState::Menu, PlayState::Dialogue] {
            assert!(!world_goes_on(menu, alone), "single player: a menu stops the world");
            assert!(world_goes_on(menu, others_play), "another player in play: it goes on");
            assert!(!world_goes_on(menu, all_in_menus), "every player in a menu: it stops");
        }
        assert!(world_goes_on(PlayState::Playing, alone) && world_goes_on(PlayState::Playing, all_in_menus));
        assert!(!world_goes_on(PlayState::Loading, others_play), "a loading screen always stops it");
    }

    #[test]
    fn it_resumes_the_moment_one_leaves() {
        assert!(CoopHold::of(&[true], true).all_paused());
        assert!(!CoopHold::of(&[false], true).all_paused());
        assert!(!CoopHold::of(&[true], false).all_paused());
    }

    #[test]
    fn menus_conversations_and_the_pause_menu_count_but_not_the_free_views() {
        assert!(in_menu(true, PlayState::Menu, false));
        assert!(in_menu(false, PlayState::Menu, false));
        assert!(in_menu(false, PlayState::Dialogue, false));
        assert!(!in_menu(false, PlayState::Playing, false));
        assert!(!in_menu(false, PlayState::Loading, false));
        assert!(!in_menu(false, PlayState::Menu, true), "photo mode and the free camera");
    }
}

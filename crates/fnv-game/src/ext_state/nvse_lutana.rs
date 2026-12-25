//! What `nvse_lutana` and the rules share: plain data, apart from the functions that work
//! on it (#9648).

use fnv_sim::form::FormMap;
use crate::casino::CasinoDef;
use crate::challenges::ChallengeDef;
use fnv_sim::FormId;
use crate::crafting::RecipeDef;

/// What this batch's setters changed, for the session.
#[derive(Debug, Default)]
pub struct LutanaState {
    /// Batch 2's state: map markers, radio data, hotkey units (`nvse_lu2`).
    pub lu2: crate::ext_state::nvse_lu2::State,
    /// Whole copies of the records a setter changed, read by the getters (and by
    /// [`challenge`], [`casino`], [`recipe`]).
    pub challenges: FormMap<ChallengeDef>,
    pub casinos: FormMap<CasinoDef>,
    pub recipes: FormMap<RecipeDef>,
    /// SetServiceFlag's flags and LNSetAggroRadius's radius, by the actor record changed
    /// (`Game::services`, `Game::aggro_radius`).
    pub services: FormMap<u32>,
    pub aggro_radius: FormMap<u32>,
    /// SetRadius on a reference (its XRDS), read by `GetRadius` and
    /// `Game::radiation_markers_in`, and carried across same-run loads in `Game::Session`.
    pub ref_radius: FormMap<f32>,
    /// SetDefaultMessageTime's seconds.
    pub message_time: Option<f64>,
    /// SetRecipeRequiredSkillLevel's level and the level SetRecipeRequiredSkill keeps when
    /// it takes the skill away: the level stands apart from the skill [observed: lutana1
    /// rcpe.setskill.neg, rcpe.setlevel.noskill].
    pub recipe_levels: FormMap<u32>,
}

/// GetFormRecipes can be asked once for every loaded item on a single menu open.
/// Sort the authored keys once and keep the same order within each ingredient list.
/// The borrow identifies the immutable data even when tests replace Game::data.
pub struct RecipeInputs<'a> {
    pub source: &'a crate::GameData,
    pub by_item: FormMap<Vec<FormId>>,
}

/// Every recipe, the latest plugin's first.
pub fn ordered_recipe_ids(data: &crate::GameData) -> Vec<FormId> {
    let mut ids: Vec<_> = data.recipes.keys().copied().collect();
    ids.sort_by_key(|f| (std::cmp::Reverse(f.0 >> 24), f.0));
    ids
}

impl<'a> RecipeInputs<'a> {
    pub fn new(source: &'a crate::GameData) -> Self {
        let mut by_item: FormMap<Vec<FormId>> = Default::default();
        for id in ordered_recipe_ids(source) {
            for &(input, _) in &source.recipes[&id].ingredients {
                let list = by_item.entry(input).or_default();
                // The reference walk used any(), even for repeated ingredient rows.
                if list.last() != Some(&id) {
                    list.push(id);
                }
            }
        }
        Self { source, by_item }
    }
}

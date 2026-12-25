//! What `nvse_jg6` and the rules share: plain data, apart from the functions that work
//! on it (#9648).

use fnv_sim::form::{FormMap, FormSet};
use fnv_sim::FormId;
use std::collections::HashMap;

/// The session's changes of this batch.
#[derive(Debug, Default)]
pub struct Jg6State {
    /// An actor value's base before the first SetActorValue on it, for UnsetAV.
    pub set_av_before: HashMap<(FormId, u16), f64>,
    /// SetLightingTemplateCell's cells, by lighting template.
    pub template_cells: FormMap<FormId>,
    /// SetRefActivationPromptOverride's prompts, by reference (read by
    /// [`activation_prompt`]).
    pub prompts: FormMap<String>,
    /// References whose primitive RemovePrimitive took away.
    pub removed_primitives: FormSet,
    /// Every live mine not going off, the player's included (the engine's mines,
    /// `nvf-play` mines.rs); GetMineArmed's set leaves the player's out.
    pub armed_mines_all: FormSet,
    /// Last exterior worldspace the player entered, retained indoors so `GetMoonPhase`
    /// keeps using that worldspace's active climate (`Game::player_entered`).
    pub last_exterior_world: Option<FormId>,
}

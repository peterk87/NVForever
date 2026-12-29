//! What is drawn of the exterior beyond its loaded cells, kept hidden while the player is
//! indoors behind a seamless door [engineering choice].
//!
//! A seamless door (docs/design/seamless-doors.md) has no loading screen: what is removed on
//! the way in and built again on the way out costs frames the player sees. So each part hangs
//! under an entity of its own ([`Kept`]), hidden as one indoors and shown again outdoors. A
//! loading screen, another worldspace and the part switched off remove it as before, and so
//! does memory running short ([`remove_hidden`]).

use crate::distant_objects::DistantState;
use crate::full_detail::FullDetailRing;
use crate::place_layers::{PlaceRoot, Slot};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

/// The entity one part of the exterior hangs under, and the world root that entity stands
/// under. None while nothing was drawn since the part was last removed.
#[derive(Default)]
pub(crate) struct Kept {
    holder: Option<(Entity, Entity)>,
    hidden: bool,
}

impl Kept {
    /// The holder, under `root`: made (as `name`) the first time, and moved there when the
    /// exterior has come to stand under the other root since (seamless doors keep two,
    /// world.rs). It has the exterior's layer slot of its own (always A), as two doors further
    /// in the root it still stands under holds an interior's.
    pub(crate) fn under(&mut self, commands: &mut Commands, root: Entity, name: &'static str) -> Entity {
        match &mut self.holder {
            Some((holder, parent)) => {
                if *parent != root {
                    commands.entity(*holder).insert(ChildOf(root));
                    *parent = root;
                }
                *holder
            }
            None => {
                let holder = commands.spawn((Name::new(name), PlaceRoot { slot: Slot::A }, Transform::IDENTITY, Visibility::Inherited, ChildOf(root))).id();
                self.holder = Some((holder, root));
                holder
            }
        }
    }

    /// Hide everything under the holder, if there is one.
    pub(crate) fn hide(&mut self, commands: &mut Commands) {
        if let Some((holder, _)) = self.holder.filter(|_| !self.hidden) {
            commands.entity(holder).insert(Visibility::Hidden);
            self.hidden = true;
        }
    }

    /// Show what [`Kept::hide`] hid, under `root`, where the exterior stands now.
    pub(crate) fn show(&mut self, commands: &mut Commands, root: Entity) {
        if let Some((holder, parent)) = self.holder.as_mut().filter(|_| self.hidden) {
            commands.entity(*holder).insert(Visibility::Inherited);
            if *parent != root {
                commands.entity(*holder).insert(ChildOf(root));
                *parent = root;
            }
            self.hidden = false;
        }
    }

    /// Whether what is under the holder is kept hidden ([`Kept::hide`]).
    pub(crate) fn hidden(&self) -> bool {
        self.hidden
    }

    /// Remove the holder with everything under it.
    pub(crate) fn remove(&mut self, commands: &mut Commands) {
        if let Some((holder, _)) = self.holder.take() {
            commands.entity(holder).despawn();
        }
        self.hidden = false;
    }
}

/// A seamless crossing, for the parts that follow the count of travels
/// (`world::Streamer::travels`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Crossing {
    /// The worldspace drawn, before and after it.
    pub world: u32,
    /// The count of travels, this crossing counted.
    pub travels: u64,
}

impl Crossing {
    /// Whether nothing but this crossing happened since a part was drawn in `world` at
    /// `travels`: no loading screen and no other worldspace.
    pub(crate) fn follows(self, world: u32, travels: u64) -> bool {
        world == self.world && travels.checked_add(1) == Some(self.travels)
    }
}

/// The parts besides the distant land (lod.rs), for the crossing (world.rs
/// `apply_place_swap`).
#[derive(SystemParam)]
pub struct KeptParts<'w> {
    ring: Option<ResMut<'w, FullDetailRing>>,
    objects: Option<ResMut<'w, DistantState>>,
}

impl KeptParts<'_> {
    /// Indoors: hide each part.
    pub(crate) fn hide(&mut self, commands: &mut Commands, crossing: Crossing) {
        if let Some(ring) = self.ring.as_deref_mut() {
            ring.hide(commands, crossing);
        }
        if let Some(objects) = self.objects.as_deref_mut() {
            objects.hide(commands, crossing);
        }
    }

    /// Outdoors, under `root`, in cell `at`: show each part again.
    pub(crate) fn show(&mut self, commands: &mut Commands, root: Entity, crossing: Crossing, at: (i32, i32)) {
        if let Some(ring) = self.ring.as_deref_mut() {
            ring.show(commands, root, crossing, at);
        }
        if let Some(objects) = self.objects.as_deref_mut() {
            objects.show(commands, root, crossing, at);
        }
    }
}

/// Memory runs short (memory_budget.rs): remove what is kept hidden indoors. It is built
/// again outdoors, as after a loading screen.
pub(crate) fn remove_hidden(world: &mut World) {
    crate::lod::remove_hidden(world);
    crate::full_detail::remove_hidden(world);
    crate::distant_objects::remove_hidden(world);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One holder, made once, shown under the root the exterior stands under now (a place
    /// staged anew can come to stand under the other one) and removed with what it holds.
    #[test]
    fn a_part_is_hidden_moved_and_removed_as_one() {
        let mut world = World::new();
        let (first, second) = (world.spawn_empty().id(), world.spawn_empty().id());
        let mut kept = Kept::default();
        kept.hide(&mut world.commands());
        assert!(!kept.hidden(), "nothing drawn: nothing kept");
        let holder = kept.under(&mut world.commands(), first, "Part");
        world.flush();
        let part = world.spawn(ChildOf(holder)).id();
        for root in [first, second, second, first] {
            kept.hide(&mut world.commands());
            kept.hide(&mut world.commands());
            world.flush();
            assert!(kept.hidden());
            assert_eq!(world.get::<Visibility>(holder), Some(&Visibility::Hidden));
            kept.show(&mut world.commands(), root);
            world.flush();
            assert!(!kept.hidden());
            assert_eq!(world.get::<Visibility>(holder), Some(&Visibility::Inherited));
            assert_eq!(world.get::<ChildOf>(holder).map(ChildOf::parent), Some(root));
        }
        for root in [second, second, first] {
            assert_eq!(kept.under(&mut world.commands(), root, "Part"), holder);
            world.flush();
            assert_eq!(world.get::<ChildOf>(holder).map(ChildOf::parent), Some(root));
        }
        assert!(world.get_entity(part).is_ok());
        kept.hide(&mut world.commands());
        kept.remove(&mut world.commands());
        world.flush();
        assert!(!kept.hidden() && world.get_entity(holder).is_err() && world.get_entity(part).is_err());
    }
}

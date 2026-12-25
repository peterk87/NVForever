//! What other files' tests do to a camera's light, here because no other file writes it
//! (`tests.rs`, `no_other_file_writes_the_light`).

use super::*;

/// Puts a light on `camera`, its cubes named after `n`.
pub(crate) fn put(world: &mut World, camera: Entity, n: u128, intensity: f32) {
    let cube = |n: u128| Handle::Uuid(bevy::asset::uuid::Uuid::from_u128(n), std::marker::PhantomData);
    world.entity_mut(camera).insert(EnvironmentMapLight { diffuse_map: cube(n), specular_map: cube(n + 1), intensity, ..default() });
}

/// Changes the brightness of the light `camera` has.
pub(crate) fn set_intensity(world: &mut World, camera: Entity, intensity: f32) {
    world.get_mut::<EnvironmentMapLight>(camera).unwrap().intensity = intensity;
}

/// Takes `camera`'s light off.
pub(crate) fn take_off(world: &mut World, camera: Entity) {
    world.entity_mut(camera).remove::<EnvironmentMapLight>();
}

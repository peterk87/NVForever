//! Ensure the UI shortcuts preserve event delivery and the pending reset rule.
use crate::{
    focus::{ui_focus_system, DeprecatedInteraction},
    picking_backend::{ui_picking, UiPickingSettings},
    ComputedNode, ComputedUiTargetCamera, UiGlobalTransform, UiStack,
};
use bevy_camera::{visibility::InheritedVisibility, Camera, RenderTarget};
use bevy_ecs::{message::Messages, prelude::*};
use bevy_input::{mouse::MouseButton, touch::Touches, ButtonInput};
use bevy_math::Vec2;
use bevy_picking::{
    backend::PointerHits,
    pointer::{Location, PointerId, PointerLocation, PointerMap},
    Pickable,
};
use bevy_window::{PrimaryWindow, Window};

fn layers() -> (World, [Entity; 3]) {
    let mut world = World::new();
    let center = Vec2::splat(32.);
    let mut window = Window::default();
    window.set_cursor_position(Some(center));
    let win = world.spawn((window, PrimaryWindow)).id();
    let camera = world.spawn((Camera::default(), RenderTarget::default())).id();
    world.init_resource::<ButtonInput<MouseButton>>();
    world.init_resource::<Touches>();
    world.init_resource::<UiPickingSettings>();
    world.init_resource::<PointerMap>();
    world.init_resource::<Messages<PointerHits>>();
    world.spawn((
        PointerId::Mouse,
        PointerLocation::new(Location {
            target: RenderTarget::default().normalize(Some(win)).unwrap(),
            position: center,
        }),
    ));
    let ids = core::array::from_fn(|_| {
        world
            .spawn((
                ComputedNode { size: Vec2::splat(22.), ..Default::default() },
                UiGlobalTransform::from_translation(center),
                InheritedVisibility::VISIBLE,
                ComputedUiTargetCamera { camera: Some(camera) },
            ))
            .id()
    });
    world.insert_resource(UiStack {
        partition: vec![0..1, 1..3],
        uinodes: ids.to_vec(),
    });
    (world, ids)
}

#[test]
fn lower_partition_stops_at_the_first_blocker() {
    let (mut world, [bottom, middle, top]) = layers();
    world.entity_mut(top).insert(Pickable::IGNORE);
    world.run_system_cached(ui_picking).unwrap();
    let take = |world: &mut World| {
        world
            .resource_mut::<Messages<PointerHits>>()
            .drain()
            .flat_map(|hit| hit.picks.into_iter().map(|(entity, _)| entity))
            .collect::<Vec<_>>()
    };
    assert_eq!(take(&mut world), [top, middle]);
    world.entity_mut(middle).insert(Pickable::IGNORE);
    world.run_system_cached(ui_picking).unwrap();
    assert_eq!(take(&mut world), [top, middle, bottom]);
}

#[test]
fn removing_the_last_receiver_still_consumes_the_pending_reset() {
    let (mut world, [_, _, top]) = layers();
    world.entity_mut(top).insert(DeprecatedInteraction::None);
    let mut mouse = world.resource_mut::<ButtonInput<MouseButton>>();
    mouse.press(MouseButton::Left);
    mouse.release(MouseButton::Left);
    world.run_system_cached(ui_focus_system).unwrap();
    let pressed = |w: &World| *w.get::<DeprecatedInteraction>(top).unwrap() == DeprecatedInteraction::Pressed;
    assert!(pressed(&world));
    world.resource_mut::<ButtonInput<MouseButton>>().clear();
    world.entity_mut(top).remove::<DeprecatedInteraction>();
    world.run_system_cached(ui_focus_system).unwrap();
    world.entity_mut(top).insert(DeprecatedInteraction::Pressed);
    world.run_system_cached(ui_focus_system).unwrap();
    assert!(pressed(&world));
}

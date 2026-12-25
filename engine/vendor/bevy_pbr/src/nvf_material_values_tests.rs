//! The main world's half of `nvf_material_values.rs`: which changes go straight to a row and
//! which go upstream's way. The other half, with a renderer: nvf-assets
//! `tests/material_values.rs`.

use super::*;
use crate::{EntitiesNeedingSpecialization, StandardMaterial};
use bevy_app::{App, PostUpdate};
use bevy_asset::{AssetApp, AssetEventSystems, AssetPlugin, Handle};
use bevy_color::Alpha;
use bevy_mesh::{Mesh, Mesh3d};

#[derive(Resource, Default)]
struct Marked(Vec<Entity>);

/// The systems of `MaterialPlugin` in the main world, for a type that can be changed in
/// place (`support`), without a renderer.
fn app(support: Support) -> App {
    let mut app = App::new();
    app.add_plugins(AssetPlugin::default())
        .init_asset::<StandardMaterial>()
        .init_asset::<Mesh>()
        .init_asset::<Image>()
        .init_resource::<Marked>()
        .init_resource::<EntitiesNeedingSpecialization<StandardMaterial>>()
        .insert_resource(NvfMaterialChanges::<StandardMaterial> {
            support: AtomicU8::new(support as u8),
            ..Default::default()
        })
        .add_systems(
            PostUpdate,
            (
                super::super::mark_meshes_as_changed_if_their_materials_changed::<StandardMaterial>,
                crate::check_entities_needing_specialization::<StandardMaterial>,
                |q: Query<Entity, Changed<Mesh3d>>, mut marked: ResMut<Marked>| {
                    marked.0 = q.iter().collect();
                },
            )
                .chain()
                .after(AssetEventSystems),
        );
    app
}

fn add(app: &mut App, material: StandardMaterial) -> (Entity, Handle<StandardMaterial>) {
    let handle = app
        .world_mut()
        .resource_mut::<Assets<StandardMaterial>>()
        .add(material);
    let mesh = Mesh3d(Handle::default());
    let e = app.world_mut().spawn((mesh, MeshMaterial3d(handle.clone())));
    (e.id(), handle)
}

/// Changes the material, runs a frame, and says how the change went: `(row in place,
/// meshes marked, meshes to specialize)`.
fn change(
    app: &mut App,
    h: &Handle<StandardMaterial>,
    f: impl FnOnce(&mut StandardMaterial),
) -> (bool, usize, usize) {
    f(&mut app
        .world_mut()
        .resource_mut::<Assets<StandardMaterial>>()
        .get_mut(h)
        .unwrap());
    frame(app, h)
}

fn frame(app: &mut App, h: &Handle<StandardMaterial>) -> (bool, usize, usize) {
    app.update();
    let world = app.world();
    let changes = world.resource::<NvfMaterialChanges<StandardMaterial>>();
    let values = changes.values.contains(&h.id());
    assert!(!(values && changes.full.contains(&h.id())), "one way or the other");
    let needing = world.resource::<EntitiesNeedingSpecialization<StandardMaterial>>();
    (values, world.resource::<Marked>().0.len(), needing.changed.len())
}

/// What the extraction does to the lists.
fn extracted(app: &App) {
    let changes = app.world().resource::<NvfMaterialChanges<StandardMaterial>>();
    changes.taken.store(true, Relaxed);
}

const STRAIGHT: (bool, usize, usize) = (true, 0, 0);
const WHOLE_WAY: (bool, usize, usize) = (false, 1, 1);

fn image(n: u128) -> Handle<Image> {
    Handle::Uuid(
        bevy_asset::uuid::Uuid::from_u128(n),
        core::marker::PhantomData,
    )
}

#[test]
fn numbers_go_straight_and_everything_else_the_whole_way() {
    let mut app = app(Support::Yes);
    let (_, h) = add(&mut app, StandardMaterial::default());
    let (_, _other) = add(&mut app, StandardMaterial::default());
    app.update();
    extracted(&app);
    app.update();
    extracted(&app);

    let mut step = |f: fn(&mut StandardMaterial)| {
        let way = change(&mut app, &h, f);
        extracted(&app);
        way
    };
    assert_eq!(step(|m| m.metallic = 0.3), WHOLE_WAY, "the first change of a material");
    assert_eq!(step(|m| m.metallic = 0.4), STRAIGHT);
    assert_eq!(step(|m| m.emissive = bevy_color::LinearRgba::rgb(9.0, 1.0, 0.0)), STRAIGHT);
    assert_eq!(step(|m| m.uv_transform.translation.x = 0.3), STRAIGHT);
    assert_eq!(step(|m| m.base_color.set_alpha(0.5)), STRAIGHT);
    type Change = fn(&mut StandardMaterial);
    let others: [Change; 8] = [
        |m| m.alpha_mode = AlphaMode::Blend,
        |m| m.alpha_mode = AlphaMode::Mask(0.4),
        |m| m.alpha_mode = AlphaMode::Mask(0.5),
        |m| m.depth_bias = 2.0,
        |m| m.cull_mode = None,
        |m| m.base_color_texture = Some(image(1)),
        |m| m.base_color_texture = Some(image(2)),
        |m| m.base_color_texture = None,
    ];
    for (i, other) in others.into_iter().enumerate() {
        assert_eq!(step(other), WHOLE_WAY, "{i}");
        assert_eq!(step(|m| m.metallic += 0.01), STRAIGHT, "after {i}");
    }
}

#[test]
fn a_type_that_cannot_be_changed_in_place_keeps_upstreams_way() {
    for support in [Support::Unknown, Support::No] {
        let unknown = matches!(support, Support::Unknown);
        let mut app = app(support);
        let (_, h) = add(&mut app, StandardMaterial::default());
        app.update();
        extracted(&app);
        for _ in 0..3 {
            assert_eq!(change(&mut app, &h, |m| m.metallic += 0.1), WHOLE_WAY);
            let changes = app.world().resource::<NvfMaterialChanges<StandardMaterial>>();
            assert_eq!(changes.probe, unknown.then_some(h.id()));
            extracted(&app);
        }
    }
}

/// Several updates of the main world to one extraction: a change that needs the whole way is
/// not forgotten for the numbers that change after it.
#[test]
fn the_whole_way_wins_until_the_extraction() {
    let mut app = app(Support::Yes);
    let (_, h) = add(&mut app, StandardMaterial::default());
    app.update();
    extracted(&app);
    change(&mut app, &h, |m| m.metallic = 0.1);
    extracted(&app);
    assert_eq!(change(&mut app, &h, |m| m.metallic = 0.2), STRAIGHT);
    assert_eq!(change(&mut app, &h, |m| m.metallic = 0.3), STRAIGHT);
    assert_eq!(change(&mut app, &h, |m| m.depth_bias = 1.0), WHOLE_WAY);
    assert_eq!(change(&mut app, &h, |m| m.metallic = 0.4), WHOLE_WAY);
    // Added and changed before the first extraction.
    let (_, new) = add(&mut app, StandardMaterial::default());
    app.update();
    assert_eq!(change(&mut app, &new, |m| m.metallic = 0.4), WHOLE_WAY);
    extracted(&app);
    assert_eq!(change(&mut app, &new, |m| m.metallic = 0.5), STRAIGHT);
}

#[test]
fn a_refused_material_goes_the_whole_way_in_the_next_frame() {
    let mut app = app(Support::Yes);
    let (_, h) = add(&mut app, StandardMaterial::default());
    app.update();
    extracted(&app);
    change(&mut app, &h, |m| m.metallic = 0.1);
    extracted(&app);
    assert_eq!(change(&mut app, &h, |m| m.metallic = 0.2), STRAIGHT);
    extracted(&app);
    let changes = app.world().resource::<NvfMaterialChanges<StandardMaterial>>();
    changes.refused.lock().unwrap().push(h.id());
    assert_eq!(frame(&mut app, &h), WHOLE_WAY);
    let changes = app.world().resource::<NvfMaterialChanges<StandardMaterial>>();
    assert!(changes.again.contains(&h.id()), "no event names it any more");
    extracted(&app);
    assert_eq!(frame(&mut app, &h), (false, 0, 0));
    assert_eq!(change(&mut app, &h, |m| m.metallic = 0.3), STRAIGHT);
    // One that is gone by then is left alone.
    let changes = app.world().resource::<NvfMaterialChanges<StandardMaterial>>();
    changes.refused.lock().unwrap().push(AssetId::invalid());
    extracted(&app);
    assert_eq!(frame(&mut app, &h), (false, 0, 0));
    let changes = app.world().resource::<NvfMaterialChanges<StandardMaterial>>();
    assert!(changes.again.is_empty());
}

#[test]
fn the_wearers_of_a_material_are_known() {
    let mut app = app(Support::Yes);
    let (a, h) = add(&mut app, StandardMaterial::default());
    let (b, other) = add(&mut app, StandardMaterial::default());
    app.update();
    let wearers = |app: &App, h: &Handle<StandardMaterial>| {
        let changes = app.world().resource::<NvfMaterialChanges<StandardMaterial>>();
        let mut wearers = changes.wearers(h.id()).to_vec();
        wearers.sort_unstable();
        wearers
    };
    assert_eq!(wearers(&app, &h), [a]);
    app.world_mut()
        .entity_mut(b)
        .insert(MeshMaterial3d(h.clone()));
    app.update();
    let mut both = [a, b];
    both.sort_unstable();
    assert_eq!(wearers(&app, &h), both);
    assert!(wearers(&app, &other).is_empty());
    app.world_mut().despawn(a);
    app.update();
    assert_eq!(wearers(&app, &h), [b]);
}

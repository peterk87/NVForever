//! The same frames twice, once with the run conditions and once without: the renderer hears the
//! same of every mesh and material. The extraction of the materials themselves is tested on its
//! own, in nvf-assets `tests/material_values.rs`, with a renderer.

use super::*;
use crate::material::{
    check_entities_needing_specialization, early_sweep_material_instances,
    extract_entities_needs_specialization, extract_entities_that_need_specializations_removed,
    extract_mesh_materials, late_sweep_material_instances,
    mark_meshes_as_changed_if_their_materials_changed, nvf_material_changes_waiting,
    FirstRenderSubstep, NvfMaterialChanges, RenderMaterialInstances,
};
use crate::{EntitiesNeedingSpecialization, ExtendedMaterial, MaterialExtension, StandardMaterial};
use bevy_app::{App, PostUpdate};
use bevy_asset::{Asset, AssetApp, AssetEventSystems, AssetId, AssetPlugin, Assets, Handle, RenderAssetUsages};
use bevy_ecs::{entity::EntityHashMap, schedule::ScheduleLabel};
use bevy_image::Image;
use bevy_material::AlphaMode;
use bevy_mesh::{mark_3d_meshes_as_changed_if_their_assets_changed, PrimitiveTopology};
use bevy_platform::collections::HashSet;
use bevy_reflect::TypePath;
use bevy_render::{camera::DirtySpecializations, render_resource::AsBindGroup, Extract};
use core::hash::Hash;

#[derive(Asset, AsBindGroup, TypePath, Clone, Default)]
struct Nothing {}
impl MaterialExtension for Nothing {}
/// The other kind.
type Second = ExtendedMaterial<StandardMaterial, Nothing>;

#[derive(ScheduleLabel, Hash, Debug, PartialEq, Eq, Clone)]
struct Extraction;

/// What a frame's extraction heard, entities by the order in which they were made.
#[derive(Default, PartialEq, Debug)]
struct Heard {
    /// Meshes in view, and the kind of their material.
    drawn: Vec<(usize, bool)>,
    changed: Vec<usize>,
    removed: Vec<usize>,
    /// Materials whose numbers go straight to the GPU, and the others that changed.
    values: usize,
    full: usize,
}

#[derive(Resource, Default)]
struct Taken {
    values: usize,
    full: usize,
}

/// How often the systems of the first and the second kind ran.
#[derive(Resource, Default)]
struct Runs([usize; 2]);

struct Game {
    app: App,
    render: World,
    entities: Vec<Entity>,
    numbers: EntityHashMap<usize>,
    meshes: Vec<Handle<Mesh>>,
    first: Vec<Handle<StandardMaterial>>,
    second: Vec<Handle<Second>>,
}

fn kind<M: Material>(app: &mut App, render: &mut World, quiet: bool, number: usize)
where
    M::Data: PartialEq + Eq + Hash + Clone,
{
    app.init_asset::<M>()
        .init_resource::<EntitiesNeedingSpecialization<M>>()
        .init_resource::<NvfMaterialChanges<M>>();
    let changes = KindChanges(TypeId::of::<M>());
    let extraction = bevy_render::nvf_quiet::NvfKindExtraction(TypeId::of::<M>());
    app.add_systems(
        PostUpdate,
        (
            mark_meshes_as_changed_if_their_materials_changed::<M>,
            check_entities_needing_specialization::<M>,
            move |mut runs: ResMut<Runs>| runs.0[number] += 1,
        )
            .chain()
            .after(mark_3d_meshes_as_changed_if_their_assets_changed)
            .in_set(changes.clone()),
    );
    let take = |changes: Extract<Res<NvfMaterialChanges<M>>>, mut taken: ResMut<Taken>| {
        let (values, full) = changes.lengths();
        taken.values += values;
        taken.full += full;
    };
    let left = app.world().resource::<NvfMaterialChanges<M>>().left.clone();
    let conditions = conditions::<M>(app.world_mut(), None, left);
    render.schedule_scope(Extraction, |_, schedule| {
        let instances = extract_mesh_materials::<M>.in_set(crate::MaterialExtractionSystems);
        schedule.add_systems(
            (
                early_sweep_material_instances::<M>
                    .after(crate::MaterialExtractionSystems)
                    .before(late_sweep_material_instances),
                extract_entities_needs_specialization::<M>,
                extract_entities_that_need_specializations_removed::<M>,
                take.run_if(nvf_material_changes_waiting::<M>),
            )
                .in_set(extraction.clone()),
        );
        if quiet {
            schedule.add_systems(instances.run_if(conditions.shown));
            schedule.configure_sets(extraction.run_if(conditions.extraction));
        } else {
            schedule.add_systems(instances);
        }
    });
    if quiet {
        app.configure_sets(PostUpdate, changes.run_if(conditions.changes));
    }
}

fn mesh() -> Mesh {
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
}

/// As the game does it, for `Modified` alone.
fn mark_changed_meshes(
    mut meshes: Query<&mut Mesh3d>,
    mut events: MessageReader<AssetEvent<Mesh>>,
) {
    for event in events.read() {
        if let AssetEvent::Modified { id } = event {
            for mut mesh in &mut meshes {
                if mesh.id() == *id {
                    mesh.set_changed();
                }
            }
        }
    }
}

impl Game {
    /// `owners`: with the index of the meshes' entities that the game keeps.
    fn new(quiet: bool, owners: bool) -> Self {
        let mut app = App::new();
        app.add_plugins(AssetPlugin::default())
            .init_asset::<Mesh>()
            .init_asset::<Image>()
            .init_resource::<Runs>()
            .insert_resource(FirstRenderSubstep(true))
            .add_systems(
                PostUpdate,
                (
                    mark_changed_meshes,
                    mark_3d_meshes_as_changed_if_their_assets_changed.run_if(|| false),
                )
                    .chain()
                    .after(AssetEventSystems),
            );
        if owners {
            app.init_resource::<NvfMeshOwners>().add_systems(
                PostUpdate,
                (|meshes: Query<(Entity, &Mesh3d)>, mut owners: ResMut<NvfMeshOwners>| {
                    *owners = NvfMeshOwners::default();
                    owners.initialized = true;
                    for (entity, mesh) in &meshes {
                        owners.upsert(entity, mesh.id());
                    }
                })
                .before(mark_3d_meshes_as_changed_if_their_assets_changed),
            );
        }
        let mut render = World::new();
        render.init_resource::<RenderMaterialInstances>();
        render.init_resource::<DirtySpecializations>();
        render.init_resource::<Taken>();
        let mut schedule = Schedule::new(Extraction);
        schedule.add_systems(late_sweep_material_instances);
        render.add_schedule(schedule);
        kind::<StandardMaterial>(&mut app, &mut render, quiet, 0);
        kind::<Second>(&mut app, &mut render, quiet, 1);
        let mut game = Self {
            app,
            render,
            entities: Vec::new(),
            numbers: EntityHashMap::default(),
            meshes: Vec::new(),
            first: Vec::new(),
            second: Vec::new(),
        };
        for _ in 0..4 {
            let mesh = game.assets::<Mesh>().add(mesh());
            game.meshes.push(mesh);
            // Not there yet.
            let mesh = game.assets::<Mesh>().reserve_handle();
            game.meshes.push(mesh);
            let first = game.assets::<StandardMaterial>().add(StandardMaterial::default());
            game.first.push(first);
            let second = game.assets::<Second>().add(Second::default());
            game.second.push(second);
        }
        game
    }

    fn assets<A: Asset>(&mut self) -> Mut<'_, Assets<A>> {
        self.app.world_mut().resource_mut::<Assets<A>>()
    }

    /// One thing that a game does, the same for the same numbers.
    fn act(&mut self, what: u32, which: usize, how: usize) {
        let mesh = Mesh3d(self.meshes[how % self.meshes.len()].clone());
        let first = MeshMaterial3d(self.first[how % 4].clone());
        let second = MeshMaterial3d(self.second[how % 4].clone());
        let world = self.app.world_mut();
        let seen = if how % 2 == 0 { ViewVisibility::VISIBLE } else { ViewVisibility::HIDDEN };
        match what {
            0..=2 => {
                let entity = match what {
                    0 => world.spawn((mesh, first, seen)).id(),
                    1 => world.spawn((mesh, second, seen)).id(),
                    _ => world.spawn((mesh, seen)).id(),
                };
                self.numbers.insert(entity, self.entities.len());
                self.entities.push(entity);
            }
            11 => {
                let id = self.meshes[which % self.meshes.len()].id();
                let _ = self.assets::<Mesh>().insert(id, self::mesh());
            }
            12 => {
                let id = self.meshes[which % self.meshes.len()].id();
                self.assets::<Mesh>().remove(id);
            }
            13 => {
                let id = self.first[which % 4].id();
                self.assets::<StandardMaterial>().get_mut(id).unwrap().metallic += 0.1;
            }
            14 => {
                let id = self.second[which % 4].id();
                self.assets::<Second>().get_mut(id).unwrap().base.metallic += 0.1;
            }
            15 => {
                let id = self.first[which % 4].id();
                self.assets::<StandardMaterial>().get_mut(id).unwrap().alpha_mode =
                    if how % 2 == 0 { AlphaMode::Opaque } else { AlphaMode::Add };
            }
            16 => {
                let id: AssetId<Second> = self.second[which % 4].id();
                world.resource_mut::<NvfMaterialChanges<Second>>().show_now(id);
            }
            _ => {
                if self.entities.is_empty() {
                    return;
                }
                // One of the last, for most of the others are gone.
                let entity = self.entities[self.entities.len() - 1 - which % self.entities.len().min(40)];
                let Ok(mut entity) = world.get_entity_mut(entity) else {
                    return;
                };
                match what {
                    3 => entity.despawn(),
                    4 => drop(entity.remove::<Mesh3d>()),
                    5 => drop(entity.insert(mesh)),
                    // Within one frame.
                    6 => drop(entity.remove::<Mesh3d>().insert(mesh)),
                    7 => drop(entity.remove::<MeshMaterial3d<StandardMaterial>>().insert(second)),
                    8 => drop(entity.remove::<MeshMaterial3d<Second>>().insert(first)),
                    9 => drop(entity.remove::<MeshMaterial3d<Second>>()),
                    10 => {
                        if let Some(mut view) = entity.get_mut::<ViewVisibility>() {
                            view.set_if_neq(seen);
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    fn update(&mut self, first_substep: bool) {
        self.app.world_mut().resource_mut::<FirstRenderSubstep>().0 = first_substep;
        self.app.update();
    }

    fn extract(&mut self) -> Heard {
        let mut main = MainWorld::default();
        core::mem::swap(&mut *main, self.app.world_mut());
        self.render.insert_resource(main);
        self.render.run_schedule(Extraction);
        let mut main = self.render.remove_resource::<MainWorld>().unwrap();
        core::mem::swap(&mut *main, self.app.world_mut());

        let number = |entity: Entity| self.numbers[&entity];
        let sorted = |mut list: Vec<usize>| {
            list.sort_unstable();
            list
        };
        let instances = &self.render.resource::<RenderMaterialInstances>().instances;
        let mut drawn: Vec<_> = instances
            .iter()
            .map(|(&entity, instance)| {
                (number(*entity), instance.asset_id.type_id() == TypeId::of::<Second>())
            })
            .collect();
        drawn.sort_unstable();
        let mut dirty = self.render.resource_mut::<DirtySpecializations>();
        let changed: HashSet<Entity> = dirty.changed_renderables.drain().map(|e| *e).collect();
        // Those that changed as well are left out: the renderer does not tell them apart.
        let removed = dirty.removed_renderables.drain().map(|e| *e);
        let removed = removed.filter(|e| !changed.contains(e)).map(number).collect();
        let taken = core::mem::take(&mut *self.render.resource_mut::<Taken>());
        Heard {
            drawn,
            changed: sorted(changed.into_iter().map(number).collect()),
            removed: sorted(removed),
            values: taken.values,
            full: taken.full,
        }
    }
}

#[test]
fn the_renderer_hears_the_same() {
    for owners in [false, true] {
        let mut games = [false, true].map(|quiet| Game::new(quiet, owners));
        // A small generator of its own; the numbers only have to jump around.
        let mut state = 11u32;
        let mut next = move |below: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 12) % below
        };
        let (mut loud, frames) = (0, 3000);
        for frame in 0..frames {
            // Two updates to an extraction now and then.
            let updates = if next(8) == 0 { 2 } else { 1 };
            for update in 0..updates {
                // Half of them quiet, some with much at once.
                let acts = [0, 0, 0, 1, 1, 2, 5, 30][next(8) as usize];
                for _ in 0..acts {
                    // Three in ten make something, so that there is always something.
                    let act = (next(20), next(1000) as usize, next(1000) as usize);
                    let what = if act.0 >= 17 { act.0 - 17 } else { act.0 };
                    games.iter_mut().for_each(|game| game.act(what, act.1, act.2));
                }
                games.iter_mut().for_each(|game| game.update(update == 0));
            }
            let [with, without] = &mut games;
            let (with, without) = (with.extract(), without.extract());
            assert_eq!(with, without, "frame {frame}, owners {owners}");
            loud += usize::from(!(without.changed.is_empty() && without.removed.is_empty()));
        }
        assert!(loud > frames / 4);
        let runs = games.map(|game| game.app.world().resource::<Runs>().0);
        assert_eq!(runs[0][0], runs[0][1], "without conditions both kinds run all the time");
        for kind in 0..2 {
            assert!(runs[1][kind] < runs[0][kind] * 9 / 10, "{runs:?}");
        }
    }
}

/// A frame in which one kind has something to do leaves the other one's systems alone, and both
/// rest when nothing happens.
#[test]
fn only_the_kind_that_was_touched_runs() {
    let mut game = Game::new(true, true);
    game.act(0, 0, 0);
    game.act(1, 0, 0);
    let mut frame = |game: &mut Game, acts: &[(u32, usize, usize)]| {
        for &(what, which, how) in acts {
            game.act(what, which, how);
        }
        game.update(true);
        game.extract();
        core::mem::take(&mut game.app.world_mut().resource_mut::<Runs>().0)
    };
    for _ in 0..4 {
        frame(&mut game, &[]);
    }
    for _ in 0..3 {
        assert_eq!(frame(&mut game, &[]), [0, 0]);
    }
    // Once for the change, and once more to clear the lists.
    let settle = |game: &mut Game, frame: &mut dyn FnMut(&mut Game, &[(u32, usize, usize)]) -> [usize; 2]| {
        let mut sum = [0, 0];
        for _ in 0..4 {
            let runs = frame(game, &[]);
            sum = [sum[0] + runs[0], sum[1] + runs[1]];
        }
        assert_eq!(frame(game, &[]), [0, 0]);
        sum
    };
    // A material of the first kind, a mesh with it, one that goes.
    for act in [(13, 0, 0), (6, 1, 0), (0, 0, 0), (3, 0, 0)] {
        assert_eq!(frame(&mut game, &[act]), [1, 0], "{act:?}");
        let more = settle(&mut game, &mut frame);
        assert!((1..=2).contains(&more[0]) && more[1] == 0, "{act:?}: {more:?}");
    }
    // The second.
    for act in [(14, 0, 0), (6, 1, 0), (16, 0, 0)] {
        let runs = frame(&mut game, &[act]);
        let more = settle(&mut game, &mut frame);
        assert!(runs[0] == 0 && more[0] == 0 && runs[1] == 1, "{act:?}: {runs:?} {more:?}");
    }
    // A mesh in view or out of it is no matter for either.
    assert_eq!(frame(&mut game, &[(10, 1, 1)]), [0, 0]);
    // Nobody wears this mesh.
    assert_eq!(frame(&mut game, &[(11, 1, 0)]), [0, 0]);
}

//! The extraction, without the work that changes nothing. Every frame the render world takes
//! what it needs from the main world, and most of our small extract systems did the same thing
//! again each time: a list on the heap, a clone of the same handles, a command that puts a
//! component on a view that holds the same one already. The extraction runs while both worlds
//! stand still, and its commands run first on the render thread, so both threads paid.
//!
//! What is left out, each time after a look at what the render world holds now (never by a
//! guess that nothing changed, so a view made anew gets everything again):
//! - the settings components of the main camera ([`ExtractInPlacePlugin`], in place of Bevy's
//!   `ExtractComponentPlugin`): written over the view's copy instead of put on it by a command
//!   from a list made each frame;
//! - bindings and settings a view holds already (surface_buffer/reflect.rs, physical_aerial.rs,
//!   view_hold.rs);
//! - the set of the particle systems FSR marks (fsr.rs), made anew each frame before: now only
//!   the ones that came and went.
//!
//! `NVF_EXTRACT_ON_CHANGE=0`: all of it done every frame, as before. `NVF_LESS_CPU_STATS=1`: a
//! line every five seconds ([`log_stats`]). Without a switch, because the logic is the same: a
//! list kept from frame to frame for its memory (sss/screen.rs, ssao.rs, surface_buffer.rs,
//! nvf-assets' reflection_cube.rs) and a handle cloned only for another asset ([`hold`]).

use bevy::ecs::component::Mutable;
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::sync_component::SyncComponentPlugin;
use bevy::render::sync_world::RenderEntity;
use bevy::render::{Extract, ExtractSchedule, RenderApp};
use std::marker::PhantomData;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// `NVF_EXTRACT_ON_CHANGE`, read once: on unless it is 0.
static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("NVF_EXTRACT_ON_CHANGE").map_or(true, |v| v.trim() != "0"));
/// `NVF_LESS_CPU_STATS`, read once: off unless it is 1.
static STATS: LazyLock<bool> = LazyLock::new(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1"));

/// Whether what changes nothing is left out ([`ON`]).
pub(crate) fn is_on() -> bool {
    *ON
}

/// Commands, copies and lists left out since the last line.
static LEFT_OUT: AtomicU64 = AtomicU64::new(0);
/// The ones made, in the same systems.
static MADE: AtomicU64 = AtomicU64::new(0);

/// Count one thing left out; nothing without the stats.
pub(crate) fn left_out() {
    if *STATS {
        LEFT_OUT.fetch_add(1, Ordering::Relaxed);
    }
}

/// Count one thing made because it was new.
pub(crate) fn made() {
    if *STATS {
        MADE.fetch_add(1, Ordering::Relaxed);
    }
}

/// How often the line is written.
const STATS_EVERY: Duration = Duration::from_secs(5);

/// The line of `NVF_LESS_CPU_STATS`, every [`STATS_EVERY`]; called once a frame by an extract
/// system that always runs (view_hold.rs).
pub(crate) fn log_stats(since: &mut Option<(Instant, u32)>) {
    if !*STATS {
        return;
    }
    let (start, frames) = since.get_or_insert_with(|| (Instant::now(), 0));
    *frames += 1;
    if start.elapsed() < STATS_EVERY {
        return;
    }
    let (left_out, made) = (LEFT_OUT.swap(0, Ordering::Relaxed), MADE.swap(0, Ordering::Relaxed));
    info!(
        target: "nvforever::less_cpu",
        "less cpu, extract on change: {:.1} copies and commands left out a frame, {:.1} made ({frames} frames)",
        left_out as f64 / f64::from(*frames),
        made as f64 / f64::from(*frames),
    );
    *since = None;
}

/// Hold `from`'s handle in `to`, cloned only when it is another asset's.
pub(crate) fn hold<A: Asset>(to: &mut Option<Handle<A>>, from: &Option<Handle<A>>) {
    if to != from {
        to.clone_from(from);
    }
}

/// Bevy's `ExtractComponentPlugin` for a component that is extracted as it is, onto a view that
/// nearly always has it already: written over the render world's copy, with no list and no
/// command. Only a view without a copy (new, or the component new on it) gets it by a command,
/// as before. Removal is Bevy's (`SyncComponentPlugin`), the same as before.
pub(crate) struct ExtractInPlacePlugin<C> {
    /// Leave the copy alone while the main world's component is unchanged.
    on_change: bool,
    marker: PhantomData<fn() -> C>,
}

impl<C: Copy> ExtractInPlacePlugin<C> {
    /// Written every frame: for a small `Copy` component this costs no more than asking whether
    /// it changed, and most are followed by the camera every frame anyway. It is also the only
    /// right way for one the render world writes into itself (`AmbientOcclusion` by the
    /// upscaler's preparation, `UnderwaterCaustics` by its jitter): the extraction puts the main
    /// world's values back each frame.
    pub(crate) fn every_frame() -> Self {
        ExtractInPlacePlugin { on_change: false, marker: PhantomData }
    }
}

impl<C> ExtractInPlacePlugin<C> {
    /// Cloned only when the main world's changed: for a component that holds handles or lists,
    /// and that nothing in the render world writes into.
    pub(crate) fn on_change() -> Self {
        ExtractInPlacePlugin { on_change: true, marker: PhantomData }
    }
}

/// A component extracted as it is, by a derive of `ExtractComponent`.
pub(crate) trait ExtractedAsItIs: ExtractComponent<RenderApp, Out = Self, QueryFilter = ()> + Component<Mutability = Mutable> + Clone {}
impl<C: ExtractComponent<RenderApp, Out = C, QueryFilter = ()> + Component<Mutability = Mutable> + Clone> ExtractedAsItIs for C {}

impl<C: ExtractedAsItIs> Plugin for ExtractInPlacePlugin<C> {
    fn build(&self, app: &mut App) {
        if !is_on() {
            app.add_plugins(ExtractComponentPlugin::<C>::default());
            return;
        }
        self.build_in_place(app);
    }
}

impl<C: ExtractedAsItIs> ExtractInPlacePlugin<C> {
    fn build_in_place(&self, app: &mut App) {
        app.add_plugins(SyncComponentPlugin::<C>::default());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        if self.on_change {
            render_app.add_systems(ExtractSchedule, extract_changed::<C>);
        } else {
            render_app.add_systems(ExtractSchedule, extract_in_place::<C>);
        }
    }
}

fn extract_in_place<C: ExtractedAsItIs>(mut commands: Commands, main: Extract<Query<(RenderEntity, &C)>>, mut copies: Query<&mut C>) {
    for (entity, component) in &main {
        if let Ok(mut copy) = copies.get_mut(entity) {
            copy.clone_from(component);
            left_out();
        } else {
            commands.entity(entity).try_insert(component.clone());
            made();
        }
    }
}

fn extract_changed<C: ExtractedAsItIs>(mut commands: Commands, main: Extract<Query<(RenderEntity, Ref<C>)>>, mut copies: Query<&mut C>) {
    for (entity, component) in &main {
        match copies.get_mut(entity) {
            Ok(_) if !component.is_changed() => left_out(),
            Ok(mut copy) => {
                copy.clone_from(&component);
                made();
            }
            Err(_) => {
                // Not `component.clone()`, which copies the reference.
                commands.entity(entity).try_insert(C::clone(&component));
                made();
            }
        }
    }
}

/// A main world and a render world with Bevy's extraction between them and no GPU, for the
/// tests of what is extracted.
#[cfg(test)]
pub(crate) mod test_worlds {
    use super::*;
    use bevy::ecs::schedule::{ScheduleLabel, SystemSet};
    use bevy::render::Render;

    #[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
    enum Fixture {
        Apply,
        Despawn,
    }

    pub(crate) fn app() -> App {
        let mut app = App::new();
        app.add_plugins(bevy::render::extract_plugin::ExtractPlugin::<RenderApp>::new(
            |_, _| {},
            || Schedule::new(Render),
            Render.intern(),
            Fixture::Apply.intern(),
            Fixture::Despawn.intern(),
        ));
        // Bevy's `RenderPlugin` says which schedule the render world runs.
        app.sub_app_mut(RenderApp).update_schedule = Some(Render.intern());
        app
    }

    /// The render world's entity of `main`.
    pub(crate) fn render_entity(app: &App, main: Entity) -> Entity {
        app.world().get::<RenderEntity>(main).expect("synced to the render world").id()
    }

    pub(crate) fn render_world(app: &mut App) -> &mut World {
        app.sub_app_mut(RenderApp).world_mut()
    }

    /// When the render world's copy of component `C` on `entity` was last written.
    pub(crate) fn written<C: Component>(app: &mut App, entity: Entity) -> u32 {
        render_world(app).entity(entity).get_change_ticks::<C>().expect("the component is there").changed.get()
    }
}

#[cfg(test)]
mod tests {
    use super::test_worlds::*;
    use super::*;

    #[derive(Component, ExtractComponent, Clone, Copy, Debug, PartialEq)]
    #[extract_app(RenderApp)]
    struct Small(Vec4);

    #[derive(Component, ExtractComponent, Clone, Debug, PartialEq)]
    #[extract_app(RenderApp)]
    struct Listed(Vec<u32>);

    /// The two components on the way under test, or on Bevy's own.
    fn worlds(in_place: bool) -> App {
        let mut app = app();
        if in_place {
            ExtractInPlacePlugin::<Small>::every_frame().build_in_place(&mut app);
            ExtractInPlacePlugin::<Listed>::on_change().build_in_place(&mut app);
        } else {
            app.add_plugins((ExtractComponentPlugin::<Small>::default(), ExtractComponentPlugin::<Listed>::default()));
        }
        app
    }

    /// What the render world has of each view, in the order they were made.
    fn seen(app: &mut App, views: &[Entity]) -> Vec<Option<(Option<Small>, Option<Listed>)>> {
        let ids: Vec<Option<Entity>> = views.iter().map(|&v| app.world().get::<RenderEntity>(v).map(|r| r.id())).collect();
        let world = render_world(app);
        ids.into_iter().map(|id| id.map(|id| (world.get::<Small>(id).copied(), world.get::<Listed>(id).cloned()))).collect()
    }

    /// A long line of random changes (views made and despawned, components put on, changed,
    /// taken off and put back within a frame) leaves the same render world as Bevy's plugin after
    /// every frame: a change arrives in the frame it is made in.
    #[test]
    fn the_render_world_holds_the_same_after_every_frame() {
        let (mut ours, mut bevys) = (worlds(true), worlds(false));
        let (mut a, mut b): (Vec<Entity>, Vec<Entity>) = default();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut roll = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for frame in 0..600u32 {
            for _ in 0..roll(3) {
                let (what, which) = (roll(9), roll(a.len().max(1) as u64) as usize);
                let value = roll(1000) as u32;
                for (app, views) in [(&mut ours, &mut a), (&mut bevys, &mut b)] {
                    let world = app.world_mut();
                    if what == 0 || views.is_empty() {
                        views.push(world.spawn((Small(Vec4::splat(value as f32)), Listed(vec![value]))).id());
                        continue;
                    }
                    let view = views[which];
                    if what == 1 {
                        world.despawn(view);
                        views.remove(which);
                        continue;
                    }
                    let mut view = world.entity_mut(view);
                    match what {
                        2 => {
                            view.insert(Small(Vec4::splat(value as f32)));
                        }
                        3 => {
                            view.insert(Listed(vec![value; 3]));
                        }
                        4 => {
                            view.remove::<Small>();
                        }
                        5 => {
                            view.remove::<Listed>();
                        }
                        6 => {
                            if let Some(mut listed) = view.get_mut::<Listed>() {
                                listed.0.push(value);
                            }
                        }
                        7 => {
                            if let Some(mut small) = view.get_mut::<Small>() {
                                small.0.x = value as f32;
                            }
                        }
                        // Off and on again in one frame.
                        _ => {
                            view.remove::<Listed>().insert(Listed(vec![value, frame]));
                        }
                    }
                }
            }
            ours.update();
            bevys.update();
            let (ours, bevys) = (seen(&mut ours, &a), seen(&mut bevys, &b));
            assert_eq!(ours, bevys, "frame {frame}");
        }
        assert!(!a.is_empty(), "the line of changes left something to compare");
    }

    /// An unchanged component is not cloned again; a changed one is there the same frame.
    #[test]
    fn an_unchanged_component_is_left_alone() {
        let mut app = worlds(true);
        let view = app.world_mut().spawn(Listed(vec![1])).id();
        app.update();
        let copy = render_entity(&app, view);
        let first = written::<Listed>(&mut app, copy);
        app.update();
        app.update();
        assert_eq!(written::<Listed>(&mut app, copy), first, "nothing changed, nothing was written");
        app.world_mut().get_mut::<Listed>(view).unwrap().0.push(2);
        app.update();
        assert_eq!(render_world(&mut app).get::<Listed>(copy), Some(&Listed(vec![1, 2])), "the change is there in its own frame");
        assert_ne!(written::<Listed>(&mut app, copy), first);
    }

    /// What the render world writes into its own copy lasts for the frame only, as with Bevy's
    /// plugin: the next extraction puts the main world's values back though they did not change.
    #[test]
    fn the_render_worlds_own_changes_last_a_frame() {
        let mut app = worlds(true);
        let view = app.world_mut().spawn(Small(Vec4::ONE)).id();
        app.update();
        let copy = render_entity(&app, view);
        render_world(&mut app).get_mut::<Small>(copy).unwrap().0.y = 7.0;
        app.update();
        assert_eq!(render_world(&mut app).get::<Small>(copy), Some(&Small(Vec4::ONE)));
    }

    #[test]
    fn a_handle_is_cloned_only_for_another_asset() {
        let mut images = Assets::<Image>::default();
        let (one, two) = (images.add(Image::default()), images.add(Image::default()));
        let mut held = None;
        for from in [Some(one.clone()), Some(one), Some(two), None, None] {
            hold(&mut held, &from);
            assert_eq!(held, from);
        }
    }

    /// A measurement, not a check: ten settings components on one camera, as the game has them,
    /// the extraction and the commands together.
    #[test]
    #[ignore = "a measurement: run it by name"]
    fn time_ten_settings_components() {
        #[derive(Component, ExtractComponent, Clone, Copy)]
        #[extract_app(RenderApp)]
        #[allow(dead_code)] // only its size counts
        struct Settings<const N: usize>([Vec4; 6]);

        fn worlds(in_place: bool) -> App {
            fn one<const N: usize>(app: &mut App, in_place: bool, view: Entity) {
                if in_place {
                    ExtractInPlacePlugin::<Settings<N>>::every_frame().build_in_place(app);
                } else {
                    app.add_plugins(ExtractComponentPlugin::<Settings<N>>::default());
                }
                app.world_mut().entity_mut(view).insert(Settings::<N>([Vec4::ONE; 6]));
            }
            let mut app = app();
            let view = app.world_mut().spawn_empty().id();
            one::<0>(&mut app, in_place, view);
            one::<1>(&mut app, in_place, view);
            one::<2>(&mut app, in_place, view);
            one::<3>(&mut app, in_place, view);
            one::<4>(&mut app, in_place, view);
            one::<5>(&mut app, in_place, view);
            one::<6>(&mut app, in_place, view);
            one::<7>(&mut app, in_place, view);
            one::<8>(&mut app, in_place, view);
            one::<9>(&mut app, in_place, view);
            // As the game runs it (main.rs).
            app.sub_app_mut(RenderApp).edit_schedule(ExtractSchedule, |s| {
                s.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
                s.set_apply_final_deferred(false);
            });
            app
        }
        const FRAMES: u32 = 20_000;
        for (name, in_place) in [("before", false), ("in place", true), ("before", false), ("in place", true)] {
            let mut app = worlds(in_place);
            for _ in 0..200 {
                app.update();
            }
            let start = Instant::now();
            for _ in 0..FRAMES {
                app.update();
            }
            println!("ten settings components, {name}: {:.2} us a frame (an empty frame's own cost included)", start.elapsed().as_secs_f64() * 1e6 / f64::from(FRAMES));
        }
    }
}

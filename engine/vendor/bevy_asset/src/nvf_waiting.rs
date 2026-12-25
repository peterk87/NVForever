//! NVForever, nothing waiting (engine/vendor/README.md): whether there is work for the systems
//! that every kind of asset has, known without a look at each kind.
//!
//! Upstream asks each `Assets<A>` in every frame whether a handle was dropped and whether it
//! queued events. A game has some fifty kinds, and in most frames next to none of them has
//! either. Each question is code of its own that no cache holds any more, and that is most of
//! what it costs.
//!
//! Both counts are for the whole process. A count that another world raised makes the systems
//! look, and find nothing, as they always did.

use alloc::vec::{Drain, Vec};
use core::{
    any::TypeId,
    ops::Deref,
    sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed},
};

use bevy_ecs::schedule::SystemSet;
use bevy_platform::sync::{Mutex, PoisonError};

use crate::{Asset, AssetEvent};

/// `Assets::track_assets` of every kind, which run when [`handles_dropped`].
#[derive(SystemSet, Hash, Debug, PartialEq, Eq, Clone)]
pub(crate) struct NvfTracking;

/// Handles that were dropped and that nobody has taken note of yet.
static DROPPED: AtomicUsize = AtomicUsize::new(0);

/// Part of the news of a dropped handle, from before it is sent: it is counted until it is gone,
/// whether somebody took note of it, or it could not be sent, or its channel went with a
/// collection that nobody asked any more.
#[derive(Debug)]
pub(crate) struct Counted(());

impl Counted {
    #[inline]
    pub(crate) fn new() -> Self {
        DROPPED.fetch_add(1, Relaxed);
        Self(())
    }
}

impl Drop for Counted {
    #[inline]
    fn drop(&mut self) {
        DROPPED.fetch_sub(1, Relaxed);
    }
}

/// A run condition: whether any handle was dropped.
pub(crate) fn handles_dropped() -> bool {
    DROPPED.load(Relaxed) != 0
}

/// How many worlds have events queued, for each kind of asset.
static FILLED: [AtomicU32; 256] = [const { AtomicU32::new(0) }; 256];
static KINDS: Mutex<Vec<TypeId>> = Mutex::new(Vec::new());

/// The count for this kind. Those that come after the 255th share the last one.
pub(crate) fn filled(kind: TypeId) -> &'static AtomicU32 {
    let mut kinds = KINDS.lock().unwrap_or_else(PoisonError::into_inner);
    let at = kinds.iter().position(|k| *k == kind).unwrap_or_else(|| {
        kinds.push(kind);
        kinds.len() - 1
    });
    &FILLED[at.min(FILLED.len() - 1)]
}

/// A run condition: whether assets of this kind have events queued. It is the same code for
/// every kind.
pub(crate) fn events_queued(kind: TypeId) -> impl Fn() -> bool + Clone + Send + Sync + 'static {
    let filled = filled(kind);
    move || filled.load(Relaxed) != 0
}

/// The events that an [`Assets`](crate::Assets) has queued.
pub(crate) struct Queue<A: Asset> {
    events: Vec<AssetEvent<A>>,
    /// One more while there are any.
    filled: &'static AtomicU32,
}

impl<A: Asset> Default for Queue<A> {
    fn default() -> Self {
        Self {
            events: Vec::new(),
            filled: filled(TypeId::of::<A>()),
        }
    }
}

impl<A: Asset> Queue<A> {
    #[inline]
    pub(crate) fn push(&mut self, event: AssetEvent<A>) {
        if self.events.is_empty() {
            self.filled.fetch_add(1, Relaxed);
        }
        self.events.push(event);
    }

    /// Takes all of them.
    pub(crate) fn drain(&mut self) -> Drain<'_, AssetEvent<A>> {
        if !self.events.is_empty() {
            self.filled.fetch_sub(1, Relaxed);
        }
        self.events.drain(..)
    }
}

impl<A: Asset> Deref for Queue<A> {
    type Target = [AssetEvent<A>];

    fn deref(&self) -> &Self::Target {
        &self.events
    }
}

impl<A: Asset> Drop for Queue<A> {
    fn drop(&mut self) {
        self.drain();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AssetApp, AssetEventSystems, AssetPlugin, Assets, Handle};
    use bevy_app::{App, PostUpdate, PreUpdate, TaskPoolPlugin, Update};
    use bevy_ecs::prelude::*;
    use bevy_reflect::TypePath;

    #[derive(Asset, TypePath)]
    struct A(u32);
    #[derive(Asset, TypePath)]
    struct B;

    #[derive(Resource, Default)]
    struct Seen(Vec<&'static str>);

    fn hear(mut events: MessageReader<AssetEvent<A>>, mut seen: ResMut<Seen>) {
        for event in events.read() {
            seen.0.push(match event {
                AssetEvent::Added { .. } => "added",
                AssetEvent::Modified { .. } => "modified",
                AssetEvent::Removed { .. } => "removed",
                AssetEvent::Unused { .. } => "unused",
                AssetEvent::LoadedWithDependencies { .. } => "loaded",
            });
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<A>()
            .init_asset::<B>()
            .init_resource::<Seen>()
            .add_systems(PostUpdate, hear.after(AssetEventSystems));
        app.update();
        app
    }

    fn seen(app: &mut App) -> Vec<&'static str> {
        app.update();
        core::mem::take(&mut app.world_mut().resource_mut::<Seen>().0)
    }

    /// Every way to change an asset is heard of in the same frame, also when nothing marks
    /// the resource as changed, and a dropped handle frees its asset in the next.
    #[test]
    fn events_come_in_the_frame_they_are_made() {
        let mut app = app();
        let mut other = self::app();
        for round in 0..3 {
            assert!(seen(&mut app).is_empty());
            let assets = app.world_mut().resource_mut::<Assets<A>>().into_inner();
            let [one, two] = [1, 2].map(|i| assets.add(A(i)));
            assert_eq!(seen(&mut app), ["added", "added"]);

            let mut assets = app.world_mut().resource_mut::<Assets<A>>();
            assets.bypass_change_detection().get_mut(&one).unwrap().0 += 1;
            assert_eq!(seen(&mut app), ["modified"]);
            // Looked at, but not written.
            app.world_mut().resource_mut::<Assets<A>>().get_mut(&one).unwrap();
            assert!(seen(&mut app).is_empty());
            for (_, asset) in app.world_mut().resource_mut::<Assets<A>>().iter_mut() {
                asset.0 += 1;
            }
            assert_eq!(seen(&mut app), ["modified", "modified"]);

            // Another world has events and drops of its own.
            let theirs = other.world_mut().resource_mut::<Assets<A>>().add(A(9));
            assert!(seen(&mut app).is_empty());
            assert_eq!(seen(&mut other), ["added"]);
            drop(theirs);
            assert!(seen(&mut app).is_empty());
            assert_eq!(seen(&mut other), ["unused", "removed"]);

            drop(one);
            assert_eq!(seen(&mut app), ["unused", "removed"]);
            app.world_mut().resource_mut::<Assets<A>>().remove(&two);
            assert_eq!(seen(&mut app), ["removed"]);
            drop(two);
            assert_eq!(seen(&mut app), ["unused"], "round {round}");
            assert_eq!(app.world().resource::<Assets<A>>().len(), 0);
        }
    }

    /// An `Assets` that something puts in the place of the first one is heard as well.
    #[test]
    fn a_new_collection_has_a_queue_of_its_own() {
        let mut app = app();
        let mut assets = Assets::<A>::default();
        let handle: Handle<A> = assets.add(A(1));
        app.insert_resource(assets);
        assert_eq!(seen(&mut app), ["added"]);
        drop(handle);
        assert_eq!(seen(&mut app), ["unused", "removed"]);
    }

    /// Events are not lost while a condition of the game keeps the systems from running.
    #[test]
    fn events_wait_for_systems_that_are_held() {
        #[derive(Resource)]
        struct Hold(bool);
        let mut app = app();
        let free = |hold: Res<Hold>| !hold.0;
        app.insert_resource(Hold(true))
            .configure_sets(PostUpdate, AssetEventSystems.run_if(free))
            .configure_sets(PreUpdate, crate::AssetTrackingSystems.run_if(free));
        let handle = app.world_mut().resource_mut::<Assets<A>>().add(A(1));
        for _ in 0..3 {
            assert!(seen(&mut app).is_empty());
        }
        app.world_mut().resource_mut::<Hold>().0 = false;
        assert_eq!(seen(&mut app), ["added"]);
        app.world_mut().resource_mut::<Hold>().0 = true;
        drop(handle);
        for _ in 0..3 {
            assert!(seen(&mut app).is_empty());
        }
        app.world_mut().resource_mut::<Hold>().0 = false;
        assert_eq!(seen(&mut app), ["unused", "removed"]);
    }

    /// The systems run only when there is something for them.
    #[test]
    fn nothing_runs_for_nothing() {
        #[derive(Resource, Default)]
        struct Runs(u32);
        let mut app = app();
        app.init_resource::<Runs>()
            .add_systems(Update, (|mut runs: ResMut<Runs>| runs.0 += 1).run_if(events_queued(TypeId::of::<B>())));
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(app.world().resource::<Runs>().0, 0);
        let handle = app.world_mut().resource_mut::<Assets<B>>().add(B);
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Runs>().0, 1);
        drop(handle);
    }

    /// A collection may go with news that nobody took.
    #[test]
    fn news_that_nobody_takes_are_not_waited_for() {
        // Other tests count at the same time, but never for long.
        let before = DROPPED.load(Relaxed) as isize;
        for _ in 0..10_000 {
            let mut assets = Assets::<A>::default();
            drop(assets.add(A(1)));
        }
        assert!((DROPPED.load(Relaxed) as isize - before).abs() < 1000);
    }
}

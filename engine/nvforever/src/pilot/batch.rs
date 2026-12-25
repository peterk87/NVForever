use super::{Chain, Pilot};
use crate::sky::{self, SkyState};
use bevy::prelude::*;
use nvf_play::{
    loading::{Loading, StartCover, TravelRequest},
    save::{PendingLoad, SaveConfig, SaveWrites},
    PlayData, Travel,
};
use serde::Deserialize;
use bevy::platform::collections::HashSet;
use std::{
    collections::VecDeque,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub start_save: PathBuf,
    chains: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    chain: PathBuf,
    expect: Option<PathBuf>,
    out: PathBuf,
    minutes: f64,
}

impl Manifest {
    pub fn read(path: &Path, known: Option<&Path>) -> Result<Self, String> {
        let file = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let directory = file.parent().ok_or("manifest has no parent directory")?;
        let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut manifest: Self =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if manifest.chains.is_empty() || manifest.start_save.as_os_str().is_empty() {
            return Err("a batch needs a start save and at least one chain".into());
        }
        let start = directory.join(&manifest.start_save);
        manifest.start_save = start
            .canonicalize()
            .map_err(|e| format!("{}: {e}", start.display()))?;
        if !manifest.start_save.is_file() {
            return Err("the batch start save is not a file".into());
        }
        let mut names = HashSet::new();

        for entry in &mut manifest.chains {
            if entry.name.trim().is_empty() || !names.insert(entry.name.clone()) {
                return Err(format!("empty or repeated chain name {:?}", entry.name));
            }
            if !entry.minutes.is_finite()
                || entry.minutes <= 0.0
                || !(entry.minutes * 60.0).is_finite()
            {
                return Err(format!(
                    "{}: minutes must be finite and positive",
                    entry.name
                ));
            }
            if entry.chain.as_os_str().is_empty()
                || entry
                    .expect
                    .as_ref()
                    .is_some_and(|p| p.as_os_str().is_empty())
            {
                return Err(format!("{}: empty chain or trace path", entry.name));
            }
            entry.chain = directory.join(&entry.chain);
            entry.expect = entry.expect.take().map(|p| directory.join(p));
            let out = directory.join(&entry.out);
            let name = out
                .file_name()
                .ok_or_else(|| format!("{}: needs a report filename", entry.name))?;
            let parent = out
                .parent()
                .ok_or("report has no parent directory")?
                .canonicalize()
                .map_err(|e| format!("{}: {e}", out.display()))?;
            entry.out = parent.join(name);
        }

        // Admit every input before checking any report, including later chains'
        // inputs and the CLI path resolved from the process's working directory.
        let mut files = BatchFiles::default();
        files.insert(&file);
        files.insert(&manifest.start_save);
        for input in manifest
            .chains
            .iter()
            .flat_map(|entry| std::iter::once(entry.chain.as_path()).chain(entry.expect.as_deref()))
            .chain(known)
        {
            files.insert(input);
        }
        for entry in &manifest.chains {
            if !files.insert(&entry.out) {
                return Err(format!(
                    "{}: report would overwrite another batch file",
                    entry.name
                ));
            }
        }
        Ok(manifest)
    }
}

#[derive(Default)]
struct BatchFiles {
    paths: HashSet<String>,
    identities: HashSet<same_file::Handle>,
}

impl BatchFiles {
    fn insert(&mut self, path: &Path) -> bool {
        let resolved = path.canonicalize().unwrap_or_else(|_| {
            // A report or optional input can be absent. Normalize its parent
            // where possible so a relative path still compares to its absolute form.
            match (path.file_name(), path.parent()) {
                (Some(name), Some(parent)) => {
                    let parent = if parent.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        parent
                    };
                    parent
                        .canonicalize()
                        .map_or_else(|_| path.to_path_buf(), |p| p.join(name))
                }
                _ => path.to_path_buf(),
            }
        });
        let key = resolved.to_string_lossy();
        let new_path = self.paths.insert(if cfg!(windows) {
            key.to_lowercase()
        } else {
            key.into_owned()
        });
        // An existing file can also be named by a hard link at a different path.
        let new_file = if resolved.is_file() {
            same_file::Handle::from_path(&resolved)
                .ok()
                .is_none_or(|handle| self.identities.insert(handle))
        } else {
            true
        };
        new_path && new_file
    }
}

#[derive(Resource)]
pub(crate) struct StartSky {
    initial: SkyState,
    // The saved sky already belongs to this world. Retain it when the covered
    // reload switches the rendered world, even when the saved weather is unheld.
    destination: Option<u32>,
}

impl StartSky {
    pub(crate) fn new(initial: SkyState) -> Self {
        Self {
            initial,
            destination: None,
        }
    }

    pub(crate) fn awaiting_destination(&self) -> bool {
        self.destination.is_some()
    }

    pub(crate) fn take_destination(&mut self, world: u32) -> bool {
        self.destination.take() == Some(world)
    }
}

/// Publish a complete report from a temporary file on the same volume.
pub(super) fn publish(out: &Path, body: &[u8]) -> io::Result<()> {
    let mut name = out
        .file_name()
        .ok_or_else(|| io::Error::other("report has no filename"))?
        .to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = out.with_file_name(name);
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let result = file.write_all(body).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, out));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[derive(Resource)]
struct Batch {
    queue: VecDeque<Entry>,
    save: PendingLoad,
    start: PlayData,
    resident_clock: crate::residents::Clock,
    residents: Vec<String>,
    walk_speed: f32,
    keep_apart: bool,
    known: Vec<super::Json>,
    god: bool,
    save_load: bool,
    saves: Option<PathBuf>,
    slot: usize,
}

impl Batch {
    fn next(&mut self, now: f64) -> Result<Option<Pilot>, String> {
        let Some(entry) = self.queue.pop_front() else {
            return Ok(None);
        };
        fresh_pilot(entry, now, &self.known, self.god, self.save_load).map(Some)
    }
}

fn fresh_pilot(
    entry: Entry,
    now: f64,
    known: &[super::Json],
    god: bool,
    save_load: bool,
) -> Result<Pilot, String> {
    let chain = Chain::load(&entry.chain, entry.expect.as_deref())
        .map_err(|e| format!("{}: {e}", entry.chain.display()))?;
    if chain.name != entry.name {
        return Err(format!(
            "{}: manifest names chain {:?}, file names it {:?}",
            entry.chain.display(),
            entry.name,
            chain.name
        ));
    }
    info!(
        "pilot batch: start {} ({} steps)",
        entry.name,
        chain.actions.len()
    );
    let mut pilot = Pilot::new(vec![chain], Some(entry.out), true);
    pilot.batch = true;
    pilot.set_given = true;
    pilot.god = god;
    pilot.save_load = save_load;
    pilot.known = known.to_vec();
    pilot.deadline = Some(now + entry.minutes * 60.0);
    Ok(pilot)
}

pub fn install(
    app: &mut App,
    manifest: Manifest,
    save: PendingLoad,
    start: PlayData,
    args: &crate::Args,
    residents: Vec<String>,
    resident_clock: crate::residents::Clock,
) -> Result<(), String> {
    let mut batch = Batch {
        queue: manifest.chains.into(),
        save,
        start,
        resident_clock,
        residents,
        walk_speed: args.npc_speed,
        keep_apart: !args.actors_pass_through,
        known: super::read_known(args.pilot_known.as_deref()),
        god: !args.pilot_no_god,
        save_load: args.pilot_save_load,
        saves: None,
        slot: 0,
    };
    let pilot = batch.next(0.0)?.ok_or("pilot batch: no chains")?;
    if batch.god {
        nvf_play::combat::set_god_mode(true);
    }
    nvf_play::dialogue::set_piloted(true);
    super::install(app, pilot);
    app.insert_resource(batch)
        .add_systems(Startup, isolate_saves)
        .add_systems(Update, refuse_loads.after(nvf_play::PlaySet::Sync))
        .add_systems(Last, advance.after(super::report_on_exit));
    Ok(())
}

fn isolate_saves(mut batch: ResMut<Batch>, mut config: ResMut<SaveConfig>) {
    // Save slots are gameplay state too. Keep one scratch directory per chain so
    // quicksaves, autosaves and saved-game queries cannot see the previous chain.
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    batch.saves = config
        .dir
        .as_ref()
        .map(|root| root.join(format!("pilot-batch-{}-{unique}", std::process::id())));
    config.dir = batch.saves.as_ref().map(|root| root.join("0"));
}

fn refuse_loads(
    mut refused: MessageReader<nvf_play::save::LoadRefused>,
    mut requested: MessageReader<nvf_play::save::LoadRequest>,
    mut exit: MessageWriter<AppExit>,
) {
    if refused.read().next().is_some() || requested.read().next().is_some() {
        error!("pilot batch: unexpected load or a refused start save");
        exit.write(AppExit::error());
    }
}

fn advance(world: &mut World) {
    if !world.resource::<Pilot>().done
        || !world.resource::<Messages<AppExit>>().is_empty()
        || world.resource::<SaveWrites>().busy()
        || world.resource::<Loading>().active()
    {
        return;
    }
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let result = world.resource_scope(|world, mut batch: Mut<Batch>| {
        let Some(next) = batch.next(now)? else {
            return Ok(false);
        };
        let start = batch.start;
        if let Some(mut current) = world.remove_resource::<crate::residents::Residents>() {
            current.clear_pilot_draws(world);
            let refs = world.resource::<nvf_play::sim::SimState>().refs;
            let mut fresh = crate::residents::Residents::build_with_refs(
                world.resource::<crate::world::WorldData>(),
                &batch.residents,
                batch.resident_clock,
                batch.walk_speed,
                true,
                || refs,
            )?;
            fresh.set_keep_apart(batch.keep_apart);
            world.insert_resource(fresh);
        }
        nvf_play::save::reload_for_pilot(world, batch.save.clone(), start)?;
        world.resource_scope(|world, sky: Mut<SkyState>| {
            let saved = batch.save.body.engine.extra.get(sky::SAVE_HOOK.key);
            let rendered = world.resource::<crate::world::WorldData>().world;
            let mut start_sky = world.resource_mut::<StartSky>();
            start_sky.destination = (rendered != start.world).then_some(start.world);
            sky.into_inner()
                .restore_pilot_start(&start_sky.initial, saved);
        });
        if world.contains_resource::<nvf_play::pause::WorldAidClock>() {
            world.insert_resource(nvf_play::pause::WorldAidClock::from_env());
        }
        reset::<crate::npc_combat::Fighters>(world);
        reset::<crate::door_fade::DoorFades>(world);
        reset::<crate::attack_anims::AttackTravel>(world);
        reset::<crate::idles::IdleHolds>(world);
        reset::<crate::idles::PlayerIdles>(world);
        let fading = world
            .query_filtered::<Entity, With<crate::door_fade::DoorFade>>()
            .iter(world)
            .collect::<Vec<_>>();
        for entity in fading {
            world.despawn(entity);
        }
        batch.slot += 1;
        world.resource_mut::<SaveConfig>().dir = batch
            .saves
            .as_ref()
            .map(|root| root.join(batch.slot.to_string()));
        nvf_play::combat::set_god_mode(batch.god);
        world.insert_resource(next);
        world.resource_mut::<Loading>().arriving = false;
        world.insert_resource(StartCover);
        world.write_message(TravelRequest(Travel {
            world: Some(start.world),
            interior: start.interior,
            feet: [
                start.eye[0],
                start.eye[1],
                start.eye[2] - nvf_play::player::EYE_HEIGHT,
            ],
            heading_deg: start.heading_deg,
            pitch_deg: Some(start.pitch_deg),
        }));
        Ok::<_, String>(true)
    });
    match result {
        Ok(true) => {}
        Ok(false) => {
            world.write_message(AppExit::Success);
        }
        Err(why) => {
            error!("pilot batch: {why}");
            world.write_message(AppExit::error());
        }
    }
}

fn reset<T: Resource<Mutability = bevy::ecs::component::Mutable> + Default>(world: &mut World) {
    if let Some(mut value) = world.get_resource_mut::<T>() {
        *value = T::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "nvf-pilot-batch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::write(path.join("start.nvfsave"), b"immutable").unwrap();
            Self(path)
        }

        fn read_manifest(&self, chains: Vec<super::super::Json>) -> Result<Manifest, String> {
            let path = self.0.join("batch.json");
            fs::write(
                &path,
                json!({"start_save": "start.nvfsave", "chains": chains}).to_string(),
            )
            .unwrap();
            Manifest::read(&path, None)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn entry(name: &str, out: &str, minutes: f64) -> super::super::Json {
        json!({"name": name, "chain": format!("{name}.actions.json"), "expect": "trace.json", "out": out, "minutes": minutes})
    }

    #[test]
    fn manifest_resolves_paths_and_rejects_ambiguous_or_unsafe_entries() {
        let fixture = Fixture::new();
        let valid = fixture
            .read_manifest(vec![entry("first", "first.report.json", 4.0)])
            .unwrap();
        let root = fixture.0.canonicalize().unwrap();
        assert_eq!(valid.start_save, root.join("start.nvfsave"));
        assert_eq!(valid.chains[0].chain, root.join("first.actions.json"));
        assert_eq!(valid.chains[0].expect, Some(root.join("trace.json")));
        assert_eq!(valid.chains[0].out, root.join("first.report.json"));
        assert!(fixture.read_manifest(vec![]).is_err());
        assert!(fixture
            .read_manifest(vec![entry("first", "first.report.json", 0.0)])
            .is_err());
        assert!(fixture
            .read_manifest(vec![entry("first", "start.nvfsave", 4.0)])
            .is_err());
        assert!(fixture
            .read_manifest(vec![
                entry("first", "same", 4.0),
                entry("second", "same", 4.0)
            ])
            .is_err());
        assert!(fixture
            .read_manifest(vec![entry("first", "one", 4.0), entry("first", "two", 4.0)])
            .is_err());
    }

    #[test]
    fn reports_cannot_replace_the_manifest_or_any_chain_input() {
        let fixture = Fixture::new();
        for out in [
            "batch.json",
            "first.actions.json",
            "second.actions.json",
            "trace.json",
            "other.trace.json",
        ] {
            let mut second = entry("second", "second.report.json", 4.0);
            second["expect"] = json!("other.trace.json");
            let error = fixture
                .read_manifest(vec![entry("first", out, 4.0), second])
                .err()
                .expect(out);
            assert!(
                error.contains("report would overwrite another batch file"),
                "{out}: {error}"
            );
        }
    }

    #[test]
    fn reports_cannot_replace_known_differences_through_a_hard_link() {
        let fixture = Fixture::new();
        let known = fixture.0.join("known.json");
        fs::write(&known, "[]").unwrap();
        fs::hard_link(&known, fixture.0.join("alias.json")).unwrap();
        for out in ["known.json", "alias.json"] {
            assert!(fixture
                .read_manifest(vec![entry("first", out, 4.0)])
                .is_ok());
            let error = Manifest::read(&fixture.0.join("batch.json"), Some(&known))
                .err()
                .expect(out);
            assert!(
                error.contains("report would overwrite another batch file"),
                "{out}: {error}"
            );
        }
        assert_eq!(fs::read_to_string(&known).unwrap(), "[]");
    }

    #[test]
    fn a_fresh_chain_resets_pilot_state_and_uses_its_own_trace_and_deadline() {
        let fixture = Fixture::new();
        let manifest = fixture
            .read_manifest(vec![
                entry("first", "one", 4.0),
                entry("second", "two", 3.0),
            ])
            .unwrap();
        for record in &manifest.chains {
            fs::write(&record.chain, json!({"format": "fnv.script.actions/1", "actions": [{"op": "note", "text": "fixture"}]}).to_string()).unwrap();
        }
        let mut entries = manifest.chains.into_iter();
        let first = entries.next().unwrap();
        fs::write(
            first.expect.as_ref().unwrap(),
            r#"{"observations":[{"step":1,"value":7}]}"#,
        )
        .unwrap();
        let mut old = fresh_pilot(first, 0.0, &[], true, false).unwrap();
        old.i = 12;
        old.now = 99.0;
        old.given_applied = true;
        old.engine_menu_since = Some(93.0);
        old.findings.push(json!({"kind": "pilot_held"}));
        old.done = true;
        let second = entries.next().unwrap();
        fs::write(
            second.expect.as_ref().unwrap(),
            r#"{"observations":[{"step":0,"value":5}]}"#,
        )
        .unwrap();
        let new = fresh_pilot(second, 100.0, &[], true, false).unwrap();
        assert_eq!(
            (new.chain.as_str(), new.i, new.now, new.deadline),
            ("second", 0, 0.0, Some(280.0))
        );
        assert!(new.batch && new.campaign && new.set_given && new.god);
        assert!(!new.done && !new.given_applied && new.engine_menu_since.is_none());
        assert!(new.steps.is_empty() && new.findings.is_empty() && new.divergences.is_empty());
        assert_eq!(new.expect.get(&0).unwrap()["value"], 5);
        assert_eq!(old.expect.get(&1).unwrap()["value"], 7);
        assert!(new.out.unwrap().ends_with("two"));
    }

    #[test]
    fn a_report_is_replaced_and_the_temporary_file_is_removed() {
        let fixture = Fixture::new();
        let path = fixture.0.join("report.json");
        publish(&path, b"before").unwrap();
        publish(&path, b"complete").unwrap();
        assert_eq!(fs::read(path).unwrap(), b"complete");
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 2);
    }

    #[test]
    fn batch_cli_composes_with_pilot_options_and_owns_the_start_save() {
        let base = ["nvforever", "--play", "--pilot-batch", "manifest.json"];
        let args = crate::Args::try_parse_from(base.into_iter().chain([
            "--no-voice",
            "--pilot-fast-voice",
            "--pilot-low-render",
            "--pilot-speed=4",
            "--pilot-save-load",
        ]))
        .unwrap();
        assert!(args.pilot_fast_voice && args.pilot_low_render && args.pilot_save_load);
        assert_eq!(args.pilot_speed, Some(4.0));
        for conflict in [
            "--pilot=chain.json",
            "--load=other",
            "--new-game",
            "--pilot-expect=other",
            "--pilot-campaign",
            "--pilot-given",
            "--pilot-minutes=5",
            "--pilot-from=1",
            "--pilot-out=other",
            "--run-seconds=1",
        ] {
            assert!(
                crate::Args::try_parse_from(base.into_iter().chain([conflict])).is_err(),
                "{conflict}"
            );
        }
    }
}

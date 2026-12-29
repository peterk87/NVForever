//! The animations of the player's weapons read before they are played.
//!
//! A clip choice of the player's rigs is read by the frame that first plays it
//! ([`Rig::clip`](super::Rig)): the first draw, shot, reload, jam or step with each kind of
//! weapon read its KF files on the main thread.
//! The files are small and weapons of a kind share them (all of the base game's weapon clips
//! are about 6 MB for the first-person rig and 19 MB for the third-person one), so those of
//! every weapon carried are read: the one in hand first, then the hotkeys', then the rest.
//!
//! One weapon is looked up and one file is on a worker thread at a time, [`GAP`] apart, so
//! the reads never crowd out world streaming. A clip played before its turn is read where it
//! is played, as before. Off with `NVF_ASYNC_ARM=0`.
//!
//! Looking a weapon up makes some hundred file names and asks the archives and the folders on
//! disk for each: that is a worker's too.
//! `NVF_CLIP_LOOKUP=0` looks the weapons up on the main thread, for comparison.

use bevy::tasks::{futures::check_ready, IoTaskPool, Task, TaskPool};
use super::*;
use fnv_combat::data::WeaponStats;
use std::collections::{HashSet, VecDeque};

/// The time between two looks at the queue [design: some 40 files a second; a kind of weapon
/// plays 50 to 80 files of about 1 MB together, so the one in hand is in within 2 s and a full
/// wheel in some 15 s].
pub(super) const GAP: std::time::Duration = std::time::Duration::from_millis(25);

/// `NVF_CLIP_LOOKUP` (on unless `=0`): the module notes.
fn looks_up_aside() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("NVF_CLIP_LOOKUP").is_ok_and(|v| v.trim() == "0"))
}

/// Where the files of a weapon looked up go: before all else, after the hotkeys' weapons
/// looked up before it, or after everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Held,
    Hotkey,
    Carried,
}

#[derive(Default)]
pub(super) struct ClipsAhead {
    /// The rigs' folders the reads are for: a body with others starts over.
    folders: Vec<String>,
    /// Weapons looked up (`None`: the fists), the one being looked up among them.
    seen: HashSet<Option<FormId>>,
    /// The weapon a worker thread is looking up.
    looking: Option<(Place, Task<Vec<String>>)>,
    /// Files of the weapon in hand and the hotkeys' weapons, and those of the rest.
    urgent: VecDeque<String>,
    pending: VecDeque<String>,
    in_flight: Option<String>,
    read: usize,
    reported: bool,
}

impl ClipsAhead {
    /// The files `found` for a weapon take their place among those to read.
    fn queue(&mut self, place: Place, found: Vec<String>) {
        match place {
            // Before all else, its draw first.
            Place::Held => found.into_iter().rev().for_each(|p| self.urgent.push_front(p)),
            Place::Hotkey => self.urgent.extend(found),
            Place::Carried => self.pending.extend(found),
        }
    }

}

/// What the files of one weapon follow from, for a worker thread to look them up.
struct Lookup {
    prefix: &'static str,
    grip: Option<u8>,
    stats: Option<WeaponStats>,
    female: bool,
    folders: Vec<String>,
}

impl Lookup {
    /// The files that play with the weapon, those of each folder in turn.
    fn files(&self, exists: impl Fn(&str) -> bool) -> Vec<String> {
        let choices = choices(self.prefix, self.grip, self.stats.as_ref(), self.female);
        self.folders.iter().flat_map(|folder| files(&choices, folder, &exists)).collect()
    }
}

/// The clip choices of a weapon of kind `prefix`: file names in a rig's folder, the first one
/// that exists of each list plays ([`ClipKey::candidates`]). The flag: its up and down forms
/// play too ([`Rig::variant`](super::Rig)).
fn choices(prefix: &'static str, grip: Option<u8>, ws: Option<&WeaponStats>, female: bool) -> Vec<(Vec<String>, bool)> {
    let stem = attack_stem(ws.and_then(|w| w.attack_anim.as_deref()));
    let reloads: Vec<&str> = ws.into_iter().flat_map(|w| [w.reload_anim.as_deref(), w.reload_anim_mod.as_deref()]).flatten().collect();
    let mut out = Vec::new();
    for s in [Stance::Stand, Stance::Sneak] {
        out.extend([equip_clips(s, prefix, true), equip_clips(s, prefix, false), holster_clips(s, prefix)].map(|c| (c, false)));
        for sights in [false, true] {
            out.extend([Aim::Level, Aim::Up, Aim::Down].map(|a| (aim_clips(s, prefix, a, sights), false)));
            out.push((attack_clips(s, prefix, &stem, sights), true));
        }
        if blocks(prefix) {
            out.push((block_clips(s, prefix), false));
            for group in ["attackright", "attackleft"] {
                out.extend(["_a", "_b"].map(|form| (attack_clips(s, prefix, &format!("{group}{form}"), false), true)));
            }
            let powers = fnv_combat::melee::PowerDir::ALL.into_iter().map(|d| d.stem().to_string());
            let own = ws.and_then(|w| w.power_attack_override.as_deref()).map(str::to_ascii_lowercase);
            out.extend(powers.chain(own).map(|p| (attack_clips(s, prefix, &p, false), true)));
        }
        for r in &reloads {
            out.push((reload_open_clips(s, prefix, r), false));
            out.push((reload_clips(s, prefix, r), false));
            if let Some(jam) = nvf_play::combat::jam_anim(r) {
                out.push((reload_clips(s, prefix, &jam), false));
            }
        }
        for dir in [Dir::Forward, Dir::Backward, Dir::Left, Dir::Right] {
            out.extend([false, true].map(|fast| (move_clips(s, female, fast, dir, Some(prefix)), false)));
        }
        out.extend([false, true].map(|left| (turn_clips(s, Some(prefix), left), false)));
    }
    if let Some(n) = grip_clip(grip, prefix) {
        out.push((vec![format!("{prefix}handgrip{n}.kf")], false));
    }
    out
}

/// The files of `choices` that play in `folder`, each once.
fn files(choices: &[(Vec<String>, bool)], folder: &str, exists: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |p: String| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for (names, forms) in choices {
        let Some(path) = names.iter().map(|n| format!("{folder}{n}")).find(|p| exists(p)) else { continue };
        if *forms {
            [Aim::Up, Aim::Down].into_iter().map(|a| aim_variant(&path, a)).filter(|p| exists(p)).for_each(&mut add);
        }
        add(path);
    }
    out
}

/// Every [`GAP`]: the next weapon's clips looked up, or the next file asked of a worker
/// thread once the one before is in. The clips stay in [`ActorParts`], where the rigs take
/// them from.
#[allow(clippy::too_many_arguments)]
pub(super) fn read_ahead(
    world: Option<Res<ActorWorld>>,
    sim: Option<Res<SimState>>,
    hotkeys: Option<Res<nvf_play::hotkeys::Hotkeys>>,
    combat: Option<Res<nvf_play::combat::Combat>>,
    state: Res<PlayerBody>,
    data: Option<Res<nvf_assets::GameData>>,
    parts: Option<ResMut<ActorParts>>,
    mut ahead: Local<ClipsAhead>,
) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("NVF_ASYNC_ARM").map_or(true, |v| v.trim() != "0")) {
        return;
    }
    let (Some(world), Some(sim), Some(combat), Some(data), Some(mut parts), Some(body)) = (world, sim, combat, data, parts, state.body.as_ref()) else { return };
    let ahead = &mut *ahead;
    if let Some(path) = &ahead.in_flight {
        if !parts.prefetched_clip_ready(path) {
            return;
        }
        ahead.in_flight = None;
        ahead.read += 1;
    }
    let rigs = || std::iter::once(&body.third).chain(&body.first);
    if !rigs().map(|r| &r.folder).eq(&ahead.folders) {
        *ahead = ClipsAhead { folders: rigs().map(|r| r.folder.clone()).collect(), ..default() };
    }
    if let Some((place, task)) = ahead.looking.as_mut() {
        let place = *place;
        let Some(found) = check_ready(task) else { return };
        ahead.looking = None;
        ahead.queue(place, found);
    }
    let Some(inventory) = sim.world.peek(FormId::PLAYER_REF).and_then(|s| s.inventory.as_ref()) else { return };
    let weapons = &world.actors.weapons;
    let slots = || hotkeys.iter().flat_map(|h| h.0.iter().flatten()).map(|s| FormId(s.item)).filter(|id| weapons.contains_key(id)).map(Some);
    let held = inventory.equipped().into_iter().find(|id| weapons.contains_key(id));
    let first = std::iter::once(held).chain(slots()).find(|w| !ahead.seen.contains(w));
    let next = first.or_else(|| {
        let carried = || inventory.iter().map(|(id, _)| id).filter(|id| weapons.contains_key(id)).map(Some);
        (ahead.urgent.is_empty() && ahead.pending.is_empty()).then(|| carried().find(|w| !ahead.seen.contains(w))).flatten()
    });
    if let Some(weapon) = next {
        ahead.seen.insert(weapon);
        let w = weapon.and_then(|w| weapons.get(&w));
        let prefix = w.and_then(|w| w.anim_type.as_deref()).and_then(AnimType::from_name).map_or(UNARMED, AnimType::prefix);
        let stats = weapon.and_then(|w| combat.forms.weapons.get(&w)).cloned();
        let look = Lookup { prefix, grip: w.and_then(|w| w.grip), stats, female: body.female, folders: ahead.folders.clone() };
        let place = if first.is_none() {
            Place::Carried
        } else if weapon == held {
            Place::Held
        } else {
            Place::Hotkey
        };
        let vfs = data.vfs.clone();
        if looks_up_aside() {
            let pool: &TaskPool = match IoTaskPool::try_get() {
                Some(io) => io,
                None => nvf_assets::read_pool::read_pool(),
            };
            ahead.looking = Some((place, pool.spawn(async move { look.files(|p| vfs.exists(p)) })));
        } else {
            ahead.queue(place, look.files(|p| vfs.exists(p)));
        }
        return;
    }
    while let Some(path) = ahead.urgent.pop_front().or_else(|| ahead.pending.pop_front()) {
        // In already: one another weapon shares, or one that was played.
        if parts.prefetched_clip_ready(&path) {
            continue;
        }
        parts.prefetch_clip(&data, &path);
        ahead.in_flight = Some(path);
        return;
    }
    if !ahead.reported {
        ahead.reported = true;
        info!("player weapon clips: {} files read ahead for {} weapons", ahead.read, ahead.seen.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weapons_clips_are_those_its_choices_play() {
        let ws = WeaponStats { attack_anim: Some("AttackLeft".into()), reload_anim: Some("ReloadA".into()), ..Default::default() };
        let there = ["f\\2hrequip.kf", "f\\2hrattackleft.kf", "f\\2hrattackleftup.kf", "f\\2hrreloada.kf", "f\\2hrjama.kf", "f\\2hrreloadb.kf", "f\\1hpequip.kf"];
        let got = files(&choices("2hr", None, Some(&ws), false), "f\\", |p| there.contains(&p));
        for p in &there[..5] {
            assert_eq!(got.iter().filter(|g| g == p).count(), 1, "{p} once in {got:?}");
        }
        assert_eq!(got.len(), 5, "no other weapon's: {got:?}");
    }

    /// The worker retains the priority the weapon had at lookup.
    #[test]
    fn a_weapon_looked_up_aside_takes_its_place() {
        let there = ["1\\2hrequip.kf", "1\\2hraim.kf", "3\\2hrequip.kf"];
        let look = Lookup { prefix: "2hr", grip: None, stats: None, female: false, folders: vec!["3\\".into(), "1\\".into()] };
        let task = nvf_assets::read_pool::read_pool().spawn(async move { look.files(|p| there.contains(&p)) });
        let found = bevy::tasks::block_on(task);
        let choices = choices("2hr", None, None, false);
        let each: Vec<String> = ["3\\", "1\\"].iter().flat_map(|f| files(&choices, f, |p| there.contains(&p))).collect();
        assert_eq!(found, each);
        assert_eq!(found[0], "3\\2hrequip.kf");

        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut a = ClipsAhead::default();
        a.queue(Place::Hotkey, names(&["b1", "b2"]));
        a.queue(Place::Carried, names(&["d"]));
        a.queue(Place::Hotkey, names(&["c"]));
        a.queue(Place::Held, names(&["a1", "a2"]));
        assert_eq!(Vec::from(a.urgent.clone()), names(&["a1", "a2", "b1", "b2", "c"]));
        assert_eq!(Vec::from(a.pending.clone()), names(&["d"]));

    }
}

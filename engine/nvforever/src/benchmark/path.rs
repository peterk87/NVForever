//! Camera keys are in game space, so a path can be used without the runner.

use serde::{Deserialize, Serialize};
use bevy::platform::collections::HashSet;
use std::path::Path;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Suite {
    pub schema_version: u32,
    pub scenes: Vec<Scene>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub id: String,
    pub world: String,
    pub cell: String,
    pub hour: f32,
    pub weather: String,
    pub day: f32,
    pub warmup_secs: f64,
    pub waypoints: Vec<Waypoint>,
    /// A battle staged in the scene (#5421): the scene runs in a play-mode process of its own.
    /// Absent in every scene written before the field, which load and save as they were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battle: Option<Battle>,
}

/// Sides of fighters put down during warm-up, each set on the nearest fighter of another
/// side (the stress battle aid's staging, nvf-play `stress.rs`) [design: #5421].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Battle {
    /// Where the player stands, out of the picture (default: [`PLAYER_BEHIND`] units behind
    /// the first key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<Spot>,
    pub sides: Vec<Side>,
}

/// A point on the ground, game units.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
}

/// One side: `count` fighters of `base` (an NPC or creature by Editor ID, or a load-order
/// FormID `0x…`; no leveled list) in a block centred on (`x`, `y`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Side {
    pub base: String,
    pub count: u32,
    pub x: f32,
    pub y: f32,
}

/// Sides a battle has, fighters a side has, and fighters in all [our choice: the profile
/// campaign's largest battle is 50 a side, tools/profile/campaign.toml].
pub const BATTLE_SIDES: std::ops::RangeInclusive<usize> = 2..=4;
pub const SIDE_FIGHTERS: std::ops::RangeInclusive<u32> = 1..=64;
pub const BATTLE_FIGHTERS: u32 = 128;
/// How far behind the first key the player stands when the battle names no spot, game
/// units [our choice: out of the picture, inside the loaded cells].
pub const PLAYER_BEHIND: f32 = 1500.0;
/// Coordinates beyond this are refused, as the keys' are.
const FAR: f32 = 10_000_000.0;

/// A camera key. The key and the pose between keys are `nvf-play`'s, one copy for the
/// benchmark's routes and for paths made in the game (`nvf_play::camera_path`).
pub use nvf_play::camera_path::Waypoint;

/// What `--benchmark` selected: the scenes, whether they are the stock suite's (the
/// stock rules: `FalloutNV.esm` alone), and, for scenes of the engine home's scene folder,
/// the files they came from (names only) [design: #5088].
#[derive(Debug)]
pub struct Selection {
    pub scenes: Vec<Scene>,
    pub builtin: bool,
    /// The scene folder's files the scenes came from, by name; empty for every other
    /// selection.
    pub files: Vec<String>,
}

impl Selection {
    /// Scenes of the scene folder: a scene the load order cannot run is skipped, not a
    /// failed run.
    pub fn folder_scenes(&self) -> bool {
        !self.files.is_empty()
    }
}

/// The stock suite's version (`vanilla.toml`), which a report of a stock selection records
/// (`Report::suite_version`): runs of different versions measured other scenes and never
/// compare [design: #5421]. Adding, removing or changing a stock scene takes a new version
/// and a new entry in [`STOCK_SUITES`].
pub const STOCK_SUITE_VERSION: u32 = 2;

/// Each version's scene ids, in order (index 0: version 1). Version 1, the five scenes the
/// suite started with, is what a stock report written before the field ran (report.rs
/// `Report::suite_version`).
pub const STOCK_SUITES: [&[&str]; STOCK_SUITE_VERSION as usize] = [
    &["goodsprings-day", "strip-night", "mojave-stream", "saloon-interior", "hoover-vista"],
    &[
        "goodsprings-day",
        "strip-night",
        "mojave-stream",
        "saloon-interior",
        "hoover-vista",
        "lake-mead-water",
        "tops-casino",
        "battle-goodsprings",
    ],
];

/// The stock suite's version a run of `selection` records: the stock suite and each of its
/// scenes alone (`builtin`, not torture); none for TTW, torture, scene files and the scene
/// folder.
pub fn suite_version(selection: &str, builtin: bool) -> Option<u32> {
    (builtin && !super::torture::selection(selection)).then_some(STOCK_SUITE_VERSION)
}

/// `--benchmark custom`: every valid scene of the engine home's scene folder.
pub const CUSTOM: &str = "custom";
/// Most scenes a run takes.
pub const MAX_SCENES: usize = 32;
/// The largest scene file read [design, #5740 review: checked before the file is read]. 32
/// scenes of 128 waypoints at about 100 bytes a key are under 0.5 MiB, so 1 MiB leaves room
/// for comments and a battle table.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

impl Suite {
    /// The stock suite, a stock, TTW or torture scene by id, or a scene file: no scene
    /// folder (the tests).
    #[cfg(test)]
    pub fn load(selection: &str) -> Result<(Vec<Scene>, bool), String> {
        Self::select(selection, None).map(|s| (s.scenes, s.builtin))
    }

    /// [`Suite::load`], and the scene folder `folder` (`<engine home>/benchmark-scenes`):
    /// `custom` takes its every valid scene, and an id that is no built-in scene's selects
    /// the folder scene of that id alone (folder.rs).
    pub fn select(selection: &str, folder: Option<&Path>) -> Result<Selection, String> {
        if selection == CUSTOM {
            let folder = folder.ok_or("benchmark scene files need an engine home (set NVFOREVER_HOME)")?;
            let scan = super::folder::scan(folder);
            for warning in &scan.warnings {
                eprintln!("{warning}");
            }
            if scan.scenes.is_empty() {
                return Err(format!("no valid scene files in {}", folder.display()));
            }
            return Ok(scan.selection());
        }
        if let Some((scenes, builtin)) = Self::stock(selection)? {
            return Ok(Selection { scenes, builtin, files: Vec::new() });
        }
        let Some(folder) = folder else {
            return Err(format!("unknown benchmark scene {selection:?}"));
        };
        let scan = super::folder::scan(folder);
        match scan.take(selection) {
            Some(found) => Ok(found),
            None => {
                // Why a file there did not give it; nothing when there is no folder.
                if folder.is_dir() {
                    for warning in &scan.warnings {
                        eprintln!("{warning}");
                    }
                }
                Err(format!(
                    "unknown benchmark scene {selection:?} (no built-in scene, nor a valid scene file in {} has it)",
                    folder.display()
                ))
            }
        }
    }

    /// A scene file's suite (`.toml` or `.json`, by its extension), checked: schema 1, 1–32
    /// valid scenes, unique ids.
    pub fn read_file(file: &Path) -> Result<Suite, String> {
        let size = std::fs::metadata(file).map_err(|e| format!("{}: {e}", file.display()))?.len();
        if size > MAX_FILE_BYTES {
            return Err(format!("the file is {size} bytes; a scene file takes at most {MAX_FILE_BYTES}"));
        }
        let source =
            std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let ext = file.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        let suite: Suite = if ext.as_deref() == Some("json") {
            serde_json::from_str(&source).map_err(|e| e.to_string())?
        } else {
            toml::from_str(&source).map_err(|e| e.to_string())?
        };
        suite.check()?;
        Ok(suite)
    }

    fn check(&self) -> Result<(), String> {
        if self.schema_version != 1 || !(1..=MAX_SCENES).contains(&self.scenes.len()) {
            return Err("expected camera-path schema 1 and 1–32 scenes".into());
        }
        let mut ids = HashSet::new();
        for scene in &self.scenes {
            scene.validate()?;
            if !ids.insert(&scene.id) {
                return Err(format!("duplicate benchmark scene {}", scene.id));
            }
        }
        Ok(())
    }

    /// Every selection but the scene folder's; `None`: an id no built-in scene has.
    fn stock(selection: &str) -> Result<Option<(Vec<Scene>, bool)>, String> {
        let file = Path::new(selection);
        let builtin;
        let mut suite: Suite = match file.extension().and_then(|ext| ext.to_str()) {
            Some("json" | "toml") => {
                let suite = Self::read_file(file)?;
                return Ok(Some((suite.scenes, false)));
            }
            _ if super::is_ttw(selection) => {
                builtin = false;
                let mut suite: Suite =
                    toml::from_str(include_str!("ttw.toml")).map_err(|e| e.to_string())?;
                if selection != "ttw" {
                    suite.scenes.retain(|scene| scene.id == selection);
                }
                suite
            }
            _ if super::torture::selection(selection) => {
                builtin = true;
                Suite {
                    schema_version: 1,
                    scenes: super::torture::scenes(selection),
                }
            }
            _ => {
                builtin = true;
                Self::vanilla()?
            }
        };
        if builtin && !matches!(selection, "default" | "all" | "torture") {
            suite.scenes.retain(|scene| scene.id == selection);
            if suite.scenes.is_empty() {
                return Ok(None);
            }
        }
        suite.check()?;
        Ok(Some((suite.scenes, builtin)))
    }

    fn vanilla() -> Result<Suite, String> {
        toml::from_str(include_str!("vanilla.toml")).map_err(|e| e.to_string())
    }

    /// Whether `id` is a built-in scene's (stock, TTW, torture) or a selection's own word
    /// (`default`, `all`, `torture`, `ttw`, `custom`): a scene file's scene of that id is
    /// never taken from the scene folder, so a built-in id always means the built-in.
    pub fn reserved(id: &str) -> bool {
        matches!(id, "default" | "all" | "torture" | "ttw" | CUSTOM)
            || super::is_ttw(id)
            || super::torture::selection(id)
            || Self::vanilla().is_ok_and(|v| v.scenes.iter().any(|s| s.id == id))
    }
}

impl Scene {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=48).contains(&self.id.len())
            || !self.id.as_bytes()[0].is_ascii_lowercase()
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!("invalid benchmark scene id {:?}", self.id));
        }
        if [&self.world, &self.cell, &self.weather]
            .iter()
            .any(|v| v.trim().is_empty())
            || !(0.0..24.0).contains(&self.hour)
            || !self.day.is_finite()
            || self.day < 0.0
            || !(0.0..=120.0).contains(&self.warmup_secs)
        {
            return Err(format!(
                "{}: invalid world, cell, clock, weather or warmup",
                self.id
            ));
        }
        if !(2..=128).contains(&self.waypoints.len())
            || self.waypoints.iter().enumerate().any(|(i, p)| {
                ![p.x, p.y, p.z, p.yaw, p.pitch]
                    .into_iter()
                    .all(f32::is_finite)
                    || [p.x, p.y, p.z].into_iter().any(|v| v.abs() > 10_000_000.0)
                    || !(0.0..360.0).contains(&p.yaw)
                    || !(-89.0..=89.0).contains(&p.pitch)
                    || if i == 0 {
                        p.duration_secs != 0.0
                    } else {
                        !(0.01..=300.0).contains(&p.duration_secs)
                    }
            })
            || !(0.1..=300.0).contains(&self.duration())
        {
            return Err(format!("{}: invalid waypoints or path duration", self.id));
        }
        if let Some(battle) = &self.battle {
            battle
                .validate()
                .map_err(|e| format!("{}: battle {e}", self.id))?;
        }
        Ok(())
    }

    /// Where the player stands in a battle scene: the battle's spot, else [`PLAYER_BEHIND`]
    /// units behind the first key (its heading: 0 north, clockwise).
    pub fn player_spot(&self) -> Option<Spot> {
        let battle = self.battle.as_ref()?;
        Some(battle.player.unwrap_or_else(|| {
            let key = self.waypoints[0];
            let (sin, cos) = key.yaw.to_radians().sin_cos();
            Spot {
                x: key.x - sin * PLAYER_BEHIND,
                y: key.y - cos * PLAYER_BEHIND,
            }
        }))
    }

    pub fn duration(&self) -> f64 {
        self.waypoints.iter().map(|w| w.duration_secs).sum()
    }

    /// The camera's pose `elapsed` seconds into the route: eased at every key.
    pub fn pose(&self, elapsed: f64) -> Waypoint {
        nvf_play::camera_path::pose_eased(&self.waypoints, elapsed)
    }
}

impl Battle {
    /// The schema's checks, no game data: 2–4 sides, 1–64 fighters a side and at most 128
    /// in all, a base named, coordinates finite and within reach. Errors name the side
    /// (1-based) and the field.
    pub fn validate(&self) -> Result<(), String> {
        if !BATTLE_SIDES.contains(&self.sides.len()) {
            return Err(format!(
                "needs {}–{} sides, has {}",
                BATTLE_SIDES.start(),
                BATTLE_SIDES.end(),
                self.sides.len()
            ));
        }
        let near = |v: f32| v.is_finite() && v.abs() <= FAR;
        for (i, side) in self.sides.iter().enumerate() {
            let n = i + 1;
            if side.base.trim().is_empty() || side.base.len() > 128 {
                return Err(format!("side {n}: base must name an NPC or creature (1–128 characters)"));
            }
            if !SIDE_FIGHTERS.contains(&side.count) {
                return Err(format!(
                    "side {n}: count {} ({}–{})",
                    side.count,
                    SIDE_FIGHTERS.start(),
                    SIDE_FIGHTERS.end()
                ));
            }
            if !near(side.x) || !near(side.y) {
                return Err(format!("side {n}: x and y must be finite game units within ±10,000,000"));
            }
        }
        let fighters = self.fighters();
        if fighters > BATTLE_FIGHTERS {
            return Err(format!("has {fighters} fighters (at most {BATTLE_FIGHTERS} in all)"));
        }
        if let Some(p) = self.player {
            if !near(p.x) || !near(p.y) {
                return Err("player: x and y must be finite game units within ±10,000,000".into());
            }
        }
        Ok(())
    }

    pub fn fighters(&self) -> u32 {
        self.sides.iter().map(|s| s.count).sum()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn keys_are_eased_and_heading_uses_the_short_arc() {
        let (mut scenes, _) = Suite::load("goodsprings-day").unwrap();
        let scene = &mut scenes[0];
        scene.waypoints.truncate(2);
        scene.waypoints[0].x = 0.0;
        scene.waypoints[0].yaw = 350.0;
        scene.waypoints[1].x = 64.0;
        scene.waypoints[1].yaw = 10.0;
        scene.waypoints[1].duration_secs = 4.0;
        assert_eq!(scene.pose(1.0).x, 10.0);
        assert_eq!(scene.pose(2.0).yaw, 0.0);
        assert_eq!(scene.pose(8.0), scene.waypoints[1]);
    }

    #[test]
    fn stock_suite_contains_only_unique_valid_routes() {
        let (scenes, builtin) = Suite::load("all").unwrap();
        assert!(builtin);
        assert_eq!(scenes.len(), 8);
        assert_eq!(Suite::load("default").unwrap().0, scenes);
        // #5421: the battle scene is last (a shared run's world routes stay one stretch) and
        // stages a fixed count a side.
        let battle = scenes.last().unwrap();
        assert_eq!(battle.id, "battle-goodsprings");
        let staged = battle.battle.as_ref().unwrap();
        assert_eq!(staged.sides.iter().map(|s| s.count).collect::<Vec<_>>(), [25, 25]);
        assert_eq!(staged.sides[0].base, "VNCRWastelandMaleTrooper");
        assert_eq!(staged.sides[1].base, "VLegionaryWastelandRecruit");
        assert!(staged.player.is_some(), "a spot near the fight: the strict ground check needs it");
        assert_eq!(scenes.iter().filter(|s| s.battle.is_some()).count(), 1);
        for scene in scenes {
            assert_eq!(Suite::load(&scene.id).unwrap().0, [scene]);
        }
        assert!(Suite::load("typo").is_err());
    }

    /// #5421: each stock suite version's scene ids are pinned here, so adding, removing or
    /// renaming a stock scene without a new version fails (a changed route under the same id
    /// is caught by compare, whose paths then differ); the version a selection records.
    #[test]
    fn the_stock_suite_version_pins_its_scene_ids() {
        assert_eq!(
            STOCK_SUITES[0],
            ["goodsprings-day", "strip-night", "mojave-stream", "saloon-interior", "hoover-vista"],
            "version 1 never changes: old reports are read by it"
        );
        assert_eq!(
            STOCK_SUITES[1],
            [
                "goodsprings-day",
                "strip-night",
                "mojave-stream",
                "saloon-interior",
                "hoover-vista",
                "lake-mead-water",
                "tops-casino",
                "battle-goodsprings",
            ]
        );
        assert_eq!(STOCK_SUITE_VERSION, 2);
        let (stock, _) = Suite::load("all").unwrap();
        let ids: Vec<&str> = stock.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            STOCK_SUITES[STOCK_SUITE_VERSION as usize - 1],
            "vanilla.toml changed: add a stock suite version"
        );
        assert_eq!(suite_version("default", true), Some(2));
        assert_eq!(suite_version("all", true), Some(2));
        let (_, builtin) = Suite::load("saloon-interior").unwrap();
        assert_eq!(suite_version("saloon-interior", builtin), Some(2), "a stock scene alone");
        let (_, builtin) = Suite::load("torture").unwrap();
        assert!(builtin);
        assert_eq!(suite_version("torture", builtin), None);
        let (_, builtin) = Suite::load("ttw").unwrap();
        assert_eq!(suite_version("ttw", builtin), None);
        assert_eq!(suite_version("my-route.toml", false), None);
        assert_eq!(suite_version("my-view", false), None, "a scene-folder scene");
    }

    /// A made-up battle scene (not a built-in one): two sides by Editor ID.
    pub(crate) const BATTLE_FIXTURE: &str = r#"
schema_version = 1

[[scenes]]
id = "battle-fixture"
world = "WastelandNV"
cell = "Goodsprings"
hour = 12.0
weather = "NVWastelandClear"
day = 1.0
warmup_secs = 12.0
waypoints = [
  { x = -69900, y = 3000, z = 9150, yaw = 0, pitch = -13, duration_secs = 0 },
  { x = -68375, y = 2600, z = 9250, yaw = 0, pitch = -14, duration_secs = 10 },
]

[scenes.battle]
sides = [
  { base = "SideOneBase", count = 25, x = -69375, y = 4800 },
  { base = "0x00ABCDEF", count = 25, x = -67375, y = 4800 },
]
"#;

    pub(crate) fn battle_fixture() -> Scene {
        let suite: Suite = toml::from_str(BATTLE_FIXTURE).unwrap();
        suite.scenes.into_iter().next().unwrap()
    }

    #[test]
    fn a_battle_parses_validates_and_names_the_field_it_refuses() {
        let scene = battle_fixture();
        scene.validate().unwrap();
        let battle = scene.battle.as_ref().unwrap();
        assert_eq!((battle.sides.len(), battle.fighters(), battle.player), (2, 50, None));
        assert_eq!(battle.sides[1].base, "0x00ABCDEF");
        // The default spot: 1,500 units behind the first key (heading north: south of it).
        assert_eq!(scene.player_spot(), Some(Spot { x: -69900.0, y: 1500.0 }));
        let mut east = scene.clone();
        east.waypoints[0].yaw = 90.0;
        let spot = east.player_spot().unwrap();
        assert!((spot.x - (-71400.0)).abs() < 0.01 && (spot.y - 3000.0).abs() < 0.01, "{spot:?}");
        let refused = |edit: &dyn Fn(&mut Battle)| {
            let mut s = scene.clone();
            edit(s.battle.as_mut().unwrap());
            s.validate().unwrap_err()
        };
        assert_eq!(refused(&|b| b.sides.truncate(1)), "battle-fixture: battle needs 2–4 sides, has 1");
        assert_eq!(
            refused(&|b| {
                let s = b.sides[0].clone();
                b.sides.extend([s.clone(), s.clone(), s]);
            }),
            "battle-fixture: battle needs 2–4 sides, has 5"
        );
        assert_eq!(refused(&|b| b.sides[1].count = 0), "battle-fixture: battle side 2: count 0 (1–64)");
        assert_eq!(refused(&|b| b.sides[0].count = 65), "battle-fixture: battle side 1: count 65 (1–64)");
        assert_eq!(
            refused(&|b| {
                let s = b.sides[0].clone();
                b.sides = vec![s.clone(), s.clone(), s];
                for s in &mut b.sides {
                    s.count = 64;
                }
            }),
            "battle-fixture: battle has 192 fighters (at most 128 in all)"
        );
        assert!(refused(&|b| b.sides[0].base = " ".into()).starts_with("battle-fixture: battle side 1: base"));
        assert!(refused(&|b| b.sides[1].x = f32::NAN).starts_with("battle-fixture: battle side 2: x and y"));
        assert!(refused(&|b| b.sides[1].y = 2.0e7).starts_with("battle-fixture: battle side 2: x and y"));
        assert!(refused(&|b| b.player = Some(Spot { x: f32::INFINITY, y: 0.0 })).starts_with("battle-fixture: battle player:"));
        // Four sides of 32 is the most a battle holds.
        let mut most = scene.clone();
        let b = most.battle.as_mut().unwrap();
        let s = b.sides[0].clone();
        b.sides = vec![s.clone(), s.clone(), s.clone(), s];
        for s in &mut b.sides {
            s.count = 32;
        }
        most.validate().unwrap();
        // Unknown fields are refused, in the battle as in the scene.
        let typo = BATTLE_FIXTURE.replace("count = 25, x = -69375", "cuont = 25, x = -69375");
        assert!(toml::from_str::<Suite>(&typo).is_err());
        // No seed field (#5421 plan, Q4): nothing in the staging takes one.
        let seed = BATTLE_FIXTURE.replace("sides = [", "seed = 4\nsides = [");
        assert_ne!(seed, BATTLE_FIXTURE);
        assert!(toml::from_str::<Suite>(&seed).unwrap_err().to_string().contains("seed"));
    }

    /// A scene without a battle writes no field, so reports and files from before #5421 read
    /// and write as they did; one with a battle round-trips.
    #[test]
    fn scenes_without_a_battle_round_trip_unchanged() {
        let (scenes, _) = Suite::load("goodsprings-day").unwrap();
        let json = serde_json::to_string(&scenes[0]).unwrap();
        assert!(!json.contains("battle"), "{json}");
        let back: Scene = serde_json::from_str(&json).unwrap();
        assert_eq!(back, scenes[0]);
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
        let battle = battle_fixture();
        let json = serde_json::to_string(&battle).unwrap();
        assert!(json.contains("\"battle\":{\"sides\":[{\"base\":\"SideOneBase\",\"count\":25,"), "{json}");
        assert!(!json.contains("player"), "no spot given, none written");
        assert_eq!(serde_json::from_str::<Scene>(&json).unwrap(), battle);
    }
}

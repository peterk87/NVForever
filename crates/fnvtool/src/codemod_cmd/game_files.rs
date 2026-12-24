//! A code mod that is shared must not carry the game's own files (#8191). Files are
//! compared by content with the official archives: the size first, then SHA-256.

use super::{package, relative_names, AnchoredDir, Config, GameInstall, Path, PathBuf};
use anyhow::{bail, ensure, Context, Result};
use fnv_bsa::{Archive, FileRecord};
use fnv_install::{child_ci, EngineHome};
use fnv_util::sha256;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

/// The add-ons' archives. With `DEFAULT_ARCHIVE_LIST` and `Update.bsa` these are the game's
/// own; no other archive is compared, so a modder's installed `.bsa` never refuses a file.
/// [observed: the .bsa names in the Data folder of a full Steam install, 2026-12-15, without
/// Fallout - Invalidation.bsa]
const ADDON_ARCHIVES: [&str; 14] = [
    "DeadMoney - Main.bsa",
    "DeadMoney - Sounds.bsa",
    "HonestHearts - Main.bsa",
    "HonestHearts - Sounds.bsa",
    "OldWorldBlues - Main.bsa",
    "OldWorldBlues - Sounds.bsa",
    "LonesomeRoad - Main.bsa",
    "LonesomeRoad - Sounds.bsa",
    "GunRunnersArsenal - Main.bsa",
    "GunRunnersArsenal - Sounds.bsa",
    "ClassicPack - Main.bsa",
    "MercenaryPack - Main.bsa",
    "TribalPack - Main.bsa",
    "CaravanPack - Main.bsa",
];

/// The game to compare with: its `Data` folder and the official archives in it.
pub(super) struct Game {
    data: PathBuf,
    archives: Vec<PathBuf>,
}

/// The official archives in `install`'s `Data` folder, or `None` when it holds none of them.
/// An official name that is absent is a DLC that is not owned; one that is present but is not
/// a regular file (a folder, or a link that does not resolve) is an error, never left out.
fn game_at(install: &GameInstall) -> Result<Option<Game>> {
    let mut archives = Vec::new();
    for name in fnv_vfs::DEFAULT_ARCHIVE_LIST
        .iter()
        .chain(&["Update.bsa"])
        .chain(&ADDON_ARCHIVES)
    {
        match child_ci(&install.data, name) {
            None => {}
            Some(path) if path.is_file() => archives.push(path),
            Some(path) => bail!("{} is not a readable archive file", path.display()),
        }
    }
    if archives.is_empty() {
        return Ok(None);
    }
    Ok(Some(Game {
        data: install.data.clone(),
        archives,
    }))
}

/// The game from `--data`, else `NVFOREVER_DATA` (`env`), else the path in the home's
/// `NVForever.ini`. An unusable `--data` is an error, and so is an official archive that is not
/// a regular file. A candidate from the environment or the INI that is not a game folder, or
/// holds none of the archives, is passed over.
pub(super) fn find(
    data: Option<&Path>,
    env: Option<&OsStr>,
    home: Option<&EngineHome>,
) -> Result<Option<Game>> {
    if let Some(path) = data {
        let install =
            GameInstall::open(path).with_context(|| format!("--data {}", path.display()))?;
        let game = game_at(&install).with_context(|| format!("--data {}", path.display()))?;
        return game
            .with_context(|| {
                format!(
                    "--data {}: {} holds none of the game's archives",
                    path.display(),
                    install.data.display()
                )
            })
            .map(Some);
    }
    let env = env.filter(|value| !value.is_empty()).map(PathBuf::from);
    let ini = home.and_then(|home| Config::load(home).ok()?.game_dir);
    for path in env.into_iter().chain(ini) {
        let Ok(install) = GameInstall::open(&path) else {
            continue;
        };
        let game = game_at(&install).with_context(|| format!("the game at {}", path.display()))?;
        if game.is_some() {
            return Ok(game);
        }
    }
    Ok(None)
}

/// The entry's size when it is one of `wanted`'s. Only the few bytes that say the size are
/// read: none, the embedded name's length, or the size declared before a compressed stream
/// (docs/spec-notes/bsa.md).
fn wanted_size<T>(
    file: &mut File,
    archive: &Archive,
    record: &FileRecord,
    wanted: &BTreeMap<u64, T>,
) -> io::Result<Option<u64>> {
    let stored = u64::from(record.stored_size());
    let compressed = archive.is_compressed(record);
    let embedded = archive.embeds_names();
    // An embedded name takes 1 to 256 bytes of an uncompressed block.
    if !compressed {
        let least = stored.saturating_sub(if embedded { 256 } else { 0 });
        if wanted.range(least..=stored).next().is_none() {
            return Ok(None);
        }
    }
    let mut name = 0;
    if embedded {
        file.seek(SeekFrom::Start(record.offset.into()))?;
        let mut length = [0];
        file.read_exact(&mut length)?;
        name = 1 + u64::from(length[0]);
    }
    let short = || io::Error::new(io::ErrorKind::InvalidData, "a file's block is too short");
    let body = stored.checked_sub(name).ok_or_else(short)?;
    let size = if compressed {
        if body < 4 {
            return Err(short());
        }
        file.seek(SeekFrom::Start(u64::from(record.offset) + name))?;
        let mut size = [0; 4];
        file.read_exact(&mut size)?;
        u32::from_le_bytes(size).into()
    } else {
        body
    };
    Ok(wanted.contains_key(&size).then_some(size))
}

/// Refuse `files` (name and size; `read` gives a file's bytes) when any of them is a file of
/// the game's archives. Empty files are ignored. What was compared is returned.
pub(super) fn compare(
    game: Option<&Game>,
    files: &[(String, u64)],
    mut read: impl FnMut(usize) -> Result<Vec<u8>>,
) -> Result<Value> {
    let Some(game) = game else {
        return Ok(json!("game files not checked"));
    };
    let mut wanted: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (index, (_, size)) in files.iter().enumerate() {
        if *size != 0 {
            wanted.entry(*size).or_default().push(index);
        }
    }
    let mut digests = HashMap::new();
    let mut found = BTreeSet::new();
    let mut matches = Vec::new();
    for path in &game.archives {
        let archive_name = path.file_name().unwrap_or_default().to_string_lossy();
        let unreadable = || format!("cannot read the game archive {}", path.display());
        let mut archive = Archive::open(path).with_context(unreadable)?;
        archive.check_tables().with_context(unreadable)?;
        let mut file = File::open(path).with_context(unreadable)?;
        let entries: Vec<(String, FileRecord)> = archive
            .entries()
            .map(|entry| (entry.path(), entry.record.clone()))
            .collect();
        for (entry, record) in entries {
            let Some(size) =
                wanted_size(&mut file, &archive, &record, &wanted).with_context(unreadable)?
            else {
                continue;
            };
            let digest = sha256::digest(&archive.extract(&record).with_context(unreadable)?);
            for &index in &wanted[&size] {
                let own = match digests.get(&index) {
                    Some(own) => *own,
                    None => {
                        let own = sha256::digest(&read(index)?);
                        digests.insert(index, own);
                        own
                    }
                };
                // One line for a file and an archive, however many copies the archive has.
                if own == digest && found.insert((index, path)) {
                    matches.push(format!("  {}: {entry} in {archive_name}", files[index].0));
                }
            }
        }
    }
    matches.sort();
    let (these, them) = if matches.len() == 1 {
        ("this file is", "it")
    } else {
        ("these files are", "them")
    };
    ensure!(
        matches.is_empty(),
        "{these} the game's own:\n{}\nreplace {them} with your own, or use a built-in shape",
        matches.join("\n")
    );
    Ok(json!({ "data": game.data, "archives_compared": game.archives.len() }))
}

/// [`compare`] over every file of `folder`, apart from its own `target/` and `.git/`. Deeper
/// ones are walked too: `package` packs `assets/target/`.
pub(super) fn folder_files(folder: &Path, game: Option<&Game>) -> Result<Value> {
    if game.is_none() {
        return compare(None, &[], |_| Ok(Vec::new()));
    }
    let root = AnchoredDir::open(&folder.canonicalize()?)?;
    let mut paths = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(folder) = pending.pop() {
        let top = folder.as_os_str().is_empty();
        let mut visit = |name: std::ffi::OsString, is_dir| {
            if is_dir {
                if !(top && package::skipped(&name)) {
                    pending.push(folder.join(name));
                }
            } else {
                paths.push(folder.join(name));
            }
            Ok(())
        };
        if top {
            root.visit_entries(&mut visit)?;
        } else {
            root.walk(&relative_names(&folder)?, false)
                .and_then(|dir| dir.visit_entries(&mut visit))
                .with_context(|| folder.display().to_string())?;
        }
    }
    paths.sort();
    let mut files = Vec::new();
    for path in &paths {
        let (_, metadata) = root
            .open_relative_file(path)
            .with_context(|| path.display().to_string())?;
        files.push((package::slash_path(path), metadata.len()));
    }
    compare(game, &files, |index| {
        package::read(&root, &paths[index], files[index].1 as usize)
            .with_context(|| paths[index].display().to_string())
    })
}

#[cfg(test)]
#[path = "game_files_tests.rs"]
pub(super) mod tests;

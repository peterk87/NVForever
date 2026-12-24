use super::*;
use fnv_bsa::{encode_block, flags, write_archive, WriteFile, WriteFolder};
use std::fs;

/// A made-up archive holding `meshes\<name>` files.
fn archive(path: &Path, compress: bool, embed: bool, files: &[(&str, &[u8])]) {
    let mut bits = flags::DIR_NAMES | flags::FILE_NAMES;
    if compress {
        bits |= flags::COMPRESSED_DEFAULT;
    }
    if embed {
        bits |= flags::EMBED_FILE_NAMES;
    }
    let files = files
        .iter()
        .map(|(name, contents)| {
            let full = format!("meshes\\{name}");
            WriteFile {
                name: name.as_bytes().to_vec(),
                size_flag_bits: 0,
                data: encode_block(contents, compress, embed.then_some(full.as_bytes())),
            }
        })
        .collect();
    let folders = [WriteFolder {
        name: b"meshes".to_vec(),
        files,
    }];
    write_archive(&mut fs::File::create(path).unwrap(), bits, 0, 0, &folders).unwrap();
}

fn install(root: &Path) -> PathBuf {
    let data = root.join("game/Data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("FalloutNV.esm"), b"made up").unwrap();
    data
}

/// A made-up game for a command run with `--data`: one official archive, `Fallout - Meshes.bsa`,
/// holding `meshes\a.nif` with the bytes `the game's`. Nothing of the machine's is read.
pub(crate) fn made_up_game(root: &Path) -> PathBuf {
    let data = install(root);
    archive(
        &data.join("Fallout - Meshes.bsa"),
        true,
        false,
        &[("a.nif", b"the game's")],
    );
    data
}

fn game(data: &Path) -> Game {
    find(Some(data), None, None).unwrap().unwrap()
}

fn compare_bytes(game: Option<&Game>, files: &[(&str, &[u8])]) -> Result<Value> {
    let sizes: Vec<_> = files
        .iter()
        .map(|(name, bytes)| (name.to_string(), bytes.len() as u64))
        .collect();
    compare(game, &sizes, |index| Ok(files[index].1.to_vec()))
}

#[test]
fn a_copy_is_found_by_content_in_every_archive_layout() {
    for compress in [false, true] {
        for embed in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let data = install(tmp.path());
            archive(
                &data.join("Fallout - Meshes.bsa"),
                compress,
                embed,
                &[("chair.nif", b"the chair's bytes")],
            );
            let game = game(&data);
            let error = compare_bytes(Some(&game), &[("assets/renamed.glb", b"the chair's bytes")])
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("assets/renamed.glb")
                    && error.contains("meshes\\chair.nif")
                    && error.contains("Fallout - Meshes.bsa")
                    && error.contains("this file is the game's own")
                    && error.contains("replace it with your own, or use a built-in shape"),
                "compress {compress} embed {embed}: {error}"
            );
        }
    }
}

#[test]
fn every_match_is_listed_across_archives() {
    let tmp = tempfile::tempdir().unwrap();
    let data = install(tmp.path());
    archive(
        &data.join("Fallout - Meshes.bsa"),
        false,
        false,
        &[("a.nif", b"first")],
    );
    // The name's case on disk does not matter.
    archive(
        &data.join("deadmoney - main.bsa"),
        true,
        false,
        &[("b.nif", b"second")],
    );
    let error = compare_bytes(
        Some(&game(&data)),
        &[("assets/one", b"first"), ("assets/two", b"second")],
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("assets/one: meshes\\a.nif in Fallout - Meshes.bsa"),
        "{error}"
    );
    // Windows gives the archive's name in the case it was asked for.
    assert!(
        error
            .to_ascii_lowercase()
            .contains("assets/two: meshes\\b.nif in deadmoney - main.bsa"),
        "{error}"
    );
    assert!(
        error.contains("these files are the game's own")
            && error.contains("replace them with your own"),
        "{error}"
    );
}

#[test]
fn empty_different_and_unofficial_files_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let data = install(tmp.path());
    archive(
        &data.join("Fallout - Meshes.bsa"),
        true,
        true,
        &[("a.nif", b"first"), ("empty.nif", b"")],
    );
    for name in [
        "MyMod.bsa",
        "FalloutNV - MyHud.bsa",
        "DeadMoney - MyMod.bsa",
    ] {
        archive(
            &data.join(name),
            false,
            false,
            &[("mine.nif", b"my own work")],
        );
    }
    let result = compare_bytes(
        Some(&game(&data)),
        &[
            ("assets/empty", b""),
            ("assets/same-size", b"FIRST"),
            ("assets/mine", b"my own work"),
        ],
    )
    .unwrap();
    assert_eq!(result["archives_compared"], 1);
    assert_eq!(
        result["data"],
        json!(GameInstall::open(&data).unwrap().data)
    );
}

#[test]
fn no_game_says_so_and_an_unreadable_archive_is_an_error() {
    assert_eq!(
        compare_bytes(None, &[("assets/a", b"first")]).unwrap(),
        json!("game files not checked")
    );
    let tmp = tempfile::tempdir().unwrap();
    let data = install(tmp.path());
    fs::write(data.join("Fallout - Sound.bsa"), b"not an archive").unwrap();
    let error = format!(
        "{:#}",
        compare_bytes(Some(&game(&data)), &[("assets/a", b"first")]).unwrap_err()
    );
    assert!(error.contains("Fallout - Sound.bsa"), "{error}");
}

#[test]
fn an_official_name_that_is_not_a_regular_file_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let data = install(tmp.path());
    archive(&data.join("Update.bsa"), false, false, &[("a.nif", b"a")]);
    // A folder named like an official archive is an error, not a file left out.
    fs::create_dir(data.join("Fallout - Meshes.bsa")).unwrap();
    let error = format!(
        "{:#}",
        find(Some(&data), None, None).err().expect("a refusal")
    );
    assert!(error.contains("Fallout - Meshes.bsa"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_dangling_official_link_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let data = install(tmp.path());
    archive(&data.join("Update.bsa"), false, false, &[("a.nif", b"a")]);
    std::os::unix::fs::symlink(
        tmp.path().join("unmounted/Fallout - Meshes.bsa"),
        data.join("Fallout - Meshes.bsa"),
    )
    .unwrap();
    let error = format!(
        "{:#}",
        find(Some(&data), None, None).err().expect("a refusal")
    );
    assert!(error.contains("Fallout - Meshes.bsa"), "{error}");
}

/// A 0.2 Luau mod whose `assets/model.glb` holds the game's bytes, as made up for these tests.
fn luau_mod(root: &Path) -> PathBuf {
    let folder = root.join("luau-guest");
    fs::create_dir_all(folder.join("assets")).unwrap();
    fs::write(
        folder.join("codemod.toml"),
        "id = \"luau-guest\"\nname = \"luau-guest\"\nversion = \"0.2.0\"\napi = \"0.2\"\n\
         runtime = \"luau\"\nscripts = [\"main.luau\"]\nauthors = [\"Test\"]\n\
         license = \"MIT\"\ndescription = \"Game files test\"\n\
         function-prefix = \"Test_\"\n",
    )
    .unwrap();
    fs::write(
        folder.join("main.luau"),
        "--!strict\nfunction on_init()\n  local _c, _e = mod_scope.clear_layer('storm')\nend\n",
    )
    .unwrap();
    fs::write(folder.join("assets/model.glb"), b"the game's").unwrap();
    folder
}

#[test]
fn check_and_package_refuse_a_game_file_through_the_commands() {
    use super::super::{run, Cmd};
    use crate::HomeArg;

    let tmp = tempfile::tempdir().unwrap();
    let data = made_up_game(tmp.path());
    let folder = luau_mod(tmp.path());
    let zip = tmp.path().join("luau-guest.zip");
    let check = |game_files: bool| {
        run(Cmd::Check {
            folder: folder.clone(),
            game_files,
            data: Some(data.clone()),
            home: None,
        })
    };
    let package = || {
        run(Cmd::Package {
            folder: folder.clone(),
            out: Some(zip.clone()),
            data: Some(data.clone()),
            home: HomeArg { home: None },
        })
    };
    // Without the flag, `check` does not look at the game at all.
    assert!(check(false).unwrap()["game_files"].is_null());
    let error = format!("{:#}", check(true).unwrap_err());
    assert!(error.contains("assets/model.glb"), "{error}");
    let error = format!("{:#}", package().unwrap_err());
    assert!(error.contains("assets/model.glb"), "{error}");
    assert!(!zip.exists());
    // Once the file is the mod's own, both pass.
    fs::write(folder.join("assets/model.glb"), b"my own one").unwrap();
    assert_eq!(check(true).unwrap()["game_files"]["archives_compared"], 1);
    package().unwrap();
    assert!(zip.exists());
}

#[test]
fn the_game_comes_from_data_then_the_environment_then_the_ini() {
    let tmp = tempfile::tempdir().unwrap();
    let mut data = Vec::new();
    for name in ["flag", "env", "ini"] {
        let folder = install(&tmp.path().join(name));
        archive(&folder.join("Update.bsa"), false, false, &[("a.nif", b"a")]);
        data.push(GameInstall::open(&folder).unwrap().data);
    }
    let home = EngineHome::new(tmp.path().join("home"));
    fs::create_dir_all(&home.root).unwrap();
    fs::write(
        home.config_file(),
        format!("[Game]\nPath={}\n", data[2].display()),
    )
    .unwrap();
    let env = data[1].as_os_str();
    let found = |flag: Option<&Path>, env: Option<&OsStr>| {
        find(flag, env, Some(&home)).unwrap().map(|game| game.data)
    };
    assert_eq!(found(Some(&data[0]), Some(env)), Some(data[0].clone()));
    assert_eq!(found(None, Some(env)), Some(data[1].clone()));
    assert_eq!(found(None, None), Some(data[2].clone()));
    assert_eq!(found(None, Some(OsStr::new(""))), Some(data[2].clone()));
    assert!(find(None, None, None).unwrap().is_none());
    // `--data` that holds no game, or a game without its archives, is an error.
    assert!(find(Some(&tmp.path().join("nowhere")), None, Some(&home)).is_err());
    let bare = install(&tmp.path().join("bare"));
    assert!(find(Some(&bare), None, Some(&home)).is_err());
}

fn mod_folder(root: &Path) -> PathBuf {
    let folder = root.join("guest");
    fs::create_dir_all(folder.join("assets")).unwrap();
    fs::write(
        folder.join("codemod.toml"),
        include_str!("../../../../examples/codemods/hello/codemod.toml"),
    )
    .unwrap();
    fs::write(folder.join("mod.wasm"), b"component bytes").unwrap();
    folder
}

#[test]
fn package_leaves_no_zip_after_a_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    let data = install(tmp.path());
    archive(
        &data.join("Fallout - Meshes.bsa"),
        true,
        false,
        &[("a.nif", b"the game's")],
    );
    let folder = mod_folder(tmp.path());
    fs::write(folder.join("assets/model.glb"), b"the game's").unwrap();
    let game = game(&data);
    let error = super::super::package::package(&folder, None, Some(&game)).unwrap_err();
    assert!(error.to_string().contains("assets/model.glb"), "{error}");
    assert!(!tmp.path().join("hello.zip").exists());
    fs::write(folder.join("assets/model.glb"), b"my own one").unwrap();
    let result = super::super::package::package(&folder, None, Some(&game)).unwrap();
    assert_eq!(result["game_files"]["archives_compared"], 1);
    assert!(tmp.path().join("hello.zip").exists());
}

#[test]
fn a_folder_check_covers_every_file_but_the_build_and_repository_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let data = install(tmp.path());
    archive(
        &data.join("Fallout - Meshes.bsa"),
        false,
        false,
        &[("a.nif", b"the game's")],
    );
    let folder = mod_folder(tmp.path());
    for skipped in ["target", ".git"] {
        fs::create_dir(folder.join(skipped)).unwrap();
        fs::write(folder.join(skipped).join("copy"), b"the game's").unwrap();
    }
    let game = game(&data);
    assert!(folder_files(&folder, Some(&game)).is_ok());
    // Deeper down they are ordinary names that get packed, as is a working file that a
    // commit publishes.
    for path in ["assets/target/copy", "assets/.git/copy", "assets/copy.bak"] {
        let path = folder.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"the game's").unwrap();
        let error = folder_files(&folder, Some(&game)).unwrap_err().to_string();
        assert_eq!(error.lines().count(), 3, "{error}");
        fs::remove_file(path).unwrap();
    }
    fs::write(folder.join("LICENSE"), b"the game's").unwrap();
    fs::create_dir(folder.join("ui")).unwrap();
    fs::write(folder.join("ui/menu.xml"), b"the game's").unwrap();
    let error = folder_files(&folder, Some(&game)).unwrap_err().to_string();
    assert!(
        error.contains("LICENSE") && error.contains("ui/menu.xml"),
        "{error}"
    );
}

#[test]
fn check_takes_the_game_options_only_with_the_flag() {
    use clap::Parser;

    let parse = |extra: &[&str]| {
        crate::Cli::try_parse_from(
            ["fnvtool", "codemod", "check", "folder"]
                .iter()
                .chain(extra),
        )
    };
    assert!(parse(&[]).is_ok());
    assert!(parse(&["--game-files", "--data", "x"]).is_ok());
    assert!(parse(&["--game-files", "--home", "x"]).is_ok());
    assert!(parse(&["--data", "x"]).is_err());
    assert!(parse(&["--home", "x"]).is_err());
}

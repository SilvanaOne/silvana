//! What goes into an archive and what comes out again. `tests/golden/archive.txt` holds an archive that an earlier release packed.

#[path = "../../../testing/golden.rs"]
mod golden;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use golden::{Golden, TestResult};
use storage::{ArchiveConfig, pack_folder_to_bytes, unpack_local_archive};
use tempfile::TempDir;

type Error = Box<dyn std::error::Error>;

/// Each path below the folder: `dir`, `link to …`, or the size and the content.
fn listing(folder: &Path) -> Result<BTreeMap<String, String>, Error> {
    fn walk(root: &Path, folder: &Path, found: &mut BTreeMap<String, String>) -> TestResult {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            let kind = fs::symlink_metadata(&path)?;
            let text = if kind.is_symlink() {
                format!("link to {}", fs::read_link(&path)?.display())
            } else if kind.is_dir() {
                walk(root, &path, found)?;
                "dir".to_string()
            } else {
                let content = fs::read(&path)?;
                format!("{} bytes {:?}", content.len(), String::from_utf8_lossy(content.get(..20).unwrap_or(&content)))
            };
            found.insert(path.strip_prefix(root)?.to_string_lossy().into_owned(), text);
        }
        Ok(())
    }
    let mut found = BTreeMap::new();
    walk(folder, folder, &mut found)?;
    Ok(found)
}

fn write(folder: &Path, files: &[(&str, &str)]) -> TestResult {
    for (name, content) in files {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().ok_or("no folder")?)?;
        fs::write(path, content)?;
    }
    Ok(())
}

fn project(root: &Path) -> Result<std::path::PathBuf, Error> {
    let folder = root.join("project");
    write(
        &folder,
        &[
            (".gitignore", "*.secret\n/only-here\nlogs/\n!keep.secret\n"),
            ("README.md", "# A project\n"),
            ("empty", ""),
            ("a.secret", "no"),
            ("keep.secret", "yes"),
            ("only-here/x", "no"),
            ("src/only-here/x", "yes"),
            ("src/main.rs", "fn main() {}\n"),
            ("src/logs/today", "no"),
            ("src/deep/er/ü name.txt", "ünï\n"),
            ("src/deep/.gitignore", "local\n"),
            ("src/deep/local", "no"),
            ("src/local", "yes"),
            ("node_modules/p/index.js", "no"),
            (".env", "no"),
            (".git/config", "no"),
            ("target/debug/x", "no"),
        ],
    )?;
    fs::create_dir(folder.join("empty-folder"))?;
    Ok(folder)
}

fn round_trip(folder: &Path, config: Option<ArchiveConfig>, root: &TempDir, name: &str) -> Result<BTreeMap<String, String>, Error> {
    let file = root.path().join(format!("{name}.tar.zst"));
    fs::write(&file, pack_folder_to_bytes(folder, config)?)?;
    unpack_local_archive(&file, &root.path().join(name))?;
    listing(&root.path().join(name))
}

fn add(golden: &mut Golden, name: &str, files: &BTreeMap<String, String>) -> TestResult {
    files.iter().try_for_each(|(path, text)| golden.text(format!("{name}: {path}"), text))
}

#[test]
fn the_same_files_are_packed() -> TestResult {
    let root = TempDir::new()?;
    let folder = project(root.path())?;
    let mut golden = Golden::default();
    add(&mut golden, "default", &round_trip(&folder, None, &root, "default")?)?;

    write(root.path(), &[("outside/a", "outside"), ("outside/b/c", "deep outside")])?;
    std::os::unix::fs::symlink("README.md", folder.join("link-to-file"))?;
    std::os::unix::fs::symlink(root.path().join("outside"), folder.join("link-to-folder"))?;
    std::os::unix::fs::symlink("nowhere", folder.join("link-to-nothing"))?;
    std::os::unix::fs::symlink("..", folder.join("src/link-to-parent"))?;
    add(&mut golden, "links not followed", &round_trip(&folder, None, &root, "stay")?)?;
    let follow = ArchiveConfig { follow_symlinks: true, ..ArchiveConfig::default() };
    add(&mut golden, "links followed", &round_trip(&folder, Some(follow), &root, "follow")?)?;
    golden.check("packed_files.txt")
}

#[test]
fn an_archive_of_an_earlier_release_can_be_read() -> TestResult {
    let root = TempDir::new()?;
    let stored = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/archive.txt");
    if std::env::var("SILVANA_GOLDEN").is_ok_and(|mode| mode == "write") {
        let mut golden = Golden::default();
        golden.bytes("archive", &pack_folder_to_bytes(&project(root.path())?, None)?)?;
        return golden.check("archive.txt");
    }
    let text = fs::read_to_string(stored)?;
    let archive = hex::decode(text.trim().strip_prefix("archive = ").ok_or("no archive in the file")?)?;
    fs::write(root.path().join("old"), archive)?;
    unpack_local_archive(&root.path().join("old"), &root.path().join("from-old"))?;
    let now = round_trip(&project(root.path())?, None, &root, "now")?;
    assert_eq!(listing(&root.path().join("from-old"))?, now);
    assert!(now.len() > 10, "{now:?}");
    Ok(())
}

#[test]
fn too_large_folders_and_broken_archives_are_refused() -> TestResult {
    let root = TempDir::new()?;
    // 2 MB that can't be made smaller: each byte follows from a simple generator.
    let mut state = 1_u32;
    let noise = (0..2_000_000).map(|_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state.to_be_bytes()[0]
    });
    fs::create_dir(root.path().join("noise"))?;
    fs::write(root.path().join("noise/a"), noise.collect::<Vec<u8>>())?;
    fs::create_dir(root.path().join("long"))?;
    fs::write(root.path().join("long/a"), vec![b'a'; 11_000_000])?;
    for (name, expected) in [("noise", "exceeds maximum allowed size of 1048576"), ("long", "exceeds maximum allowed size of 10485760"), ("none", "does not exist")] {
        let error = pack_folder_to_bytes(&root.path().join(name), None).err().ok_or("it was packed")?.to_string();
        assert!(error.contains(expected), "{name}: {error}");
    }

    let whole = pack_folder_to_bytes(&project(root.path())?, None)?;
    let half = whole.get(..whole.len() / 2).ok_or("no half")?;
    let mut changed = whole.clone();
    *changed.get_mut(whole.len() / 2).ok_or("no middle")? ^= 0xff;
    for (name, content) in [("half", half), ("changed", &changed), ("text", b"this is no archive"), ("nothing", b"")] {
        fs::write(root.path().join(name), content)?;
        let result = unpack_local_archive(&root.path().join(name), &root.path().join(format!("from-{name}")));
        println!("{name}: {result:?}");
        assert!(result.is_err() || listing(&root.path().join(format!("from-{name}")))?.is_empty(), "{name} was unpacked");
    }
    Ok(())
}

// SPDX-License-Identifier: Apache-2.0
//! Loading source files.

use std::io;
use std::path::Path;

use verilox_span::SourceDb;

#[cfg(unix)]
#[test]
fn a_file_reached_by_several_paths_loads_once() -> io::Result<()> {
    use std::fs;
    use std::os::unix::fs::symlink;

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("several_paths");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("rtl/sub"))?;
    fs::write(dir.join("rtl/a.v"), "a")?;
    symlink("rtl", dir.join("linked"))?;
    symlink("rtl/a.v", dir.join("link.v"))?;

    let mut db = SourceDb::new();
    let a = db.load(&dir.join("rtl/a.v"))?;
    for path in ["rtl/a.v", "rtl/sub/../a.v", "linked/a.v", "link.v"] {
        assert!(db.is_file(&dir.join(path)), "{path}");
        assert_eq!(db.load(&dir.join(path))?, a, "{path}");
    }
    assert_eq!(db.len(), 1);
    let canonical = dir.join("rtl/a.v").canonicalize()?;
    assert_eq!(db.file(a).path(), Some(canonical.as_path()));
    assert_eq!(db.find(&canonical), Some(a));
    Ok(())
}

#[test]
fn folders_and_missing_files_do_not_load() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut db = SourceDb::new();
    for path in ["src", "src/..", "missing.v"] {
        assert!(!db.is_file(&dir.join(path)), "{path}");
        assert!(db.load(&dir.join(path)).is_err(), "{path}");
    }
    assert!(db.load(Path::new("")).is_err());
    assert!(db.is_empty());
}

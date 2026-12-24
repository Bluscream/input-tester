//! Enforces the 1000-line file limit across the whole workspace (Clippy has no file lint).

use std::path::{Path, PathBuf};

const LIMIT: usize = 1000;

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| ["rs", "ts", "css", "html"].iter().any(|x| e == *x))
        {
            out.push(path);
        }
    }
}

#[test]
fn no_source_file_exceeds_limits() -> std::io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in [
        "crates/input-tester-core/src",
        "crates/input-tester-capture/src",
        "src-tauri/src",
        "ui/src",
        "ui/www",
    ] {
        collect(&root.join(dir), &mut files);
    }
    assert!(
        files.len() > 10,
        "size check found only {} files; wrong root?",
        files.len()
    );
    let mut over = Vec::new();
    for path in files {
        let lines = std::fs::read_to_string(&path)?.lines().count();
        if lines > LIMIT {
            over.push(format!(
                "{} — {lines} lines (limit {LIMIT})",
                path.display()
            ));
        }
    }
    assert!(
        over.is_empty(),
        "files over the size limit:\n{}",
        over.join("\n")
    );
    Ok(())
}

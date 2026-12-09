//! Small helpers: ids, time, hashing, workspace fingerprints.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Time-ordered id with a readable prefix, e.g. `proc_0193…`.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::now_v7().simple())
}

pub fn hash_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Family key for decision reuse: same normalized goal in the same workspace.
pub fn task_fingerprint(goal: &str, workspace: &Path) -> String {
    let norm = goal.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let mut h = blake3::Hasher::new();
    h.update(norm.as_bytes());
    h.update(b"\0");
    h.update(workspace.to_string_lossy().as_bytes());
    h.finalize().to_hex().to_string()
}

/// Not part of workspace state: VCS metadata, build outputs and interpreter
/// caches. Python's .pyc files embed the source mtime, so including them would
/// make two runs that produce identical code look different.
const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", ".acos", "__pycache__", ".pytest_cache", ".mypy_cache"];

/// Content hash of a whole workspace (paths + file contents). This is the
/// conservative MVP guard for shell actions: a resolved shell decision is only
/// reused when the workspace it would observe is byte-identical.
pub fn workspace_hash(root: &Path) -> String {
    let mut entries: Vec<(String, String)> = Vec::new();
    collect(root, root, &mut entries);
    entries.sort();
    let mut h = blake3::Hasher::new();
    for (p, c) in entries {
        h.update(p.as_bytes());
        h.update(b"\0");
        h.update(c.as_bytes());
        h.update(b"\n");
    }
    h.finalize().to_hex().to_string()
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let path = e.path();
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().to_string();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            let target = std::fs::read_link(&path).map(|t| t.to_string_lossy().to_string()).unwrap_or_default();
            out.push((rel, format!("link:{target}")));
        } else if ft.is_dir() {
            if SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()) {
                continue;
            }
            out.push((rel.clone() + "/", "dir".into()));
            collect(root, &path, out);
        } else if ft.is_file() {
            let c = std::fs::read(&path).map(|b| hash_hex(&b)).unwrap_or_default();
            out.push((rel, c));
        }
    }
}

/// Stable entity id from a display name: "Atlas Project" -> "ent_atlas-project".
pub fn entity_id(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().to_lowercase().chars() {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    format!("ent_{}", slug.trim_matches('-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_hash_ignores_interpreter_caches() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.py"), "x = 1\n").unwrap();
        let h = workspace_hash(d.path());
        std::fs::create_dir(d.path().join("__pycache__")).unwrap();
        std::fs::write(d.path().join("__pycache__/a.cpython-313.pyc"), "mtime-dependent").unwrap();
        assert_eq!(workspace_hash(d.path()), h);
        std::fs::write(d.path().join("a.py"), "x = 2\n").unwrap();
        assert_ne!(workspace_hash(d.path()), h);
    }
}

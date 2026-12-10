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

/// Family key for decision reuse: normalized goal (workspace-portable; safety
/// is enforced by pre_state content guards on the workspace or target file).
pub fn task_fingerprint(goal: &str) -> String {
    let norm = goal.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    hash_hex(norm.as_bytes())
}

/// Content hash of a single file inside a workspace (fast file-level guard).
pub fn file_state(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => format!("file:{}", hash_hex(&bytes)),
        Err(_) => "file:missing".into(),
    }
}

/// Determine whether a shell command's workspace dependencies can be safely
/// guarded at the file level instead of hashing the entire workspace.
/// Returns `None` for directory-scanning or globbing commands (conservative
/// fallback to `workspace_hash`).
pub fn shell_guard_files(workspace: &Path, cmd: &str, explicit_reads: &[String]) -> Option<Vec<String>> {
    if cmd.contains('*') || cmd.contains('?') {
        return None;
    }
    let words: Vec<&str> = cmd
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '\'' | '"'))
        .filter(|w| !w.is_empty())
        .collect();
    for w in &words {
        if matches!(*w, "ls" | "find" | "tree" | "rg" | "discover" | "du" | "tar" | "zip" | "git") {
            return None;
        }
    }
    if cmd.contains("grep -r") || cmd.contains("grep -R") || cmd.contains("grep -rn") {
        return None;
    }
    let mut files = std::collections::BTreeSet::new();
    for r in explicit_reads {
        let trimmed = r.trim().trim_start_matches("./");
        if !trimmed.is_empty() && !trimmed.contains("..") && !trimmed.starts_with('/') {
            files.insert(trimmed.to_string());
        }
    }
    // Extract redirect targets (> file, >> file) even if the file does not exist yet.
    let ws_tokens: Vec<&str> = cmd.split_whitespace().collect();
    for (i, tok) in ws_tokens.iter().enumerate() {
        let target = if (*tok == ">" || *tok == ">>") && i + 1 < ws_tokens.len() {
            Some(ws_tokens[i + 1])
        } else if let Some(rest) = tok.strip_prefix(">>").or_else(|| tok.strip_prefix('>')) {
            if !rest.is_empty() && !rest.starts_with('&') { Some(rest) } else { None }
        } else {
            None
        };
        if let Some(t) = target {
            let clean = t.trim_matches(|c| matches!(c, '\'' | '"' | ';')).trim_start_matches("./");
            if !clean.is_empty() && !clean.starts_with('/') && !clean.contains("..") && !clean.starts_with("/dev") {
                files.insert(clean.to_string());
            }
        }
    }
    // Match command tokens against existing workspace files and Python modules.
    for raw in cmd.split(|c: char| {
        c.is_whitespace() || matches!(c, '\'' | '"' | ';' | '|' | '&' | '(' | ')' | ',' | ':' | '=' | '<' | '>')
    }) {
        let tok = raw.trim_start_matches("./");
        if tok.is_empty() || tok.starts_with('-') || tok.starts_with('/') || tok.contains("..") {
            continue;
        }
        if workspace.join(tok).is_file() {
            files.insert(tok.to_string());
            continue;
        }
        if tok.chars().all(|c| c.is_alphanumeric() || c == '_') {
            let py = format!("{tok}.py");
            if workspace.join(&py).is_file() {
                files.insert(py);
                continue;
            }
            let init = format!("{tok}/__init__.py");
            if workspace.join(&init).is_file() {
                files.insert(init);
                continue;
            }
        }
        if tok.contains('.') && tok.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') {
            let mod_py = format!("{}.py", tok.replace('.', "/"));
            if workspace.join(&mod_py).is_file() {
                files.insert(mod_py);
            }
        }
    }
    if files.is_empty() {
        None
    } else {
        Some(files.into_iter().collect())
    }
}

/// Compute the pre/post state guard for a shell command: file-scoped hash when
/// dependencies are statically identifiable, otherwise full `workspace_hash`.
pub fn shell_state(workspace: &Path, cmd: &str, explicit_reads: &[String]) -> String {
    match shell_guard_files(workspace, cmd, explicit_reads) {
        Some(files) => {
            let mut h = blake3::Hasher::new();
            for rel in files {
                h.update(rel.as_bytes());
                h.update(b"\0");
                h.update(file_state(&workspace.join(&rel)).as_bytes());
                h.update(b"\n");
            }
            format!("files:{}", h.finalize().to_hex())
        }
        None => workspace_hash(workspace),
    }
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

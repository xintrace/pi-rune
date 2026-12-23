//! `GET /api/fs/find`: the workspace file search the composer's `@` popover asks for
//! (`features/mentions` → `opencode_kit::servers::fs::find_paths`). Rows are paths relative to
//! the requested location with `/` separators, so the picked pill's `file://` reference resolves
//! against the session directory.

use std::ffi::OsStr;
use std::fs;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::http::{self, Request};

/// Rows the `@` popover asks for by default (`features/mentions::FILE_LIMIT`).
const DEFAULT_LIMIT: usize = 50;
/// Largest `limit` honoured, so one keystroke never returns the whole tree.
const MAX_LIMIT: usize = 500;
/// How long a directory's candidate list is reused across the popover's keystrokes.
const CANDIDATE_TTL: Duration = Duration::from_secs(3);
/// Directories kept warm; the popover only ever searches the open one.
const MAX_CACHED_DIRS: usize = 4;
/// Directory entries visited per walk, bounding the git-less fallback on huge trees.
const MAX_ENTRIES: usize = 20_000;
/// Folders never worth mentioning in the git-less walk: VCS metadata, dependency stores and
/// build output.
const SKIPPED_DIRS: [&str; 12] = [
    ".git",
    "node_modules",
    "vendor",
    "target",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".cache",
    ".venv",
    "venv",
    "__pycache__",
];

pub fn find(request: &Request, default_dir: &Path, stream: &mut TcpStream) -> std::io::Result<()> {
    let directory = request
        .query
        .get("location[directory]")
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_dir.to_path_buf());
    let query = request.query.get("query").map(String::as_str).unwrap_or("");
    let limit = request
        .query
        .get("limit")
        .and_then(|value| value.parse::<usize>().ok())
        .map(|limit| limit.min(MAX_LIMIT))
        .filter(|limit| *limit > 0)
        .unwrap_or(DEFAULT_LIMIT);
    http::respond_json(stream, 200, &json!({ "data": search(&directory, query, limit) }))
}

/// Files under `root` whose path matches `query`, best first: basename prefix, basename
/// substring, path substring, then a subsequence of the path.
fn search(root: &Path, query: &str, limit: usize) -> Vec<Value> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches: Vec<(u8, usize, String)> = candidates(root)
        .into_iter()
        .filter_map(|path| rank(&path, &needle).map(|rank| (rank, path.len(), path)))
        .collect();
    matches.sort_unstable();
    matches.truncate(limit);
    matches
        .into_iter()
        .map(|(_, _, path)| json!({ "path": path, "type": "file" }))
        .collect()
}

/// Every file under `root` as a `/`-separated path relative to it, from `git ls-files` (which
/// honours ignore rules, so dependency and build trees stay out) or a bounded walk when `root` is
/// not inside a Git checkout. Reused for a few seconds across the popover's keystrokes.
fn candidates(root: &Path) -> Vec<String> {
    let key = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if let Ok(cache) = cache().lock()
        && let Some((_, (at, paths))) = cache.iter().find(|(dir, _)| *dir == key)
        && at.elapsed() < CANDIDATE_TTL
    {
        return paths.clone();
    }
    let paths = git_paths(root).unwrap_or_else(|| walk_paths(root));
    if let Ok(mut cache) = cache().lock() {
        cache.retain(|(dir, _)| *dir != key);
        cache.push((key, (Instant::now(), paths.clone())));
        if cache.len() > MAX_CACHED_DIRS {
            cache.remove(0);
        }
    }
    paths
}

fn cache() -> &'static Mutex<Vec<(PathBuf, (Instant, Vec<String>))>> {
    static CACHE: OnceLock<Mutex<Vec<(PathBuf, (Instant, Vec<String>))>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// `git ls-files --cached --others --exclude-standard`, relative to `root`; `None` outside a
/// checkout or without `git` on `PATH`.
fn git_paths(root: &Path) -> Option<Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let listed = String::from_utf8_lossy(&output.stdout);
    Some(listed.split('\0').filter(|path| !path.is_empty()).map(str::to_owned).collect())
}

/// Every file under `root` as a relative path, skipping VCS metadata, dependency stores and build
/// output, with symlinks never followed and the visit count bounded.
fn walk_paths(root: &Path) -> Vec<String> {
    let mut paths = Vec::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    let mut visited = 0usize;
    'walk: while let Some((dir, prefix)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_ENTRIES {
                break 'walk;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name();
            let mut rel = String::with_capacity(prefix.len() + name.len() + 1);
            rel.push_str(&prefix);
            rel.push_str(&name.to_string_lossy());
            if kind.is_dir() {
                if !skipped(&name) {
                    rel.push('/');
                    stack.push((entry.path(), rel));
                }
            } else if kind.is_file() {
                paths.push(rel);
            }
        }
    }
    paths
}

fn skipped(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    SKIPPED_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip))
}

fn rank(rel: &str, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(4);
    }
    let needle = needle.as_bytes();
    let bytes = rel.as_bytes();
    let basename = match rel.rfind('/') {
        Some(slash) => &bytes[slash + 1..],
        None => bytes,
    };
    if basename.starts_with_ci(needle) {
        return Some(0);
    }
    if basename.contains_ci(needle) {
        return Some(1);
    }
    if bytes.contains_ci(needle) {
        return Some(2);
    }
    subsequence_ci(bytes, needle).then_some(3)
}

trait AsciiFold {
    fn starts_with_ci(&self, needle: &[u8]) -> bool;
    fn contains_ci(&self, needle: &[u8]) -> bool;
}

impl AsciiFold for [u8] {
    fn starts_with_ci(&self, needle: &[u8]) -> bool {
        self.get(..needle.len()).is_some_and(|head| head.eq_ignore_ascii_case(needle))
    }

    fn contains_ci(&self, needle: &[u8]) -> bool {
        !needle.is_empty() && self.windows(needle.len()).any(|window| window.eq_ignore_ascii_case(needle))
    }
}

/// ASCII-only fold, matching [`rank`]'s lowercased needle; non-ASCII paths still match when
/// their bytes appear as typed.
fn subsequence_ci(haystack: &[u8], needle: &[u8]) -> bool {
    let mut rest = needle.iter();
    let Some(mut wanted) = rest.next() else { return true };
    for byte in haystack {
        if byte.eq_ignore_ascii_case(wanted) {
            match rest.next() {
                Some(next) => wanted = next,
                None => return true,
            }
        }
    }
    false
}

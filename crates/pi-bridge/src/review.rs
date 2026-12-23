//! Git-backed review diffs and file reads for the desktop Review panel.
//!
//! Desktop's review client asks `GET /api/vcs/diff` for working-tree and branch changes,
//! `GET /api/session/:id/diff` for the last turn, and `GET /api/fs/read/<path>` for full file
//! text. The bridge answers them from the Git checkout Pi runs in: patches are Git's own
//! unified diff (repo-root-relative paths with `a/`/`b/` headers) and untracked folders are
//! listed with `--directory` so the review tree can expand one lazily.

use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::net::TcpStream;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

use crate::http::{self, Request};

/// Desktop asks for `1_000_000` lines of context for whole-file diffs. Git's Windows build
/// overflows `2 * ctxlen` as a 32-bit `long`, so clamp well below that.
const MAX_CONTEXT: u32 = 100_000;
const MAX_ROWS: usize = 2_000;
const MAX_READ_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TURN_PATHS: usize = 200;

pub fn vcs_diff(request: &Request, default_dir: &Path, stream: &mut TcpStream) -> io::Result<()> {
    let directory = request
        .query
        .get("location[directory]")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| default_dir.to_string_lossy().into_owned());
    let Some(root) = repo_root(&directory) else {
        return respond_rows(stream, Vec::new());
    };
    let Some(scope) = scope_path(&root, &directory) else {
        return respond_rows(stream, Vec::new());
    };
    let context = context(request);
    let branch = request
        .query
        .get("mode")
        .is_some_and(|mode| mode == "branch");
    let patches = if branch {
        branch_patches(&root, &directory, scope.as_deref(), context)
    } else {
        working_patches(&root, scope.as_deref(), context)
    };
    let mut rows: Vec<Value> = patches
        .iter()
        .filter(|patch| patch.starts_with("diff --git "))
        .map(|patch| row_from_patch(patch))
        .collect();
    rows.extend(untracked_rows(&root, scope.as_deref(), context));
    respond_rows(stream, rows)
}

/// Last-turn review: the files the newest user turn edited or wrote, diffed against `HEAD`.
/// Pi records `edit`/`write` tool calls in the session JSONL, so the turn is replayed from the
/// most recent user message instead of storing a snapshot per prompt.
pub fn session_diff(
    session_path: Option<&Path>,
    cwd: &str,
    request: &Request,
    stream: &mut TcpStream,
) -> io::Result<()> {
    let Some(session_path) = session_path else {
        return respond_rows(stream, Vec::new());
    };
    let Some(root) = repo_root(cwd) else {
        return respond_rows(stream, Vec::new());
    };
    let files = last_turn_files(session_path, &root, cwd);
    if files.is_empty() {
        return respond_rows(stream, Vec::new());
    }
    let context = context(request);
    let paths: Vec<&str> = files.iter().map(String::as_str).collect();
    let mut rows: Vec<Value> = diff_paths(&root, context, &paths)
        .iter()
        .filter(|patch| patch.starts_with("diff --git "))
        .map(|patch| row_from_patch(patch))
        .collect();
    for path in untracked_paths(&root, &paths) {
        rows.push(untracked_file_row(&root, &path, context));
    }
    respond_rows(stream, rows)
}

pub fn fs_read(
    segments: &[&str],
    request: &Request,
    default_dir: &Path,
    stream: &mut TcpStream,
) -> io::Result<()> {
    let relative: Vec<String> = segments
        .iter()
        .map(|segment| http::percent_decode(segment))
        .collect();
    let relative = relative.join("/");
    if relative.is_empty() || relative.contains('\0') {
        return http::respond_error(stream, 400, "invalid file path");
    }
    let requested = Path::new(relative.trim_start_matches('/'));
    if requested.components().any(|part| {
        matches!(
            part,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return http::respond_error(stream, 400, "invalid file path");
    }
    let directory = request
        .query
        .get("location[directory]")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_dir.to_path_buf());
    // Review paths are repository-root-relative while the Location may be a subdirectory, so
    // fall back to the repository root when the joined path does not resolve.
    let base = fs::canonicalize(&directory).unwrap_or_else(|_| directory.clone());
    let mut roots = vec![base.clone()];
    if let Some(top) = repo_root(&directory.to_string_lossy())
        && top != base
    {
        roots.push(top);
    }
    for root in roots {
        let Ok(file) = fs::canonicalize(root.join(requested)) else {
            continue;
        };
        if !file.starts_with(&root) {
            continue;
        }
        let Ok(meta) = fs::metadata(&file) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if meta.len() > MAX_READ_BYTES {
            return http::respond_error(stream, 413, "file too large");
        }
        let Ok(bytes) = fs::read(&file) else {
            continue;
        };
        return http::respond_bytes(stream, 200, content_type(&bytes), &bytes);
    }
    http::respond_error(stream, 404, "file not found")
}

fn respond_rows(stream: &mut TcpStream, mut rows: Vec<Value>) -> io::Result<()> {
    if rows.len() > MAX_ROWS {
        rows.truncate(MAX_ROWS);
        rows.push(json!({ "more": true }));
    }
    http::respond_json(stream, 200, &json!({ "data": rows }))
}

fn context(request: &Request) -> u32 {
    // `context=0` is Desktop's summary request (location card, worktree inspection): keep it at
    // zero so Git emits hunk headers only instead of whole-file patches for a count-only read.
    request
        .query
        .get("context")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(3)
        .min(MAX_CONTEXT)
}

fn repo_root(directory: &str) -> Option<PathBuf> {
    let directory = fs::canonicalize(directory).unwrap_or_else(|_| PathBuf::from(directory));
    let text = git_ok(&directory, &["rev-parse", "--show-toplevel"])?;
    let top = text.lines().next()?.trim();
    if top.is_empty() {
        return None;
    }
    fs::canonicalize(top).ok()
}

/// `None` when `directory` is outside the repository, `Some(None)` at its root, and
/// `Some(Some(relative))` for a subdirectory whose changes should be scoped to it.
fn scope_path(root: &Path, directory: &str) -> Option<Option<String>> {
    let directory = fs::canonicalize(directory).unwrap_or_else(|_| PathBuf::from(directory));
    let relative = directory.strip_prefix(root).ok()?.to_path_buf();
    if relative.as_os_str().is_empty() {
        Some(None)
    } else {
        Some(Some(relative.to_string_lossy().replace('\\', "/")))
    }
}

fn run_git(directory: &Path, args: &[&str]) -> Option<Output> {
    Command::new("git")
        .arg("-C")
        .arg(directory)
        .arg("-c")
        .arg("core.quotepath=false")
        .args(args)
        .output()
        .ok()
}

fn git_ok(directory: &Path, args: &[&str]) -> Option<String> {
    let output = run_git(directory, args)?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn diff_paths(root: &Path, context: u32, paths: &[&str]) -> Vec<String> {
    let context_arg = format!("-U{context}");
    let base = if git_ok(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_some() {
        "HEAD"
    } else {
        "--cached"
    };
    let specs: Vec<String> = paths.iter().map(|path| literal_spec(path)).collect();
    let mut args: Vec<&str> = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "-M",
        context_arg.as_str(),
        base,
        "--",
    ];
    args.extend(specs.iter().map(String::as_str));
    git_ok(root, &args)
        .map(|text| split_patches(&text))
        .unwrap_or_default()
}

/// A Git pathspec that matches `path` literally. Directory names such as Next.js route
/// segments (`app/[id]`) would otherwise be read as glob character classes.
fn literal_spec(path: &str) -> String {
    format!(":(literal){path}")
}

fn working_patches(root: &Path, scope: Option<&str>, context: u32) -> Vec<String> {
    match scope {
        Some(scope) => diff_paths(root, context, &[scope]),
        None => diff_paths(root, context, &[]),
    }
}

fn branch_patches(root: &Path, directory: &str, scope: Option<&str>, context: u32) -> Vec<String> {
    let default = crate::api::default_branch(directory);
    if default.is_empty() {
        return Vec::new();
    }
    let remote = format!("origin/{default}");
    let merge_base = |reference: &str| {
        git_ok(root, &["merge-base", "HEAD", reference])
            .map(|text| text.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    let base = merge_base(default.as_str())
        .or_else(|| merge_base(remote.as_str()))
        .unwrap_or(default);
    let context_arg = format!("-U{context}");
    let spec = scope.map(literal_spec);
    let mut args: Vec<&str> = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "-M",
        context_arg.as_str(),
        base.as_str(),
        "HEAD",
        "--",
    ];
    if let Some(spec) = spec.as_deref() {
        args.push(spec);
    }
    git_ok(root, &args)
        .map(|text| split_patches(&text))
        .unwrap_or_default()
}

/// Untracked entries under `scope` (or the whole repository at its root). At the root Git
/// collapses new folders into `dir/` placeholders; inside one the tree wants its files.
fn untracked_rows(root: &Path, scope: Option<&str>, context: u32) -> Vec<Value> {
    let spec = scope.map(literal_spec);
    let mut args: Vec<&str> = vec!["ls-files", "--others", "--exclude-standard"];
    match spec.as_deref() {
        Some(spec) => {
            args.push("--");
            args.push(spec);
        }
        None => args.push("--directory"),
    }
    let Some(listing) = git_ok(root, &args) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in listing.lines() {
        let entry = entry.trim_end_matches('\r');
        if entry.is_empty() {
            continue;
        }
        if entry.ends_with('/') {
            rows.push(json!({
                "file": entry,
                "status": "added",
                "patch": "",
                "additions": 0,
                "deletions": 0,
            }));
        } else {
            rows.push(untracked_file_row(root, entry, context));
        }
    }
    rows
}

fn untracked_paths(root: &Path, paths: &[&str]) -> Vec<String> {
    let specs: Vec<String> = paths.iter().map(|path| literal_spec(path)).collect();
    let mut args: Vec<&str> = vec!["ls-files", "--others", "--exclude-standard", "--"];
    args.extend(specs.iter().map(String::as_str));
    git_ok(root, &args)
        .map(|text| {
            text.lines()
                .map(|line| line.trim_end_matches('\r').to_owned())
                .filter(|line| !line.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn untracked_file_row(root: &Path, relative: &str, context: u32) -> Value {
    let context_arg = format!("-U{context}");
    let patch = run_git(
        root,
        &[
            "diff",
            "--no-index",
            "--no-color",
            context_arg.as_str(),
            "--",
            "/dev/null",
            relative,
        ],
    )
    .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    .unwrap_or_default();
    if !patch.starts_with("diff --git ") {
        return json!({
            "file": relative,
            "status": "added",
            "patch": "",
            "additions": 0,
            "deletions": 0,
        });
    }
    row_from_patch(&patch)
}

fn split_patches(text: &str) -> Vec<String> {
    let mut patches = Vec::new();
    let mut current = String::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with("diff --git ") && !current.is_empty() {
            patches.push(std::mem::take(&mut current));
        }
        current.push_str(line);
    }
    if !current.is_empty() {
        patches.push(current);
    }
    patches
}

fn row_from_patch(patch: &str) -> Value {
    let (mut old, mut new) = (None, None);
    let (mut added, mut deleted, mut renamed, mut copied) = (false, false, false, false);
    let mut target: Option<String> = None;
    let mut header: Option<String> = None;
    for line in patch.lines() {
        if line.starts_with("new file mode") {
            added = true;
        } else if line.starts_with("deleted file mode") {
            deleted = true;
        } else if let Some(path) = line.strip_prefix("rename to ") {
            renamed = true;
            target = Some(path.trim().to_owned());
        } else if let Some(path) = line.strip_prefix("copy to ") {
            copied = true;
            target = Some(path.trim().to_owned());
        } else if let Some(path) = line.strip_prefix("--- ") {
            old = header_path(path);
        } else if let Some(path) = line.strip_prefix("+++ ") {
            new = header_path(path);
        } else if let Some(rest) = line.strip_prefix("Binary files ") {
            if let Some((from, to)) = rest.split_once(" and ") {
                old = header_path(from);
                new = to.strip_suffix(" differ").and_then(header_path);
            }
        } else if let Some(rest) = line.strip_prefix("diff --git ") {
            header = diff_git_path(rest);
        }
    }
    let status = if added {
        "added"
    } else if deleted {
        "deleted"
    } else if renamed {
        "renamed"
    } else if copied {
        "copied"
    } else {
        "modified"
    };
    let file = target.or(new).or(old).or(header).unwrap_or_default();
    let (additions, deletions) = count_changes(patch);
    json!({
        "file": file,
        "status": status,
        "patch": patch,
        "additions": additions,
        "deletions": deletions,
    })
}

fn header_path(raw: &str) -> Option<String> {
    let raw = raw.trim_end_matches('\r');
    let raw = raw.strip_suffix('\t').unwrap_or(raw);
    if raw.is_empty() || raw == "/dev/null" {
        return None;
    }
    Some(
        raw.strip_prefix("a/")
            .or_else(|| raw.strip_prefix("b/"))
            .unwrap_or(raw)
            .to_owned(),
    )
}

/// Recovers the path from `diff --git a/<path> b/<path>` even when the path has whitespace; a
/// rename's differing sides come from its `rename to` line instead.
fn diff_git_path(rest: &str) -> Option<String> {
    let rest = rest.trim_end_matches('\r').strip_prefix("a/")?;
    let mut index = 0;
    while let Some(found) = rest[index..].find(" b/") {
        let at = index + found;
        let left = &rest[..at];
        if !left.is_empty() && left == &rest[at + 3..] {
            return Some(left.to_owned());
        }
        index = at + 1;
    }
    None
}

fn count_changes(patch: &str) -> (u64, u64) {
    let (mut additions, mut deletions, mut hunk) = (0u64, 0u64, false);
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            hunk = false;
        } else if line.starts_with("@@") {
            hunk = true;
        } else if hunk && line.starts_with('+') {
            additions += 1;
        } else if hunk && line.starts_with('-') {
            deletions += 1;
        }
    }
    (additions, deletions)
}

/// The `edit`/`write` targets recorded after the newest user message in a Pi session log.
fn last_turn_files(session: &Path, root: &Path, cwd: &str) -> Vec<String> {
    let Ok(file) = fs::File::open(session) else {
        return Vec::new();
    };
    let scope = fs::canonicalize(cwd)
        .ok()
        .and_then(|cwd| cwd.strip_prefix(root).ok().map(Path::to_path_buf));
    let mut paths: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { break };
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else {
            continue;
        };
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "user" {
            paths.clear();
            seen.clear();
            continue;
        }
        if role != "assistant" {
            continue;
        }
        let Some(items) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            if item.get("type").and_then(Value::as_str) != Some("toolCall") {
                continue;
            }
            if !matches!(
                item.get("name").and_then(Value::as_str).unwrap_or(""),
                "edit" | "write"
            ) {
                continue;
            }
            let Some(raw) = item.pointer("/arguments/path").and_then(Value::as_str) else {
                continue;
            };
            let Some(path) = turn_path(raw, root, scope.as_deref()) else {
                continue;
            };
            if seen.insert(path.clone()) {
                paths.push(path);
                if paths.len() >= MAX_TURN_PATHS {
                    return paths;
                }
            }
        }
    }
    paths
}

fn turn_path(raw: &str, root: &Path, scope: Option<&Path>) -> Option<String> {
    let raw = Path::new(raw);
    let relative = if raw.is_absolute() {
        raw.strip_prefix(root).ok()?.to_path_buf()
    } else {
        let mut joined = scope.map(Path::to_path_buf).unwrap_or_default();
        joined.push(raw);
        joined
    };
    if relative.components().any(|part| {
        matches!(
            part,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    let text = relative.to_string_lossy().replace('\\', "/");
    (!text.is_empty()).then_some(text)
}

fn content_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.starts_with(b"%PDF-") {
        "application/pdf"
    } else if std::str::from_utf8(bytes).is_ok() {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

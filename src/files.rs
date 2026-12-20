//! Plain file-system helpers: no UI types except the tree item the sidebar draws.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui_kit::component::highlighter::Language;
use gpui_kit::component::tree::TreeItem;

/// One entry of the scanned folder. Plain data, so the scan can run on a background thread
/// (`TreeItem` holds an `Rc` and must be built on the UI thread with [`to_tree_items`]).
pub struct Node {
    path: PathBuf,
    is_dir: bool,
    children: Vec<Node>,
}

pub fn to_tree_items(nodes: Vec<Node>) -> Vec<TreeItem> {
    nodes
        .into_iter()
        .map(|node| {
            let item = TreeItem::new(node.path.to_string_lossy().to_string(), file_name(&node.path));
            if node.is_dir {
                item.children(to_tree_items(node.children))
            } else {
                item
            }
        })
        .collect()
}

/// Walks `root` once (respecting .gitignore, showing dotfiles, skipping .git) and builds
/// the nested tree: folders first, then files, each sorted by name.
/// Blocking: call it on a background thread.
pub fn scan_tree(root: &Path) -> Vec<Node> {
    let mut children: BTreeMap<PathBuf, Vec<(PathBuf, bool)>> = BTreeMap::new();

    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if path == root {
            continue;
        }
        let Some(parent) = path.parent() else { continue };
        let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
        children
            .entry(parent.to_path_buf())
            .or_default()
            .push((path.to_path_buf(), is_dir));
    }

    build(root, &mut children)
}

fn build(dir: &Path, children: &mut BTreeMap<PathBuf, Vec<(PathBuf, bool)>>) -> Vec<Node> {
    let Some(mut entries) = children.remove(dir) else {
        return Vec::new();
    };
    entries.sort_by(|(a, a_dir), (b, b_dir)| {
        b_dir
            .cmp(a_dir)
            .then_with(|| file_name(a).to_lowercase().cmp(&file_name(b).to_lowercase()))
    });

    entries
        .into_iter()
        .map(|(path, is_dir)| {
            let children = if is_dir { build(&path, children) } else { Vec::new() };
            Node { path, is_dir, children }
        })
        .collect()
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

/// The highlighter name for a file, from its extension (`rs`, `ts`, `py`, ...).
pub fn language_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_lowercase();
    let ext = match ext.as_str() {
        "mjs" | "cjs" | "jsx" => "js",
        "mts" | "cts" => "ts",
        "yml" => "yaml",
        "htm" => "html",
        "zsh" => "bash",
        "h" => "c",
        "hpp" | "cc" | "cxx" => "cpp",
        other => other,
    };
    Language::from_str(ext).name()
}

/// The checked-out branch, from `.git/HEAD` (a short hash when detached). Blocking.
pub fn git_branch(root: &Path) -> Option<String> {
    let head = std::fs::read_to_string(root.join(".git/HEAD")).ok()?;
    let head = head.trim();
    Some(match head.strip_prefix("ref: refs/heads/") {
        Some(branch) => branch.to_string(),
        None => head.chars().take(7).collect(),
    })
}

/// Every file in the scanned tree, in tree order, for quick open.
pub fn flatten(nodes: &[Node], out: &mut Vec<PathBuf>) {
    for node in nodes {
        if node.is_dir {
            flatten(&node.children, out);
        } else {
            out.push(node.path.clone());
        }
    }
}

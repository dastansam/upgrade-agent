//! What the new version of a dependency offers, so the model does not guess.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

const MAX_HINTS_BYTES: usize = 24_000;
const MAX_CHANGELOG_BYTES: usize = 6_000;
const MAX_OUTLINE_BYTES: usize = 4_000;
const MAX_LINES_PER_IDENT: usize = 8;

const ITEMS: &[&str] = &["fn", "struct", "enum", "trait", "type", "mod", "use", "const", "static"];
const DECLARES: &[&str] = &["fn", "struct", "enum", "trait", "type", "mod", "const", "static"];
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn",
    "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self",
    "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while", "abstract", "become",
    "box", "do", "final", "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "gen",
];
const NOTE_PREFIXES: &[&str] = &["CHANGELOG", "RELEASE-NOTES", "MIGRAT", "UPGRAD"];

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Option<Resolve>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    version: String,
    manifest_path: PathBuf,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<NodeDep>,
}

#[derive(Deserialize)]
struct NodeDep {
    name: String,
    pkg: String,
}

struct Dep {
    name: String,
    version: String,
    dir: PathBuf,
}

/// Public items, module outlines and release notes for the dependencies the
/// error is about. Never fails: a missing hint is better than a stopped run.
pub fn hints(root: &Path, error: &str, code: &str) -> String {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let Some(deps) = direct_deps(&root) else {
        return String::new();
    };
    let in_error: Vec<&Dep> = deps.iter().filter(|dep| contains_word(error, &dep.name)).collect();
    let picked = if in_error.is_empty() {
        deps.iter().filter(|dep| contains_path(code, &dep.name)).collect()
    } else {
        in_error
    };

    let named = error.lines().next().map(backtick_idents).unwrap_or_default();
    let mut out = String::new();
    for dep in picked {
        out.push_str(&format!("The source of {} {} has:\n", dep.name, dep.version));
        for ident in backtick_idents(error) {
            if ident == dep.name || KEYWORDS.contains(&ident.as_str()) {
                continue;
            }
            let lines = public_lines(&dep.dir, &ident);
            if lines.is_empty() {
                if named.contains(&ident) {
                    out.push_str(&format!("nothing public called `{ident}`\n"));
                }
            } else {
                for line in lines {
                    out.push_str(&line);
                    out.push('\n');
                }
            }
        }
        if let Some(notes) = changelog(&dep.dir, &dep.version) {
            out.push_str(&notes);
        }
        let root_outline = outline(&dep.dir, &["lib".to_string()]);
        out.push_str(&root_outline);
        let mut outlines = vec![root_outline];
        let mut paths = dep_paths(error, &dep.name);
        paths.extend(use_paths(code, &dep.name));
        paths.sort();
        paths.dedup();
        for segments in paths {
            let text = outline(&dep.dir, &segments);
            if !outlines.contains(&text) {
                out.push_str(&text);
                outlines.push(text);
            }
        }
        out.push('\n');
    }
    clip(&out, MAX_HINTS_BYTES).to_string()
}

/// The root package's direct dependencies, with where their source lives.
fn direct_deps(root: &Path) -> Option<Vec<Dep>> {
    let output = crate::cargo::cargo(root, &["metadata", "--format-version", "1"]).ok()?;
    if !output.status.success() {
        return None;
    }
    let metadata: Metadata = serde_json::from_slice(&output.stdout).ok()?;
    let root_pkg = metadata.packages.iter().find(|pkg| pkg.manifest_path == root.join("Cargo.toml"))?;
    let node = metadata.resolve.as_ref()?.nodes.iter().find(|node| node.id == root_pkg.id)?;
    let mut deps = Vec::new();
    for dep in &node.deps {
        let Some(pkg) = metadata.packages.iter().find(|pkg| pkg.id == dep.pkg) else {
            continue;
        };
        let Some(dir) = pkg.manifest_path.parent() else {
            continue;
        };
        deps.push(Dep { name: dep.name.clone(), version: pkg.version.clone(), dir: dir.to_path_buf() });
    }
    Some(deps)
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The byte offset of `word` in `text`, not joined to another identifier character.
fn find_word(text: &str, word: &str) -> Option<usize> {
    text.match_indices(word).find_map(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        (!before.is_some_and(is_ident_char) && !after.is_some_and(is_ident_char)).then_some(at)
    })
}

/// Whether `word` occurs not joined to another identifier character.
fn contains_word(text: &str, word: &str) -> bool {
    find_word(text, word).is_some()
}

/// Whether `name` is used as a path root, as in `name::thing`.
fn contains_path(text: &str, name: &str) -> bool {
    let needle = format!("{name}::");
    text.match_indices(&needle).any(|(at, _)| !text[..at].chars().next_back().is_some_and(is_ident_char))
}

/// Identifiers of three or more characters inside backticks, in order.
fn backtick_idents(error: &str) -> Vec<String> {
    let mut idents = Vec::new();
    for part in error.split('`').skip(1).step_by(2) {
        let mut word = String::new();
        for c in part.chars() {
            if is_ident_char(c) {
                word.push(c);
            } else {
                push_ident(&mut word, &mut idents);
            }
        }
        push_ident(&mut word, &mut idents);
    }
    idents.sort();
    idents.dedup();
    idents
}

fn push_ident(word: &mut String, idents: &mut Vec<String>) {
    if word.len() >= 3 && word.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') {
        idents.push(std::mem::take(word));
    } else {
        word.clear();
    }
}

/// Lines in the dependency that declare `ident` publicly, at most eight.
fn public_lines(dir: &Path, ident: &str) -> Vec<String> {
    let mut found = Vec::new();
    for file in src_files(dir) {
        let Ok(text) = fs::read_to_string(dir.join(&file)) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            if found.len() == MAX_LINES_PER_IDENT {
                return found;
            }
            if is_public_decl(line) && declares(line, ident) {
                found.push(format!("{}:{}: {}", file.display(), index + 1, line.trim()));
            }
        }
    }
    found
}

fn is_public_decl(line: &str) -> bool {
    if line.contains("macro_rules!") {
        return true;
    }
    let Some(at) = find_word(line, "pub") else {
        return false;
    };
    !line[at + "pub".len()..].trim_start().starts_with('(')
        && ITEMS.iter().any(|item| contains_word(line, item))
}

/// Whether `line` declares `ident`: its name follows an item keyword or
/// `macro_rules!`, or it is named in a `pub use`.
fn declares(line: &str, ident: &str) -> bool {
    DECLARES.iter().any(|keyword| follows_keyword(line, keyword, ident))
        || follows_keyword(line, "macro_rules!", ident)
        || is_pub_use(line) && contains_word(line, ident)
}

/// Whether `ident` comes right after `keyword` as a whole word.
fn follows_keyword(line: &str, keyword: &str, ident: &str) -> bool {
    let mut rest = line;
    while let Some(at) = rest.find(keyword) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + keyword.len()..].trim_start();
        if !before.is_some_and(is_ident_char) && after.starts_with(ident) {
            let tail = &after[ident.len()..];
            if !tail.chars().next().is_some_and(is_ident_char) {
                return true;
            }
        }
        rest = &rest[at + keyword.len()..];
    }
    false
}

fn is_pub_use(line: &str) -> bool {
    line.split_whitespace().collect::<Vec<_>>().windows(2).any(|pair| pair == ["pub", "use"])
}

/// The .rs files under `dir/src`, relative to `dir`, in a stable order.
fn src_files(dir: &Path) -> Vec<PathBuf> {
    let src = dir.join("src");
    let mut files = Vec::new();
    let mut dirs = vec![src.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path.strip_prefix(&src).map(|p| PathBuf::from("src").join(p)).unwrap_or(path));
            }
        }
    }
    files.sort();
    files
}

/// Every `name::a::b` path in `text`, as its segments after `name`.
fn dep_paths(text: &str, name: &str) -> Vec<Vec<String>> {
    let needle = format!("{name}::");
    let mut paths = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(&needle) {
        let before = rest[..at].chars().next_back();
        if !before.is_some_and(is_ident_char) {
            let segments = take_segments(&rest[at + needle.len()..]);
            if !segments.is_empty() {
                paths.push(segments);
            }
        }
        rest = &rest[at + needle.len()..];
    }
    paths
}

fn take_segments(text: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut rest = text;
    loop {
        let len = rest.find(|c: char| !is_ident_char(c)).unwrap_or(rest.len());
        if len == 0 || !rest.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            break;
        }
        segments.push(rest[..len].to_string());
        rest = &rest[len..];
        match rest.strip_prefix("::") {
            Some(after) => rest = after,
            None => break,
        }
    }
    segments
}

/// `name::a::b` paths in `use` statements of the code around the error.
fn use_paths(code: &str, name: &str) -> Vec<Vec<String>> {
    let mut paths = Vec::new();
    let mut rest = code;
    while let Some(at) = find_word(rest, "use") {
        let after = &rest[at + "use".len()..];
        let statement = after.split(';').next().unwrap_or(after);
        let statement = statement.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut full = Vec::new();
        expand_use(&statement, &[], &mut full);
        for mut path in full {
            if let Some(at) = path.iter().position(|segment| segment == name) {
                let tail = path.split_off(at + 1);
                if !tail.is_empty() {
                    paths.push(tail);
                }
            }
        }
        rest = after;
    }
    paths
}

/// Expands a `use` tree such as `a::{b, c::{d, e}}` into its full paths.
fn expand_use(text: &str, prefix: &[String], out: &mut Vec<Vec<String>>) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if let Some(inner) = text.strip_prefix('{').and_then(|text| text.strip_suffix('}')) {
        for part in split_top(inner) {
            expand_use(part, prefix, out);
        }
        return;
    }
    if let Some(at) = text.find("::{") {
        let mut path = prefix.to_vec();
        path.extend(text[..at].split("::").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));
        let inner = text[at + 2..].trim();
        let inner = inner.strip_prefix('{').unwrap_or(inner);
        let inner = inner.strip_suffix('}').unwrap_or(inner);
        for part in split_top(inner) {
            expand_use(part, &path, out);
        }
        return;
    }
    let leaf = text.split(" as ").next().unwrap_or(text);
    let mut path = prefix.to_vec();
    for segment in leaf.split("::").map(str::trim) {
        if !segment.is_empty() && segment != "self" && segment != "*" {
            path.push(segment.to_string());
        }
    }
    if path.len() > prefix.len() {
        out.push(path);
    }
}

/// Splits `text` at the commas outside braces.
fn split_top(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (at, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The module file a path points at, or the longest prefix that exists.
fn outline(dir: &Path, segments: &[String]) -> String {
    for len in (1..=segments.len()).rev() {
        let base = segments[..len].join("/");
        for candidate in [format!("src/{base}.rs"), format!("src/{base}/mod.rs")] {
            let path = dir.join(&candidate);
            if path.is_file() {
                let Ok(text) = fs::read_to_string(&path) else {
                    return String::new();
                };
                return clip(&outline_text(&candidate, &text), MAX_OUTLINE_BYTES).to_string();
            }
        }
    }
    String::new()
}

/// Public items and trait methods of a module, one trimmed line each.
fn outline_text(name: &str, text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut trait_depth = None;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        let opens = line.matches('{').count();
        let closes = line.matches('}').count();
        let pub_trait = contains_word(trimmed, "pub") && contains_word(trimmed, "trait");
        if is_public_decl(trimmed) || (trait_depth.is_some() && contains_word(trimmed, "fn")) {
            out.push_str(&format!("{name}:{}: {trimmed}\n", index + 1));
        }
        let before = depth;
        depth = depth.saturating_add(opens).saturating_sub(closes);
        if pub_trait && opens > 0 {
            trait_depth = (depth > before).then_some(before + 1);
        } else if trait_depth.is_some_and(|level| depth < level) {
            trait_depth = None;
        }
    }
    out
}

fn is_notes(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_uppercase();
    NOTE_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn is_migration(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_uppercase();
    name.starts_with("MIGRAT") || name.starts_with("UPGRAD")
}

/// The section of the dependency's changelog or migration notes for `version`.
fn changelog(dir: &Path, version: &str) -> Option<String> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_notes(path))
        .collect();
    files.sort_by_key(|path| (!is_migration(path), path.clone()));
    let file = files.first()?;
    let text = fs::read_to_string(file).ok()?;
    let body = if is_migration(file) {
        &text[..]
    } else {
        let mut start = None;
        'needles: for needle in version_needles(version) {
            let mut offset = 0;
            for line in text.split_inclusive('\n') {
                if line.trim_start().starts_with('#') && line.contains(needle.as_str()) {
                    start = Some(offset);
                    break 'needles;
                }
                offset += line.len();
            }
        }
        &text[start?..]
    };
    let file_name = file.file_name()?.to_string_lossy();
    Some(format!("{file_name}:\n{}\n", clip(body, MAX_CHANGELOG_BYTES)))
}

/// The version strings a release heading might use, the breaking release
/// first: `MAJOR.0.0` (or `0.MINOR.0`), then `MAJOR.MINOR`.
fn version_needles(version: &str) -> Vec<String> {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.');
    let major = parts.next().unwrap_or("0");
    let minor = parts.next().unwrap_or("0");
    let breaking = if major == "0" { format!("0.{minor}.0") } else { format!("{major}.0.0") };
    vec![breaking, format!("{major}.{minor}")]
}

/// At most `max` bytes, ending on a char boundary.
fn clip(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_moved_items_missing_items_and_the_matching_changelog() {
        let root = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = root.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nhelper = { path = \"helper\" }\n",
        );
        write("src/lib.rs", "pub fn main() {}\n");
        write("helper/Cargo.toml", "[package]\nname = \"helper\"\nversion = \"2.3.0\"\nedition = \"2021\"\n");
        write("helper/src/lib.rs", "pub fn moved_here() {}\nfn private() {}\npub(crate) fn crate_only() {}\n");
        write("helper/src/extra.rs", "pub fn shows(value: Option<&str>) {}\n");
        write(
            "helper/src/api.rs",
            "pub struct NewThing;\nstruct Hidden;\npub trait Tool {\n    fn run(&self);\n}\n",
        );
        write("helper/src/other.rs", "pub fn other_thing() {}\n");
        write(
            "helper/CHANGELOG.md",
            "# Changelog\n\n## 1.9.0\nOLD_MARKER\n\n## 2.3.0\nNEW_MARKER\n\n## 2.0.0\nBREAKING_MARKER\n",
        );
        write("notes/CHANGELOG.md", "# Changelog\n\n## 2.0.0\nCHANGELOG_TEXT\n");
        write("notes/MIGRATION.md", "MIGRATION_TEXT\n");
        write("zero/CHANGELOG.md", "# Changelog\n\n## 0.15.5\nPATCH_MARKER\n\n## 0.15.0\nBREAKING_MARKER\n");

        let error = "error[E0425]: cannot find function `moved_here` in this scope; also `gone_thing`, `crate_only`, `Option`, `str`\n  `helper::api::NewThing`";
        let code = "use helper::{\n    api::{NewThing, Tool},\n    other::thing,\n};\n";
        let hints = hints(root.path(), error, code);

        assert!(hints.starts_with("The source of helper 2.3.0 has:"), "{hints}");
        assert!(hints.contains("src/lib.rs:1: pub fn moved_here() {}"), "{hints}");
        assert!(hints.contains("nothing public called `gone_thing`"), "{hints}");
        // `pub(crate)` is not public.
        assert!(hints.contains("nothing public called `crate_only`"), "{hints}");
        assert!(!hints.contains("fn crate_only"), "{hints}");
        // Mentioning `Option` or `str` in a signature does not declare them.
        assert!(hints.contains("nothing public called `Option`"), "{hints}");
        assert!(hints.contains("nothing public called `str`"), "{hints}");
        assert!(!hints.contains("extra.rs"), "{hints}");
        assert!(hints.contains("src/api.rs:1: pub struct NewThing;"), "{hints}");
        assert!(hints.contains("src/api.rs:4: fn run(&self);"), "{hints}");
        // The breaking release's section beats the newest patch.
        assert!(hints.contains("BREAKING_MARKER"), "{hints}");
        assert!(!hints.contains("NEW_MARKER"), "{hints}");
        assert!(!hints.contains("OLD_MARKER"), "{hints}");
        // A multi-line braced `use` names the modules to outline.
        assert!(hints.contains("src/other.rs:1: pub fn other_thing() {}"), "{hints}");

        // Migration notes win over the changelog when both exist.
        let notes = changelog(&root.path().join("notes"), "2.3.0").unwrap();
        assert!(notes.contains("MIGRATION_TEXT"), "{notes}");
        assert!(!notes.contains("CHANGELOG_TEXT"), "{notes}");
        // For 0.x the breaking release is 0.MINOR.0.
        let notes = changelog(&root.path().join("zero"), "0.15.5").unwrap();
        assert!(notes.contains("BREAKING_MARKER"), "{notes}");
        assert!(!notes.contains("PATCH_MARKER"), "{notes}");
    }
}

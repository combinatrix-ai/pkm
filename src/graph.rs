//! The link graph, and the resolver that turns a link target into a path.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use rayon::prelude::*;

use crate::links::{scan_links, Kind, RawLink};
use crate::note::parse_note;
use crate::org;
use crate::parser::{
    anchor_kind, extract_anchor_inventory, fold_name, normalize_markdown_path,
    normalize_wikilink_target, strip_anchor, AnchorInventory, AnchorKind,
};
use crate::vault::{is_note_extension, is_org, list_vault, relative_path, Config, VaultListing};

pub const MISSING_HEADING: &str = "missing-heading";
pub const MISSING_BLOCK: &str = "missing-block";

/// What notes declare in their content rather than in their file names.
#[derive(Default)]
struct DeclaredNames {
    by_alias: HashMap<String, String>,
    // org only: :ID: properties, and heading text for [[*Heading]] links,
    // which org resolves across every file.
    by_id: HashMap<String, String>,
    by_heading: HashMap<String, String>,
}

impl DeclaredNames {
    fn new(
        aliases: BTreeMap<String, String>,
        ids: BTreeMap<String, String>,
        headings: BTreeMap<String, String>,
    ) -> Self {
        Self {
            by_alias: aliases
                .into_iter()
                .map(|(a, p)| (fold_name(&a), p))
                .collect(),
            by_id: ids.into_iter().collect(),
            by_heading: headings.into_iter().collect(),
        }
    }

    /// The first note to declare a name keeps it, in the order given.
    fn declared_by(parsed: &[Parsed]) -> Self {
        let mut aliases = BTreeMap::new();
        let mut ids = BTreeMap::new();
        let mut headings = BTreeMap::new();
        for entry in parsed {
            for alias in &entry.aliases {
                aliases
                    .entry(alias.clone())
                    .or_insert(entry.relative.clone());
            }
            for id in &entry.ids {
                ids.entry(id.clone()).or_insert(entry.relative.clone());
            }
            for heading in &entry.headings {
                headings
                    .entry(heading.clone())
                    .or_insert(entry.relative.clone());
            }
        }
        Self::new(aliases, ids, headings)
    }
}

/// Resolves link targets to vault-relative paths.
///
/// Builds its lookup tables once, so resolving is a map hit rather than a scan
/// of every file. Resolving per link against the whole file list is
/// O(links x files) and becomes unusable well before a vault gets large.
///
/// File names answer most links, and listing them opens no file. What only a
/// note's content can say -- its aliases, its anchors -- is read when a link
/// first asks for it, because opening every note dominates the cost of a
/// large vault and a check of a few notes rarely needs any of it.
pub struct LinkResolver {
    /// All vault files, including excluded notes and non-note leaf files.
    by_path: HashMap<String, String>,
    by_stem: HashMap<String, String>,
    file_candidates: HashMap<String, Vec<String>>,
    declared: OnceLock<DeclaredNames>,
    /// Every Markdown file is a key; its anchors are read on first use, and
    /// stay `None` when the file cannot be read.
    markdown_anchors: HashMap<String, OnceLock<Option<AnchorInventory>>>,
    directories: HashMap<String, String>,
    vault_path: PathBuf,
    /// Read to fill `declared` if nothing filled it first. Newest first.
    notes: Vec<PathBuf>,
}

impl LinkResolver {
    pub fn new(
        files: BTreeSet<String>,
        target_files: BTreeSet<String>,
        aliases: BTreeMap<String, String>,
        ids: BTreeMap<String, String>,
        headings: BTreeMap<String, String>,
    ) -> Self {
        let mut by_path = HashMap::new();
        let mut by_stem = HashMap::new();
        let mut file_candidates: HashMap<String, Vec<String>> = HashMap::new();
        for file in &target_files {
            by_path.entry(fold_name(file)).or_insert(file.clone());
            if let Some(basename) = Path::new(file).file_name() {
                file_candidates
                    .entry(fold_name(&basename.to_string_lossy()))
                    .or_default()
                    .push(file.clone());
            }
        }
        for file in &files {
            let path = Path::new(file);
            let stem = path
                .file_stem()
                .map(|s| fold_name(&s.to_string_lossy()))
                .unwrap_or_default();
            by_stem.entry(stem).or_insert(file.clone());
        }
        for candidates in file_candidates.values_mut() {
            candidates.sort_by(|left, right| {
                left.encode_utf16()
                    .count()
                    .cmp(&right.encode_utf16().count())
                    .then_with(|| fold_name(left).cmp(&fold_name(right)))
                    .then_with(|| left.cmp(right))
            });
        }

        Self {
            by_path,
            by_stem,
            file_candidates,
            declared: OnceLock::from(DeclaredNames::new(aliases, ids, headings)),
            markdown_anchors: HashMap::new(),
            directories: HashMap::new(),
            vault_path: PathBuf::new(),
            notes: Vec::new(),
        }
    }

    /// A resolver that has opened no file yet.
    fn from_listing(config: &Config, listing: &VaultListing, notes: Vec<PathBuf>) -> Self {
        let relative = |path: &PathBuf| relative_path(&config.vault_path, path);
        let all_notes = listing
            .files
            .iter()
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(is_note_extension)
            })
            .map(relative)
            .collect();
        let mut resolver = Self::new(
            all_notes,
            listing.files.iter().map(relative).collect(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
        );
        resolver.declared = OnceLock::new();
        // Excluded notes remain valid path-qualified destinations, so their
        // headings and blocks are available to anchor validation too.
        resolver.markdown_anchors = listing
            .files
            .iter()
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx")
                    })
            })
            .map(|path| (relative(path), OnceLock::new()))
            .collect();
        resolver.directories = listing
            .directories
            .iter()
            .map(|directory| (fold_name(directory), format!("{directory}/")))
            .collect();
        resolver.vault_path = config.vault_path.clone();
        resolver.notes = notes;
        resolver
    }

    fn declared(&self) -> &DeclaredNames {
        self.declared.get_or_init(|| {
            // Not parallel on a rayon worker: while waiting for its own jobs
            // the worker can steal a caller's lookup, which asks for
            // `declared` again and waits on this initialisation forever.
            let parsed = if rayon::current_thread_index().is_some() {
                self.notes
                    .iter()
                    .filter_map(|path| parse_source(&self.vault_path, path))
                    .collect()
            } else {
                parse_sources(&self.vault_path, &self.notes)
            };
            DeclaredNames::declared_by(&parsed)
        })
    }

    fn resolve_directory(&self, source: &str, target: &str) -> Option<String> {
        let target = target.trim_end_matches('/');
        // Absolute paths and escapes never become a basename lookup.
        if Path::new(target).is_absolute() || target.is_empty() {
            return None;
        }
        if let Some(relative) = relative_target(source, target) {
            if let Some(directory) = self.directories.get(&fold_name(&relative)) {
                return Some(directory.clone());
            }
        }
        self.directories.get(&fold_name(target)).cloned()
    }

    fn resolve_obsidian(&self, source: &str, target: &str) -> Option<String> {
        let folded = fold_name(target);
        let basename = folded.rsplit('/').next()?;
        let has_extension = basename.contains('.');
        let mut found = if has_extension {
            self.file_candidates
                .get(basename)
                .map(|candidates| (folded.clone(), candidates))
        } else {
            None
        };
        if found.is_none() {
            for extension in ["md", "org", "markdown", "mdx"] {
                let candidate_path = format!("{folded}.{extension}");
                let candidate_basename = candidate_path.rsplit('/').next()?;
                if let Some(candidates) = self.file_candidates.get(candidate_basename) {
                    found = Some((candidate_path, candidates));
                    break;
                }
            }
        }
        let (mut link_path, candidates) = found?;
        let link_basename = link_path.rsplit('/').next()?;

        if link_path == link_basename && candidates.len() == 1 {
            return candidates.first().cloned();
        }

        let mut source_folder = source
            .rsplit_once('/')
            .map_or_else(String::new, |(folder, _)| fold_name(folder));
        if link_path.starts_with("./../") {
            link_path = link_path[2..].to_string();
        }
        if let Some(relative) = link_path.strip_prefix("./") {
            link_path = join_target(&source_folder, relative);
        } else if link_path.starts_with("../") {
            while let Some(parent) = link_path.strip_prefix("../") {
                link_path = parent.to_string();
                source_folder = parent_folder(&source_folder);
            }
            link_path = join_target(&source_folder, &link_path);
        }

        if let Some(hit) = candidates.iter().find(|path| fold_name(path) == link_path) {
            return Some(hit.clone());
        }

        let root_path = link_path.strip_prefix('/').unwrap_or(&link_path);
        if let Some(hit) = candidates.iter().find(|path| fold_name(path) == root_path) {
            return Some(hit.clone());
        }

        if target.starts_with('/') {
            return None;
        }

        candidates
            .iter()
            .find(|path| {
                let folded_path = fold_name(path);
                folded_path.ends_with(&link_path) && folded_path.starts_with(&source_folder)
            })
            .or_else(|| {
                candidates.iter().find(|path| {
                    fold_name(path).ends_with(&link_path)
                        && !fold_name(path).starts_with(&source_folder)
                })
            })
            .cloned()
    }

    pub fn resolve(&self, source: &str, target: &str) -> Option<String> {
        if target.ends_with('/') || target == "." || target == ".." {
            return self.resolve_directory(source, target);
        }
        // org id: and *Heading links carry their sigil through the parser.
        if let Some(id) = target.strip_prefix("id:") {
            return self.declared().by_id.get(id.trim()).cloned();
        }
        if let Some(heading) = target.strip_prefix('*') {
            return self
                .declared()
                .by_heading
                .get(&fold_name(heading.trim()))
                .cloned();
        }

        if let Some(hit) = self.resolve_obsidian(source, target) {
            return Some(hit);
        }

        // Obsidian appends `.md` to an extensionless name and so never finds
        // `files/run-backup`; a file at exactly that path is still no guess.
        if let Some(hit) = self.resolve_path(target).or_else(|| {
            relative_target(source, target).and_then(|relative| self.resolve_path(&relative))
        }) {
            return Some(hit);
        }

        if let Some(directory) = self.resolve_directory(source, target) {
            return Some(directory);
        }

        let lower = fold_name(target);
        if let Some(hit) = self.declared().by_alias.get(&lower) {
            return Some(hit.clone());
        }
        if !target.contains('/') {
            if let Some(hit) = self.by_stem.get(&lower) {
                return Some(hit.clone());
            }
            // A bare [[Recipe.md]] may name a note whose actual extension is
            // .org, while a real Recipe.md file was already handled above.
            if let Some(hit) = lower
                .strip_suffix(".md")
                .and_then(|stem| self.by_stem.get(stem))
            {
                return Some(hit.clone());
            }
        }
        None
    }

    /// `repair` uses this to reject stem and alias guesses. It only accepts a
    /// path when ordinary resolution selects the same file, since Obsidian's
    /// basename candidates can outrank a path-only guess.
    ///
    pub fn resolve_as_path(&self, source: &str, target: &str) -> Option<String> {
        let hit = self.resolve_path(target).or_else(|| {
            relative_target(source, target).and_then(|relative| self.resolve_path(&relative))
        })?;
        (self.resolve(source, target).as_deref() == Some(hit.as_str())).then_some(hit)
    }

    fn resolve_path(&self, target: &str) -> Option<String> {
        let folded = fold_name(target);
        let basename = folded.rsplit('/').next().unwrap_or(&folded);
        if basename.contains('.') {
            if let Some(hit) = self.by_path.get(&folded) {
                return Some(hit.clone());
            }
        }
        for suffix in ["md", "org", "markdown", "mdx"] {
            let candidate = format!("{folded}.{suffix}");
            if let Some(hit) = self.by_path.get(&fold_name(&candidate)) {
                return Some(hit.clone());
            }
        }
        self.by_path.get(&folded).cloned()
    }

    /// Return the anchor-specific reason when `anchor` is absent from a
    /// resolved Markdown note. Non-Markdown targets have no Markdown anchor
    /// inventory and are left to their own viewer instead of being guessed at.
    pub fn missing_anchor_reason(&self, resolved: &str, anchor: &str) -> Option<&'static str> {
        let inventory = self
            .markdown_anchors
            .get(resolved)?
            .get_or_init(|| {
                crate::note::read_note(self.vault_path.join(resolved))
                    .ok()
                    .map(|content| extract_anchor_inventory(&content))
            })
            .as_ref()?;
        if inventory.contains(anchor) {
            return None;
        }
        match anchor_kind(anchor) {
            Some(AnchorKind::Heading(_)) => Some(MISSING_HEADING),
            Some(AnchorKind::Block(_)) => Some(MISSING_BLOCK),
            None => None,
        }
    }
}

fn join_target(folder: &str, target: &str) -> String {
    if folder.is_empty() {
        target.to_string()
    } else {
        format!("{folder}/{target}")
    }
}

fn parent_folder(folder: &str) -> String {
    folder
        .rsplit_once('/')
        .map_or_else(String::new, |(parent, _)| parent.to_string())
}

/// Resolve a target against the containing note's directory without allowing
/// `..` to escape the vault. The result is vault-relative and slash-normalised.
fn relative_target(source: &str, target: &str) -> Option<String> {
    if target.is_empty() || Path::new(target).is_absolute() {
        return None;
    }

    let parent = Path::new(source).parent().unwrap_or_else(|| Path::new(""));
    let mut components: Vec<String> = parent
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            Component::CurDir => None,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => None,
        })
        .collect();

    for component in Path::new(target).components() {
        match component {
            Component::Normal(value) => components.push(value.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                components.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    Some(components.join("/"))
}

/// Link targets a vault declares as intentionally unresolved, from the
/// `ignore_links` config key.
///
/// A vault that outlived the tool it came from carries links that will never
/// resolve and are not mistakes: a tag page from an import, a section name a
/// generator emitted. Reporting them once per run buries the broken links that
/// are real, so the vault says so once, in config.
///
/// Matching is on the whole target, never a substring, so an entry can only
/// silence the link it names.
#[derive(Debug, Default)]
pub struct IgnoredLinks {
    targets: HashSet<String>,
}

impl IgnoredLinks {
    pub fn new(entries: &[String]) -> Self {
        Self {
            targets: entries
                .iter()
                .map(|entry| normalize_link_target(entry))
                .filter(|entry| !entry.is_empty())
                .collect(),
        }
    }

    pub fn contains(&self, target: &str) -> bool {
        !self.targets.is_empty() && self.targets.contains(&normalize_link_target(target))
    }
}

/// The comparison form of a link target, applied to both sides so a config
/// entry may be written the way the link is written in a note.
///
/// Drops a `[[...]]` wrapper and a `|display` part, so an entry copied out of
/// a note matches; drops an anchor, a `./` prefix and a note extension, which
/// is what the parser already does to the targets the graph sees; and folds
/// case, because resolution is case-insensitive and an ignore that were not
/// would depend on how each link happened to be capitalised.
fn normalize_link_target(target: &str) -> String {
    let mut target = target.trim();
    if let Some(inner) = target.strip_prefix("[[").and_then(|t| t.strip_suffix("]]")) {
        target = inner;
    }
    if let Some((before, _)) = target.split_once('|') {
        target = before;
    }

    let mut target = strip_anchor(target);
    while let Some(rest) = target.strip_prefix("./") {
        target = rest.to_string();
    }
    if let Some((stem, ext)) = target.rsplit_once('.') {
        if is_note_extension(ext) && !stem.is_empty() {
            target = stem.to_string();
        }
    }
    fold_name(target.trim())
}

#[derive(Debug, Default)]
pub struct LinkGraph {
    pub outgoing: BTreeMap<String, BTreeSet<String>>,
    pub incoming: BTreeMap<String, BTreeSet<String>>,
    pub broken: BTreeMap<String, Vec<String>>,
    pub files: BTreeSet<String>,
}

struct Parsed {
    relative: String,
    links: Vec<ParsedLink>,
    aliases: Vec<String>,
    ids: Vec<String>,
    headings: Vec<String>,
}

#[derive(Debug)]
struct ParsedLink {
    /// Normalized note path. `None` means an anchor in the current note.
    target: Option<String>,
    /// Empty, `#heading`, `#^block-id`, or `^block-id`.
    anchor: String,
}

pub(crate) struct MarkdownLinkOccurrence {
    pub link: RawLink,
    pub target: Option<String>,
}

fn markdown_links_with_known(content: &str, mut known: Vec<String>) -> Vec<MarkdownLinkOccurrence> {
    scan_links(content)
        .into_iter()
        .filter(|link| !(link.embed && link.kind == Kind::Markdown))
        .filter_map(|link| {
            let target = if link.path.is_empty() {
                None
            } else {
                match link.kind {
                    Kind::Wiki => normalize_wikilink_target(&link.path),
                    Kind::Markdown => normalize_markdown_path(&link.path),
                }
            };

            // `parse_note` applies semantic frontmatter rules (for example,
            // a wikilink-shaped YAML tag is not a link). Consume the matching
            // occurrence so this position-preserving scan agrees without
            // losing local anchors, which intentionally have no path.
            if let Some(target) = &target {
                let index = known.iter().position(|known| known == target)?;
                known.remove(index);
            } else if !link.path.is_empty() || link.anchor.is_empty() {
                return None;
            }

            Some(MarkdownLinkOccurrence { link, target })
        })
        .collect()
}

pub(crate) fn markdown_link_occurrences(path: &Path, content: &str) -> Vec<MarkdownLinkOccurrence> {
    let known = parse_note(path, content).links;
    markdown_links_with_known(content, known)
}

fn broken_target(target: Option<&str>, anchor: &str) -> String {
    match target {
        Some(target) => format!("{target}{anchor}"),
        None => anchor.to_string(),
    }
}

fn parse_sources(vault_path: &Path, paths: &[PathBuf]) -> Vec<Parsed> {
    paths
        .par_iter()
        .filter_map(|path| parse_source(vault_path, path))
        .collect()
}

fn parse_source(vault_path: &Path, path: &Path) -> Option<Parsed> {
    let content = crate::note::read_note(path).ok()?;
    let relative = relative_path(vault_path, path);

    if is_org(path) {
        let doc = org::parse_org(&content);
        return Some(Parsed {
            relative,
            links: doc
                .links
                .into_iter()
                .map(|target| ParsedLink {
                    target: Some(target),
                    anchor: String::new(),
                })
                .collect(),
            aliases: doc.aliases,
            ids: doc.ids,
            headings: doc
                .headings
                .into_iter()
                .filter(|h| !h.text.is_empty())
                .map(|h| fold_name(&h.text))
                .collect(),
        });
    }

    let note = parse_note(path, &content);
    Some(Parsed {
        relative,
        links: markdown_links_with_known(&content, note.links)
            .into_iter()
            .map(|occurrence| ParsedLink {
                target: occurrence.target,
                anchor: occurrence.link.anchor,
            })
            .collect(),
        aliases: note.aliases,
        ids: Vec::new(),
        headings: Vec::new(),
    })
}

/// The resolver on its own, for a caller that has to ask whether one target
/// names a real file without needing the whole graph around it.
pub fn build_resolver(config: &Config) -> LinkResolver {
    let listing = list_vault(config);
    let notes = listing.notes(config);
    LinkResolver::from_listing(config, &listing, notes)
}

/// Build the link graph.
pub fn build_link_graph(config: &Config) -> LinkGraph {
    let listing = list_vault(config);
    let notes = listing.notes(config);
    let parsed = parse_sources(&config.vault_path, &notes);
    let resolver = LinkResolver::from_listing(config, &listing, notes);
    // Every note is parsed for its links anyway, so nothing is read twice.
    let _ = resolver.declared.set(DeclaredNames::declared_by(&parsed));
    connect(config, &parsed, &resolver)
}

/// The broken links of `sources` alone, keyed by note.
///
/// Only those notes are parsed. Other notes are opened when one of their
/// links needs an anchor or a declared name, so the cost follows the notes
/// asked about rather than the size of the vault.
pub fn broken_links_in(
    config: &Config,
    listing: &VaultListing,
    sources: &BTreeSet<String>,
) -> BTreeMap<String, Vec<String>> {
    let notes = listing.notes(config);
    let selected: Vec<PathBuf> = notes
        .iter()
        .filter(|path| sources.contains(&relative_path(&config.vault_path, path)))
        .cloned()
        .collect();
    let parsed = parse_sources(&config.vault_path, &selected);
    let resolver = LinkResolver::from_listing(config, listing, notes);
    connect(config, &parsed, &resolver).broken
}

fn connect(config: &Config, parsed: &[Parsed], resolver: &LinkResolver) -> LinkGraph {
    let mut graph = LinkGraph {
        files: parsed.iter().map(|p| p.relative.clone()).collect(),
        ..Default::default()
    };

    let ignored = IgnoredLinks::new(&config.ignore_links);

    for entry in parsed {
        for link in &entry.links {
            let resolved = match link.target.as_deref() {
                Some(target) => resolver.resolve(&entry.relative, target),
                None => Some(entry.relative.clone()),
            };
            match resolved {
                Some(resolved) => {
                    // An anchor-only link is navigation within one note, not
                    // a graph edge. A path-qualified link remains an edge even
                    // when its anchor is missing: the note relation is real.
                    if link.target.is_some() && !resolved.ends_with('/') {
                        graph
                            .outgoing
                            .entry(entry.relative.clone())
                            .or_default()
                            .insert(resolved.clone());
                        graph
                            .incoming
                            .entry(resolved.clone())
                            .or_default()
                            .insert(entry.relative.clone());
                    }
                    if !link.anchor.is_empty()
                        && resolver
                            .missing_anchor_reason(&resolved, &link.anchor)
                            .is_some()
                    {
                        graph
                            .broken
                            .entry(entry.relative.clone())
                            .or_default()
                            .push(broken_target(link.target.as_deref(), &link.anchor));
                    }
                }
                // An unresolved link the config named is not a finding. It
                // still resolves to nothing, so it becomes no edge either.
                _ if link
                    .target
                    .as_deref()
                    .is_some_and(|target| ignored.contains(target)) => {}
                _ => graph
                    .broken
                    .entry(entry.relative.clone())
                    .or_default()
                    .push(broken_target(link.target.as_deref(), &link.anchor)),
            }
        }
    }

    graph
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target_multiset(targets: impl IntoIterator<Item = String>) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for target in targets {
            *counts.entry(target).or_insert(0) += 1;
        }
        counts
    }

    fn note_targets(content: &str) -> BTreeMap<String, usize> {
        target_multiset(parse_note(Path::new("Source.md"), content).links)
    }

    fn occurrence_targets(content: &str) -> BTreeMap<String, usize> {
        target_multiset(scan_links(content).into_iter().filter_map(|link| {
            if link.embed && link.kind == Kind::Markdown {
                return None;
            }
            match link.kind {
                Kind::Wiki => normalize_wikilink_target(&link.path),
                Kind::Markdown => normalize_markdown_path(&link.path),
            }
        }))
    }

    #[test]
    fn generated_markdown_documents_have_matching_link_target_multisets() {
        let features = [
            "[[Plain Target]]",
            "![[Wiki Embed|icon]]",
            "[markdown](Markdown.md)",
            "![markdown embed](Embedded.md)",
            "| [[Table Target|alias]] | [table](Table.md) |",
            "| [[Escaped Pipe\\|alias]] |",
            "[[Bracket Alias|see [1]]]",
            "[[Heading Target#Section]]",
            "[[Block Target^block-id]]",
            "[heading](Anchor.md#Section)",
            "[block](Block.md#^block-id)",
            "[literal caret](caret^name.md)",
            "[encoded hash](a%23b.md)",
            "[encoded percent](a%2523b.md)",
            "`[[Inline Code]] [inline](hidden.md)` and [[Visible Target]]",
            "```md\n[[Fenced Code]]\n[hidden](hidden.md)\n```\n[[After Fence]]",
            r"$$
[1+x](1-x)=1-x^2
$$[[After Display Math]]",
            r"$\text{[[Inline Math]] #math-tag}$ and [[After Inline Math]]",
            "[[#Local Heading]] [local](#here)",
        ];
        let mut state = 0x9e37_79b9_u64;

        for sample in 0..128 {
            let mut order: Vec<usize> = (0..features.len()).collect();
            for index in (1..order.len()).rev() {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                order.swap(index, (state as usize) % (index + 1));
            }

            let mut document = String::new();
            for index in order {
                document.push_str(features[index]);
                document.push('\n');
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                if state.is_multiple_of(4) {
                    document.push_str(features[(state as usize) % features.len()]);
                    document.push('\n');
                }
            }

            assert_eq!(
                note_targets(&document),
                occurrence_targets(&document),
                "generated document {sample}:\n{document}"
            );
        }
    }

    fn ignoring(entries: &[&str]) -> IgnoredLinks {
        IgnoredLinks::new(&entries.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    /// An ignore silences one target, in every form that target can be
    /// written. The forms below are what reaches the graph after parsing:
    /// an alias and an anchor are already gone, a markdown link has lost its
    /// extension, and resolution folds case.
    #[test]
    fn an_ignore_covers_every_way_of_writing_the_same_target() {
        let ignored = ignoring(&["Reading Queue"]);
        for target in [
            "Reading Queue",
            "reading queue",
            "READING QUEUE",
            "Reading Queue.md",
            "./Reading Queue",
            "Reading Queue#2026",
        ] {
            assert!(ignored.contains(target), "should ignore {target:?}");
        }
    }

    /// The entry itself may be written the way the link is written in a note,
    /// since that is what a reader will copy.
    #[test]
    fn an_entry_may_be_written_as_a_link() {
        for entry in ["[[Chores]]", "[[Chores|家事]]", "Chores.md", "  Chores  "] {
            assert!(ignoring(&[entry]).contains("Chores"), "entry {entry:?}");
        }
    }

    /// The failure that matters is an ignore that quietly hides a real broken
    /// link, so matching is on the whole target and nothing else.
    #[test]
    fn an_ignore_does_not_reach_past_the_target_it_names() {
        let ignored = ignoring(&["Reading Queue"]);
        for target in [
            "Reading Queue Archive",
            "Old Reading Queue",
            "Daily",
            "Tasks",
            "Archive/Reading Queue",
            "Reading Queue/Index",
        ] {
            assert!(!ignored.contains(target), "should not ignore {target:?}");
        }
    }

    /// A path-qualified ignore is available by writing the path.
    #[test]
    fn a_path_qualified_entry_matches_that_path() {
        let ignored = ignoring(&["Archive/Old Index"]);
        assert!(ignored.contains("Archive/Old Index"));
        assert!(ignored.contains("archive/old index.md"));
        assert!(!ignored.contains("Old Index"));
    }

    #[test]
    fn without_entries_nothing_is_ignored() {
        let ignored = ignoring(&[]);
        assert!(!ignored.contains("Reading Queue"));
        assert!(!ignored.contains(""));
    }

    /// A dot in a note name is part of the name unless it spells a note
    /// extension, the same rule the markdown-link parser follows.
    #[test]
    fn only_a_note_extension_is_dropped_from_a_target() {
        assert!(ignoring(&["proj.pkm.design"]).contains("proj.pkm.design"));
        assert!(ignoring(&["Notes.org"]).contains("Notes"));
        assert!(!ignoring(&["Report.pdf"]).contains("Report"));
    }

    fn resolver(files: &[&str], targets: &[&str]) -> LinkResolver {
        LinkResolver::new(
            files.iter().map(|file| (*file).to_string()).collect(),
            targets.iter().map(|file| (*file).to_string()).collect(),
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
        )
    }

    fn observed_vault() -> (tempfile::TempDir, LinkResolver) {
        let vault = tempfile::tempdir().unwrap();
        let files = [
            ("Dup2.md", "n\n"),
            ("README.md", "root\n"),
            ("a/b/src.md", "[u](../other/Note.md)\n[w](../../../other/Note.md)\n[[other/Note]]\n"),
            ("a/other/Note.md", "n\n"),
            ("docs/Dup.md", "n\n"),
            ("docs/guide/Dup2.md", "n\n"),
            ("docs/guide/README.md", "guide\n"),
            ("docs/guide/dups.md", "[[Dup]]\n[[Dup3]]\n[[Dup2]]\n"),
            ("docs/guide/index.md", "[readme](README.md)\n[dot](./README.md)\n[up](../README.md)\n[[README]]\n"),
            ("docs/index.md", "[s](sub/a.md)\n"),
            ("docs/sub/a.md", "a\n"),
            ("other/sub/a.md", "a\n"),
            ("sub/Dup.md", "n\n"),
            ("tasks.md", "- [ ] dash\n* [ ] star\n+ [ ] plus\n1. [ ] ordered\n2) [ ] paren\n> - [ ] quote\n> > * [x] quote2\n- [!] bang\n- [ ]\n- [ ] \n-[ ] nospace\n- [ ]nospace2\n  - [/] indented\n\t- [-] tab\n- [ ]\ttabafter\n1.[ ] nodigitspace\n"),
            ("x/other/Note.md", "n\n"),
            ("yy/deep/Dup3.md", "n\n"),
            ("zz/Dup3.md", "n\n"),
        ];
        for (relative, content) in files {
            let path = vault.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let config = Config {
            vault_path: vault.path().to_path_buf(),
            ..Config::default()
        };
        let listing = list_vault(&config);
        let notes = listing.notes(&config);
        let resolver = LinkResolver::from_listing(&config, &listing, notes);
        (vault, resolver)
    }

    fn assert_observed_resolution(source: &str, target: &str, expected: Option<&str>) {
        let (_vault, resolver) = observed_vault();
        assert_eq!(
            resolver.resolve(source, target).as_deref(),
            expected,
            "{source} -> {target}"
        );
    }

    fn resolver_in_temporary_vault(files: &[(&str, &str)]) -> (tempfile::TempDir, LinkResolver) {
        let vault = tempfile::tempdir().unwrap();
        for (relative, content) in files {
            let path = vault.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let config = Config {
            vault_path: vault.path().to_path_buf(),
            ..Config::default()
        };
        let resolver = build_resolver(&config);
        (vault, resolver)
    }

    /// `repair-links` resolves every link on rayon workers, and the first
    /// alias lookup fills the declared names. If that fill ran parallel work
    /// while holding the `OnceLock`, its thread could steal another lookup,
    /// wait on its own initialisation, and hang the whole command.
    #[test]
    fn declared_names_fill_safely_from_parallel_lookups() {
        let notes: Vec<(String, String)> = (0..64)
            .map(|i| (format!("n{i}.md"), format!("---\naliases: [a{i}]\n---\n")))
            .collect();
        let files: Vec<(&str, &str)> = notes
            .iter()
            .map(|(path, body)| (path.as_str(), body.as_str()))
            .collect();

        for _ in 0..50 {
            let (vault, resolver) = resolver_in_temporary_vault(&files);
            let (done, finished) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let pool = rayon::ThreadPoolBuilder::new()
                    .num_threads(8)
                    .build()
                    .unwrap();
                let resolved = pool.install(|| {
                    (0..512)
                        .into_par_iter()
                        .filter(|i| resolver.resolve("x.md", &format!("a{}", i % 64)).is_some())
                        .count()
                });
                let _ = done.send(resolved);
                drop(vault);
            });
            let resolved = finished
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("parallel lookups deadlocked filling the declared names");
            assert_eq!(resolved, 512);
        }
    }

    fn assert_link_resolves_in_temporary_vault(
        files: &[(&str, &str)],
        source: &str,
        raw_link: &str,
        expected: &str,
    ) {
        let mut vault_files = files.to_vec();
        vault_files.push((source, raw_link));
        let (_vault, resolver) = resolver_in_temporary_vault(&vault_files);
        let links = markdown_link_occurrences(std::path::Path::new(source), raw_link);
        assert_eq!(links.len(), 1, "{raw_link}");
        let target = links[0].target.as_deref().unwrap();
        assert_eq!(
            resolver.resolve(source, target).as_deref(),
            Some(expected),
            "{raw_link}"
        );
    }

    #[test]
    fn dotted_note_names_resolve_without_their_extension_in_every_link_form() {
        let target = "Projects/Plan v2.0下書き.md";
        let source =
            "[[Projects/Plan v2.0下書き]]\n[[Plan v2.0下書き]]\n[x](Projects/Plan%20v2.0下書き)\n";
        let (_vault, resolver) =
            resolver_in_temporary_vault(&[(target, "note\n"), ("Index.md", source)]);
        let links = markdown_link_occurrences(std::path::Path::new("Index.md"), source);

        assert_eq!(
            links
                .iter()
                .map(|link| link.target.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("Projects/Plan v2.0下書き"),
                Some("Plan v2.0下書き"),
                Some("Projects/Plan v2.0下書き"),
            ]
        );
        for link in links {
            assert_eq!(
                resolver.resolve("Index.md", link.target.as_deref().unwrap()),
                Some(target.into())
            );
        }
        assert_eq!(
            resolver.resolve_as_path("Index.md", "Projects/Plan v2.0下書き"),
            Some(target.into())
        );
    }

    #[test]
    fn dotted_bare_names_still_prefer_a_longer_match_in_the_source_folder() {
        let target = "Projects/Guide/Deep/Plan v2.0下書き.md";
        let (_vault, resolver) = resolver_in_temporary_vault(&[
            (target, "local\n"),
            ("Archive/Plan v2.0下書き.md", "elsewhere\n"),
            ("Projects/Guide/index.md", "[[Plan v2.0下書き]]\n"),
        ]);

        assert_eq!(
            resolver.resolve("Projects/Guide/index.md", "Plan v2.0下書き"),
            Some(target.into())
        );
    }

    #[test]
    fn dotted_extension_candidates_preserve_recipe_md_and_double_md_targets() {
        let files = ["Papers/Recipe.md", "Notes/Recipe.md.md"];
        let both = resolver(&files, &files);
        assert_eq!(
            both.resolve("Index.md", "Recipe.md"),
            Some("Papers/Recipe.md".into())
        );
        assert_eq!(
            both.resolve("Index.md", "Recipe.md.md"),
            Some("Notes/Recipe.md.md".into())
        );

        let double_only = resolver(&["Notes/Recipe.md.md"], &["Notes/Recipe.md.md"]);
        assert_eq!(
            double_only.resolve("Index.md", "Recipe.md"),
            Some("Notes/Recipe.md.md".into())
        );
    }

    #[test]
    fn html_markdown_link_resolves_to_a_nested_attachment() {
        assert_link_resolves_in_temporary_vault(
            &[("Old/Apps/2019-spring/clock-app/assets/mock.html", "mock")],
            "Old/Apps/2019-spring/clock-app/README.md",
            "[m](assets/mock.html)",
            "Old/Apps/2019-spring/clock-app/assets/mock.html",
        );
    }

    #[test]
    fn json_markdown_link_resolves_to_a_sibling_attachment() {
        assert_link_resolves_in_temporary_vault(
            &[(
                "Old/Apps/2019-spring/clock-app/2019-10-12-result.json",
                "{}",
            )],
            "Old/Apps/2019-spring/clock-app/README.md",
            "[j](2019-10-12-result.json)",
            "Old/Apps/2019-spring/clock-app/2019-10-12-result.json",
        );
    }

    #[test]
    fn bare_html_wikilink_resolves_to_a_same_folder_file() {
        assert_link_resolves_in_temporary_vault(
            &[("Old/Apps/2019-spring/clock-app/floor-plan.html", "diagram")],
            "Old/Apps/2019-spring/clock-app/README.md",
            "[[floor-plan.html]]",
            "Old/Apps/2019-spring/clock-app/floor-plan.html",
        );
    }

    #[test]
    fn markdown_relative_html_link_resolves_from_a_deep_source() {
        assert_link_resolves_in_temporary_vault(
            &[(
                "Projects/assets/garden-redesign/landing-mock/index.html",
                "mock",
            )],
            "Old/Work/2019-q1/x.md",
            "[x](../../../Projects/assets/garden-redesign/landing-mock/index.html)",
            "Projects/assets/garden-redesign/landing-mock/index.html",
        );
    }

    #[test]
    fn embedded_png_wikilink_resolves_to_a_nested_attachment() {
        assert_link_resolves_in_temporary_vault(
            &[("Projects/assets/venn-sketch/circles-v1.png", "image")],
            "Projects/x.md",
            "![[assets/venn-sketch/circles-v1.png]]",
            "Projects/assets/venn-sketch/circles-v1.png",
        );
    }

    #[test]
    fn relative_python_wikilink_resolves_to_a_script() {
        assert_link_resolves_in_temporary_vault(
            &[("scripts/finalize.py", "script")],
            "Projects/x.md",
            "[[../scripts/finalize.py]]",
            "scripts/finalize.py",
        );
    }

    #[test]
    fn directory_link_without_a_trailing_slash_resolves() {
        assert_link_resolves_in_temporary_vault(
            &[("Projects/files/rebuild-index/entry.md", "entry")],
            "Projects/index.md",
            "[files/rebuild-index](files/rebuild-index)",
            "Projects/files/rebuild-index/",
        );
    }

    #[test]
    fn extensionless_file_link_resolves_relative_to_the_source() {
        assert_link_resolves_in_temporary_vault(
            &[("Projects/files/rebuild-index", "#!/bin/sh\n")],
            "Projects/index.md",
            "[files/rebuild-index](files/rebuild-index)",
            "Projects/files/rebuild-index",
        );
    }

    #[test]
    fn obsidian_readme_md_prefers_the_vault_root_exact_path() {
        assert_observed_resolution("docs/guide/index.md", "README.md", Some("README.md"));
    }

    #[test]
    fn obsidian_dot_readme_md_prefers_the_note_relative_path() {
        assert_observed_resolution(
            "docs/guide/index.md",
            "./README.md",
            Some("docs/guide/README.md"),
        );
    }

    #[test]
    fn obsidian_parent_readme_does_not_fall_back_to_a_root_basename() {
        assert_observed_resolution("docs/guide/index.md", "../README.md", None);
    }

    #[test]
    fn obsidian_bare_readme_prefers_the_vault_root_exact_path() {
        assert_observed_resolution("docs/guide/index.md", "README", Some("README.md"));
    }

    #[test]
    fn obsidian_path_suffix_prefers_the_source_folder_prefix() {
        assert_observed_resolution("docs/index.md", "sub/a.md", Some("docs/sub/a.md"));
    }

    #[test]
    fn obsidian_parent_path_resolves_the_note_relative_match() {
        assert_observed_resolution("a/b/src.md", "../other/Note.md", Some("a/other/Note.md"));
    }

    #[test]
    fn obsidian_parent_overflow_clamps_before_suffix_matching() {
        assert_observed_resolution(
            "a/b/src.md",
            "../../../other/Note.md",
            Some("a/other/Note.md"),
        );
    }

    #[test]
    fn obsidian_path_without_extension_uses_the_matching_path_suffix() {
        assert_observed_resolution("a/b/src.md", "other/Note", Some("a/other/Note.md"));
    }

    #[test]
    fn obsidian_bare_duplicate_uses_the_shortest_matching_path() {
        assert_observed_resolution("docs/guide/dups.md", "Dup", Some("sub/Dup.md"));
    }

    #[test]
    fn obsidian_deep_duplicate_uses_the_shortest_matching_path() {
        assert_observed_resolution("docs/guide/dups.md", "Dup3", Some("zz/Dup3.md"));
    }

    #[test]
    fn obsidian_bare_duplicate_prefers_the_exact_vault_root_path() {
        assert_observed_resolution("docs/guide/dups.md", "Dup2", Some("Dup2.md"));
    }

    #[test]
    fn obsidian_leading_slash_path_is_unresolved_when_root_path_is_absent() {
        assert_observed_resolution("docs/index.md", "/sub/a.md", None);
    }

    #[test]
    fn obsidian_leading_slash_bare_name_is_unresolved_without_root_match() {
        assert_observed_resolution("a/b/src.md", "/Note", None);
    }

    #[test]
    fn obsidian_prefers_a_folder_match_over_a_shorter_suffix() {
        let vault = tempfile::tempdir().unwrap();
        for relative in [
            "z/docs/guide/dups.md",
            "z/docs/guide/deep/Dup.md",
            "a/Dup.md",
        ] {
            let path = vault.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "\n").unwrap();
        }
        let config = Config {
            vault_path: vault.path().to_path_buf(),
            ..Config::default()
        };
        let listing = list_vault(&config);
        let resolver = LinkResolver::from_listing(&config, &listing, listing.notes(&config));
        assert_eq!(
            resolver.resolve("z/docs/guide/dups.md", "Dup").as_deref(),
            Some("z/docs/guide/deep/Dup.md")
        );
    }

    #[test]
    fn path_qualified_links_do_not_fall_back_to_an_unrelated_basename() {
        let vault = tempfile::tempdir().unwrap();
        for relative in ["x/source.md", "y/Note.md"] {
            let path = vault.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "\n").unwrap();
        }
        let config = Config {
            vault_path: vault.path().to_path_buf(),
            ..Config::default()
        };
        let listing = list_vault(&config);
        let resolver = LinkResolver::from_listing(&config, &listing, listing.notes(&config));
        assert_eq!(resolver.resolve("x/source.md", "x/Note"), None);
    }

    /// macOS file names can arrive decomposed (NFD) while a link typed in
    /// Obsidian is composed (NFC). Both spell the same name, so resolution
    /// and ignores treat them as one, whichever side is decomposed.
    #[test]
    fn composed_and_decomposed_names_resolve_to_each_other() {
        let nfd = "Projects/ガイド/データ.md";
        let decomposed: String = nfd
            .chars()
            .flat_map(|c| match c {
                'ガ' => vec!['カ', '\u{3099}'],
                'デ' => vec!['テ', '\u{3099}'],
                other => vec![other],
            })
            .collect();
        assert_ne!(decomposed, nfd);

        let on_disk_nfd = resolver(&[decomposed.as_str()], &[decomposed.as_str()]);
        assert_eq!(
            on_disk_nfd.resolve("a.md", "データ"),
            Some(decomposed.clone())
        );
        assert_eq!(
            on_disk_nfd.resolve("a.md", "Projects/ガイド/データ"),
            Some(decomposed.clone())
        );

        let on_disk_nfc = resolver(&[nfd], &[nfd]);
        let link_nfd = decomposed.trim_end_matches(".md");
        assert_eq!(on_disk_nfc.resolve("a.md", link_nfd), Some(nfd.to_string()));

        assert!(ignoring(&["データ"]).contains("テ\u{3099}ータ"));
    }

    #[test]
    fn path_targets_try_vault_root_then_referring_note_directory() {
        let resolver = resolver(
            &["Source.md", "research/index.md", "research/survey/foo.md"],
            &["Source.md", "research/index.md", "research/survey/foo.md"],
        );

        assert_eq!(
            resolver.resolve("Source.md", "Source.md"),
            Some("Source.md".into())
        );
        assert_eq!(
            resolver.resolve("research/index.md", "survey/foo.md"),
            Some("research/survey/foo.md".into())
        );
    }

    #[test]
    fn relative_parent_targets_clamp_at_the_vault_root() {
        let relative = resolver(
            &["research/survey/index.md", "research/papers/foo/summary.md"],
            &["research/survey/index.md", "research/papers/foo/summary.md"],
        );
        assert_eq!(
            relative.resolve("research/survey/index.md", "../papers/foo/summary.md"),
            Some("research/papers/foo/summary.md".into())
        );

        let outside = resolver(&["outside.md"], &["outside.md"]);
        assert_eq!(
            outside.resolve("index.md", "../outside.md"),
            Some("outside.md".into())
        );
        assert_eq!(
            outside.resolve("index.md", "/outside.md"),
            Some("outside.md".into())
        );
    }

    #[test]
    fn a_name_written_with_md_finds_the_note_wherever_it_lives() {
        let files = [
            "Papers/Recipe.md",
            "Notes/Report.md.md",
            "Papers/diagram.png",
        ];
        let resolver = resolver(&files[..2], &files);
        for target in ["Recipe.md", "Recipe.MD"] {
            assert_eq!(
                resolver.resolve("Index.md", target),
                Some("Papers/Recipe.md".into())
            );
        }
        assert_eq!(
            resolver.resolve("Index.md", "Report.md.md"),
            Some("Notes/Report.md.md".into())
        );
        for target in [
            "Recipe.mdx",
            "Recipe.png",
            "Recipe.md.bak",
            "Report.md.md.md",
        ] {
            assert_eq!(resolver.resolve("Index.md", target), None, "{target}");
        }
    }

    #[test]
    fn extensionless_note_targets_follow_pkms_extension_priority() {
        let files = ["Notes/Topic.org", "Notes/Topic.markdown", "Notes/Topic.mdx"];
        let all_extensions = resolver(&files, &files);
        assert_eq!(
            all_extensions.resolve("Index.md", "Topic"),
            Some("Notes/Topic.org".into())
        );

        let with_markdown = resolver(&[files[1], files[2]], &[files[1], files[2]]);
        assert_eq!(
            with_markdown.resolve("Index.md", "Topic"),
            Some("Notes/Topic.markdown".into())
        );

        let with_mdx = resolver(&[files[2]], &[files[2]]);
        assert_eq!(
            with_mdx.resolve("Index.md", "Topic"),
            Some("Notes/Topic.mdx".into())
        );

        let with_md = resolver(
            &["Notes/Topic.md", files[0], files[1], files[2]],
            &["Notes/Topic.md", files[0], files[1], files[2]],
        );
        assert_eq!(
            with_md.resolve("Index.md", "Topic"),
            Some("Notes/Topic.md".into())
        );
    }

    #[test]
    fn a_bare_md_suffix_can_name_a_note_with_another_extension() {
        let resolver = resolver(&["Papers/Recipe.org"], &["Papers/Recipe.org"]);
        assert_eq!(
            resolver.resolve("Index.md", "Recipe.md"),
            Some("Papers/Recipe.org".into())
        );
    }

    #[test]
    fn an_exact_alias_is_still_available_as_a_pkm_extension() {
        let aliases = [("folder/alias".into(), "The/Alias.md".into())]
            .into_iter()
            .collect();
        let resolver = LinkResolver::new(
            ["The/Alias.md".into()].into_iter().collect(),
            ["The/Alias.md".into()].into_iter().collect(),
            aliases,
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert_eq!(
            resolver.resolve("Index.md", "folder/Alias"),
            Some("The/Alias.md".into())
        );
    }

    #[test]
    fn path_only_resolution_does_not_disagree_with_selected_extension_candidates() {
        let files = ["Foo.org", "docs/Foo.md"];
        let resolver = resolver(&files, &files);
        assert_eq!(
            resolver.resolve("docs/index.md", "Foo"),
            Some("docs/Foo.md".into())
        );
        assert_eq!(resolver.resolve_as_path("docs/index.md", "Foo"), None);
    }

    #[test]
    fn excluded_notes_and_leaf_files_are_resolvable_without_note_stems() {
        let resolver = resolver(
            &["Source.md"],
            &[
                "Source.md",
                "logs/Excluded.md",
                "assets/paper.pdf",
                "assets/paper.txt",
                "assets/financials.json",
            ],
        );
        assert_eq!(
            resolver.resolve("Source.md", "logs/Excluded"),
            Some("logs/Excluded.md".into())
        );
        assert_eq!(
            resolver.resolve("Source.md", "assets/paper.pdf"),
            Some("assets/paper.pdf".into())
        );
        assert_eq!(
            resolver.resolve("Source.md", "assets/paper.txt"),
            Some("assets/paper.txt".into())
        );
        assert_eq!(
            resolver.resolve("Source.md", "assets/financials.json"),
            Some("assets/financials.json".into())
        );
        assert_eq!(resolver.resolve("Source.md", "paper"), None);
    }
}

//! Command implementations.

use std::collections::BTreeMap;

use anyhow::{anyhow, Result};
use serde_json::json;

use crate::graph::{build_link_graph, build_resolver, markdown_link_occurrences};
use crate::note::parse_note;
use crate::org::org_links;
use crate::output::print_json;
use crate::parser::{extract_links, fold_name, mask_noncontent};
use crate::repair;
use crate::vault::{all_notes, is_note_extension, is_org, relative_path, resolve_path, Config};

/// The lines around a match, as `-A`/`-B` ask for. `line` is 1-based.
pub fn context_window(lines: &[&str], line: usize, before: usize, after: usize) -> Option<String> {
    (before > 0 || after > 0).then(|| {
        let start = (line - 1).saturating_sub(before);
        let end = (line + after).min(lines.len());
        lines[start..end].join("\n")
    })
}

fn backlink_entry(
    source: &str,
    lines: &[&str],
    line: usize,
    before: usize,
    after: usize,
) -> serde_json::Value {
    let mut entry = json!({"source": source, "line": line});
    if let Some(context) = context_window(lines, line, before, after) {
        entry["context"] = json!(context);
    }
    entry
}

fn folded_note_path(target: &str) -> String {
    let mut target = target.trim();
    while let Some(rest) = target.strip_prefix("./") {
        target = rest;
    }
    if let Some((stem, extension)) = target.rsplit_once('.') {
        if is_note_extension(extension) {
            target = stem;
        }
    }
    fold_name(target)
}

fn unresolved_backlink_matches(requested: &str, candidate: &str) -> bool {
    let requested = folded_note_path(requested);
    let candidate = folded_note_path(candidate);
    if requested.contains('/') {
        candidate.contains('/') && requested == candidate
    } else {
        requested == candidate.rsplit('/').next().unwrap_or(&candidate)
    }
}

pub fn links(config: &Config, file: &str, format: &str, before: usize, after: usize) -> Result<()> {
    let path = resolve_path(&config.vault_path, file);
    if !path.exists() {
        return Err(anyhow!("File not found: {}", path.display()));
    }

    let content = crate::note::read_note(&path)?;
    // Scan masked lines so a link inside a code fence or a %%comment%% is not
    // reported; masking preserves line numbers.
    let masked = mask_noncontent(&content);

    let lines: Vec<&str> = content.lines().collect();
    let mut results = Vec::new();
    for (index, line) in masked.lines().enumerate() {
        for target in extract_links(line) {
            let mut entry = json!({"target": target, "line": index + 1});
            if let Some(context) = context_window(&lines, index + 1, before, after) {
                entry["context"] = json!(context);
            }
            results.push(entry);
        }
    }

    match format {
        "json" => print_json(&serde_json::Value::Array(results)),
        "paths" => {
            let mut seen = std::collections::BTreeSet::new();
            for r in &results {
                let target = r["target"].as_str().unwrap_or_default();
                if seen.insert(target.to_string()) {
                    println!("{target}");
                }
            }
        }
        _ => {
            for r in &results {
                println!("\n{} (line {})", r["target"].as_str().unwrap(), r["line"]);
                if let Some(context) = r["context"].as_str() {
                    context.split('\n').for_each(|l| println!("  {l}"));
                }
            }
        }
    }
    Ok(())
}

pub fn backlinks(
    config: &Config,
    file: &str,
    format: &str,
    before: usize,
    after: usize,
) -> Result<()> {
    let path = resolve_path(&config.vault_path, file);
    let target_exists = path.is_file();
    let relative = relative_path(&config.vault_path, &path);
    let resolver = build_resolver(config);

    let mut results = Vec::new();
    for source in all_notes(config) {
        let Ok(content) = crate::note::read_note(&source) else {
            continue;
        };
        let lines: Vec<&str> = content.lines().collect();
        let source_relative = relative_path(&config.vault_path, &source);

        if is_org(&source) {
            for occurrence in org_links(&content) {
                let resolved = resolver.resolve(&source_relative, &occurrence.target);
                if resolved.as_deref() == Some(relative.as_str())
                    || (!target_exists
                        && resolved.is_none()
                        && unresolved_backlink_matches(&relative, &occurrence.target))
                {
                    results.push(backlink_entry(
                        &source_relative,
                        &lines,
                        occurrence.line,
                        before,
                        after,
                    ));
                }
            }
            continue;
        }

        let mut occurrences = markdown_link_occurrences(&source, &content);
        occurrences.sort_by_key(|occurrence| occurrence.link.range.start);
        let mut previous_offset = 0;
        let mut line = 1;
        for occurrence in occurrences {
            let offset = occurrence.link.range.start;
            line += content[previous_offset..offset].matches('\n').count();
            previous_offset = offset;

            let Some(candidate) = occurrence.target.as_deref() else {
                continue;
            };
            let resolved = resolver.resolve(&source_relative, candidate);
            if resolved.as_deref() == Some(relative.as_str())
                || (!target_exists
                    && resolved.is_none()
                    && unresolved_backlink_matches(&relative, candidate))
            {
                results.push(backlink_entry(
                    &source_relative,
                    &lines,
                    line,
                    before,
                    after,
                ));
            }
        }
    }

    match format {
        "json" => print_json(&serde_json::Value::Array(results)),
        "paths" => {
            let mut seen = std::collections::BTreeSet::new();
            for r in &results {
                let source = r["source"].as_str().unwrap_or_default();
                if seen.insert(source.to_string()) {
                    println!("{source}");
                }
            }
        }
        _ => {
            for r in &results {
                println!("\n{} (line {})", r["source"].as_str().unwrap(), r["line"]);
                if let Some(context) = r["context"].as_str() {
                    context.split('\n').for_each(|l| println!("  {l}"));
                }
            }
        }
    }
    Ok(())
}

pub fn orphans(config: &Config, format: &str, include_special: bool) -> Result<()> {
    let graph = build_link_graph(config);

    // A folder of templates is not special by name: a vault that does not
    // want its templates counted excludes them in `pkm.yaml`, the
    // same way it hides any other subtree. Only hidden files are dropped
    // here, and `--include-special` is what asks for them back.
    let orphans: Vec<String> = graph
        .files
        .iter()
        .filter(|f| include_special || !f.starts_with('.'))
        .filter(|f| graph.incoming.get(*f).is_none_or(|i| i.is_empty()))
        .cloned()
        .collect();

    match format {
        "json" => print_json(&json!(orphans)),
        "paths" => orphans.iter().for_each(|f| println!("{f}")),
        _ => {
            println!("Found {} orphan notes:\n", orphans.len());
            orphans.iter().for_each(|f| println!("  {f}"));
        }
    }
    Ok(())
}

pub fn hubs(config: &Config, limit: usize, format: &str) -> Result<()> {
    let graph = build_link_graph(config);

    let mut ranked: Vec<(String, usize)> = graph
        .incoming
        .iter()
        // Excluded notes and attachment files are valid leaf targets in the
        // resolver, but they are not part of pkm's note graph for
        // reporting purposes. Keep hubs a ranking of queryable notes.
        .filter(|(file, _)| graph.files.contains(*file))
        .map(|(file, sources)| (file.clone(), sources.len()))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(limit);

    match format {
        "json" => print_json(&json!(ranked
            .iter()
            .map(|(f, c)| json!({"file": f, "incoming_links": c}))
            .collect::<Vec<_>>())),
        "paths" => ranked.iter().for_each(|(f, _)| println!("{f}")),
        _ => {
            println!("Top {} hub notes:\n", ranked.len());
            for (file, count) in &ranked {
                println!("  {count:3} links <- {file}");
            }
        }
    }
    Ok(())
}

/// Apply the same ordered policies as ordinary lint, including metadata and
/// graph predicates. Build each source record at most once.
fn filter_broken_links(config: &Config, occurrences: &mut Vec<repair::Occurrence>) -> Result<()> {
    let graph_needed = config
        .lint_paths
        .iter()
        .filter(|p| p.rules.contains_key("broken-links"))
        .flat_map(|p| &p.predicates)
        .any(|p| crate::query::GRAPH_FIELDS.contains(&p.field.as_str()));
    let graph = graph_needed.then(|| build_link_graph(config));
    let today = chrono::Local::now();
    let mut rules = BTreeMap::new();
    for occurrence in occurrences.iter() {
        let source = &occurrence.source;
        if rules.contains_key(source) {
            continue;
        }
        let needs_record = config.lint_paths.iter().any(|p| {
            p.rules.contains_key("broken-links")
                && !p.predicates.is_empty()
                && p.path.is_match(source)
        });
        let record = if needs_record {
            Some(
                crate::query::build_record(
                    &config.vault_path.join(source),
                    source,
                    graph.as_ref(),
                    today,
                )
                .ok_or_else(|| anyhow!("cannot read note for lint filter: {source}"))?,
            )
        } else {
            None
        };
        let (rule, _) =
            crate::notes_cmd::effective_lint_rule(config, "broken-links", source, record.as_ref());
        rules.insert(source.clone(), rule);
    }
    occurrences.retain(|o| {
        let rule = &rules[&o.source];
        rule.enabled
            && rule.matches(&o.source)
            && rule
                .broken_pattern
                .as_ref()
                .is_none_or(|p| p.is_match(&o.target))
    });
    Ok(())
}

/// `broken-links` reports occurrences, not names.
///
/// A target on its own says a link is broken; it does not say where, how it
/// was written, or whether anything on disk could settle what it meant. All
/// three are what a caller needs to act, so the JSON is one record per
/// occurrence, carrying the position, the text as written, and the candidates
/// `repair-links` would consider. The two commands read the same scan, so they
/// agree about what is broken before lint filtering.
pub fn broken_links(config: &Config, format: &str, all: bool) -> Result<()> {
    let mut occurrences = repair::scan(config);
    if !all {
        filter_broken_links(config, &mut occurrences)?;
    }
    let files: std::collections::BTreeSet<&str> =
        occurrences.iter().map(|o| o.source.as_str()).collect();

    match format {
        "json" => print_json(&json!(occurrences
            .iter()
            .map(|o| repair::occurrence_json(o, false))
            .collect::<Vec<_>>())),
        "paths" => files.iter().for_each(|f| println!("{f}")),
        _ => {
            if occurrences.is_empty() {
                println!("No broken links found!");
                return Ok(());
            }
            println!(
                "Found {} broken links in {} files:\n",
                occurrences.len(),
                files.len()
            );
            let mut current = "";
            for occurrence in &occurrences {
                if occurrence.source != current {
                    current = &occurrence.source;
                    println!("  {current}:");
                }
                println!(
                    "    {}: {} ({}, {})",
                    occurrence.line, occurrence.raw, occurrence.reason, occurrence.status
                );
            }
            let counts = repair::counts(&occurrences);
            println!(
                "\n{} could be repaired safely; see `pkm repair-links --dry-run`.",
                counts[repair::SAFE]
            );
        }
    }
    Ok(())
}

pub fn tags(config: &Config, file: Option<&str>, find: Option<&str>, format: &str) -> Result<()> {
    if let Some(needle) = find {
        let mut matched = Vec::new();
        for path in all_notes(config) {
            let Ok(content) = crate::note::read_note(&path) else {
                continue;
            };
            if parse_note(&path, &content).tags.iter().any(|t| t == needle) {
                matched.push(relative_path(&config.vault_path, &path));
            }
        }
        matched.sort();
        match format {
            "json" => print_json(&json!(matched)),
            _ => matched.iter().for_each(|f| println!("{f}")),
        }
        return Ok(());
    }

    if let Some(file) = file {
        let path = resolve_path(&config.vault_path, file);
        let content = crate::note::read_note(&path)?;
        let tags = parse_note(&path, &content).tags;
        match format {
            "json" => print_json(&json!(tags)),
            _ => tags.iter().for_each(|t| println!("{t}")),
        }
        return Ok(());
    }

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for path in all_notes(config) {
        let Ok(content) = crate::note::read_note(&path) else {
            continue;
        };
        for tag in parse_note(&path, &content).tags {
            *counts.entry(tag).or_insert(0) += 1;
        }
    }

    match format {
        "json" => print_json(&json!(counts)),
        _ => {
            let mut ranked: Vec<_> = counts.into_iter().collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (tag, count) in ranked {
                println!("{tag} ({count})");
            }
        }
    }
    Ok(())
}

use std::{collections::BTreeSet, fs, path::Path};

fn walk(dir: &Path, out: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let e = entry.unwrap();
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(fs::read_to_string(&p).unwrap());
        }
    }
}

fn extract_keys(src: &str) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let patterns =
        ["i18n::t!(\"", "monk_t!(\"", "i18n::lookup(\"", "i18n::render(\"", "crate::i18n::t!(\""];
    for pat in patterns {
        let mut rest = src;
        while let Some(i) = rest.find(pat) {
            let start = i + pat.len();
            let tail = &rest[start..];
            if let Some(end) = tail.find('"') {
                let key = &tail[..end];
                if key.contains('.') && !key.contains('{') {
                    keys.insert(key.to_string());
                }
                rest = &tail[end + 1..];
            } else {
                break;
            }
        }
    }
    keys
}

fn dynamic_prefixes() -> &'static [&'static str] {
    &["tui.menu.", "popover."]
}

#[test]
fn every_used_i18n_key_exists_in_all_locales() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut sources = Vec::new();
    walk(&root.join("src"), &mut sources);

    let mut used: BTreeSet<String> = BTreeSet::new();
    for s in &sources {
        used.extend(extract_keys(s));
    }
    assert!(!used.is_empty(), "no i18n keys discovered — regex likely broken");

    let en = fs::read_to_string(root.join("locales/en.yml")).unwrap();
    let ru = fs::read_to_string(root.join("locales/ru.yml")).unwrap();
    let en_keys = parse_locale(&en);
    let ru_keys = parse_locale(&ru);

    let mut missing: Vec<String> = Vec::new();
    for k in &used {
        if !en_keys.contains(k) {
            missing.push(format!("en: {k}"));
        }
        if !ru_keys.contains(k) {
            missing.push(format!("ru: {k}"));
        }
    }
    assert!(missing.is_empty(), "missing i18n keys:\n  {}", missing.join("\n  "));

    let dyn_prefixes = dynamic_prefixes();
    let mut unused: Vec<String> = Vec::new();
    for k in &en_keys {
        if used.contains(k) {
            continue;
        }
        if dyn_prefixes.iter().any(|p| k.starts_with(p)) {
            continue;
        }
        if k.starts_with("onboarding.")
            || k.starts_with("errors.")
            || k.starts_with("status.")
            || k.starts_with("hard.")
            || k.starts_with("panic.")
            || k.starts_with("common.")
            || k.starts_with("tui.help.")
            || k.starts_with("setup.")
            || k.starts_with("tui.menu_hint.")
            || k.starts_with("tui.editor_field.")
            || k.starts_with("tui.editor_field_help.")
            || k.starts_with("tui.settings_field.")
            || k.starts_with("tui.settings_field_help.")
            || k.starts_with("tui.companion.")
            || k == "tui.narrow_terminal"
        {
            continue;
        }
        unused.push(k.clone());
    }
    assert!(
        unused.is_empty(),
        "unused i18n keys in en.yml (add to ignore list or remove):\n  {}",
        unused.join("\n  ")
    );

    let only_en: Vec<_> = en_keys.difference(&ru_keys).cloned().collect();
    let only_ru: Vec<_> = ru_keys.difference(&en_keys).cloned().collect();
    assert!(
        only_en.is_empty() && only_ru.is_empty(),
        "locale key drift — en-only: {only_en:?}, ru-only: {only_ru:?}"
    );
}

fn parse_locale(yaml: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    for raw in yaml.lines() {
        if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        while stack.last().map(|(i, _)| *i >= indent).unwrap_or(false) {
            stack.pop();
        }
        let line = raw.trim();
        let Some(idx) = line.find(':') else { continue };
        let k = line[..idx].trim();
        let v = line[idx + 1..].trim();
        if k.starts_with('_') {
            continue;
        }
        if v.is_empty() {
            stack.push((indent, k.to_string()));
        } else {
            let prefix = stack.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(".");
            let full = if prefix.is_empty() { k.to_string() } else { format!("{prefix}.{k}") };
            out.insert(full);
        }
    }
    out
}

#[test]
fn placeholders_use_the_percent_form() {
    for file in ["locales/en.yml", "locales/ru.yml"] {
        let text = fs::read_to_string(file).unwrap();
        for (n, line) in text.lines().enumerate() {
            let bytes = line.as_bytes();
            for (i, &b) in bytes.iter().enumerate() {
                if b != b'{' || (i > 0 && bytes[i - 1] == b'%') {
                    continue;
                }
                let tail = &line[i + 1..];
                let Some(end) = tail.find('}') else { continue };
                let name = &tail[..end];
                let is_placeholder =
                    !name.is_empty() && name.bytes().all(|c| c.is_ascii_lowercase() || c == b'_');
                assert!(
                    !is_placeholder,
                    "{file}:{}: `{{{name}}}` is printed literally — rust-i18n fills only `%{{{name}}}`",
                    n + 1
                );
            }
        }
    }
}

/// The popover's page reads its words through `t("key")`, served from the
/// `popover.` section at runtime, so the Rust-side scan above cannot see them.
#[test]
fn every_popover_page_key_exists_in_all_locales() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let page = fs::read_to_string(root.join("src/menubar/popover.html")).unwrap();
    let mut keys = BTreeSet::new();
    let mut rest = page.as_str();
    while let Some(i) = rest.find("t(\"") {
        let standalone = rest[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
        let tail = &rest[i + 3..];
        let Some(end) = tail.find('"') else { break };
        if standalone {
            keys.insert(format!("popover.{}", &tail[..end]));
        }
        rest = &tail[end + 1..];
    }
    assert!(keys.len() > 10, "no popover keys discovered — scan likely broken");

    let en = parse_locale(&fs::read_to_string(root.join("locales/en.yml")).unwrap());
    let ru = parse_locale(&fs::read_to_string(root.join("locales/ru.yml")).unwrap());
    let missing: Vec<_> = keys
        .iter()
        .flat_map(|k| {
            [("en", &en), ("ru", &ru)]
                .into_iter()
                .filter(|(_, set)| !set.contains(k))
                .map(move |(lang, _)| format!("{lang}: {k}"))
        })
        .collect();
    assert!(missing.is_empty(), "popover keys missing:\n  {}", missing.join("\n  "));
}

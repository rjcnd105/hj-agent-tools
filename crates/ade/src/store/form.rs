//! Immutable-body form responses (`form.json`), inspired by PMD `%PMD:form` + `pmd fill`.
//!
//! Filling or submitting answers updates only `<artifact>/form.json`, leaving
//! `report.ade.md` and the published revision number completely untouched.
//! Never silently overwrites corrupted `form.json`, isolates answers across
//! incompatible form schema changes, and clears `submitted_ms` on post-submit edits.

use super::{artifact, lock, read_json, read_meta, read_revision, revision_path, write_json};
use crate::model::{BlockData, Document, FormField, FormFieldKind};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::Path};

const FORM_FILE: &str = "form.json";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct FormState {
    pub version: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schema_hash: String,
    pub updated_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_ms: Option<i64>,
    #[serde(default)]
    pub answers: BTreeMap<String, FormAnswer>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum FormAnswer {
    Single(String),
    Multi(Vec<String>),
}

impl FormAnswer {
    pub fn display_value(&self) -> String {
        match self {
            Self::Single(s) => s.clone(),
            Self::Multi(items) => items.join(", "),
        }
    }
}

pub fn load(dir: &Path) -> Result<FormState> {
    let path = dir.join(FORM_FILE);
    match std::fs::metadata(&path) {
        Ok(_) => read_json(&path).with_context(|| format!("corrupted or unreadable {}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(FormState::default()),
        Err(e) => Err(e).with_context(|| format!("stat {}", path.display())),
    }
}

pub fn view_state(dir: &Path, doc: &Document) -> Option<FormState> {
    let fields = collect_fields(doc);
    if fields.is_empty() {
        return None;
    }
    let expected_hash = form_schema_hash(&fields);
    let mut state = load(dir).ok()?;
    if state.schema_hash != expected_hash {
        state = reconcile_answers(state, &fields, &expected_hash);
    }
    Some(state)
}

pub fn read(root: &Path, id: &str) -> Result<FormState> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, false)?;
    let _ = read_meta(&dir, id)?;
    load(&dir)
}

/// Fill one or more `name=value` entries against the artifact's `::form` blocks.
/// An empty value (`name=`) clears that field. `submit = true` validates required
/// choice fields and records `submitted_ms`; non-submit edits invalidate `submitted_ms`.
pub fn fill(
    root: &Path,
    id: &str,
    entries: &[(String, String)],
    submit: bool,
) -> Result<FormState> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, true)?;
    let meta = read_meta(&dir, id)?;
    let (doc, _) = read_revision(&revision_path(&dir, &meta), Some(&meta.report_sha256))?;
    let fields = collect_fields(&doc);
    ensure!(
        !fields.is_empty(),
        "report {id} has no ::form fields to fill"
    );

    let schema_hash = form_schema_hash(&fields);
    let mut state = load(&dir)?;
    if state.schema_hash != schema_hash {
        state = reconcile_answers(state, &fields, &schema_hash);
    }

    let now = jiff::Timestamp::now().as_millisecond();
    state.version = meta.row.version;
    state.schema_hash = schema_hash;
    state.updated_ms = now;

    let mut mutated = false;
    for (name, raw_value) in entries {
        let field = fields
            .get(name.as_str())
            .with_context(|| format!("unknown form field `{name}`"))?;
        let trimmed = raw_value.trim();
        if trimmed.is_empty() {
            if state.answers.remove(name).is_some() {
                mutated = true;
            }
            continue;
        }
        let next = match field.kind {
            FormFieldKind::Choice => {
                let matched = resolve_option(field, trimmed)?;
                FormAnswer::Single(matched.to_owned())
            }
            FormFieldKind::Check => {
                if field.options.is_empty() {
                    let norm = match trimmed {
                        "yes" | "true" | "1" => "yes",
                        "no" | "false" | "0" => "no",
                        _ => bail!("checkbox `{name}` expects yes or no, got `{trimmed}`"),
                    };
                    FormAnswer::Single(norm.into())
                } else {
                    let mut picked = Vec::new();
                    for part in trimmed.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        let matched = resolve_option(field, part)?;
                        if !picked.iter().any(|p| p == matched) {
                            picked.push(matched.to_owned());
                        }
                    }
                    if picked.is_empty() {
                        if state.answers.remove(name).is_some() {
                            mutated = true;
                        }
                        continue;
                    }
                    FormAnswer::Multi(picked)
                }
            }
            FormFieldKind::Field => {
                let normalized = trimmed.replace("\r\n", "\n").replace('\r', "\n");
                FormAnswer::Single(normalized)
            }
        };
        if state.answers.get(name) != Some(&next) {
            state.answers.insert(name.clone(), next);
            mutated = true;
        }
    }

    if submit {
        let missing: Vec<&str> = fields
            .values()
            .filter(|f| f.kind == FormFieldKind::Choice && !state.answers.contains_key(&f.name))
            .map(|f| f.name.as_str())
            .collect();
        ensure!(
            missing.is_empty(),
            "cannot submit form with unanswered choice field(s): {}",
            missing.join(", ")
        );
        state.submitted_ms = Some(now);
    } else if mutated {
        state.submitted_ms = None;
    }

    write_json(&dir.join(FORM_FILE), &state)?;
    Ok(state)
}

fn resolve_option<'a>(field: &'a FormField, input: &str) -> Result<&'a str> {
    if let Some(opt) = field.options.iter().find(|o| o.value == input) {
        return Ok(&opt.value);
    }
    let label_hits: Vec<_> = field.options.iter().filter(|o| o.label == input).collect();
    if label_hits.len() == 1 {
        return Ok(&label_hits[0].value);
    }
    let valid = field
        .options
        .iter()
        .map(|o| o.value.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    bail!(
        "invalid option `{input}` for `{}`; valid options: {valid}",
        field.name
    )
}

fn reconcile_answers(
    prev: FormState,
    _fields: &BTreeMap<&str, &FormField>,
    new_hash: &str,
) -> FormState {
    // When the form schema hash changes (question, option label/desc, or field set changed),
    // discard stale answers rather than carrying old votes onto modified meanings.
    FormState {
        version: prev.version,
        schema_hash: new_hash.to_owned(),
        updated_ms: prev.updated_ms,
        submitted_ms: None,
        answers: BTreeMap::new(),
    }
}

fn form_schema_hash(fields: &BTreeMap<&str, &FormField>) -> String {
    let mut h = Sha256::new();
    for (name, f) in fields {
        h.update(name.as_bytes());
        h.update(b":");
        h.update(format!("{:?}", f.kind).as_bytes());
        h.update(b":");
        h.update(f.label.raw.as_bytes());
        for o in &f.options {
            h.update(b"|");
            h.update(o.value.as_bytes());
            h.update(b"=");
            h.update(o.label.as_bytes());
            if let Some(d) = &o.desc {
                h.update(b"~");
                h.update(d.as_bytes());
            }
        }
        h.update(b"\n");
    }
    super::hex_lower(&h.finalize())[..16].to_owned()
}

pub(super) fn collect_fields(doc: &Document) -> BTreeMap<&str, &FormField> {
    let mut out = BTreeMap::new();
    for block in doc.blocks() {
        if let BlockData::Form { fields } = &block.data {
            for f in fields {
                out.insert(f.name.as_str(), f);
            }
        }
    }
    out
}

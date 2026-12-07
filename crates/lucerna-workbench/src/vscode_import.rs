//! Imports supported settings from Visual Studio Code's `settings.json`
//! into Lucerna's user `settings.json` without losing existing comments,
//! formatting, or `[language]` overrides. Pure I/O and data: no GPUI.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use lucerna_settings::{SettingsError, default_setting_keys, parse_jsonc_object};
use serde_json::{Map, Value, json};

use crate::config_files::USER_SETTINGS_TEMPLATE;
use crate::onboarding::model::{FONT_SIZE_MAX, FONT_SIZE_MIN};
use crate::settings_edit::{set_settings, write_atomically};

/// Settings in `default-settings.json` that should not be copied from VS Code
/// because they rely on VS Code theme/icon names, extension IDs, or Lucerna's
/// own toolchain/trust structures.
const EXCLUDED_KEYS: &[&str] = &[
    "workbench.colorTheme",
    "workbench.preferredDarkColorTheme",
    "workbench.preferredLightColorTheme",
    "workbench.iconTheme",
    "window.autoDetectColorScheme",
    "editor.defaultFormatter",
    "workbench.editorAssociations",
    "extensions.autoCheckUpdates",
    "formatters",
    "lsp",
    "session.trustAllWorktrees",
];

/// Generic CSS font-family keywords ignored when extracting the primary font
/// family for GPUI from a VS Code CSS font list.
const GENERIC_FONT_KEYWORDS: &[&str] = &[
    "monospace",
    "sans-serif",
    "serif",
    "system-ui",
    "ui-monospace",
    "ui-sans-serif",
    "ui-serif",
    "cursive",
    "fantasy",
];

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedSettings {
    pub edits: Vec<(String, Value)>,
    pub imported: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportResult {
    pub imported: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ImportError {
    SourceRead(String),
    SourceParse(SettingsError),
    TargetWrite(SettingsError),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::SourceRead(msg) => {
                write!(f, "Could not read VS Code settings.json: {msg}")
            }
            ImportError::SourceParse(err) => {
                write!(f, "Could not parse VS Code settings.json: {err}")
            }
            ImportError::TargetWrite(err) => {
                write!(f, "Could not update Lucerna settings.json: {err}")
            }
        }
    }
}

impl std::error::Error for ImportError {}

/// Standard user `settings.json` path for Visual Studio Code on the current OS.
pub fn default_vscode_settings_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::home_dir().map(|h| {
            h.join("Library")
                .join("Application Support")
                .join("Code")
                .join("User")
                .join("settings.json")
        })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|h| h.join("AppData").join("Roaming")))
            .map(|d| d.join("Code").join("User").join("settings.json"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|h| h.join(".config")))
            .map(|d| d.join("Code").join("User").join("settings.json"))
    }
}

/// Human-readable status summary shown after an import completes.
pub fn status_summary(imported: usize, skipped: usize) -> String {
    match (imported, skipped) {
        (0, 0) => "No settings found in Visual Studio Code".to_string(),
        (0, s) => format!("No supported settings to import ({s} unsupported skipped)"),
        (n, 0) => format!(
            "Imported {n} {}",
            if n == 1 { "setting" } else { "settings" }
        ),
        (n, s) => format!(
            "Imported {n} {} ({s} unsupported skipped)",
            if n == 1 { "setting" } else { "settings" }
        ),
    }
}

fn is_supported_key(key: &str) -> bool {
    !key.starts_with("lucerna.")
        && !EXCLUDED_KEYS.contains(&key)
        && (key == "vim.enabled" || default_setting_keys().contains(key))
}

fn strip_matching_quotes(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
            || (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"'))
    {
        s[1..s.len() - 1].trim()
    } else {
        s
    }
}

/// Extracts the first concrete font family name from a VS Code CSS font list.
pub fn normalize_font_family(raw: &str) -> Option<String> {
    for part in raw.split(',') {
        let candidate = strip_matching_quotes(part.trim());
        if candidate.is_empty() {
            continue;
        }
        if GENERIC_FONT_KEYWORDS
            .iter()
            .any(|kw| candidate.eq_ignore_ascii_case(kw))
        {
            continue;
        }
        return Some(candidate.to_string());
    }
    None
}

fn normalize_setting(key: &str, value: &Value) -> Option<Value> {
    match key {
        "editor.fontFamily" | "terminal.integrated.fontFamily" | "markdown.preview.fontFamily" => {
            value
                .as_str()
                .and_then(normalize_font_family)
                .map(Value::String)
        }
        "editor.lineHeight" => value
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.0)
            .map(|_| value.clone()),
        "editor.fontSize" => {
            let n = value.as_f64().filter(|n| n.is_finite() && *n > 0.0)?;
            let clamped = n.clamp(f64::from(FONT_SIZE_MIN), f64::from(FONT_SIZE_MAX));
            if clamped.fract() == 0.0 {
                Some(json!(clamped as u64))
            } else {
                serde_json::Number::from_f64(clamped).map(Value::Number)
            }
        }
        "vim.enabled" => value.as_bool().map(Value::Bool),
        _ => Some(value.clone()),
    }
}

/// Parses VS Code JSONC `settings.json` and extracts supported, normalized
/// Lucerna settings (including `[language]` override blocks).
pub fn extract_supported_settings(vscode_jsonc: &str) -> Result<ExtractedSettings, SettingsError> {
    let map = parse_jsonc_object(vscode_jsonc)?;
    let mut edits = Vec::new();
    let mut imported = 0usize;
    let mut skipped = 0usize;

    for (key, value) in map {
        if key.starts_with('[') && key.ends_with(']') && key.len() > 2 {
            if let Value::Object(inner) = value {
                let mut filtered = Map::new();
                for (inner_key, inner_val) in inner {
                    if is_supported_key(&inner_key)
                        && let Some(normalized) = normalize_setting(&inner_key, &inner_val)
                    {
                        filtered.insert(inner_key, normalized);
                        imported += 1;
                    } else {
                        skipped += 1;
                    }
                }
                if !filtered.is_empty() {
                    edits.push((key, Value::Object(filtered)));
                }
            } else {
                skipped += 1;
            }
        } else if is_supported_key(&key)
            && let Some(normalized) = normalize_setting(&key, &value)
        {
            edits.push((key, normalized));
            imported += 1;
        } else {
            skipped += 1;
        }
    }

    Ok(ExtractedSettings {
        edits,
        imported,
        skipped,
    })
}

/// Reads VS Code `settings.json` at `source`, filters and normalizes supported
/// keys, merges them into Lucerna's `target` `settings.json` while preserving
/// comments and existing `[language]` / object keys, and writes atomically.
pub fn import_from_file(source: &Path, target: &Path) -> Result<ImportResult, ImportError> {
    let source_text =
        std::fs::read_to_string(source).map_err(|e| ImportError::SourceRead(e.to_string()))?;
    let extracted = extract_supported_settings(&source_text).map_err(ImportError::SourceParse)?;

    if extracted.imported == 0 {
        return Ok(ImportResult {
            imported: 0,
            skipped: extracted.skipped,
        });
    }

    let existing_text = match std::fs::read_to_string(target) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => USER_SETTINGS_TEMPLATE.to_string(),
        Err(err) => {
            return Err(ImportError::TargetWrite(SettingsError {
                message: err.to_string(),
                line: None,
            }));
        }
    };
    let existing_map = parse_jsonc_object(&existing_text).map_err(ImportError::TargetWrite)?;

    let merged_edits: Vec<(String, Value)> = extracted
        .edits
        .into_iter()
        .map(|(key, value)| {
            let merged = match (value, existing_map.get(&key)) {
                (Value::Object(new_map), Some(Value::Object(old_map))) => {
                    let mut combined = old_map.clone();
                    for (k, v) in new_map {
                        combined.insert(k, v);
                    }
                    Value::Object(combined)
                }
                (value, _) => value,
            };
            (key, merged)
        })
        .collect();

    let edit_refs: Vec<(&str, Value)> = merged_edits
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    let updated = set_settings(&existing_text, &edit_refs).map_err(ImportError::TargetWrite)?;
    write_atomically(target, &updated).map_err(|e| {
        ImportError::TargetWrite(SettingsError {
            message: e.to_string(),
            line: None,
        })
    })?;

    Ok(ImportResult {
        imported: extracted.imported,
        skipped: extracted.skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucerna_settings::{Layer, SettingsStore};

    #[test]
    fn filters_supported_and_excluded_keys() {
        let vs = r#"{
            // editor settings
            "editor.fontSize": 16,
            "editor.tabSize": 2,
            "vim.enabled": true,
            "workbench.colorTheme": "Default Dark Modern",
            "workbench.preferredDarkColorTheme": "Dark+",
            "workbench.preferredLightColorTheme": "Light+",
            "workbench.iconTheme": "vs-seti",
            "window.autoDetectColorScheme": false,
            "editor.defaultFormatter": "esbenp.prettier-vscode",
            "workbench.editorAssociations": { "*.md": "custom" },
            "extensions.autoCheckUpdates": false,
            "formatters": { "prettier": {} },
            "lsp": { "rust": {} },
            "session.trustAllWorktrees": true,
            "lucerna.externalChanges.autoMerge": false,
            "github.copilot.enable": { "*": true },
        }"#;

        let extracted = extract_supported_settings(vs).unwrap();
        assert_eq!(extracted.imported, 3);
        assert_eq!(extracted.skipped, 13);
        let keys: Vec<&str> = extracted.edits.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["editor.fontSize", "editor.tabSize", "vim.enabled"]);
    }

    #[test]
    fn normalizes_font_family_lists() {
        assert_eq!(
            normalize_font_family("'JetBrains Mono', Menlo, monospace"),
            Some("JetBrains Mono".to_string())
        );
        assert_eq!(
            normalize_font_family("monospace, \"Fira Code\", sans-serif"),
            Some("Fira Code".to_string())
        );
        assert_eq!(normalize_font_family("monospace, ui-monospace"), None);
        assert_eq!(normalize_font_family("   "), None);
    }

    #[test]
    fn normalizes_line_height_and_font_size() {
        let vs = r#"{
            "editor.lineHeight": 0,
            "editor.fontSize": 4,
            "terminal.integrated.fontFamily": "'Lilex', monospace",
            "vim.enabled": "yes"
        }"#;
        let extracted = extract_supported_settings(vs).unwrap();
        assert_eq!(extracted.imported, 2);
        assert_eq!(extracted.skipped, 2);
        assert_eq!(
            extracted.edits,
            vec![
                ("editor.fontSize".to_string(), json!(6)),
                ("terminal.integrated.fontFamily".to_string(), json!("Lilex")),
            ]
        );

        let vs_valid_lh = r#"{"editor.lineHeight": 1.5, "editor.fontSize": 200}"#;
        let extracted = extract_supported_settings(vs_valid_lh).unwrap();
        assert_eq!(
            extracted.edits,
            vec![
                ("editor.lineHeight".to_string(), json!(1.5)),
                ("editor.fontSize".to_string(), json!(100)),
            ]
        );
    }

    #[test]
    fn merges_language_overrides_and_objects_preserving_comments() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("vscode.json");
        let target = dir.path().join("lucerna.json");

        std::fs::write(
            &source,
            r#"{
                "editor.fontFamily": "'JetBrains Mono', monospace",
                "files.exclude": { "**/dist": true },
                "[rust]": {
                    "editor.tabSize": 4,
                    "rust-analyzer.check.command": "clippy"
                }
            }"#,
        )
        .unwrap();
        std::fs::write(
            &target,
            "// Keep this comment\n{\n  \"editor.wordWrap\": \"on\",\n  \"files.exclude\": { \"**/build\": true },\n  \"[rust]\": { \"editor.formatOnSave\": true }\n}\n",
        )
        .unwrap();

        let res = import_from_file(&source, &target).unwrap();
        assert_eq!(
            res,
            ImportResult {
                imported: 3,
                skipped: 1
            }
        );

        let updated = std::fs::read_to_string(&target).unwrap();
        assert!(updated.contains("// Keep this comment"), "{updated}");

        let mut store = SettingsStore::with_defaults();
        store.set_layer(Layer::User, &updated).unwrap();
        assert_eq!(
            store.get::<String>("editor.fontFamily", None).as_deref(),
            Some("JetBrains Mono")
        );
        assert_eq!(
            store.get::<String>("editor.wordWrap", None).as_deref(),
            Some("on")
        );
        assert_eq!(store.get::<u32>("editor.tabSize", Some("rust")), Some(4));
        assert_eq!(
            store.get::<bool>("editor.formatOnSave", Some("rust")),
            Some(true)
        );
        let excluded: std::collections::BTreeMap<String, bool> =
            store.get("files.exclude", None).unwrap();
        assert_eq!(excluded.get("**/dist"), Some(&true));
        assert_eq!(excluded.get("**/build"), Some(&true));
    }

    #[test]
    fn zero_supported_settings_does_not_touch_target() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("vscode.json");
        let target = dir.path().join("lucerna.json");

        std::fs::write(
            &source,
            r#"{ "workbench.colorTheme": "One Dark Pro", "github.copilot.enable": true }"#,
        )
        .unwrap();

        let res = import_from_file(&source, &target).unwrap();
        assert_eq!(
            res,
            ImportResult {
                imported: 0,
                skipped: 2
            }
        );
        assert!(!target.exists());
    }

    #[test]
    fn broken_source_leaves_target_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("vscode.json");
        let target = dir.path().join("lucerna.json");

        std::fs::write(&source, "{ \"editor.fontSize\": ").unwrap();
        std::fs::write(&target, "// untouched\n{}\n").unwrap();

        let err = import_from_file(&source, &target).unwrap_err();
        assert!(matches!(err, ImportError::SourceParse(_)), "{err:?}");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "// untouched\n{}\n"
        );
    }

    #[test]
    fn broken_target_returns_target_write_error() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("vscode.json");
        let target = dir.path().join("lucerna.json");

        std::fs::write(&source, r#"{"editor.fontSize": 16}"#).unwrap();
        std::fs::write(&target, "{ broken ").unwrap();

        let err = import_from_file(&source, &target).unwrap_err();
        assert!(matches!(err, ImportError::TargetWrite(_)), "{err:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{ broken ");
    }
}

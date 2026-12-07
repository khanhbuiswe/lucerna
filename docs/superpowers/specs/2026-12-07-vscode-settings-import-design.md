# Import VS Code Settings in Onboarding

Date 2026-12-07. Amends item O11 of `docs/superpowers/specs/2026-11-15-onboarding-design.md` to add one-click VS Code settings import on the Get Started page and a matching Command Palette command.

## 1. Intent

New users migrating from Visual Studio Code already have editor preferences (font family, font size, tab size, word wrap, auto save, format on save, Vim mode, `[lang]` overrides) configured in VS Code's `settings.json`. Because Lucerna already shares VS Code's setting keys, a one-click import during onboarding lets users bring over their compatible preferences immediately without copying files by hand or pulling in VS Code extension clutter.

**Goals:**
- Detect standard Visual Studio Code `settings.json` off the UI thread and let the user import supported settings with one click from the Get Started page (as window root or workbench tab).
- Filter out unsupported keys, extension-specific namespaces, and VS Code-specific values that do not map cleanly (themes, icon themes, `editor.defaultFormatter`, `lucerna.*`, `formatters`, `lsp`, `session.trustAllWorktrees`, `workbench.editorAssociations`, `extensions.autoCheckUpdates`).
- Normalize format differences (`editor.fontFamily` CSS fallback lists, `editor.lineHeight: 0`, `editor.fontSize` bounds 6..=100, `vim.enabled` boolean).
- Merge `[lang]` and object settings with existing Lucerna user settings while preserving comments and formatting in `~/.config/lucerna/settings.json` via an atomic write, then reload immediately so the onboarding controls reflect the imported values.
- Expose `Preferences: Import Settings from VS Code` (`lucerna.importVsCodeSettings`) in the Command Palette.

**Non-goals:**
- Importing `keybindings.json`, extensions, snippets, or profiles.
- Supporting VS Code Insiders, Cursor, or VSCodium.
- Importing color themes or icon themes (Lucerna uses Zed's theme format).

## 2. References

See `docs/research/2026-12-07-vscode-settings-import.md`. Follows Zed's onboarding "Import Settings" UX and Command Palette entry while adapting to Lucerna's VS Code-compatible JSONC settings store.

## 3. Decisions

| # | Decision | Reason |
|---|---|---|
| I1 | Standard VS Code `Code/User/settings.json` path only (macOS, Linux, Windows). | Matches Option 1: keeps the onboarding UI to one clean row without multi-editor discovery complexity. |
| I2 | Allowlist keys from `lucerna-settings` bundled `default-settings.json` plus `vim.enabled`, excluding `lucerna.*`, theme/icon keys, `editor.defaultFormatter`, `workbench.editorAssociations`, `extensions.autoCheckUpdates`, `formatters`, `lsp`, `session.trustAllWorktrees`. | Avoids polluting Lucerna's `settings.json` with VS Code extension keys or incompatible theme/formatter IDs. |
| I3 | Normalize font families (first non-generic family from CSS comma list), ignore `editor.lineHeight <= 0`, clamp `editor.fontSize` to `6..=100`, require boolean `vim.enabled`. | VS Code accepts CSS font stacks and `lineHeight: 0` (auto), whereas GPUI/Lucerna expect a single font family name and positive line height. |
| I4 | Preserve existing `[lang]` and object entries when merging imported maps into target `settings.json`; preserve comments and formatting via `set_settings` + `write_atomically`. | Prevents overwriting user-set language overrides or losing comments in `settings.json`. |
| I5 | Run source detection, file reads, parsing, and atomic writes on `cx.background_spawn`. | Keeps the UI thread free of disk I/O and JSONC parsing. |
| I6 | On `OnboardingPage`, place `IMPORT SETTINGS` between `EDITOR` and the bottom divider; `Control::ImportVsCode` sits between `Control::Vim` and `Control::OpenSettings` in focus order. | Preserves existing theme/editor layout and keyboard focus offsets from `System` to `Vim` and `Finish`. |
| I7 | Register `lucerna.importVsCodeSettings` ("Preferences: Import Settings from VS Code") in the workbench Command Palette, reporting the outcome via `status_message::show`. | Mirrors Zed's `zed: import vs code settings` for returning users. |

## 4. UI States on `OnboardingPage`

Row label: `Visual Studio Code`. Action button (`text_button`, id `onboarding-import-vscode`):
- **Checking:** disabled `"Import"`, muted `"Looking for Visual Studio Code settings..."`
- **Ready:** enabled `"Import"`, muted `"Import supported settings from Visual Studio Code"`
- **NotFound:** disabled `"Import"`, muted `"No settings.json found in VS Code user directory"`
- **Importing:** disabled `"Importing..."`, muted `"Importing settings from Visual Studio Code..."`
- **Done:** enabled `"Re-import"` (when `imported > 0`, else `"Import"`), status icon `CHECK` + text in `status_created` (when `imported > 0`, else `text_muted`): `"Imported N setting(s) (M unsupported skipped)"`
- **Error:** enabled `"Import"`, status icon `TRIANGLE_ALERT` + error message in `warning`

## 5. Error Handling

- Missing VS Code `settings.json`: shows `NotFound` state on onboarding (disabled button) or status bar notice `"VS Code settings.json not found"` from Command Palette; never creates or modifies Lucerna `settings.json`.
- Unreadable or invalid JSONC in VS Code `settings.json`: leaves Lucerna `settings.json` untouched and surfaces `SourceRead` / `SourceParse` error inline or in status bar.
- Unreadable or invalid Lucerna `settings.json`: leaves target untouched, calls `record_error(ConfigFile::UserSettings, ...)` (and shows page warning when `Host::Window`), and surfaces `TargetWrite` error.

## 6. Verification

- Unit tests in `lucerna-settings`: `parse_jsonc_object`, `default_setting_keys`.
- Unit tests in `vscode_import.rs`: filtering, excluded keys, font normalization, `lineHeight`/`fontSize` normalization, `[lang]` and `files.exclude` merging, comment preservation, 0-imported no-op, broken source/target handling.
- GPUI tests in `tests/onboarding.rs`: `NotFound` no-op, full import + immediate reload of `OnboardingPage` controls, re-import, broken source error, keyboard navigation to `ImportVsCode`, and `Workbench::import_vscode_settings_from` command behavior.
- `scripts/check-english.py scan`.

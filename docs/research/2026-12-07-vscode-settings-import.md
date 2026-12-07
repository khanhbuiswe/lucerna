# Research: importing VS Code settings

Date 2026-12-07. Read Zed, VS Code, and Helix documentation and design patterns for migrating settings from Visual Studio Code.

## 1. Zed

- **Onboarding and Command Palette:** Zed exposes a one-click **Import Settings** control during first-run onboarding (`crates/onboarding/src/basics_page.rs`) and a Command Palette action `zed: import vs code settings` (`zed::ImportVsCodeSettings`).
- **Behavior:** Zed locates the user's VS Code `settings.json` on disk in the standard per-OS user directory, parses it, translates supported properties into Zed's schema (for example `editor.fontFamily`, `editor.fontSize`, `editor.tabSize`, `editor.insertSpaces`, `editor.wordWrap`, `editor.cursorStyle`, `editor.minimap.enabled`), and writes the updates to `~/.config/zed/settings.json`.
- **Scope:** Keybindings and extensions are not migrated by the settings importer (Zed handles VS Code shortcuts separately via `base_keymap: "VSCode"`).

## 2. VS Code

- **Standard user settings paths:**
  - macOS: `~/Library/Application Support/Code/User/settings.json`
  - Linux: `$XDG_CONFIG_HOME/Code/User/settings.json` (fallback `~/.config/Code/User/settings.json`)
  - Windows: `%APPDATA%\Code\User\settings.json`
- **Format:** JSONC (comments and trailing commas allowed). Contains global keys, `[language]` override blocks, nested/dotted keys, extension-specific keys (such as `github.copilot.*`, `rust-analyzer.*`), and VS Code-specific extension references (such as `editor.defaultFormatter` extension IDs or theme/icon-theme names).
- **Migration in VS Code:** VS Code itself uses Settings Sync and Profiles (export/import `.code-profile` or Gist) rather than importing from another editor's config file.

## 3. Helix

- Helix has no automated VS Code settings importer; users manually translate `settings.json` keys into `~/.config/helix/config.toml` and `~/.config/helix/languages.toml`.

## 4. Similarities and differences

| Aspect | Zed | VS Code | Helix | Lucerna chooses |
|---|---|---|---|---|
| Trigger | Onboarding button + Command Palette (`zed: import vs code settings`) | Profiles / Settings Sync | Manual editing | Onboarding button + Command Palette (`Preferences: Import Settings from VS Code`), following Zed |
| Key mapping | Translates VS Code keys to Zed keys | Native keys | TOML keys | Lucerna already uses VS Code keys: filter to supported keys, skip incompatible ones, normalize format differences |
| Scope | Settings only (not extensions/keybindings) | Full profile | N/A | Standard VS Code `settings.json` only |
| File handling | Reads standard OS path, writes user `settings.json` | Profile JSON / Sync | N/A | Read standard OS path off UI thread; merge into user `settings.json` preserving comments atomically |

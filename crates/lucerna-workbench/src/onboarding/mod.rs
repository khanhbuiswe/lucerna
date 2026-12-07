//! The Get Started page: theme, editor font size and Vim mode, each control
//! writing the user `settings.json` at once. One view for two hosts: the
//! root of a window opened without a folder, with a title bar, or a tab of
//! the workbench. Its host acts on [`OnboardingEvent`].

pub mod model;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, ParentElement, Render, Styled, Subscription, Task, WeakEntity, Window, div,
    prelude::*, px, svg,
};
use lucerna_settings::{Context as WhenContext, ContextValue, Keystroke, Resolution};
use serde_json::json;

use crate::WindowSettings;
use crate::config_files::{
    ConfigFile, ConfigPaths, ConfigState, USER_SETTINGS_TEMPLATE, create_if_missing, record_error,
    reload_config,
};
use crate::layout::{color, title_bar};
use crate::settings_edit::save_user_settings;
use crate::ui::{
    GRID, UI_FONT_FAMILY, UI_FONT_SIZE, UI_FONT_SIZE_SMALL, UI_FONT_SIZE_STATUS, list_button,
    number_stepper, primary_text_button, section_header, segmented_control, segmented_group,
    setting_row, switch, text_button, theme_preview, warning_row,
};
use crate::vscode_import::{self, ImportError};
use crate::{AppState, CommandRegistry, Workbench, icons, keys, status_message};
use model::{
    FONT_SIZE_KEY, FONT_SIZE_MAX, FONT_SIZE_MIN, ThemeMode, current_font_size, current_mode,
    mode_edits, preview_themes, stepped_font_size,
};

const FINISH: &str = "lucerna.onboarding.finish";
const IMPORT_VSCODE: &str = "lucerna.importVsCodeSettings";
const OPEN_SETTINGS: &str = "workbench.action.openSettingsJson";
const OPEN_ONBOARDING: &str = "lucerna.openOnboarding";
const ABOUT: &str = "workbench.action.showAboutDialog";
const QUIT: &str = "workbench.action.quit";

/// The commands the page runs from its keys as a window root; keys bound
/// to any other command do nothing there.
pub const ONBOARDING_COMMANDS: &[&str] = &[FINISH, OPEN_SETTINGS, OPEN_ONBOARDING, ABOUT, QUIT];

const COLUMN_MAX_WIDTH: f32 = 640.;
const LOGO_SIZE: f32 = 45.;
const TITLE_FONT_SIZE: f32 = 20.;
const VIM_KEY: &str = "vim.enabled";

/// The theme buttons, in order: their labels and modes.
const THEME_LABELS: [&str; 3] = ["Light", "Dark", "System"];
const THEME_MODES: [ThemeMode; 3] = [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System];

/// Where the page is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// The root view of a window without a folder.
    Window,
    /// A workbench tab.
    Tab,
}

/// What the page's host does for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingEvent {
    /// Finish: the root turns into Welcome; the tab closes.
    Finish,
    /// Open the user settings file at this path in a new window (root).
    OpenSettingsInNewWindow(PathBuf),
    /// Run Open User Settings (JSON) in the workbench (tab).
    OpenSettingsInWorkbench,
}

/// One control of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Finish,
    Theme(ThemeMode),
    FontSizeMinus,
    FontSizePlus,
    Vim,
    ImportVsCode,
    OpenSettings,
}

/// The controls in focus order.
const FOCUS_ORDER: [Control; 9] = [
    Control::Finish,
    Control::Theme(ThemeMode::Light),
    Control::Theme(ThemeMode::Dark),
    Control::Theme(ThemeMode::System),
    Control::FontSizeMinus,
    Control::FontSizePlus,
    Control::Vim,
    Control::ImportVsCode,
    Control::OpenSettings,
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum ImportState {
    Checking,
    NotFound,
    Ready,
    Importing,
    Done { imported: usize, skipped: usize },
    Error(String),
}

pub struct OnboardingPage {
    host: Host,
    focus: FocusHandle,
    /// Index into [`FOCUS_ORDER`] of the focused control.
    focused: usize,
    /// Whether focus last moved by key: the ring shows only then, and a
    /// mouse press hides it.
    keyboard_nav: bool,
    /// Whether the last frame drew the focus ring.
    show_ring: bool,
    /// Why the settings file could not be opened, shown atop the column.
    warning: Option<String>,
    pending_chord: Vec<Keystroke>,
    /// The font size the last frame drew.
    drawn_font_size: Option<u32>,
    /// Whether a press began on the title bar, for its drag.
    title_bar_pressed: Rc<Cell<bool>>,
    /// The window's settings: the section headers use its editor font.
    window_settings: Entity<WindowSettings>,
    vscode_path: Option<PathBuf>,
    import_state: ImportState,
    _import_task: Option<Task<()>>,
    _settings: Subscription,
}

impl EventEmitter<OnboardingEvent> for OnboardingPage {}

impl OnboardingPage {
    /// Focuses the page on the selected theme button. It draws from the
    /// settings each frame and redraws when they change.
    /// `settings` are the window's.
    pub fn new(
        host: Host,
        settings: Entity<WindowSettings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let vscode_path = (!cx.background_executor().is_test())
            .then(vscode_import::default_vscode_settings_path)
            .flatten();
        Self::new_with_vscode_path(host, settings, vscode_path, window, cx)
    }

    /// Like [`OnboardingPage::new`], with an explicit VS Code `settings.json`
    /// path (for tests).
    pub fn new_with_vscode_path(
        host: Host,
        settings: Entity<WindowSettings>,
        vscode_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if host == Host::Window {
            crate::config_files::follow_system_appearance(window, cx);
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let app_state = cx.global::<AppState>();
        let mode = current_mode(&app_state.settings, &app_state.themes);
        let focused = FOCUS_ORDER
            .iter()
            .position(|c| *c == Control::Theme(mode))
            .unwrap_or(0);
        let (import_state, import_task) = match vscode_path.clone() {
            Some(path) => {
                let task = cx.spawn(async move |this, cx| {
                    let exists = cx.background_spawn(async move { path.is_file() }).await;
                    this.update(cx, |page, cx| {
                        page.import_state = if exists {
                            ImportState::Ready
                        } else {
                            ImportState::NotFound
                        };
                        cx.notify();
                    })
                    .ok();
                });
                (ImportState::Checking, Some(task))
            }
            None => (ImportState::NotFound, None),
        };
        OnboardingPage {
            host,
            focus,
            focused,
            keyboard_nav: false,
            show_ring: false,
            warning: None,
            pending_chord: Vec::new(),
            drawn_font_size: None,
            title_bar_pressed: Rc::default(),
            window_settings: settings,
            vscode_path,
            import_state,
            _import_task: import_task,
            _settings: cx.observe_global::<AppState>(|_, cx| cx.notify()),
        }
    }

    /// The status line shown under Visual Studio Code in the import section.
    pub fn import_status_text(&self) -> String {
        match &self.import_state {
            ImportState::Checking => "Looking for Visual Studio Code settings...".to_string(),
            ImportState::NotFound => "No settings.json found in VS Code user directory".to_string(),
            ImportState::Ready => "Import supported settings from Visual Studio Code".to_string(),
            ImportState::Importing => "Importing settings from Visual Studio Code...".to_string(),
            ImportState::Done { imported, skipped } => {
                vscode_import::status_summary(*imported, *skipped)
            }
            ImportState::Error(msg) => msg.clone(),
        }
    }

    /// Whether the last frame drew the focus ring.
    pub fn focus_ring_shown(&self) -> bool {
        self.show_ring
    }

    /// The font size the last frame showed; `None` before the first.
    pub fn drawn_font_size(&self) -> Option<u32> {
        self.drawn_font_size
    }

    /// Runs one of [`ONBOARDING_COMMANDS`] (About and Quit only as a
    /// window root); `false` for any other command.
    pub fn run_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match id {
            FINISH => cx.emit(OnboardingEvent::Finish),
            OPEN_SETTINGS => self.open_settings(cx),
            // Already here.
            OPEN_ONBOARDING => {}
            ABOUT if self.host == Host::Window => crate::about::show(window, cx),
            QUIT if self.host == Host::Window => crate::workbench::quit(cx),
            _ => return false,
        }
        true
    }

    fn press(&mut self, control: Control, cx: &mut Context<Self>) {
        match control {
            Control::Finish => cx.emit(OnboardingEvent::Finish),
            Control::Theme(mode) => self.set_mode(mode, cx),
            Control::FontSizeMinus => self.step_font_size(-1, cx),
            Control::FontSizePlus => self.step_font_size(1, cx),
            Control::Vim => {
                let on: bool = cx
                    .global::<AppState>()
                    .settings
                    .get(VIM_KEY, None)
                    .unwrap_or(false);
                self.save(&[(VIM_KEY, json!(!on))], cx);
            }
            Control::ImportVsCode => self.import_vscode(cx),
            Control::OpenSettings => self.open_settings(cx),
        }
    }

    /// A click focuses the control and presses it.
    fn click(&mut self, control: Control, cx: &mut Context<Self>) {
        if let Some(index) = FOCUS_ORDER.iter().position(|c| *c == control) {
            self.focused = index;
        }
        self.press(control, cx);
        cx.notify();
    }

    /// Writes `edits` into the user settings. A failure shows as the
    /// file's configuration error, and the controls keep their values; as
    /// a window root, with no status bar, a warning row says so too.
    fn save(&mut self, edits: &[(&str, serde_json::Value)], cx: &mut Context<Self>) {
        match save_user_settings(edits, cx) {
            Ok(()) => self.warning = None,
            Err(()) if self.host == Host::Window => {
                self.warning = Some("settings.json has errors; fix it to save changes".into());
            }
            Err(()) => {}
        }
        cx.notify();
    }

    /// Writes `mode` unless it is the one the settings describe already.
    fn set_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let app_state = cx.global::<AppState>();
        if current_mode(&app_state.settings, &app_state.themes) == mode {
            return;
        }
        let edits = mode_edits(mode, &app_state.settings);
        self.save(&edits, cx);
    }

    /// Writes the font size moved by `delta`; nothing at a limit.
    fn step_font_size(&mut self, delta: i32, cx: &mut Context<Self>) {
        let current = current_font_size(&cx.global::<AppState>().settings);
        if let Some(size) = stepped_font_size(current, delta) {
            self.save(&[(FONT_SIZE_KEY, json!(size))], cx);
        }
    }

    /// Root: makes sure the user settings file exists and asks for it in a
    /// new window. Tab: asks the workbench to open it.
    fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.host == Host::Tab {
            cx.emit(OnboardingEvent::OpenSettingsInWorkbench);
            return;
        }
        let path = cx
            .try_global::<ConfigState>()
            .map(|state| state.paths().user_settings())
            .unwrap_or_else(|| ConfigPaths::user_only().user_settings());
        match create_if_missing(&path, USER_SETTINGS_TEMPLATE) {
            Ok(_) => {
                self.warning = None;
                cx.emit(OnboardingEvent::OpenSettingsInNewWindow(path));
            }
            Err(err) => {
                tracing::error!(path = %path.display(), %err, "could not create the settings file");
                self.warning = Some(format!("Could not create {}: {err}", path.display()));
            }
        }
        cx.notify();
    }

    fn import_vscode(&mut self, cx: &mut Context<Self>) {
        if !matches!(
            self.import_state,
            ImportState::Ready | ImportState::Done { .. } | ImportState::Error(_)
        ) {
            return;
        }
        let Some(source) = self.vscode_path.clone() else {
            return;
        };
        let target = cx
            .try_global::<ConfigState>()
            .map(|state| state.paths().user_settings())
            .unwrap_or_else(|| ConfigPaths::user_only().user_settings());
        self.import_state = ImportState::Importing;
        cx.notify();
        self._import_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn({
                    let target = target.clone();
                    async move { vscode_import::import_from_file(&source, &target) }
                })
                .await;
            this.update(cx, |page, cx| {
                match result {
                    Ok(res) => {
                        if res.imported > 0 {
                            reload_config(&[target], cx);
                        }
                        page.warning = None;
                        page.import_state = ImportState::Done {
                            imported: res.imported,
                            skipped: res.skipped,
                        };
                    }
                    Err(ImportError::TargetWrite(err)) => {
                        if cx.has_global::<ConfigState>() {
                            record_error(ConfigFile::UserSettings, target, err.clone(), cx);
                        }
                        if page.host == Host::Window {
                            page.warning =
                                Some("settings.json has errors; fix it to save changes".into());
                        }
                        page.import_state = ImportState::Error(format!(
                            "Could not update Lucerna settings.json: {err}"
                        ));
                    }
                    Err(err) => {
                        page.import_state = ImportState::Error(err.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// As a window root, runs keys bound to a page command; then moves
    /// focus and presses controls.
    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = keys::to_keystroke(ev);
        if self.host == Host::Window && self.dispatch_key(&stroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.page_key(ev, cx) {
            self.keyboard_nav = true;
            cx.notify();
            cx.stop_propagation();
        }
    }

    /// Resolves `stroke` through the user keymap; whether it ran a page
    /// command or started a chord.
    fn dispatch_key(
        &mut self,
        stroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut ctx = WhenContext::default();
        ctx.set("onboardingFocus", ContextValue::Bool(true));
        let keymap = &cx.global::<AppState>().keymap;
        match keys::resolve_chord(&mut self.pending_chord, stroke, &ctx, keymap) {
            Resolution::Command { command, .. } => {
                ONBOARDING_COMMANDS.contains(&command.as_str())
                    && self.run_command(&command, window, cx)
            }
            Resolution::Pending => true,
            Resolution::NoMatch => false,
        }
    }

    /// Tab, ⇧Tab and ↑/↓ move focus; Enter and Space press; ←/→ on a
    /// theme button pick the theme beside it.
    fn page_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return false;
        }
        let focused = FOCUS_ORDER[self.focused];
        match ev.keystroke.key.as_str() {
            "tab" => self.move_focus(if m.shift { -1 } else { 1 }, cx),
            "up" if !m.shift => self.move_focus(-1, cx),
            "down" if !m.shift => self.move_focus(1, cx),
            "enter" | "space" if !m.shift => self.press(focused, cx),
            key @ ("left" | "right") if !m.shift => {
                let Control::Theme(mode) = focused else {
                    return false;
                };
                let index = THEME_MODES.iter().position(|t| *t == mode).unwrap_or(0);
                let next = if key == "left" {
                    index.checked_sub(1)
                } else {
                    Some(index + 1).filter(|i| *i < THEME_MODES.len())
                };
                if let Some(next) = next {
                    self.click(Control::Theme(THEME_MODES[next]), cx);
                }
            }
            _ => return false,
        }
        true
    }

    fn move_focus(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = FOCUS_ORDER.len() as isize;
        self.focused = (self.focused as isize + delta).rem_euclid(count) as usize;
        cx.notify();
    }

    /// Whether `control` has the focus ring this frame.
    fn is_focused(&self, control: Control) -> bool {
        self.show_ring && FOCUS_ORDER[self.focused] == control
    }
}

/// How a control takes the focus ring.
#[derive(Clone, Copy)]
enum Ring {
    /// It has a 1px border of its own: the ring recolors it.
    Border,
    /// It has none: the ring is drawn over it, so it never moves.
    Overlay,
}

/// `el` with a `border.focused` ring while `focused`; the ring never
/// changes its layout.
fn ring<E: Styled + ParentElement>(el: E, focused: bool, kind: Ring, cx: &gpui::App) -> E {
    if !focused {
        return el;
    }
    let focused = color(cx.global::<AppState>().theme.ui.border_focused);
    match kind {
        Ring::Border => el.border_color(focused),
        Ring::Overlay => el.relative().child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(GRID))
                .border_1()
                .border_color(focused),
        ),
    }
}

/// A rule between blocks of the column.
fn rule(cx: &gpui::App) -> gpui::Div {
    let ui = &cx.global::<AppState>().theme.ui;
    div().w_full().h(px(1.)).bg(color(ui.border_variant))
}

impl OnboardingPage {
    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let ui = &cx.global::<AppState>().theme.ui;
        let (text, muted) = (color(ui.text), color(ui.text_muted));
        let keys = cx.global::<AppState>().keymap.label_for(FINISH);
        let finish = ring(
            primary_text_button("onboarding-finish", "Finish", cx),
            self.is_focused(Control::Finish),
            Ring::Border,
            cx,
        )
        .gap(px(2. * GRID))
        .when_some(keys, |b, keys| {
            b.child(
                div()
                    .text_size(px(UI_FONT_SIZE_STATUS))
                    .text_color(muted)
                    .child(keys),
            )
        })
        .on_click(cx.listener(|page, _, _, cx| page.click(Control::Finish, cx)));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3. * GRID))
            .child(
                svg()
                    .data(icons::LUCERNA_MARK)
                    .flex_none()
                    .size(px(LOGO_SIZE))
                    .text_color(text),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(TITLE_FONT_SIZE))
                            .child("Welcome to Lucerna"),
                    )
                    .child(
                        div()
                            .text_size(px(UI_FONT_SIZE_SMALL))
                            .text_color(muted)
                            .child("Set up the basics. Change them any time."),
                    ),
            )
            .child(finish)
            .into_any_element()
    }

    fn render_theme(&self, mode: ThemeMode, cx: &mut Context<Self>) -> AnyElement {
        let app_state = cx.global::<AppState>();
        let muted = color(app_state.theme.ui.text_muted);
        let (left, right) = match mode {
            ThemeMode::System => {
                let (light, dark) = preview_themes(mode, &app_state.settings);
                (
                    app_state.themes.get_or_default(&light),
                    dark.map(|dark| app_state.themes.get_or_default(&dark)),
                )
            }
            // The theme in use is `workbench.colorTheme`.
            ThemeMode::Light | ThemeMode::Dark => (app_state.theme.clone(), None),
        };
        let name = match &right {
            Some(right) => format!("{} / {}", left.name, right.name),
            None => left.name.clone(),
        };
        let selected = THEME_MODES.iter().position(|m| *m == mode).unwrap_or(0);
        let buttons: Vec<AnyElement> =
            segmented_control("onboarding-theme", &THEME_LABELS, selected, cx)
                .into_iter()
                .zip(THEME_MODES)
                .map(|(button, mode)| {
                    let control = Control::Theme(mode);
                    ring(button, self.is_focused(control), Ring::Overlay, cx)
                        .on_click(cx.listener(move |page, _, _, cx| page.click(control, cx)))
                        .into_any_element()
                })
                .collect();
        let preview = theme_preview("onboarding-preview", &left, right.as_deref(), cx);
        div()
            .flex()
            .flex_col()
            .gap(px(3. * GRID))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4. * GRID))
                    .child(
                        section_header("Theme", self.window_settings.read(cx).view(cx), cx)
                            .flex_1(),
                    )
                    .child(segmented_group(cx).children(buttons)),
            )
            .child(preview)
            .child(
                div()
                    .text_size(px(UI_FONT_SIZE_SMALL))
                    .text_color(muted)
                    .child(name),
            )
            .into_any_element()
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = &cx.global::<AppState>().settings;
        let size = current_font_size(settings);
        let vim: bool = settings.get(VIM_KEY, None).unwrap_or(false);

        let (value, minus, plus) = number_stepper(
            "onboarding-font-size",
            size,
            size <= FONT_SIZE_MIN,
            size >= FONT_SIZE_MAX,
            cx,
        );
        let minus = ring(
            minus,
            self.is_focused(Control::FontSizeMinus),
            Ring::Overlay,
            cx,
        )
        .on_click(cx.listener(|page, _, _, cx| page.click(Control::FontSizeMinus, cx)));
        let plus = ring(
            plus,
            self.is_focused(Control::FontSizePlus),
            Ring::Overlay,
            cx,
        )
        .on_click(cx.listener(|page, _, _, cx| page.click(Control::FontSizePlus, cx)));
        let stepper = div()
            .flex()
            .items_center()
            .child(minus)
            .child(value.debug_selector(|| "onboarding-font-size-value".into()))
            .child(plus);

        let vim_switch = ring(
            switch("onboarding-vim", vim, cx),
            self.is_focused(Control::Vim),
            Ring::Border,
            cx,
        )
        .on_click(cx.listener(|page, _, _, cx| page.click(Control::Vim, cx)));

        div()
            .flex()
            .flex_col()
            .gap(px(4. * GRID))
            .child(section_header(
                "Editor",
                self.window_settings.read(cx).view(cx),
                cx,
            ))
            .child(setting_row("Font Size", None, stepper, cx))
            .child(setting_row(
                "Vim Mode",
                Some("Enable Vim keybindings (vim.enabled)"),
                vim_switch,
                cx,
            ))
            .into_any_element()
    }

    fn render_import(&self, cx: &mut Context<Self>) -> AnyElement {
        let ui = &cx.global::<AppState>().theme.ui;
        let disabled = matches!(
            self.import_state,
            ImportState::Checking | ImportState::NotFound | ImportState::Importing
        );
        let label = match self.import_state {
            ImportState::Done { imported, .. } if imported > 0 => "Re-import",
            ImportState::Importing => "Importing...",
            _ => "Import",
        };
        let button = ring(
            text_button("onboarding-import-vscode", label, cx),
            self.is_focused(Control::ImportVsCode),
            Ring::Border,
            cx,
        )
        .relative()
        .when(disabled, |b| {
            b.opacity(0.4)
                .cursor_default()
                .child(div().absolute().inset_0().occlude())
        })
        .on_click(cx.listener(|page, _, _, cx| page.click(Control::ImportVsCode, cx)));

        let status_text = self.import_status_text();
        let status = match &self.import_state {
            ImportState::Done { imported, .. } if *imported > 0 => div()
                .debug_selector(|| "onboarding-import-vscode-status".into())
                .flex()
                .items_center()
                .gap(px(1.5 * GRID))
                .text_size(px(UI_FONT_SIZE_SMALL))
                .text_color(color(ui.status_created))
                .child(
                    svg()
                        .data(icons::CHECK)
                        .flex_none()
                        .size(px(UI_FONT_SIZE_SMALL))
                        .text_color(color(ui.status_created)),
                )
                .child(div().min_w_0().child(status_text))
                .into_any_element(),
            ImportState::Error(_) => div()
                .debug_selector(|| "onboarding-import-vscode-status".into())
                .flex()
                .items_start()
                .gap(px(1.5 * GRID))
                .text_size(px(UI_FONT_SIZE_SMALL))
                .text_color(color(ui.warning))
                .child(
                    svg()
                        .data(icons::TRIANGLE_ALERT)
                        .flex_none()
                        .mt(px(1.))
                        .size(px(UI_FONT_SIZE_SMALL))
                        .text_color(color(ui.warning)),
                )
                .child(div().flex_1().min_w_0().child(status_text))
                .into_any_element(),
            _ => div()
                .debug_selector(|| "onboarding-import-vscode-status".into())
                .text_size(px(UI_FONT_SIZE_SMALL))
                .text_color(color(ui.text_muted))
                .child(status_text)
                .into_any_element(),
        };

        let row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4. * GRID))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(GRID / 2.))
                    .child(
                        div()
                            .text_size(px(UI_FONT_SIZE))
                            .text_color(color(
                                if matches!(self.import_state, ImportState::NotFound) {
                                    ui.text_muted
                                } else {
                                    ui.text
                                },
                            ))
                            .child("Visual Studio Code"),
                    )
                    .child(status),
            )
            .child(div().flex_none().child(button));

        div()
            .flex()
            .flex_col()
            .gap(px(3. * GRID))
            .child(section_header(
                "Import Settings",
                self.window_settings.read(cx).view(cx),
                cx,
            ))
            .child(row)
            .into_any_element()
    }

    fn render_open_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let keys = cx.global::<AppState>().keymap.label_for(OPEN_SETTINGS);
        list_button(
            "onboarding-open-settings",
            icons::SETTINGS,
            "Open Settings (JSON)".into(),
            keys,
            self.is_focused(Control::OpenSettings),
            cx,
        )
        .debug_selector(|| "onboarding-open-settings".into())
        .on_click(cx.listener(|page, _, _, cx| page.click(Control::OpenSettings, cx)))
        .into_any_element()
    }
}

impl Focusable for OnboardingPage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for OnboardingPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_ring = self.keyboard_nav && self.focus.is_focused(window);
        let app_state = cx.global::<AppState>();
        let mode = current_mode(&app_state.settings, &app_state.themes);
        self.drawn_font_size = Some(current_font_size(&app_state.settings));
        let ui = &app_state.theme.ui;
        let (background, text) = (color(ui.editor_background), color(ui.text));
        let title_bar = (self.host == Host::Window)
            .then(|| title_bar::render_plain("Lucerna", self.title_bar_pressed.clone(), ui));
        let warning = self
            .warning
            .clone()
            .map(|text| warning_row("onboarding-warning".into(), text, cx));
        let header = self.render_header(cx);
        let theme = self.render_theme(mode, cx);
        let editor = self.render_editor(cx);
        let import = self.render_import(cx);
        let open_settings = self.render_open_settings(cx);
        div()
            .id("onboarding")
            .debug_selector(|| "onboarding".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .capture_any_mouse_down(cx.listener(|page, _, _, cx| {
                if page.keyboard_nav {
                    page.keyboard_nav = false;
                    cx.notify();
                }
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(background)
            .text_color(text)
            .font_family(UI_FONT_FAMILY)
            .text_size(px(UI_FONT_SIZE))
            .children(title_bar)
            .child(
                div()
                    .id("onboarding-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div().flex().justify_center().p(px(8. * GRID)).child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6. * GRID))
                                .w_full()
                                .max_w(px(COLUMN_MAX_WIDTH))
                                .children(warning)
                                .child(header)
                                .child(rule(cx))
                                .child(theme)
                                .child(editor)
                                .child(import)
                                .child(rule(cx))
                                .child(open_settings),
                        ),
                    ),
            )
    }
}

/// The workbench's Get Started page, made the first time its tab is shown.
pub(crate) type TabPage = Rc<RefCell<Option<Entity<OnboardingPage>>>>;

/// The page in `slot`; made, with `workbench` acting on its events, when
/// there is none yet.
pub(crate) fn tab_page(
    slot: &TabPage,
    workbench: &WeakEntity<Workbench>,
    settings: &Entity<WindowSettings>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<OnboardingPage> {
    let made = slot.borrow().clone();
    if let Some(page) = made {
        return page;
    }
    let settings = settings.clone();
    let page = cx.new(|cx| OnboardingPage::new(Host::Tab, settings, window, cx));
    let workbench = workbench.clone();
    window
        .subscribe(&page, cx, move |_, event: &OnboardingEvent, window, cx| {
            workbench
                .update(cx, |wb, cx| wb.on_onboarding_event(event, window, cx))
                .ok();
        })
        .detach();
    *slot.borrow_mut() = Some(page.clone());
    page
}

/// Help: Get Started, Import Settings from VS Code, and Finish (`cmd+enter`
/// while the page has focus).
pub(crate) fn register_commands(commands: &mut CommandRegistry) {
    commands.register(OPEN_ONBOARDING, "Help: Get Started", |wb, _, window, cx| {
        wb.show_onboarding(window, cx)
    });
    commands.register(
        IMPORT_VSCODE,
        "Preferences: Import Settings from VS Code",
        |wb, _, window, cx| wb.import_vscode_settings(window, cx),
    );
    commands.register_when(
        FINISH,
        "Get Started: Finish",
        "onboardingFocus",
        |wb, _, window, cx| wb.finish_onboarding(window, cx),
    );
}

impl Workbench {
    /// Opens (or activates) the Get Started tab in the active group and
    /// focuses its page.
    pub fn show_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings().clone();
        let page = tab_page(&self.onboarding, &cx.weak_entity(), &settings, window, cx);
        self.update_editor_groups(cx, |m| {
            m.open_onboarding();
        });
        window.focus(&page.focus_handle(cx), cx);
        cx.notify();
    }

    /// Finish: closes the Get Started tab, if open.
    pub fn finish_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.editor_groups().read(cx).model().onboarding_tab() else {
            return;
        };
        self.update_editor_groups(cx, |m| {
            m.remove(id);
        });
        self.refocus_if_hidden(window, cx);
    }

    /// Imports supported settings from the standard VS Code `settings.json`
    /// and shows the outcome in the status bar.
    pub fn import_vscode_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_vscode_settings_from(vscode_import::default_vscode_settings_path(), window, cx);
    }

    /// Imports supported settings from `source` into the user's `settings.json`
    /// off the UI thread, reloading on success and reporting the result in
    /// the status bar.
    pub fn import_vscode_settings_from(
        &mut self,
        source: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let window_id = window.window_handle().window_id();
        let Some(source) = source else {
            status_message::show(window_id, "VS Code settings.json not found", cx);
            return;
        };
        let target = cx
            .try_global::<ConfigState>()
            .map(|state| state.paths().user_settings())
            .unwrap_or_else(|| ConfigPaths::user_only().user_settings());
        cx.spawn(async move |_, cx| {
            let outcome = cx
                .background_spawn({
                    let target = target.clone();
                    async move {
                        if !source.is_file() {
                            return Ok(None);
                        }
                        vscode_import::import_from_file(&source, &target).map(Some)
                    }
                })
                .await;
            cx.update(|cx| match outcome {
                Ok(None) => status_message::show(window_id, "VS Code settings.json not found", cx),
                Ok(Some(res)) if res.imported > 0 => {
                    reload_config(&[target], cx);
                    let msg = format!(
                        "Imported {} from VS Code",
                        if res.imported == 1 {
                            "1 setting".to_string()
                        } else {
                            format!("{} settings", res.imported)
                        }
                    );
                    status_message::show(window_id, msg, cx);
                }
                Ok(Some(_)) => {
                    status_message::show(window_id, "No supported VS Code settings to import", cx);
                }
                Err(ImportError::TargetWrite(err)) => {
                    if cx.has_global::<ConfigState>() {
                        record_error(ConfigFile::UserSettings, target, err.clone(), cx);
                    }
                    status_message::show(
                        window_id,
                        format!("Could not update Lucerna settings.json: {err}"),
                        cx,
                    );
                }
                Err(err) => status_message::show(window_id, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// The Get Started tab's page, once it has been shown.
    pub fn onboarding_page(&self) -> Option<Entity<OnboardingPage>> {
        self.onboarding.borrow().clone()
    }

    /// `onboardingFocus`: the focus is in the Get Started page.
    pub(crate) fn onboarding_focused(&self, window: &Window, cx: &App) -> bool {
        self.onboarding_page()
            .is_some_and(|page| page.read(cx).focus.contains_focused(window, cx))
    }

    fn on_onboarding_event(
        &mut self,
        event: &OnboardingEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            OnboardingEvent::Finish => self.finish_onboarding(window, cx),
            OnboardingEvent::OpenSettingsInWorkbench => {
                self.run_command(OPEN_SETTINGS, None, window, cx);
            }
            // Only a window root asks for a new window.
            OnboardingEvent::OpenSettingsInNewWindow(_) => {}
        }
    }
}

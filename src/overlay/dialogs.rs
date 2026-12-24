//! The overlay's dialogs, over everything else in it: the note editor and the rename box.
//!
//! **The note editor** is where every note is written: on the game now (the controls'
//! Note…), on a run (the Runs view's detail) and on a capture or what is picked in it (the
//! capture modal). It fills the window: the Markdown source on the left, with a scrollbar of
//! its own, and its preview on the right, rendered as the note will be shown
//! ([`super::markdown::note_html`]). It says what the note will be about. **Link…** inserts
//! `[label](entity:<id>)` at the cursor: in the capture modal the editor steps aside while
//! the person picks what to link exactly as they pick anything there (click, again for the
//! one behind, Shift+click for more, the outliner and its search), then Insert puts a link
//! for each pick, in order. Ctrl+R is Link…, and Insert while linking. Ctrl+Enter adds the note, as Add
//! does; Esc or Close puts the editor away and keeps the text as a draft for the same
//! subject. The template re-renders as the preview changes; bevy_markup keeps a field's typed
//! text while its initial value (the draft it opened with) stays the same.
//!
//! **The rename box** names a run or a capture (`game/run_name`, `game/capture_name`). Built
//! fresh each time it opens, so its field shows the current name: bevy_markup reads an
//! `<input>`'s `value` when the field is built. Enter saves (bevy_markup submits a form only
//! from its submit button), Esc cancels.

use std::collections::HashMap;
use std::path::PathBuf;

use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit};
use bevy_markup::prelude::{HtmlElements, HtmlStylesheet, HtmlUi, TemplateContext};
use serde_json::{Value, json};

use super::{Action, Overlay, OverlayRoot, OverlayScale, STYLESHEET};
use crate::brp::HarnessUi;

/// The dialogs' padding, before the overlay's scale.
const PADDING: f32 = 16.0;
/// The rename box's width, before the overlay's scale.
const RENAME_WIDTH: f32 = 520.0;
/// Below this width (logical px, before the scale) the editor's preview goes under the text.
const NARROW: f32 = 760.0;

/// What a note written in the editor is about, and so where Add sends it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Subject {
    /// The run selected in the Runs view.
    Run,
    /// The capture open in the modal, or what is picked in it.
    Capture,
    /// The run being played (N in the overlay's main panel).
    Live,
}

#[derive(Debug, Clone)]
pub(super) enum DialogAction {
    Add,
    Close,
    Link,
    /// Insert links to what is picked in the capture modal and go back to the editor.
    InsertLinks,
    /// Back to the editor without linking.
    StopLinking,
    RenameSave(String),
    RenameRemove,
    RenameCancel,
}

impl DialogAction {
    pub(super) fn from_signal(name: &str, payload: &Value) -> Option<Self> {
        Some(match name {
            "harness:editor-add" => Self::Add,
            "harness:editor-close" => Self::Close,
            "harness:editor-link" => Self::Link,
            "harness:link-insert" => Self::InsertLinks,
            "harness:link-back" => Self::StopLinking,
            "harness:rename-save" => Self::RenameSave(
                payload
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
            ),
            "harness:rename-remove" => Self::RenameRemove,
            "harness:rename-cancel" => Self::RenameCancel,
            _ => return None,
        })
    }
}

pub(super) struct Editor {
    pub(super) subject: Subject,
    /// "barrel_1 in the capture taken when you add it", "this run", …
    about: String,
    /// The text it opened with (the draft): constant while it is open.
    initial: String,
    /// The field's text at the last look, and its preview.
    text: String,
    preview: String,
    message: Option<String>,
    focus: bool,
    /// Stepped aside while the person picks what to link in the capture modal.
    pub(super) linking: bool,
}

pub(super) enum RenameTarget {
    /// A run folder's name.
    Run(String),
    /// A capture's path.
    Capture(PathBuf),
}

pub(super) struct Rename {
    target: RenameTarget,
    title: String,
    current: String,
    message: Option<String>,
    focus: bool,
}

#[derive(Resource, Default)]
pub(super) struct Dialogs {
    pub(super) editor: Option<Editor>,
    pub(super) rename: Option<Rename>,
    /// Text put away unsent, by subject and what it was about.
    drafts: HashMap<String, String>,
}

impl Dialogs {
    pub(super) fn any_open(&self) -> bool {
        self.editor.is_some() || self.rename.is_some()
    }

    /// The editor is waiting for links picked in the capture modal.
    pub(super) fn linking(&self) -> bool {
        self.editor.as_ref().is_some_and(|editor| editor.linking)
    }
}

#[derive(Component)]
struct EditorRoot;

#[derive(Component)]
struct EditorUi;

#[derive(Component)]
struct RenameRoot;

#[derive(Component)]
struct RenameUi;

pub(super) fn install(app: &mut App) {
    app.init_resource::<Dialogs>()
        .add_systems(Update, (dialog_keys, focus_fields))
        .add_systems(
            PostUpdate,
            update_dialogs
                .after(super::scroll::ScrollbarsMeasured)
                .before(bevy_markup::prelude::HtmlUiSystems::Render),
        );
}

fn draft_key(subject: Subject, about: &str) -> String {
    format!("{subject:?}:{about}")
}

/// Opens the editor for a note on `subject` (replacing one open on another subject, whose
/// text is kept as its draft).
pub(super) fn open_editor(world: &mut World, subject: Subject, about: String) {
    put_editor_away(world);
    let initial = world
        .resource::<Dialogs>()
        .drafts
        .get(&draft_key(subject, &about))
        .cloned()
        .unwrap_or_default();
    world.resource_mut::<Dialogs>().editor = Some(Editor {
        subject,
        about,
        preview: preview_of(&initial),
        text: initial.clone(),
        initial,
        message: None,
        focus: true,
        linking: false,
    });
    let root = spawn_root(world, EditorRoot, i32::MAX - 4, false);
    spawn_template(world, root, EditorUi, "editor.html", true);
}

/// Closes the editor, keeping its text as the subject's draft.
pub(super) fn put_editor_away(world: &mut World) {
    let text = field_text(world, "editor-text");
    let mut dialogs = world.resource_mut::<Dialogs>();
    if let Some(editor) = dialogs.editor.take() {
        let key = draft_key(editor.subject, &editor.about);
        let text = text.unwrap_or(editor.text);
        if text.trim().is_empty() {
            dialogs.drafts.remove(&key);
        } else {
            dialogs.drafts.insert(key, text);
        }
    }
    despawn::<EditorRoot>(world);
}

pub(super) fn open_rename(world: &mut World, target: RenameTarget, title: String, current: String) {
    close_rename(world);
    world.resource_mut::<Dialogs>().rename = Some(Rename {
        target,
        title,
        current,
        message: None,
        focus: true,
    });
    let root = spawn_root(world, RenameRoot, i32::MAX - 3, true);
    spawn_template(world, root, RenameUi, "rename.html", false);
}

fn close_rename(world: &mut World) {
    world.resource_mut::<Dialogs>().rename = None;
    despawn::<RenameRoot>(world);
}

/// The overlay closed with the dialogs' nodes: the drafts stay.
pub(super) fn on_overlay_closed(world: &mut World) {
    let text = field_text(world, "editor-text");
    let mut dialogs = world.resource_mut::<Dialogs>();
    if let Some(editor) = dialogs.editor.take()
        && let Some(text) = text.filter(|text| !text.trim().is_empty())
    {
        dialogs
            .drafts
            .insert(draft_key(editor.subject, &editor.about), text);
    }
    dialogs.rename = None;
}

fn despawn<T: Component>(world: &mut World) {
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<T>>()
        .iter(world)
        .collect();
    for root in roots {
        world.entity_mut(root).despawn();
    }
}

/// A dialog's root: the whole window, dimmed; `centered` puts its panel in the middle.
pub(super) fn spawn_root(
    world: &mut World,
    marker: impl Component,
    z: i32,
    centered: bool,
) -> Entity {
    let scale = *world.resource::<OverlayScale>();
    world
        .spawn((
            OverlayRoot,
            marker,
            HarnessUi,
            GlobalZIndex(z),
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.7)),
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                bottom: Val::Px(0.0),
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                padding: UiRect::all(scale.px(PADDING)),
                flex_direction: FlexDirection::Column,
                justify_content: if centered {
                    JustifyContent::Center
                } else {
                    JustifyContent::Start
                },
                align_items: if centered {
                    AlignItems::Center
                } else {
                    AlignItems::Stretch
                },
                ..default()
            },
        ))
        .id()
}

fn spawn_template(world: &mut World, root: Entity, marker: impl Component, file: &str, fill: bool) {
    let assets = world.resource::<AssetServer>().clone();
    let scale = *world.resource::<OverlayScale>();
    let node = if fill {
        Node {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            min_height: Val::Px(0.0),
            ..default()
        }
    } else {
        Node {
            flex_direction: FlexDirection::Column,
            width: scale.px(RENAME_WIDTH),
            max_width: Val::Percent(100.0),
            ..default()
        }
    };
    let template = world
        .spawn((
            marker,
            HarnessUi,
            HtmlUi::new(assets.load(format!("embedded://bevy_mcp_harness/overlay/{file}"))),
            HtmlStylesheet(assets.load(STYLESHEET)),
            TemplateContext::new(),
            node,
        ))
        .id();
    world.entity_mut(root).add_child(template);
}

fn preview_of(text: &str) -> String {
    if text.trim().is_empty() {
        String::new()
    } else {
        super::markdown::note_html(text)
    }
}

/// The text of the field `id` in any overlay template.
fn field_text(world: &mut World, id: &str) -> Option<String> {
    let field = field_entity(world, id)?;
    world
        .get::<EditableText>(field)
        .map(|text| text.value().to_string())
}

fn field_entity(world: &mut World, id: &str) -> Option<Entity> {
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, Or<(With<EditorUi>, With<RenameUi>)>>()
        .iter(world)
        .collect();
    let mut state = bevy::ecs::system::SystemState::<HtmlElements>::new(world);
    let elements = state.get(world).ok()?;
    roots.iter().find_map(|&root| elements.by_id(root, id))
}

pub(super) fn act(world: &mut World, action: DialogAction) {
    match action {
        DialogAction::Add => add(world),
        DialogAction::Close => put_editor_away(world),
        DialogAction::Link => link(world),
        DialogAction::InsertLinks => {
            let links = super::runs::take_link_picks(world);
            if links.is_empty() {
                super::runs::link_message(world, "Pick something to link first.");
                return;
            }
            insert(world, &links.join(" "));
        }
        DialogAction::StopLinking => {
            super::runs::take_link_picks(world);
            insert(world, "");
        }
        DialogAction::RenameSave(name) if name.is_empty() => {
            if let Some(rename) = world.resource_mut::<Dialogs>().rename.as_mut() {
                rename.message = Some("Type a name, or Remove the one it has.".to_owned());
            }
        }
        DialogAction::RenameSave(name) => rename(world, &name),
        DialogAction::RenameRemove => rename(world, ""),
        DialogAction::RenameCancel => close_rename(world),
    }
}

/// Sends the editor's note where its subject says; it closes when the note was taken.
fn add(world: &mut World) {
    let Some(subject) = world
        .resource::<Dialogs>()
        .editor
        .as_ref()
        .map(|e| e.subject)
    else {
        return;
    };
    let text = field_text(world, "editor-text")
        .unwrap_or_default()
        .trim()
        .to_owned();
    if text.is_empty() {
        set_message(world, "Type a note first.".to_owned());
        return;
    }
    let result = match subject {
        Subject::Run => super::runs::run_note(world, text),
        Subject::Live => super::runs::live_note(world, text),
        Subject::Capture => super::runs::annotate(world, text),
    };
    match result {
        Ok(()) => {
            let mut dialogs = world.resource_mut::<Dialogs>();
            if let Some(editor) = dialogs.editor.take() {
                dialogs
                    .drafts
                    .remove(&draft_key(editor.subject, &editor.about));
            }
            despawn::<EditorRoot>(world);
        }
        Err(message) => set_message(world, message),
    }
}

fn set_message(world: &mut World, message: String) {
    if let Some(editor) = world.resource_mut::<Dialogs>().editor.as_mut() {
        editor.message = Some(message);
    }
}

/// Link…: on a capture the editor steps aside for picking.
fn link(world: &mut World) {
    let Some(subject) = world
        .resource::<Dialogs>()
        .editor
        .as_ref()
        .map(|e| e.subject)
    else {
        return;
    };
    match subject {
        Subject::Capture => {
            if let Some(editor) = world.resource_mut::<Dialogs>().editor.as_mut() {
                editor.linking = true;
            }
            super::runs::start_linking(world);
            show_editor(world, false);
        }
        Subject::Run | Subject::Live => {}
    }
}

fn show_editor(world: &mut World, shown: bool) {
    let display = if shown { Display::Flex } else { Display::None };
    let mut roots = world.query_filtered::<&mut Node, With<EditorRoot>>();
    for mut node in roots.iter_mut(world) {
        node.display = display;
    }
}

/// `text` inserted at the editor's cursor, and the editor back in view with the focus.
fn insert(world: &mut World, text: &str) {
    if let Some(editor) = world.resource_mut::<Dialogs>().editor.as_mut() {
        editor.linking = false;
        editor.focus = true;
        editor.message = None;
    }
    show_editor(world, true);
    if text.is_empty() {
        return;
    }
    if let Some(field) = field_entity(world, "editor-text")
        && let Some(mut editable) = world.get_mut::<EditableText>(field)
    {
        editable.queue_edit(TextEdit::Insert(text.into()));
    }
}

fn rename(world: &mut World, name: &str) {
    let Some(target) = world
        .resource::<Dialogs>()
        .rename
        .as_ref()
        .map(|r| match &r.target {
            RenameTarget::Run(run) => ("game/run_name", json!({"run": run, "name": name})),
            RenameTarget::Capture(path) => (
                "game/capture_name",
                json!({"capture": path.display().to_string(), "name": name}),
            ),
        })
    else {
        return;
    };
    match crate::dispatch::run_as(world, target.0, Some(target.1), Some("human")) {
        Ok(_) => {
            close_rename(world);
            super::runs::renamed(world, name);
        }
        Err(error) => {
            if let Some(rename) = world.resource_mut::<Dialogs>().rename.as_mut() {
                rename.message = Some(error.message);
            }
        }
    }
}

/// The editor's root or the rename box's.
type DialogRoot = Or<(With<EditorUi>, With<RenameUi>)>;

/// The dialogs' roots (editor or rename) and their fields, by id.
#[derive(bevy::ecs::system::SystemParam)]
struct DialogFields<'w, 's> {
    roots: Query<'w, 's, (Entity, Has<EditorUi>), DialogRoot>,
    elements: HtmlElements<'w, 's>,
    fields: Query<'w, 's, &'static EditableText>,
}

impl DialogFields<'_, '_> {
    /// The element `id` under the editor's root (`editor`) or the rename box's.
    fn element(&self, id: &str, editor: bool) -> Option<Entity> {
        self.roots
            .iter()
            .find(|(_, is_editor)| *is_editor == editor)
            .and_then(|(root, _)| self.elements.by_id(root, id))
    }

    fn text(&self, field: Option<Entity>) -> Option<String> {
        field
            .and_then(|field| self.fields.get(field).ok())
            .map(|text| text.value().to_string())
    }
}

/// Ctrl+Enter in the editor adds; Enter in the rename field saves; Esc closes the topmost
/// dialog (linking: back to the editor). The overlay's input isolation empties
/// `ButtonInput<KeyCode>`, not the messages or the logical keys.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn dialog_keys(
    mut keys: MessageReader<KeyboardInput>,
    (logical, bindings): (Res<super::OverlayKeys>, Res<super::bindings::Bindings>),
    focus: Option<Res<bevy::input_focus::InputFocus>>,
    dialogs: Res<Dialogs>,
    ui: DialogFields,
    runs: Res<super::runs::RunsView>,
    mut overlay: ResMut<Overlay>,
) {
    use super::bindings::Bound;
    let pressed: Vec<(Key, bool, bool)> = keys
        .read()
        .filter(|key| key.state == ButtonState::Pressed)
        .map(|key| {
            // Typing in a field doesn't matter here: the editor's keys hold Ctrl by default,
            // and one bound to a bare key is still the editor's (it has no other use there).
            let link = bindings.pressed(Bound::Link, key, &logical.0, false);
            let add = bindings.pressed(Bound::AddNote, key, &logical.0, false);
            (key.logical_key.clone(), link, add)
        })
        .collect();
    if pressed.is_empty() || !dialogs.any_open() {
        return;
    }
    let focused = focus.and_then(|focus| focus.get());
    let field = |id: &str, editor: bool| focused.is_some() && ui.element(id, editor) == focused;
    // The capture modal's search has the focus while linking: Esc is the search's.
    let searching = runs.searching();
    let can_link = dialogs
        .editor
        .as_ref()
        .is_some_and(|editor| editor.subject == Subject::Capture);
    for (key, link, add) in pressed {
        // Ctrl+R by default ("reference": the left hand's, the right picks with the mouse):
        // Link… in the editor; while linking, Insert.
        if link && can_link {
            overlay.actions.push(Action::Dialog(if dialogs.linking() {
                DialogAction::InsertLinks
            } else {
                DialogAction::Link
            }));
            continue;
        }
        let action = match key {
            Key::Escape if dialogs.rename.is_some() => DialogAction::RenameCancel,
            Key::Escape if dialogs.linking() && searching => continue,
            Key::Escape if dialogs.linking() => DialogAction::StopLinking,
            Key::Escape if dialogs.editor.is_some() => DialogAction::Close,
            _ if add
                && dialogs.rename.is_none()
                && dialogs.editor.is_some()
                && !dialogs.linking() =>
            {
                DialogAction::Add
            }
            Key::Enter if field("rename-field", false) => DialogAction::RenameSave(
                ui.text(focused)
                    .map(|text| text.trim().to_owned())
                    .unwrap_or_default(),
            ),
            _ => continue,
        };
        overlay.actions.push(Action::Dialog(action));
    }
}

/// A dialog's field takes the focus once it exists (bevy_markup otherwise focuses the first
/// focusable element of whichever template finished loading first).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn focus_fields(
    mut dialogs: ResMut<Dialogs>,
    mut focus: ResMut<bevy::input_focus::InputFocus>,
    editor_ui: Query<Entity, With<EditorUi>>,
    rename_ui: Query<Entity, With<RenameUi>>,
    elements: HtmlElements,
) {
    let mut set = |root: Option<Entity>, id: &str| {
        let field = root.and_then(|root| elements.by_id(root, id));
        if let Some(field) = field {
            focus.set(field, bevy::input_focus::FocusCause::Navigated);
        }
        field.is_some()
    };
    if let Some(rename) = dialogs.rename.as_mut()
        && rename.focus
    {
        rename.focus = !set(rename_ui.iter().next(), "rename-field");
    } else if let Some(editor) = dialogs.editor.as_mut()
        && editor.focus
        && !editor.linking
    {
        editor.focus = !set(editor_ui.iter().next(), "editor-text");
    }
}

/// The dialogs' template values; the preview follows the editor's text.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn update_dialogs(
    mut dialogs: ResMut<Dialogs>,
    scrollbars: Res<super::scroll::Scrollbars>,
    scale: Res<OverlayScale>,
    viewport: super::OverlayViewport,
    ui: DialogFields,
    mut contexts: Query<(&mut TemplateContext, Has<EditorUi>), DialogRoot>,
    keys: Res<super::bindings::Bindings>,
) {
    let typed = ui.text(ui.element("editor-text", true));
    if let Some(editor) = dialogs.editor.as_mut()
        && let Some(typed) = typed
        && typed != editor.text
    {
        editor.preview = preview_of(&typed);
        editor.text = typed;
    }
    // The UI camera's logical viewport, as the panels use: an offscreen game's `Window`
    // isn't the size of its target.
    let narrow = viewport
        .size()
        .is_some_and(|viewport| viewport.x < NARROW * scale.0);
    let bar = |id: &str| scrollbars.states.get(id).copied().unwrap_or_default();
    let editor = dialogs.editor.as_ref().map(|editor| {
        let can_link = match editor.subject {
            Subject::Capture => true,
            Subject::Run | Subject::Live => false,
        };
        json!({
            "about": super::runs::breakable(&editor.about),
            "initial": editor.initial,
            "preview": editor.preview,
            "message": editor.message,
            "can_link": can_link,
            "link_hint": match editor.subject {
                Subject::Capture => "Link… lets you click things in the capture to link them.",
                Subject::Run | Subject::Live => "",
            },
            "narrow": narrow,
            "scroll": {"editor-text": bar("editor-text"), "editor-preview": bar("editor-preview")},
        })
    });
    let rename = dialogs.rename.as_ref().map(|rename| {
        json!({
            "title": super::runs::breakable(&rename.title),
            // A run has a name; a capture a caption (its file keeps its time and view).
            "noun": match rename.target {
                RenameTarget::Run(_) => "name",
                RenameTarget::Capture(_) => "caption",
            },
            "current": rename.current,
            "message": rename.message,
        })
    });
    for (mut context, is_editor) in &mut contexts {
        let Some(value) = (if is_editor { &editor } else { &rename }) else {
            continue;
        };
        let mut value = value.clone();
        value["key"] = keys.labels().clone();
        let next = TemplateContext::from_serialize(&value);
        if context.0 != next.0 {
            *context = next;
        }
    }
}

/// The open dialogs' template values (for tests).
#[cfg(test)]
pub(super) fn dialog_state(world: &World) -> Value {
    let dialogs = world.resource::<Dialogs>();
    json!({
        "editor": dialogs.editor.as_ref().map(|e| json!({
            "subject": format!("{:?}", e.subject),
            "about": e.about,
            "text": e.text,
            "preview": e.preview,
            "message": e.message,
            "linking": e.linking,
        })),
        "rename": dialogs.rename.as_ref().map(|r| json!({
            "title": r.title, "current": r.current, "message": r.message,
        })),
    })
}

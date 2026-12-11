use crate::git_panel::GitPanel;
use agent_settings::AgentSettings;
use collections::{HashMap, HashSet};
use editor::{
    ConflictsBase, ConflictsOurs, ConflictsOursMarker, ConflictsOuter, ConflictsTheirs,
    ConflictsTheirsMarker, Editor, MultiBuffer, MultiBufferOffset, RowHighlightOptions,
    SelectionEffects, ToOffset as _,
    display_map::{BlockContext, BlockPlacement, BlockProperties, BlockStyle, CustomBlockId},
    scroll::Autoscroll,
};
use gpui::{
    AnyView, App, ClickEvent, Context, DismissEvent, Empty, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    Subscription, Task, WeakEntity, actions, rems,
};
use language::{Anchor, Buffer, BufferId};
use picker::{Picker, PickerDelegate};
use project::{
    ConflictRegion, ConflictSet, ConflictSetUpdate, Project, ProjectPath,
    git_store::{GitStore, GitStoreEvent, RepositoryEvent},
};
use settings::Settings;
use std::{ops::Range, sync::Arc};
use ui::{ButtonLike, Divider, ListItem, ListItemSpacing, Tooltip, prelude::*};
use util::debug_panic;
use workspace::{HideStatusItem, ModalView, StatusItemView, Workspace, item::ItemHandle};
use zed_actions::agent::{
    ConflictContent, ResolveConflictedFilesWithAgent, ResolveConflictsWithAgent,
};

actions!(
    merge_conflict,
    [
        /// Jump to the next merge conflict in the active editor.
        NextConflict,
        /// Jump to the previous merge conflict in the active editor.
        PreviousConflict,
    ]
);

pub(crate) struct ConflictAddon {
    buffers: HashMap<BufferId, BufferConflicts>,
    _action_subscriptions: Vec<Subscription>,
}

struct BufferConflicts {
    block_ids: Vec<(Range<Anchor>, CustomBlockId)>,
    fallback_block_id: Option<CustomBlockId>,
    conflict_set: Entity<ConflictSet>,
    _subscription: Subscription,
}

impl editor::Addon for ConflictAddon {
    fn to_any(&self) -> &dyn std::any::Any {
        self
    }

    fn to_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

pub fn register_editor(editor: &mut Editor, buffer: Entity<MultiBuffer>, cx: &mut Context<Editor>) {
    let is_singleton = editor.buffer().read(cx).is_singleton();
    if !editor.mode().is_full()
        || (!is_singleton && !editor.buffer().read(cx).all_diff_hunks_expanded())
        || editor.read_only(cx)
    {
        return;
    }

    let action_subscriptions = {
        let editor_handle = cx.weak_entity();
        let next = editor.register_action({
            let editor_handle = editor_handle.clone();
            move |_: &NextConflict, window, cx| {
                if let Some(editor) = editor_handle.upgrade() {
                    editor.update(cx, |editor, cx| move_to_conflict(editor, true, window, cx));
                }
            }
        });
        let previous = editor.register_action(move |_: &PreviousConflict, window, cx| {
            if let Some(editor) = editor_handle.upgrade() {
                editor.update(cx, |editor, cx| move_to_conflict(editor, false, window, cx));
            }
        });
        vec![next, previous]
    };

    editor.register_addon(ConflictAddon {
        buffers: Default::default(),
        _action_subscriptions: action_subscriptions,
    });

    if is_singleton {
        let buffers = buffer.read(cx).all_buffers();
        for buffer in buffers {
            open_conflict_set_for_buffer(editor, buffer, cx);
        }
    }
}

fn open_conflict_set_for_buffer(
    _editor: &mut Editor,
    buffer: Entity<Buffer>,
    cx: &mut Context<Editor>,
) {
    let buffer = buffer.downgrade();

    cx.spawn(async move |editor, cx| {
        let buffer_id = buffer.read_with(cx, |buffer, _| buffer.remote_id())?;
        if let Some(conflict_set) = editor.read_with(cx, |editor, _| {
            editor
                .addon::<ConflictAddon>()
                .and_then(|addon| addon.buffers.get(&buffer_id))
                .map(|buffer_conflicts| buffer_conflicts.conflict_set.clone())
        })? {
            editor.update(cx, |editor, cx| {
                buffer_ranges_updated(editor, conflict_set, cx);
            })?;
            return anyhow::Ok(());
        }

        let Some(project) = editor.read_with(cx, |editor, _| editor.project().cloned())? else {
            return anyhow::Ok(());
        };
        let git_store = project.read_with(cx, |project, _| project.git_store().clone());
        let Some(buffer) = buffer.upgrade() else {
            return Ok(());
        };
        let conflict_set = git_store
            .update(cx, |git_store, cx| {
                git_store.open_conflict_set(buffer.clone(), cx)
            })
            .await;
        editor.update(cx, |editor, cx| {
            buffer_ranges_updated(editor, conflict_set, cx);
        })?;
        Ok(())
    })
    .detach();
}

pub(crate) fn buffer_ranges_updated(
    editor: &mut Editor,
    conflict_set: Entity<ConflictSet>,
    cx: &mut Context<Editor>,
) {
    let buffer_id = conflict_set.read(cx).snapshot.buffer_id;
    if editor.buffer().read(cx).buffer(buffer_id).is_none() {
        return;
    }

    let Some(conflict_addon) = editor.addon_mut::<ConflictAddon>() else {
        return;
    };
    let buffer_conflicts = conflict_addon.buffers.entry(buffer_id).or_insert_with(|| {
        let subscription = cx.subscribe(&conflict_set, conflicts_updated);
        BufferConflicts {
            block_ids: Vec::new(),
            fallback_block_id: None,
            conflict_set: conflict_set.clone(),
            _subscription: subscription,
        }
    });

    let conflict_set = buffer_conflicts.conflict_set.clone();
    let conflicts_len = conflict_set.read(cx).snapshot().conflicts.len();
    let addon_conflicts_len = buffer_conflicts.block_ids.len();
    conflicts_updated(
        editor,
        conflict_set,
        &ConflictSetUpdate {
            buffer_range: None,
            old_range: 0..addon_conflicts_len,
            new_range: 0..conflicts_len,
        },
        cx,
    );
}

pub(crate) fn buffers_removed(
    editor: &mut Editor,
    removed_buffer_ids: &[BufferId],
    cx: &mut Context<Editor>,
) {
    let mut removed_block_ids = HashSet::default();
    let Some(conflict_addon) = editor.addon_mut::<ConflictAddon>() else {
        return;
    };
    conflict_addon.buffers.retain(|buffer_id, buffer| {
        if removed_buffer_ids.contains(buffer_id) {
            removed_block_ids.extend(buffer.block_ids.iter().map(|(_, block_id)| *block_id));
            if let Some(id) = buffer.fallback_block_id.take() {
                removed_block_ids.insert(id);
            }
            false
        } else {
            true
        }
    });
    editor.remove_blocks(removed_block_ids, None, cx);
}

/// Move the cursor to the next (or previous) merge conflict in the editor,
/// wrapping around at the ends.
fn move_to_conflict(
    editor: &mut Editor,
    forward: bool,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let mut offsets: Vec<MultiBufferOffset> = Vec::new();
    {
        let Some(conflict_addon) = editor.addon::<ConflictAddon>() else {
            return;
        };
        let multibuffer = editor.buffer().read(cx);
        let snapshot = multibuffer.snapshot(cx);
        for buffer_conflicts in conflict_addon.buffers.values() {
            let conflict_set = buffer_conflicts.conflict_set.read(cx).snapshot();
            for conflict in conflict_set.conflicts.iter() {
                if let Some(range) =
                    snapshot.buffer_anchor_range_to_anchor_range(conflict.range.clone())
                {
                    offsets.push(range.start.to_offset(&snapshot));
                }
            }
        }
    }

    if offsets.is_empty() {
        return;
    }
    offsets.sort_unstable();
    offsets.dedup();

    let cursor = {
        let display_snapshot = editor.display_snapshot(cx);
        editor
            .selections
            .newest::<MultiBufferOffset>(&display_snapshot)
            .head()
    };

    let target = if forward {
        offsets
            .iter()
            .copied()
            .find(|&offset| offset > cursor)
            .or_else(|| offsets.first().copied())
    } else {
        offsets
            .iter()
            .copied()
            .rev()
            .find(|&offset| offset < cursor)
            .or_else(|| offsets.last().copied())
    };

    let Some(target) = target else {
        return;
    };

    editor.change_selections(
        SelectionEffects::scroll(Autoscroll::center()),
        window,
        cx,
        |selections| selections.select_ranges([target..target]),
    );
}

#[ztracing::instrument(skip_all)]
fn conflicts_updated(
    editor: &mut Editor,
    conflict_set: Entity<ConflictSet>,
    event: &ConflictSetUpdate,
    cx: &mut Context<Editor>,
) {
    let buffer_id = conflict_set.read(cx).snapshot.buffer_id;
    let has_conflict = conflict_set.read(cx).has_conflict;
    let conflict_set = conflict_set.read(cx).snapshot();
    let snapshot = editor.buffer().read(cx).snapshot(cx);
    let old_range = {
        let Some(conflict_addon) = editor.addon_mut::<ConflictAddon>() else {
            return;
        };
        let Some(buffer_conflicts) = conflict_addon.buffers.get(&buffer_id) else {
            return;
        };
        match buffer_conflicts.block_ids.get(event.old_range.clone()) {
            Some(_) => Some(event.old_range.clone()),
            None => {
                debug_panic!(
                    "conflicts updated event old range is invalid for buffer conflicts view (block_ids len is {:?}, old_range is {:?})",
                    buffer_conflicts.block_ids.len(),
                    event.old_range,
                );
                if event.old_range.start <= event.old_range.end {
                    Some(
                        event.old_range.start.min(buffer_conflicts.block_ids.len())
                            ..event.old_range.end.min(buffer_conflicts.block_ids.len()),
                    )
                } else {
                    None
                }
            }
        }
    };

    // Remove obsolete highlights and blocks
    let Some(conflict_addon) = editor.addon_mut::<ConflictAddon>() else {
        return;
    };
    if let Some((buffer_conflicts, old_range)) = conflict_addon
        .buffers
        .get_mut(&buffer_id)
        .zip(old_range.clone())
    {
        let old_conflicts = buffer_conflicts.block_ids[old_range].to_owned();
        let mut removed_highlighted_ranges = Vec::new();
        let mut removed_block_ids = HashSet::default();
        for (conflict_range, block_id) in old_conflicts {
            let Some(range) = snapshot.buffer_anchor_range_to_anchor_range(conflict_range) else {
                continue;
            };
            removed_highlighted_ranges.push(range);
            removed_block_ids.insert(block_id);
        }

        editor.remove_gutter_highlights::<ConflictsOuter>(removed_highlighted_ranges.clone(), cx);

        editor.remove_highlighted_rows::<ConflictsOuter>(removed_highlighted_ranges.clone(), cx);
        editor.remove_highlighted_rows::<ConflictsTheirs>(removed_highlighted_ranges.clone(), cx);
        editor.remove_highlighted_rows::<ConflictsBase>(removed_highlighted_ranges.clone(), cx);
        editor.remove_highlighted_rows::<ConflictsTheirsMarker>(
            removed_highlighted_ranges.clone(),
            cx,
        );
        editor.remove_highlighted_rows::<ConflictsTheirs>(removed_highlighted_ranges.clone(), cx);
        editor.remove_highlighted_rows::<ConflictsTheirsMarker>(
            removed_highlighted_ranges.clone(),
            cx,
        );
        editor.remove_blocks(removed_block_ids, None, cx);
    }

    // Add new highlights and blocks
    let editor_handle = cx.weak_entity();
    let new_conflicts = &conflict_set.conflicts[event.new_range.clone()];
    let mut converted_ranges = snapshot
        .ordered_buffer_anchor_ranges_to_anchor_ranges(new_conflicts.iter().flat_map(|conflict| {
            [
                conflict.range.start..conflict.range.start,
                conflict.range.clone(),
                conflict.ours.clone(),
                conflict.theirs.clone(),
            ]
        }))
        .into_iter();
    let mut blocks = Vec::new();
    let total_conflicts = conflict_set.conflicts.len();
    for (index_in_buffer, conflict) in new_conflicts.iter().enumerate() {
        let block_anchor = converted_ranges.next().flatten().map(|range| range.start);
        let outer = converted_ranges.next().flatten();
        let ours = converted_ranges.next().flatten();
        let theirs = converted_ranges.next().flatten();
        let base = conflict
            .base
            .as_ref()
            .and_then(|base| snapshot.buffer_anchor_range_to_anchor_range(base.clone()));
        if let (Some(outer), Some(ours), Some(theirs)) = (outer, ours, theirs) {
            update_conflict_highlighting(editor, conflict, outer, ours, theirs, base, cx);
        }

        if let Some(anchor) = block_anchor {
            let editor_handle = editor_handle.clone();
            let conflict_index = event.new_range.start + index_in_buffer;
            let preview = editor
                .buffer()
                .read(cx)
                .buffer(conflict.ours.end.buffer_id)
                .map(|buffer| {
                    let buffer_snapshot = buffer.read(cx).snapshot();
                    ConflictSidePreview {
                        ours: buffer_snapshot
                            .text_for_range(conflict.ours.clone())
                            .collect(),
                        theirs: buffer_snapshot
                            .text_for_range(conflict.theirs.clone())
                            .collect(),
                    }
                });
            blocks.push(BlockProperties {
                placement: BlockPlacement::Above(anchor),
                height: Some(1),
                style: BlockStyle::Sticky,
                render: Arc::new({
                    let conflict = conflict.clone();
                    move |cx| {
                        render_conflict_buttons(
                            &conflict,
                            preview.as_ref(),
                            conflict_index,
                            total_conflicts,
                            editor_handle.clone(),
                            cx,
                        )
                    }
                }),
                priority: 0,
            })
        }
    }
    let new_block_ids = editor.insert_blocks(blocks, None, cx);

    let Some(conflict_addon) = editor.addon_mut::<ConflictAddon>() else {
        return;
    };
    let had_fallback = conflict_addon
        .buffers
        .get(&buffer_id)
        .and_then(|b| b.fallback_block_id);
    if let Some((buffer_conflicts, old_range)) =
        conflict_addon.buffers.get_mut(&buffer_id).zip(old_range)
    {
        buffer_conflicts.block_ids.splice(
            old_range,
            new_conflicts
                .iter()
                .map(|conflict| conflict.range.clone())
                .zip(new_block_ids),
        );
    }

    let needs_fallback = conflict_set.conflicts.is_empty() && has_conflict;
    if !needs_fallback {
        if let Some(block_id) = had_fallback {
            editor.remove_blocks(HashSet::from_iter([block_id]), None, cx);
            if let Some(conflict_addon) = editor.addon_mut::<ConflictAddon>() {
                if let Some(buffer_conflicts) = conflict_addon.buffers.get_mut(&buffer_id) {
                    buffer_conflicts.fallback_block_id = None;
                }
            }
        }
    } else if had_fallback.is_none() {
        let editor_handle = cx.weak_entity();
        let anchor = snapshot.anchor_before(MultiBufferOffset(0));
        let block_ids = editor.insert_blocks(
            vec![BlockProperties {
                placement: BlockPlacement::Above(anchor),
                height: Some(1),
                style: BlockStyle::Sticky,
                render: Arc::new({
                    let editor_handle = editor_handle.clone();
                    move |cx| render_conflict_fallback(editor_handle.clone(), cx)
                }),
                priority: 0,
            }],
            None,
            cx,
        );
        if let Some(id) = block_ids.into_iter().next() {
            if let Some(conflict_addon) = editor.addon_mut::<ConflictAddon>() {
                if let Some(buffer_conflicts) = conflict_addon.buffers.get_mut(&buffer_id) {
                    buffer_conflicts.fallback_block_id = Some(id);
                }
            }
        }
    }
}

#[ztracing::instrument(skip_all)]
fn update_conflict_highlighting(
    editor: &mut Editor,
    conflict: &ConflictRegion,
    outer: Range<editor::Anchor>,
    ours: Range<editor::Anchor>,
    theirs: Range<editor::Anchor>,
    base: Option<Range<editor::Anchor>>,
    cx: &mut Context<Editor>,
) {
    log::debug!("update conflict highlighting for {conflict:?}");

    let ours_background = |cx: &App| cx.theme().colors().version_control_conflict_marker_ours;
    let theirs_background = |cx: &App| cx.theme().colors().version_control_conflict_marker_theirs;
    let base_background = |cx: &App| cx.theme().colors().text_muted.opacity(0.16);

    let options = RowHighlightOptions {
        include_gutter: true,
        ..Default::default()
    };

    editor.insert_gutter_highlight::<ConflictsOuter>(
        outer.start..theirs.end,
        |cx| cx.theme().colors().editor_background,
        cx,
    );

    // Prevent diff hunk highlighting within the entire conflict region.
    editor.highlight_rows::<ConflictsOuter>(outer.clone(), theirs_background, options, cx);
    editor.highlight_rows::<ConflictsOurs>(ours.clone(), ours_background, options, cx);
    editor.highlight_rows::<ConflictsOursMarker>(
        outer.start..ours.start,
        ours_background,
        options,
        cx,
    );
    editor.highlight_rows::<ConflictsTheirs>(theirs.clone(), theirs_background, options, cx);
    if let Some(base) = base.clone() {
        editor.highlight_rows::<ConflictsBase>(base, base_background, options, cx);
    }
    editor.highlight_rows::<ConflictsTheirsMarker>(
        theirs.end..outer.end,
        theirs_background,
        options,
        cx,
    );
}

#[derive(Clone, Debug)]
struct ConflictSidePreview {
    ours: String,
    theirs: String,
}

const PREVIEW_MAX_LINES: usize = 10;
const PREVIEW_MAX_LINE_CHARS: usize = 100;

/// Format one side's content for the hover tooltip: at most
/// [`PREVIEW_MAX_LINES`] lines, each cut to [`PREVIEW_MAX_LINE_CHARS`]
/// characters, with an ellipsis when anything was left out.
fn preview_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return vec!["(empty)".to_owned()];
    }

    let mut lines = Vec::new();
    let mut truncated = false;
    for (index, line) in text.lines().enumerate() {
        if index >= PREVIEW_MAX_LINES {
            truncated = true;
            break;
        }
        let mut preview: String = line.chars().take(PREVIEW_MAX_LINE_CHARS).collect();
        if preview.chars().count() < line.chars().count() {
            preview.push('…');
            truncated = true;
        }
        lines.push(preview);
    }
    if truncated {
        lines.push("…".to_owned());
    }
    if lines.is_empty() {
        lines.push("(empty)".to_owned());
    }
    lines
}

fn side_preview_tooltip(
    title: SharedString,
    text: String,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    Tooltip::element(move |_, cx| {
        let lines = preview_lines(&text);
        v_flex()
            .gap_1()
            .child(
                Label::new(title.clone())
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(
                v_flex().gap_0p5().children(
                    lines
                        .into_iter()
                        .map(|line| Label::new(line).size(LabelSize::Small).buffer_font(cx)),
                ),
            )
            .into_any_element()
    })
}

fn render_conflict_buttons(
    conflict: &ConflictRegion,
    preview: Option<&ConflictSidePreview>,
    conflict_index: usize,
    total_conflicts: usize,
    editor: WeakEntity<Editor>,
    cx: &mut BlockContext,
) -> AnyElement {
    let is_ai_enabled = AgentSettings::get_global(cx).enabled(cx);

    let ours_label = if conflict.ours_branch_name.is_empty() {
        "Keep Current".to_string()
    } else {
        format!("Keep Current ({})", conflict.ours_branch_name)
    };
    let theirs_label = if conflict.theirs_branch_name.is_empty() {
        "Take Incoming".to_string()
    } else {
        format!("Take Incoming ({})", conflict.theirs_branch_name)
    };

    let mut ours_button = Button::new("head", ours_label.clone())
        .label_size(LabelSize::Small)
        .on_click({
            let editor = editor.clone();
            let conflict = conflict.clone();
            let ours = conflict.ours.clone();
            move |_, window, cx| {
                resolve_conflict(
                    editor.clone(),
                    conflict.clone(),
                    vec![ours.clone()],
                    window,
                    cx,
                )
                .detach()
            }
        });
    if let Some(preview) = preview {
        ours_button = ours_button.tooltip(side_preview_tooltip(
            SharedString::from(ours_label.clone()),
            preview.ours.clone(),
        ));
    }

    let mut theirs_button = Button::new("origin", theirs_label.clone())
        .label_size(LabelSize::Small)
        .on_click({
            let editor = editor.clone();
            let conflict = conflict.clone();
            let theirs = conflict.theirs.clone();
            move |_, window, cx| {
                resolve_conflict(
                    editor.clone(),
                    conflict.clone(),
                    vec![theirs.clone()],
                    window,
                    cx,
                )
                .detach()
            }
        });
    if let Some(preview) = preview {
        theirs_button = theirs_button.tooltip(side_preview_tooltip(
            SharedString::from(theirs_label.clone()),
            preview.theirs.clone(),
        ));
    }

    let mut both_button = Button::new("both", "Keep Both (Current → Incoming)")
        .label_size(LabelSize::Small)
        .on_click({
            let editor = editor.clone();
            let conflict = conflict.clone();
            let ours = conflict.ours.clone();
            let theirs = conflict.theirs.clone();
            move |_, window, cx| {
                resolve_conflict(
                    editor.clone(),
                    conflict.clone(),
                    vec![ours.clone(), theirs.clone()],
                    window,
                    cx,
                )
                .detach()
            }
        });
    if let Some(preview) = preview {
        both_button = both_button.tooltip(side_preview_tooltip(
            SharedString::from("Keep Both (Current → Incoming)"),
            format!("{}{}", preview.ours, preview.theirs),
        ));
    }

    h_flex()
        .id(cx.block_id)
        .h(cx.line_height)
        .ml(cx.margins.gutter.width)
        .gap_1()
        .bg(cx.theme().colors().editor_background)
        .child(
            Label::new(format!(
                "Conflict {} of {}",
                conflict_index + 1,
                total_conflicts
            ))
            .size(LabelSize::XSmall)
            .color(Color::Muted),
        )
        .child(Divider::vertical())
        .child(ours_button)
        .child(theirs_button)
        .child(both_button)
        .child(
            Button::new("mark-resolved", "Mark as Resolved")
                .label_size(LabelSize::Small)
                .tooltip(Tooltip::text(
                    "Keep your edits and remove the conflict markers",
                ))
                .on_click({
                    let editor = editor.clone();
                    let conflict = conflict.clone();
                    move |_, window, cx| {
                        mark_conflict_resolved(editor.clone(), conflict.clone(), window, cx)
                            .detach()
                    }
                }),
        )
        .when(conflict.base.is_some(), |this| {
            this.child(
                Label::new("3-way (common ancestor shown)")
                    .size(LabelSize::XSmall)
                    .color(Color::Muted),
            )
        })
        .when(is_ai_enabled, |this| {
            this.child(Divider::vertical()).child(
                Button::new("resolve-with-agent", "Resolve with Agent")
                    .label_size(LabelSize::Small)
                    .start_icon(
                        Icon::new(IconName::ZedAssistant)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .on_click({
                        let conflict = conflict.clone();
                        move |_, window, cx| {
                            let content = editor
                                .update(cx, |editor, cx| {
                                    let multibuffer = editor.buffer().read(cx);
                                    let buffer_id = conflict.ours.end.buffer_id;
                                    let buffer = multibuffer.buffer(buffer_id)?;
                                    let buffer_read = buffer.read(cx);
                                    let snapshot = buffer_read.snapshot();
                                    let conflict_text = snapshot
                                        .text_for_range(conflict.range.clone())
                                        .collect::<String>();
                                    let file_path = buffer_read
                                        .file()
                                        .and_then(|file| file.as_local())
                                        .map(|f| f.abs_path(cx).to_string_lossy().to_string())
                                        .unwrap_or_default();
                                    Some(ConflictContent {
                                        file_path,
                                        conflict_text,
                                        ours_branch_name: conflict.ours_branch_name.to_string(),
                                        theirs_branch_name: conflict.theirs_branch_name.to_string(),
                                    })
                                })
                                .ok()
                                .flatten();
                            if let Some(content) = content {
                                window.dispatch_action(
                                    Box::new(ResolveConflictsWithAgent {
                                        conflicts: vec![content],
                                    }),
                                    cx,
                                );
                            }
                        }
                    }),
            )
        })
        .into_any()
}

fn is_merge_in_progress(project: &Project, cx: &App) -> bool {
    let git_store = project.git_store().read(cx);
    for repo in git_store.repositories().values() {
        if repo.read(cx).snapshot().merge.message.is_some() {
            return true;
        }
    }
    false
}

fn collect_conflicted_project_paths(project: &Project, cx: &App) -> Vec<ProjectPath> {
    let git_store = project.git_store().read(cx);
    let mut paths = Vec::new();

    for repo in git_store.repositories().values() {
        let snapshot = repo.read(cx).snapshot();
        for (repo_path, _) in snapshot.merge.merge_heads_by_conflicted_path.iter() {
            let is_currently_conflicted = snapshot
                .status_for_path(repo_path)
                .is_some_and(|entry| entry.status.is_conflicted());
            if !is_currently_conflicted {
                continue;
            }
            if let Some(project_path) = repo.read(cx).repo_path_to_project_path(repo_path, cx) {
                paths.push(project_path);
            }
        }
    }

    paths
}

fn project_paths_to_strings(paths: &[ProjectPath]) -> Vec<String> {
    paths
        .iter()
        .map(|project_path| {
            project_path
                .path
                .as_std_path()
                .to_string_lossy()
                .to_string()
        })
        .collect()
}

pub(crate) fn resolve_conflict(
    editor: WeakEntity<Editor>,
    resolved_conflict: ConflictRegion,
    ranges: Vec<Range<Anchor>>,
    window: &mut Window,
    cx: &mut App,
) -> Task<()> {
    window.spawn(cx, async move |cx| {
        editor
            .update(cx, |editor, cx| {
                let multibuffer = editor.buffer().clone();
                let buffer_id = resolved_conflict.ours.end.buffer_id;
                let buffer = multibuffer.read(cx).buffer(buffer_id)?;
                resolved_conflict.resolve(buffer.clone(), &ranges, cx);
                remove_conflict_block_and_highlights(editor, &resolved_conflict, cx);
                Some(())
            })
            .ok();
    })
}

/// Mark a conflict resolved without picking a side: keep whatever text the
/// user left between the markers and delete only the marker lines (and the
/// base section, if present).
pub(crate) fn mark_conflict_resolved(
    editor: WeakEntity<Editor>,
    conflict: ConflictRegion,
    window: &mut Window,
    cx: &mut App,
) -> Task<()> {
    window.spawn(cx, async move |cx| {
        editor
            .update(cx, |editor, cx| {
                let multibuffer = editor.buffer().clone();
                let buffer_id = conflict.ours.end.buffer_id;
                let buffer = multibuffer.read(cx).buffer(buffer_id)?;
                conflict.mark_as_resolved(buffer.clone(), cx);
                remove_conflict_block_and_highlights(editor, &conflict, cx);
                Some(())
            })
            .ok();
    })
}

fn remove_conflict_block_and_highlights(
    editor: &mut Editor,
    conflict: &ConflictRegion,
    cx: &mut Context<Editor>,
) {
    let multibuffer = editor.buffer().clone();
    let buffer_id = conflict.ours.end.buffer_id;
    let Some(buffer) = multibuffer.read(cx).buffer(buffer_id) else {
        return;
    };
    let buffer_snapshot = buffer.read(cx).snapshot();
    let Some(conflict_addon) = editor.addon_mut::<ConflictAddon>() else {
        return;
    };
    let Some(state) = conflict_addon.buffers.get_mut(&buffer_snapshot.remote_id()) else {
        return;
    };
    let Ok(ix) = state
        .block_ids
        .binary_search_by(|(range, _)| range.start.cmp(&conflict.range.start, &buffer_snapshot))
    else {
        return;
    };
    let block_id = state.block_ids[ix].1;
    let snapshot = multibuffer.read(cx).snapshot(cx);
    let Some(range) = snapshot.buffer_anchor_range_to_anchor_range(conflict.range.clone()) else {
        return;
    };

    editor.remove_gutter_highlights::<ConflictsOuter>(vec![range.clone()], cx);
    editor.remove_highlighted_rows::<ConflictsOuter>(vec![range.clone()], cx);
    editor.remove_highlighted_rows::<ConflictsOurs>(vec![range.clone()], cx);
    editor.remove_highlighted_rows::<ConflictsTheirs>(vec![range.clone()], cx);
    editor.remove_highlighted_rows::<ConflictsBase>(vec![range.clone()], cx);
    editor.remove_highlighted_rows::<ConflictsOursMarker>(vec![range.clone()], cx);
    editor.remove_highlighted_rows::<ConflictsTheirsMarker>(vec![range], cx);
    editor.remove_blocks(HashSet::from_iter([block_id]), None, cx);
}

fn render_conflict_fallback(editor: WeakEntity<Editor>, cx: &mut BlockContext) -> AnyElement {
    h_flex()
        .id(cx.block_id)
        .h(cx.line_height)
        .ml(cx.margins.gutter.width)
        .gap_1()
        .bg(cx.theme().colors().editor_background)
        .child(
            Label::new("This file still has a merge conflict in Git.")
                .size(LabelSize::Small)
                .color(Color::Muted),
        )
        .child(
            Button::new("mark-file-resolved", "Mark File as Resolved")
                .label_size(LabelSize::Small)
                .on_click({
                    let editor = editor.clone();
                    move |_, window, cx| mark_file_as_resolved(editor.clone(), window, cx).detach()
                }),
        )
        .into_any()
}

fn mark_file_as_resolved(
    editor: WeakEntity<Editor>,
    window: &mut Window,
    cx: &mut App,
) -> Task<()> {
    let Some((repository, repo_path)) = editor
        .update(cx, |editor, cx| {
            let multibuffer = editor.buffer().read(cx);
            if !multibuffer.is_singleton() {
                return None;
            }
            let buffer = multibuffer.all_buffers().into_iter().next()?;
            let buffer_id = buffer.read(cx).remote_id();
            let project = editor.project()?.clone();
            let git_store = project.read(cx).git_store().clone();
            git_store
                .read(cx)
                .repository_and_path_for_buffer_id(buffer_id, cx)
        })
        .ok()
        .flatten()
    else {
        return Task::ready(());
    };

    window.spawn(cx, async move |cx| {
        let _ = repository
            .update(cx, |repo, cx| repo.stage_entries(vec![repo_path], cx))
            .await;
    })
}

pub struct MergeConflictIndicator {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    conflicted_paths: Vec<ProjectPath>,
    last_shown_paths: HashSet<String>,
    dismissed: bool,
    merge_in_progress: bool,
    _subscription: Subscription,
}

impl MergeConflictIndicator {
    pub fn new(workspace: &Workspace, cx: &mut Context<Self>) -> Self {
        let project = workspace.project().clone();
        let workspace_handle = workspace.weak_handle();
        let git_store = project.read(cx).git_store().clone();

        let subscription = cx.subscribe(&git_store, Self::on_git_store_event);

        let conflicted_paths = collect_conflicted_project_paths(project.read(cx), cx);
        let last_shown_paths: HashSet<String> = project_paths_to_strings(&conflicted_paths)
            .into_iter()
            .collect();
        let merge_in_progress = is_merge_in_progress(project.read(cx), cx);

        Self {
            project,
            workspace: workspace_handle,
            conflicted_paths,
            last_shown_paths,
            dismissed: false,
            merge_in_progress,
            _subscription: subscription,
        }
    }

    fn on_git_store_event(
        &mut self,
        _git_store: Entity<GitStore>,
        event: &GitStoreEvent,
        cx: &mut Context<Self>,
    ) {
        let conflicts_changed = matches!(
            event,
            GitStoreEvent::ConflictsUpdated
                | GitStoreEvent::RepositoryUpdated(_, RepositoryEvent::StatusesChanged, _)
        );

        let agent_settings = AgentSettings::get_global(cx);
        if !agent_settings.enabled(cx)
            || !agent_settings.show_merge_conflict_indicator
            || !conflicts_changed
        {
            return;
        }

        let project = self.project.read(cx);
        if project.is_via_collab() {
            return;
        }

        let paths = collect_conflicted_project_paths(project, cx);
        let current_paths_set: HashSet<String> =
            project_paths_to_strings(&paths).into_iter().collect();
        let merge_in_progress = is_merge_in_progress(project, cx);

        if self.last_shown_paths != current_paths_set || self.merge_in_progress != merge_in_progress
        {
            self.last_shown_paths = current_paths_set;
            self.conflicted_paths = paths;
            self.merge_in_progress = merge_in_progress;
            self.dismissed = false;
            cx.notify();
        }
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let files = self.conflicted_paths.clone();
        let weak_workspace = self.workspace.clone();
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, move |window, cx| {
                ConflictFilePicker::new(files, weak_workspace, window, cx)
            });
        });
    }

    fn open_git_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        workspace.update(cx, |workspace, cx| {
            workspace.open_panel::<GitPanel>(window, cx);
        });
    }

    fn dismiss(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.dismissed = true;
        cx.notify();
    }
}

impl Render for MergeConflictIndicator {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let agent_settings = AgentSettings::get_global(cx);
        if !agent_settings.enabled(cx)
            || !agent_settings.show_merge_conflict_indicator
            || self.dismissed
            || (self.conflicted_paths.is_empty() && !self.merge_in_progress)
        {
            return Empty.into_any_element();
        }

        let border_color = cx.theme().colors().text_accent.opacity(0.2);

        if self.conflicted_paths.is_empty() {
            let message: SharedString = "Commit Merge".into();
            let tooltip_label: SharedString =
                "All conflicts are resolved. Commit to finish the merge.".into();

            return h_flex()
                .h(rems_from_px(22_f32))
                .rounded_sm()
                .border_1()
                .border_color(border_color)
                .child(
                    ButtonLike::new("commit-merge-button")
                        .tab_index(0isize)
                        .aria_label(message.clone())
                        .child(
                            h_flex()
                                .h_full()
                                .gap_1()
                                .child(
                                    Icon::new(IconName::GitMergeConflict)
                                        .size(IconSize::Small)
                                        .color(Color::Muted),
                                )
                                .child(Label::new(message).size(LabelSize::Small)),
                        )
                        .tooltip(move |_, cx| {
                            Tooltip::with_meta(
                                tooltip_label.clone(),
                                None,
                                "Click to open the Git panel",
                                cx,
                            )
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_git_panel(window, cx);
                        })),
                )
                .child(
                    div().border_l_1().border_color(border_color).child(
                        IconButton::new("dismiss-merge-conflicts", IconName::Close)
                            .icon_size(IconSize::XSmall)
                            .on_click(cx.listener(Self::dismiss)),
                    ),
                )
                .into_any_element();
        }

        let file_count = self.conflicted_paths.len();

        let message: SharedString = format!(
            "Resolve Merge Conflict{} ({} file{})",
            if file_count == 1 { "" } else { "s" },
            file_count,
            if file_count == 1 { "" } else { "s" },
        )
        .into();

        let tooltip_label: SharedString = format!(
            "{} {} in {} file{} across the codebase",
            file_count,
            if file_count == 1 {
                "conflict"
            } else {
                "conflicts"
            },
            file_count,
            if file_count == 1 { "" } else { "s" },
        )
        .into();

        h_flex()
            .h(rems_from_px(22_f32))
            .rounded_sm()
            .border_1()
            .border_color(border_color)
            .child(
                ButtonLike::new("update-button")
                    .tab_index(0isize)
                    .aria_label(message.clone())
                    .child(
                        h_flex()
                            .h_full()
                            .gap_1()
                            .child(
                                Icon::new(IconName::GitMergeConflict)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(Label::new(message).size(LabelSize::Small)),
                    )
                    .tooltip(move |_, cx| {
                        Tooltip::with_meta(
                            tooltip_label.clone(),
                            None,
                            "Click to choose a conflicted file",
                            cx,
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_picker(window, cx);
                    })),
            )
            .child(
                div().border_l_1().border_color(border_color).child(
                    IconButton::new("dismiss-merge-conflicts", IconName::Close)
                        .icon_size(IconSize::XSmall)
                        .on_click(cx.listener(Self::dismiss)),
                ),
            )
            .into_any_element()
    }
}

impl StatusItemView for MergeConflictIndicator {
    fn set_active_pane_item(
        &mut self,
        _: Option<&dyn ItemHandle>,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn hide_setting(&self, _: &App) -> Option<HideStatusItem> {
        Some(HideStatusItem::new(|settings| {
            settings
                .agent
                .get_or_insert_default()
                .show_merge_conflict_indicator = Some(false);
        }))
    }
}

/// A picker listing every file with unresolved merge conflicts. Confirming an
/// entry opens that file; the secondary action hands every conflicted file to
/// the agent.
struct ConflictFilePicker {
    picker: Entity<Picker<ConflictFilePickerDelegate>>,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl ConflictFilePicker {
    fn new(
        files: Vec<ProjectPath>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let delegate = ConflictFilePickerDelegate {
            all_files: files.clone(),
            matches: files,
            selected_index: 0,
            workspace,
        };
        let picker = cx.new(|cx| {
            Picker::uniform_list(delegate, window, cx)
                .initial_width(rems(34.))
                .show_scrollbar(true)
        });
        let focus_handle = picker.focus_handle(cx);
        let subscription = cx.subscribe(&picker, |_, _, _, cx| cx.emit(DismissEvent));
        Self {
            picker,
            focus_handle,
            _subscription: subscription,
        }
    }
}

impl ModalView for ConflictFilePicker {}
impl EventEmitter<DismissEvent> for ConflictFilePicker {}

impl Focusable for ConflictFilePicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ConflictFilePicker {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("ConflictFilePicker")
            .w(rems(34.))
            .child(self.picker.clone())
    }
}

struct ConflictFilePickerDelegate {
    all_files: Vec<ProjectPath>,
    matches: Vec<ProjectPath>,
    selected_index: usize,
    workspace: WeakEntity<Workspace>,
}

impl PickerDelegate for ConflictFilePickerDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "merge conflict files"
    }

    fn match_count(&self) -> usize {
        self.matches.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(
        &mut self,
        ix: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected_index = ix;
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Select a conflicted file…".into()
    }

    fn update_matches(
        &mut self,
        query: String,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            self.matches = self.all_files.clone();
        } else {
            self.matches = self
                .all_files
                .iter()
                .filter(|project_path| {
                    project_path
                        .path
                        .as_std_path()
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&query)
                })
                .cloned()
                .collect();
        }
        self.selected_index = 0;
        Task::ready(())
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        if secondary {
            window.dispatch_action(
                Box::new(ResolveConflictedFilesWithAgent {
                    conflicted_file_paths: project_paths_to_strings(&self.all_files),
                }),
                cx,
            );
            cx.emit(DismissEvent);
            return;
        }

        let Some(path) = self.matches.get(self.selected_index).cloned() else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        workspace.update(cx, |workspace, cx| {
            workspace.open_path(path, None, true, window, cx).detach();
        });
        cx.emit(DismissEvent);
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let project_path = self.matches.get(ix)?;
        let label = project_path
            .path
            .as_std_path()
            .to_string_lossy()
            .to_string();
        Some(
            ListItem::new(format!("conflict-file-{ix}"))
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .child(
                    h_flex()
                        .min_w_0()
                        .w_full()
                        .gap_2()
                        .child(
                            Icon::new(IconName::GitMergeConflict)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .child(Label::new(label).truncate()),
                ),
        )
    }

    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        Some("No conflicted files".into())
    }
}

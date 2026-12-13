//! Pure, deterministic 300ms Drag-to-Merge and OLE external-drop interaction controller.
//!
//! 100% Safe Rust. Translates pointer dwell/drop gestures into [`AppCommand`] values for
//! [`glassdesk_core::WorkspaceStateStore`] and [`DragVisualFeedback`] for the renderer.

use std::path::{Path, PathBuf};

use glassdesk_core::models::{
    AppGroup, AppItem, AppTargetType, GroupDisplayStyle, WidgetInstance, WidgetSizePreset,
    WidgetType,
};
use glassdesk_core::{
    AppCommand, DomainError, DroppedAppDescriptor, GridEntityId, GridMetrics, GridPos, GridRect,
    GridSpan, PointF32,
};
use glassdesk_win32::{ContextMenuEntry, ContextMenuItem};
use uuid::Uuid;

/// Context menu command IDs for `AppGroup` right-click menus.
pub const MENU_GROUP_TOGGLE_STYLE: u32 = 1001;
/// Toggle `show_label` on a group.
pub const MENU_GROUP_TOGGLE_LABEL: u32 = 1002;
/// Toggle `auto_sort_by_usage` on a group.
pub const MENU_GROUP_TOGGLE_AUTO_SORT: u32 = 1003;
/// Delete group metadata (without touching external files).
pub const MENU_GROUP_DELETE: u32 = 1004;
/// Begin inline group renaming inside the expanded modal (`WP-2.5`).
pub const MENU_GROUP_RENAME: u32 = 1005;
/// Create a new empty application group (`WP-6.1`).
pub const MENU_GROUP_CREATE_NEW: u32 = 1006;
/// Open multi-select native shortcut picker to add apps to this group (`WP-6.2`).
pub const MENU_GROUP_ADD_APPS: u32 = 1007;

/// Context menu command IDs for `AppItem` right-click menus.
pub const MENU_ITEM_OPEN: u32 = 2001;
/// Launch item elevated (`runas`, Exe/Lnk only).
pub const MENU_ITEM_RUN_AS_ADMIN: u32 = 2002;
/// Open local file location in Explorer (Exe/Lnk/Folder only).
pub const MENU_ITEM_OPEN_LOCATION: u32 = 2003;
/// Remove item shortcut from GlassDesk (metadata only).
pub const MENU_ITEM_DELETE: u32 = 2004;

/// Context menu command IDs for `WidgetInstance` right-click menus (`WP-3.5`).
pub const MENU_WIDGET_SIZE_SMALL: u32 = 3001;
/// Resize widget to `Medium4x2`.
pub const MENU_WIDGET_SIZE_MEDIUM: u32 = 3002;
/// Resize widget to `Large4x4`.
pub const MENU_WIDGET_SIZE_LARGE: u32 = 3003;
/// Trigger an immediate Weather forecast refresh.
pub const MENU_WIDGET_REFRESH_WEATHER: u32 = 3004;
/// Remove widget metadata from the layout.
pub const MENU_WIDGET_REMOVE: u32 = 3005;
/// Create a new empty application group (`WP-6.1`).
pub const MENU_WIDGET_CREATE_NEW_GROUP: u32 = 3006;

/// Context menu command IDs for the Windows System Tray popup menu (`WP-4.2`).
pub const MENU_TRAY_TOGGLE_OVERLAY: u32 = 4001;
/// Toggle external Drop-to-Empty-Slot edit mode.
pub const MENU_TRAY_TOGGLE_DROP_EDIT: u32 = 4002;
/// Toggle per-user Windows Autostart (`HKCU\...\Run`).
pub const MENU_TRAY_TOGGLE_AUTOSTART: u32 = 4003;
/// Toggle hiding native Windows desktop icons (`SysListView32`, opt-in).
pub const MENU_TRAY_TOGGLE_HIDE_NATIVE_ICONS: u32 = 4007;
/// Create a new empty application group (`WP-6.1`).
pub const MENU_TRAY_CREATE_NEW_GROUP: u32 = 4008;
/// Reload desktop wallpaper & recompute `64x32` WCAG adaptive contrast.
pub const MENU_TRAY_REFRESH_WALLPAPER: u32 = 4004;
/// Open GlassDesk Settings (`WP-4.3`).
pub const MENU_TRAY_OPEN_SETTINGS: u32 = 4005;
/// Quit GlassDesk cleanly.
pub const MENU_TRAY_QUIT: u32 = 4006;

/// Create a new empty application group from empty desktop space (`WP-6.1`).
pub const MENU_EMPTY_CREATE_NEW_GROUP: u32 = 5001;

/// Semantic action selected from the Windows System Tray popup menu (`WP-4.2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuAction {
    /// Toggle visibility of the Liquid Glass desktop overlay.
    ToggleOverlayVisibility,
    /// Toggle Drop-to-Empty-Slot edit mode.
    ToggleDropEditMode,
    /// Create a new empty `ClassicFolder` group (`WP-6.1`).
    CreateNewGroup,
    /// Toggle per-user Windows Autostart (`HKCU\...\Run`).
    ToggleAutostart,
    /// Toggle opt-in hiding of native Windows desktop icons (`SysListView32`).
    ToggleHideNativeDesktopIcons,
    /// Reload wallpaper and recompute Dual-Kawase blur + luminance grid.
    RefreshWallpaperAndContrast,
    /// Open GlassDesk Settings UI.
    OpenSettings,
    /// Exit GlassDesk gracefully.
    QuitApplication,
}

/// Outcome of selecting an item from a native right-click context menu.
#[derive(Debug, Clone, PartialEq)]
pub enum ContextMenuAction {
    /// Domain command to dispatch into `WorkspaceStateStore`.
    Command(AppCommand),
    /// Direct Shell action to reveal a local file/folder in Windows Explorer.
    OpenTargetLocation(Uuid),
    /// Opens the group modal directly in Inline Rename mode.
    BeginInlineRenameGroup(Uuid),
    /// Resizes a widget to `size_preset` cleanly.
    ResizeWidget {
        /// Target widget identifier.
        widget_id: Uuid,
        /// Requested grid size preset.
        size_preset: WidgetSizePreset,
    },
    /// Triggers an immediate background weather refresh for `widget_id`.
    RefreshWeather(Uuid),
    /// Creates a new empty `ClassicFolder` group in the first free `2x2` grid cell (`WP-6.1`).
    CreateNewGroup,
    /// Opens the native multi-select shortcut picker to add apps into `group_id` (`WP-6.2`).
    AddAppsFromPicker(Uuid),
}

/// Builds the native Win32 right-click context menu entries for an [`AppGroup`].
#[must_use]
pub fn build_group_context_menu(group: &AppGroup) -> Vec<ContextMenuEntry> {
    let switch_label = match group.display_style {
        GroupDisplayStyle::ClassicFolder => "Switch to App Library Tile",
        GroupDisplayStyle::AppLibraryTile => "Switch to Classic Folder",
    };

    vec![
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_GROUP_ADD_APPS,
            label: "Thêm ứng dụng / lối tắt...".to_string(),
            enabled: true,
            checked: false,
        }),
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_GROUP_RENAME,
            label: "Đổi tên nhóm".to_string(),
            enabled: true,
            checked: false,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_GROUP_TOGGLE_STYLE,
            label: switch_label.to_string(),
            enabled: true,
            checked: false,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_GROUP_TOGGLE_LABEL,
            label: "Show Group Label".to_string(),
            enabled: true,
            checked: group.show_label,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_GROUP_TOGGLE_AUTO_SORT,
            label: "Auto-Sort by Usage".to_string(),
            enabled: true,
            checked: group.auto_sort_by_usage,
        }),
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_GROUP_CREATE_NEW,
            label: "Tạo nhóm mới".to_string(),
            enabled: true,
            checked: false,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_GROUP_DELETE,
            label: "Delete Group".to_string(),
            enabled: true,
            checked: false,
        }),
    ]
}

/// Maps a selected group context-menu command ID into a [`ContextMenuAction`].
#[must_use]
pub fn map_group_context_menu_choice(group: &AppGroup, cmd_id: u32) -> Option<ContextMenuAction> {
    match cmd_id {
        MENU_GROUP_ADD_APPS => Some(ContextMenuAction::AddAppsFromPicker(group.group_id)),
        MENU_GROUP_RENAME => Some(ContextMenuAction::BeginInlineRenameGroup(group.group_id)),
        MENU_GROUP_TOGGLE_STYLE => {
            let next_style = match group.display_style {
                GroupDisplayStyle::ClassicFolder => GroupDisplayStyle::AppLibraryTile,
                GroupDisplayStyle::AppLibraryTile => GroupDisplayStyle::ClassicFolder,
            };
            Some(ContextMenuAction::Command(AppCommand::UpdateGroupOptions {
                group_id: group.group_id,
                display_style: Some(next_style),
                items_per_page: None,
                show_label: None,
                auto_collapse_on_launch: None,
                auto_sort_by_usage: None,
            }))
        }
        MENU_GROUP_TOGGLE_LABEL => {
            Some(ContextMenuAction::Command(AppCommand::UpdateGroupOptions {
                group_id: group.group_id,
                display_style: None,
                items_per_page: None,
                show_label: Some(!group.show_label),
                auto_collapse_on_launch: None,
                auto_sort_by_usage: None,
            }))
        }
        MENU_GROUP_TOGGLE_AUTO_SORT => {
            Some(ContextMenuAction::Command(AppCommand::UpdateGroupOptions {
                group_id: group.group_id,
                display_style: None,
                items_per_page: None,
                show_label: None,
                auto_collapse_on_launch: None,
                auto_sort_by_usage: Some(!group.auto_sort_by_usage),
            }))
        }
        MENU_GROUP_CREATE_NEW => Some(ContextMenuAction::CreateNewGroup),
        MENU_GROUP_DELETE => Some(ContextMenuAction::Command(AppCommand::DeleteAppGroup {
            group_id: group.group_id,
        })),
        _ => None,
    }
}

/// UTF-8 scalar-safe text buffer supporting Windows IME preedit composition and `max_chars` clamping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextInputBuffer {
    committed: String,
    preedit: String,
    max_chars: usize,
}

impl TextInputBuffer {
    /// Creates a new [`TextInputBuffer`] pre-filled with `initial` truncated to `max_chars` Unicode scalars.
    #[must_use]
    pub fn new(initial: &str, max_chars: usize) -> Self {
        let committed: String = initial.chars().take(max_chars).collect();
        Self {
            committed,
            preedit: String::new(),
            max_chars,
        }
    }

    /// Clears any active preedit and appends `text` up to `max_chars` Unicode scalar values.
    pub fn push_committed(&mut self, text: &str) {
        self.preedit.clear();
        let current_len = self.committed.chars().count();
        let remaining = self.max_chars.saturating_sub(current_len);
        if remaining > 0 {
            self.committed.extend(text.chars().take(remaining));
        }
    }

    /// Replaces the live IME preedit composition string.
    pub fn set_preedit(&mut self, preedit: &str) {
        self.preedit.clear();
        self.preedit.push_str(preedit);
    }

    /// Clears any pending IME preedit string when composition ends.
    pub fn end_ime(&mut self) {
        self.preedit.clear();
    }

    /// Deletes the last Unicode scalar from `preedit` if non-empty, otherwise from `committed`.
    pub fn backspace(&mut self) {
        if !self.preedit.is_empty() {
            self.preedit.pop();
        } else {
            self.committed.pop();
        }
    }

    /// Clears both `committed` and `preedit`.
    pub fn clear(&mut self) {
        self.committed.clear();
        self.preedit.clear();
    }

    /// Returns the committed UTF-8 string.
    #[must_use]
    pub fn committed(&self) -> &str {
        &self.committed
    }

    /// Returns the live IME preedit composition string.
    #[must_use]
    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    /// Returns `committed + preedit` for live Quick Filter preview.
    #[must_use]
    pub fn effective_text(&self) -> String {
        if self.preedit.is_empty() {
            self.committed.clone()
        } else {
            format!("{}{}", self.committed, self.preedit)
        }
    }
}

/// Builds the native Win32 right-click context menu entries for an [`AppItem`].
#[must_use]
pub fn build_item_context_menu(item: &AppItem) -> Vec<ContextMenuEntry> {
    let can_admin = matches!(item.target_type, AppTargetType::Exe | AppTargetType::Lnk);
    let has_local_location = matches!(
        item.target_type,
        AppTargetType::Exe | AppTargetType::Lnk | AppTargetType::Folder
    );

    vec![
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_ITEM_OPEN,
            label: "Open".to_string(),
            enabled: true,
            checked: false,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_ITEM_RUN_AS_ADMIN,
            label: "Run as Administrator".to_string(),
            enabled: can_admin,
            checked: false,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_ITEM_OPEN_LOCATION,
            label: "Open File Location".to_string(),
            enabled: has_local_location,
            checked: false,
        }),
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_ITEM_DELETE,
            label: "Remove Shortcut".to_string(),
            enabled: true,
            checked: false,
        }),
    ]
}

/// Maps a selected item context-menu command ID into a [`ContextMenuAction`].
#[must_use]
pub fn map_item_context_menu_choice(item_id: Uuid, cmd_id: u32) -> Option<ContextMenuAction> {
    match cmd_id {
        MENU_ITEM_OPEN => Some(ContextMenuAction::Command(AppCommand::LaunchAppItem {
            item_id,
            run_as_admin: false,
        })),
        MENU_ITEM_RUN_AS_ADMIN => Some(ContextMenuAction::Command(AppCommand::LaunchAppItem {
            item_id,
            run_as_admin: true,
        })),
        MENU_ITEM_OPEN_LOCATION => Some(ContextMenuAction::OpenTargetLocation(item_id)),
        MENU_ITEM_DELETE => Some(ContextMenuAction::Command(AppCommand::DeleteAppItem {
            item_id,
        })),
        _ => None,
    }
}

/// Builds the native Win32 right-click context menu entries for a [`WidgetInstance`].
#[must_use]
pub fn build_widget_context_menu(widget: &WidgetInstance) -> Vec<ContextMenuEntry> {
    let mut entries = vec![
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_WIDGET_SIZE_SMALL,
            label: "Nhỏ (2×2)".to_string(),
            enabled: true,
            checked: widget.size_preset == WidgetSizePreset::Small2x2,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_WIDGET_SIZE_MEDIUM,
            label: "Vừa (4×2)".to_string(),
            enabled: true,
            checked: widget.size_preset == WidgetSizePreset::Medium4x2,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_WIDGET_SIZE_LARGE,
            label: "Lớn (4×4)".to_string(),
            enabled: true,
            checked: widget.size_preset == WidgetSizePreset::Large4x4,
        }),
    ];

    if widget.widget_type == WidgetType::Weather {
        entries.push(ContextMenuEntry::Separator);
        entries.push(ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_WIDGET_REFRESH_WEATHER,
            label: "Làm mới thời tiết".to_string(),
            enabled: true,
            checked: false,
        }));
    }

    entries.push(ContextMenuEntry::Separator);
    entries.push(ContextMenuEntry::Item(ContextMenuItem {
        id: MENU_WIDGET_CREATE_NEW_GROUP,
        label: "Tạo nhóm mới".to_string(),
        enabled: true,
        checked: false,
    }));
    entries.push(ContextMenuEntry::Item(ContextMenuItem {
        id: MENU_WIDGET_REMOVE,
        label: "Gỡ tiện ích".to_string(),
        enabled: true,
        checked: false,
    }));
    entries
}

/// Maps a selected widget context-menu command ID into a [`ContextMenuAction`].
#[must_use]
pub fn map_widget_context_menu_choice(
    widget: &WidgetInstance,
    cmd_id: u32,
) -> Option<ContextMenuAction> {
    match cmd_id {
        MENU_WIDGET_SIZE_SMALL => Some(ContextMenuAction::ResizeWidget {
            widget_id: widget.widget_id,
            size_preset: WidgetSizePreset::Small2x2,
        }),
        MENU_WIDGET_SIZE_MEDIUM => Some(ContextMenuAction::ResizeWidget {
            widget_id: widget.widget_id,
            size_preset: WidgetSizePreset::Medium4x2,
        }),
        MENU_WIDGET_SIZE_LARGE => Some(ContextMenuAction::ResizeWidget {
            widget_id: widget.widget_id,
            size_preset: WidgetSizePreset::Large4x4,
        }),
        MENU_WIDGET_REFRESH_WEATHER if widget.widget_type == WidgetType::Weather => {
            Some(ContextMenuAction::RefreshWeather(widget.widget_id))
        }
        MENU_WIDGET_CREATE_NEW_GROUP => Some(ContextMenuAction::CreateNewGroup),
        MENU_WIDGET_REMOVE => Some(ContextMenuAction::Command(AppCommand::RemoveWidget {
            widget_id: widget.widget_id,
        })),
        _ => None,
    }
}

/// Builds the Vietnamese Windows System Tray popup menu (`WP-4.2`).
#[must_use]
pub fn build_tray_context_menu(
    overlay_visible: bool,
    drop_edit_mode: bool,
    autostart_enabled: bool,
    hide_native_desktop_icons: bool,
) -> Vec<ContextMenuEntry> {
    vec![
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_TRAY_TOGGLE_OVERLAY,
            label: "Hiện/Ẩn lớp kính".to_string(),
            enabled: true,
            checked: overlay_visible,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_TRAY_CREATE_NEW_GROUP,
            label: "Tạo nhóm mới".to_string(),
            enabled: true,
            checked: false,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_TRAY_TOGGLE_DROP_EDIT,
            label: "Chế độ thả ứng dụng vào vùng trống".to_string(),
            enabled: true,
            checked: drop_edit_mode,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_TRAY_TOGGLE_HIDE_NATIVE_ICONS,
            label: "Ẩn biểu tượng desktop gốc".to_string(),
            enabled: true,
            checked: hide_native_desktop_icons,
        }),
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_TRAY_TOGGLE_AUTOSTART,
            label: "Khởi động cùng Windows".to_string(),
            enabled: true,
            checked: autostart_enabled,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_TRAY_REFRESH_WALLPAPER,
            label: "Tải lại hình nền & tương phản".to_string(),
            enabled: true,
            checked: false,
        }),
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_TRAY_OPEN_SETTINGS,
            label: "Cài đặt GlassDesk...".to_string(),
            enabled: true,
            checked: false,
        }),
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item(ContextMenuItem {
            id: MENU_TRAY_QUIT,
            label: "Thoát GlassDesk".to_string(),
            enabled: true,
            checked: false,
        }),
    ]
}

/// Maps a selected System Tray menu command ID into a [`TrayMenuAction`].
#[must_use]
pub const fn map_tray_menu_choice(cmd_id: u32) -> Option<TrayMenuAction> {
    match cmd_id {
        MENU_TRAY_TOGGLE_OVERLAY => Some(TrayMenuAction::ToggleOverlayVisibility),
        MENU_TRAY_CREATE_NEW_GROUP => Some(TrayMenuAction::CreateNewGroup),
        MENU_TRAY_TOGGLE_DROP_EDIT => Some(TrayMenuAction::ToggleDropEditMode),
        MENU_TRAY_TOGGLE_AUTOSTART => Some(TrayMenuAction::ToggleAutostart),
        MENU_TRAY_TOGGLE_HIDE_NATIVE_ICONS => Some(TrayMenuAction::ToggleHideNativeDesktopIcons),
        MENU_TRAY_REFRESH_WALLPAPER => Some(TrayMenuAction::RefreshWallpaperAndContrast),
        MENU_TRAY_OPEN_SETTINGS => Some(TrayMenuAction::OpenSettings),
        MENU_TRAY_QUIT => Some(TrayMenuAction::QuitApplication),
        _ => None,
    }
}

/// Builds the empty-space context menu when Drop-Edit mode is active (`WP-6.1`).
#[must_use]
pub fn build_empty_space_context_menu() -> Vec<ContextMenuEntry> {
    vec![ContextMenuEntry::Item(ContextMenuItem {
        id: MENU_EMPTY_CREATE_NEW_GROUP,
        label: "Tạo nhóm mới".to_string(),
        enabled: true,
        checked: false,
    })]
}

/// Maps an empty-space context-menu command ID into a [`ContextMenuAction`].
#[must_use]
pub const fn map_empty_space_menu_choice(cmd_id: u32) -> Option<ContextMenuAction> {
    match cmd_id {
        MENU_EMPTY_CREATE_NEW_GROUP => Some(ContextMenuAction::CreateNewGroup),
        _ => None,
    }
}

/// Required dwell duration in milliseconds inside a target item's inner merge zone to arm Drag-to-Merge.
pub const DRAG_TO_MERGE_DWELL_MS: u64 = 300;

/// Inner cell ratio (`60%`) used by [`GridMetrics::is_within_merge_zone`] for Drag-to-Merge.
pub const MERGE_ZONE_INNER_RATIO: f32 = 0.6;

/// Visual feedback state produced by [`DragInteractionController`] for the Liquid Glass renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragVisualFeedback {
    /// No drag or external drop hover is active.
    None,
    /// An internal desktop entity is being dragged without hovering a merge/group target.
    DraggingEntity {
        /// Entity currently being dragged.
        entity: GridEntityId,
        /// Current pointer coordinate in virtual screen pixels.
        pointer: PointF32,
    },
    /// A dragged standalone item is dwelling inside another standalone item's merge zone (`< 300ms`).
    MergePending {
        /// Dragged standalone item identifier.
        source_item_id: Uuid,
        /// Stationary target standalone item identifier.
        target_item_id: Uuid,
        /// Normalized dwell progress in `0.0..1.0`.
        progress: f32,
    },
    /// The 300ms dwell elapsed; releasing now will merge both items into a new 2×2 `AppGroup`.
    MergeArmed {
        /// Dragged standalone item identifier.
        source_item_id: Uuid,
        /// Stationary target standalone item identifier.
        target_item_id: Uuid,
    },
    /// A dragged standalone item is hovering over an existing `AppGroup` tile.
    GroupDropHover {
        /// Destination group identifier.
        group_id: Uuid,
    },
    /// External OLE `CF_HDROP` files are hovering over the desktop grid or an existing group.
    ExternalDropHover {
        /// Snapped grid cell under the cursor.
        grid_pos: GridPos,
        /// Existing group under the cursor, if any.
        target_group_id: Option<Uuid>,
    },
}

#[derive(Debug, Clone, Copy)]
struct ActiveInternalDrag {
    entity: GridEntityId,
    merge_target: Option<Uuid>,
    dwell_start_ms: Option<u64>,
    merge_armed: bool,
    hover_group: Option<Uuid>,
}

/// Deterministic state machine tracking internal drags, 300ms Drag-to-Merge dwell timers,
/// and external OLE file drops.
#[derive(Debug, Default)]
pub struct DragInteractionController {
    active_drag: Option<ActiveInternalDrag>,
    external_hover: Option<DragVisualFeedback>,
}

impl DragInteractionController {
    /// Creates a new idle [`DragInteractionController`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts dragging an internal desktop entity at `start_pointer` and `now_ms`.
    pub fn begin_internal_drag(
        &mut self,
        entity: GridEntityId,
        _start_pointer: PointF32,
        _now_ms: u64,
    ) {
        self.external_hover = None;
        self.active_drag = Some(ActiveInternalDrag {
            entity,
            merge_target: None,
            dwell_start_ms: None,
            merge_armed: false,
            hover_group: None,
        });
    }

    /// Updates the active internal drag with `pointer` and `now_ms`, advancing or resetting
    /// the 300ms Drag-to-Merge dwell timer as needed.
    #[must_use]
    pub fn update_internal_drag(
        &mut self,
        pointer: PointF32,
        now_ms: u64,
        metrics: &GridMetrics,
        standalone_items: &[(Uuid, GridPos)],
        groups: &[(Uuid, GridRect)],
    ) -> DragVisualFeedback {
        let Some(ref mut drag) = self.active_drag else {
            return DragVisualFeedback::None;
        };

        if let GridEntityId::StandaloneItem(src_id) = drag.entity {
            // 1. Check inner 60% merge zone of any distinct standalone item.
            let found_target = standalone_items
                .iter()
                .find(|&&(target_id, target_pos)| {
                    target_id != src_id
                        && metrics.is_within_merge_zone(pointer, target_pos, MERGE_ZONE_INNER_RATIO)
                })
                .map(|&(id, _)| id);

            if let Some(target_id) = found_target {
                drag.hover_group = None;
                if drag.merge_target != Some(target_id) {
                    drag.merge_target = Some(target_id);
                    drag.dwell_start_ms = Some(now_ms);
                    drag.merge_armed = false;
                }

                let start_ms = drag.dwell_start_ms.unwrap_or(now_ms);
                let elapsed = now_ms.saturating_sub(start_ms);
                if elapsed >= DRAG_TO_MERGE_DWELL_MS {
                    drag.merge_armed = true;
                    return DragVisualFeedback::MergeArmed {
                        source_item_id: src_id,
                        target_item_id: target_id,
                    };
                }

                let progress = (elapsed as f32 / DRAG_TO_MERGE_DWELL_MS as f32).clamp(0.0, 0.999);
                return DragVisualFeedback::MergePending {
                    source_item_id: src_id,
                    target_item_id: target_id,
                    progress,
                };
            }

            // Left merge zone: immediately reset dwell timer.
            drag.merge_target = None;
            drag.dwell_start_ms = None;
            drag.merge_armed = false;

            // 2. Check whether pointer is over an existing AppGroup tile.
            if let Some(gid) = find_group_under_pointer(pointer, metrics, groups) {
                drag.hover_group = Some(gid);
                return DragVisualFeedback::GroupDropHover { group_id: gid };
            }
            drag.hover_group = None;
        }

        DragVisualFeedback::DraggingEntity {
            entity: drag.entity,
            pointer,
        }
    }

    /// Completes an internal drag at `pointer` and `now_ms`, emitting the resulting [`AppCommand`].
    #[allow(clippy::too_many_arguments)]
    pub fn finish_internal_drag(
        &mut self,
        pointer: PointF32,
        now_ms: u64,
        metrics: &GridMetrics,
        standalone_items: &[(Uuid, GridPos)],
        groups: &[(Uuid, GridRect)],
        default_group_title: &str,
        default_style: GroupDisplayStyle,
    ) -> Option<AppCommand> {
        let feedback =
            self.update_internal_drag(pointer, now_ms, metrics, standalone_items, groups);
        let drag = self.active_drag.take()?;

        match feedback {
            DragVisualFeedback::MergeArmed {
                source_item_id,
                target_item_id,
            } => Some(AppCommand::MergeItemsToGroup {
                source_item_id,
                target_item_id,
                default_title: default_group_title.to_string(),
                display_style: default_style,
            }),
            DragVisualFeedback::GroupDropHover { group_id } => {
                if let GridEntityId::StandaloneItem(item_id) = drag.entity {
                    Some(AppCommand::AddItemToGroup { item_id, group_id })
                } else {
                    None
                }
            }
            _ => {
                let span = match drag.entity {
                    GridEntityId::StandaloneItem(_) => GridSpan { cols: 1, rows: 1 },
                    GridEntityId::AppGroup(gid) => groups
                        .iter()
                        .find(|&&(id, _)| id == gid)
                        .map_or(GridSpan { cols: 2, rows: 2 }, |(_, r)| r.span),
                    GridEntityId::Widget(_) => GridSpan { cols: 2, rows: 2 },
                };
                let new_pos = metrics.pixel_to_grid(pointer, span);
                Some(AppCommand::MoveGridEntity {
                    entity: drag.entity,
                    new_pos,
                })
            }
        }
    }

    /// Updates hover visual feedback while an external OLE `CF_HDROP` drag is over the surface.
    #[must_use]
    pub fn update_external_drag_hover(
        &mut self,
        pointer: PointF32,
        metrics: &GridMetrics,
        groups: &[(Uuid, GridRect)],
    ) -> DragVisualFeedback {
        let target_group_id = find_group_under_pointer(pointer, metrics, groups);
        let grid_pos = metrics.pixel_to_grid(pointer, GridSpan { cols: 1, rows: 1 });
        let feedback = DragVisualFeedback::ExternalDropHover {
            grid_pos,
            target_group_id,
        };
        self.external_hover = Some(feedback);
        feedback
    }

    /// Resolves externally dropped filesystem paths via `resolver` and produces
    /// `AppCommand::DropExternalItems` targeting either an existing group or the snapped grid cell.
    ///
    /// Unsupported individual files are logged and skipped as long as at least one valid item resolves.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `paths` is non-empty and every path failed resolution.
    pub fn handle_external_files_dropped<F>(
        &mut self,
        layout_id: Uuid,
        pointer: PointF32,
        paths: &[PathBuf],
        metrics: &GridMetrics,
        groups: &[(Uuid, GridRect)],
        resolver: F,
    ) -> Result<Option<AppCommand>, DomainError>
    where
        F: Fn(&Path) -> Result<DroppedAppDescriptor, DomainError>,
    {
        self.external_hover = None;
        if paths.is_empty() {
            return Ok(None);
        }

        let mut descriptors = Vec::with_capacity(paths.len());
        let mut last_err = None;
        for path in paths {
            match resolver(path) {
                Ok(desc) => descriptors.push(desc),
                Err(err) => {
                    tracing::debug!(path = %path.display(), error = %err, "skipping unsupported dropped file");
                    last_err = Some(err);
                }
            }
        }

        if descriptors.is_empty() {
            return match last_err {
                Some(err) => Err(err),
                None => Ok(None),
            };
        }

        let target_group_id = find_group_under_pointer(pointer, metrics, groups);
        let preferred_pos = metrics.pixel_to_grid(pointer, GridSpan { cols: 1, rows: 1 });

        Ok(Some(AppCommand::DropExternalItems {
            layout_id,
            preferred_pos,
            target_group_id,
            items: descriptors,
        }))
    }

    /// Cancels any active internal or external drag state.
    pub fn cancel_drag(&mut self) {
        self.active_drag = None;
        self.external_hover = None;
    }
}

fn find_group_under_pointer(
    pointer: PointF32,
    metrics: &GridMetrics,
    groups: &[(Uuid, GridRect)],
) -> Option<Uuid> {
    groups
        .iter()
        .find(|&&(_, rect)| metrics.grid_to_pixel(rect).contains(pointer))
        .map(|&(id, _)| id)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use glassdesk_core::RectI32;
    use glassdesk_core::models::AppTargetType;

    fn sample_metrics() -> GridMetrics {
        GridMetrics::from_work_area(
            RectI32 {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1200,
            },
            96,
            96,
            16,
            12,
        )
        .expect("sample metrics")
    }

    #[test]
    fn drag_to_merge_requires_300ms_dwell_and_cancels_when_leaving_zone() {
        let metrics = sample_metrics();
        let src = Uuid::new_v4();
        let target = Uuid::new_v4();
        let target_pos = GridPos { col: 2, row: 1 };
        let items = vec![(src, GridPos { col: 0, row: 0 }), (target, target_pos)];

        let target_center = metrics
            .grid_to_pixel(GridRect {
                pos: target_pos,
                span: GridSpan { cols: 1, rows: 1 },
            })
            .center();

        let mut ctrl = DragInteractionController::new();
        ctrl.begin_internal_drag(
            GridEntityId::StandaloneItem(src),
            PointF32 { x: 0.0, y: 0.0 },
            1000,
        );

        // At t=1000ms (0ms dwell): MergePending, progress=0.0.
        let fb0 = ctrl.update_internal_drag(target_center, 1000, &metrics, &items, &[]);
        assert!(matches!(
            fb0,
            DragVisualFeedback::MergePending {
                source_item_id,
                target_item_id,
                progress
            } if source_item_id == src && target_item_id == target && progress == 0.0
        ));

        // At t=1250ms (250ms < 300ms): still MergePending; releasing now must NOT merge!
        let fb1 = ctrl.update_internal_drag(target_center, 1250, &metrics, &items, &[]);
        assert!(matches!(fb1, DragVisualFeedback::MergePending { .. }));

        let early_cmd = ctrl.finish_internal_drag(
            target_center,
            1250,
            &metrics,
            &items,
            &[],
            "New Group",
            GroupDisplayStyle::ClassicFolder,
        );
        assert!(matches!(early_cmd, Some(AppCommand::MoveGridEntity { .. })));

        // Restart drag: dwell 200ms, leave zone (resets timer), re-enter at 2000ms, reach 2300ms -> MergeArmed!
        ctrl.begin_internal_drag(
            GridEntityId::StandaloneItem(src),
            PointF32 { x: 0.0, y: 0.0 },
            1500,
        );
        let _ = ctrl.update_internal_drag(target_center, 1500, &metrics, &items, &[]);
        let _ = ctrl.update_internal_drag(target_center, 1700, &metrics, &items, &[]);

        // Move far outside merge zone -> resets timer.
        let outside = PointF32 { x: 10.0, y: 10.0 };
        let fb_out = ctrl.update_internal_drag(outside, 1800, &metrics, &items, &[]);
        assert!(matches!(fb_out, DragVisualFeedback::DraggingEntity { .. }));

        // Re-enter at 2000ms, stay until 2300ms -> MergeArmed!
        let _ = ctrl.update_internal_drag(target_center, 2000, &metrics, &items, &[]);
        let fb_armed = ctrl.update_internal_drag(target_center, 2300, &metrics, &items, &[]);
        assert_eq!(
            fb_armed,
            DragVisualFeedback::MergeArmed {
                source_item_id: src,
                target_item_id: target,
            }
        );

        let merge_cmd = ctrl.finish_internal_drag(
            target_center,
            2310,
            &metrics,
            &items,
            &[],
            "Productivity",
            GroupDisplayStyle::AppLibraryTile,
        );
        assert_eq!(
            merge_cmd,
            Some(AppCommand::MergeItemsToGroup {
                source_item_id: src,
                target_item_id: target,
                default_title: "Productivity".to_string(),
                display_style: GroupDisplayStyle::AppLibraryTile,
            })
        );
    }

    #[test]
    fn dropping_on_existing_group_and_external_hdrop_emit_expected_commands() {
        let metrics = sample_metrics();
        let src = Uuid::new_v4();
        let group_id = Uuid::new_v4();
        let group_rect = GridRect {
            pos: GridPos { col: 4, row: 2 },
            span: GridSpan { cols: 2, rows: 2 },
        };
        let groups = vec![(group_id, group_rect)];
        let group_center = metrics.grid_to_pixel(group_rect).center();

        let mut ctrl = DragInteractionController::new();
        ctrl.begin_internal_drag(
            GridEntityId::StandaloneItem(src),
            PointF32 { x: 0.0, y: 0.0 },
            0,
        );
        let fb = ctrl.update_internal_drag(group_center, 50, &metrics, &[], &groups);
        assert_eq!(fb, DragVisualFeedback::GroupDropHover { group_id });

        let cmd = ctrl.finish_internal_drag(
            group_center,
            60,
            &metrics,
            &[],
            &groups,
            "Unused",
            GroupDisplayStyle::ClassicFolder,
        );
        assert_eq!(
            cmd,
            Some(AppCommand::AddItemToGroup {
                item_id: src,
                group_id,
            })
        );

        // External drop onto existing group resolves valid items and skips unsupported ones.
        let layout_id = Uuid::new_v4();
        let paths = vec![PathBuf::from(r"C:\app.exe"), PathBuf::from(r"C:\bad.txt")];
        let drop_cmd = ctrl
            .handle_external_files_dropped(
                layout_id,
                group_center,
                &paths,
                &metrics,
                &groups,
                |p| {
                    if p.extension().is_some_and(|e| e == "exe") {
                        Ok(DroppedAppDescriptor {
                            label: "App".into(),
                            target_type: AppTargetType::Exe,
                            target_path_or_aumid: p.to_string_lossy().into_owned(),
                            launch_arguments: None,
                        })
                    } else {
                        Err(DomainError::Validation("unsupported".into()))
                    }
                },
            )
            .expect("should resolve valid exe and skip bad.txt");

        assert!(matches!(
            drop_cmd,
            Some(AppCommand::DropExternalItems {
                layout_id: lid,
                target_group_id: Some(gid),
                ref items,
                ..
            }) if lid == layout_id && gid == group_id && items.len() == 1
        ));
    }

    #[test]
    fn context_menu_builders_and_command_mappers_cover_groups_and_items() {
        let group = AppGroup {
            group_id: Uuid::new_v4(),
            layout_id: Uuid::new_v4(),
            theme_override_id: None,
            title: "Work".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
            grid_col: 0,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            items_per_page: glassdesk_core::models::ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        };
        let group_menu = build_group_context_menu(&group);
        assert_eq!(group_menu.len(), 9);
        assert_eq!(
            map_group_context_menu_choice(&group, MENU_GROUP_ADD_APPS),
            Some(ContextMenuAction::AddAppsFromPicker(group.group_id))
        );
        assert_eq!(
            map_group_context_menu_choice(&group, MENU_GROUP_CREATE_NEW),
            Some(ContextMenuAction::CreateNewGroup)
        );
        assert_eq!(
            map_group_context_menu_choice(&group, MENU_GROUP_RENAME),
            Some(ContextMenuAction::BeginInlineRenameGroup(group.group_id))
        );
        assert!(matches!(
            map_group_context_menu_choice(&group, MENU_GROUP_TOGGLE_STYLE),
            Some(ContextMenuAction::Command(AppCommand::UpdateGroupOptions {
                display_style: Some(GroupDisplayStyle::AppLibraryTile),
                ..
            }))
        ));
        assert!(matches!(
            map_group_context_menu_choice(&group, MENU_GROUP_DELETE),
            Some(ContextMenuAction::Command(AppCommand::DeleteAppGroup { group_id })) if group_id == group.group_id
        ));

        let url_item = AppItem {
            item_id: Uuid::new_v4(),
            layout_id: group.layout_id,
            group_id: None,
            label: "Docs".into(),
            target_type: AppTargetType::Url,
            target_path_or_aumid: "https://doc.rust-lang.org".into(),
            launch_arguments: None,
            icon_cache_path: None,
            custom_icon_path: None,
            grid_col: Some(0),
            grid_row: Some(0),
            sort_order: 0,
            launch_count: 0,
            last_launched_at: None,
        };
        let item_menu = build_item_context_menu(&url_item);
        // For Url, Run as Admin and Open File Location must be disabled.
        assert!(matches!(
            &item_menu[1],
            ContextMenuEntry::Item(i) if i.id == MENU_ITEM_RUN_AS_ADMIN && !i.enabled
        ));
        assert!(matches!(
            &item_menu[2],
            ContextMenuEntry::Item(i) if i.id == MENU_ITEM_OPEN_LOCATION && !i.enabled
        ));
        assert_eq!(
            map_item_context_menu_choice(url_item.item_id, MENU_ITEM_OPEN_LOCATION),
            Some(ContextMenuAction::OpenTargetLocation(url_item.item_id))
        );
    }

    #[test]
    fn text_input_buffer_handles_vietnamese_preedit_commit_backspace_and_max_chars() {
        let mut buf = TextInputBuffer::new("Công ", 12);
        buf.set_preedit("việ");
        assert_eq!(buf.effective_text(), "Công việ");

        // Backspace during active preedit trims preedit first, leaving committed intact.
        buf.backspace();
        assert_eq!(buf.preedit(), "vi");
        assert_eq!(buf.committed(), "Công ");

        // Committing replaces preedit and enforces max_chars cleanly on UTF-8 scalar boundaries.
        buf.push_committed("việc");
        assert_eq!(buf.preedit(), "");
        assert_eq!(buf.committed(), "Công việc");

        buf.backspace();
        assert_eq!(buf.committed(), "Công việ");

        buf.push_committed("ệc • Thiết kế");
        assert_eq!(buf.committed().chars().count(), 12);

        buf.end_ime();
        buf.clear();
        assert_eq!(buf.committed(), "");
    }

    #[test]
    fn widget_context_menu_covers_resize_weather_refresh_and_remove() {
        use glassdesk_core::models::{
            ClockSettings, ClockStyle, TemperatureUnit, WeatherLocationMode, WeatherSettings,
            WidgetSettings,
        };

        let layout_id = Uuid::new_v4();
        let weather_widget = WidgetInstance {
            widget_id: Uuid::new_v4(),
            layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Weather,
            size_preset: WidgetSizePreset::Medium4x2,
            grid_col: 0,
            grid_row: 0,
            col_span: 4,
            row_span: 2,
            settings: WidgetSettings::Weather(WeatherSettings {
                location_mode: WeatherLocationMode::Manual,
                city_name: "Hà Nội".into(),
                latitude: 21.0285,
                longitude: 105.8542,
                unit: TemperatureUnit::Celsius,
                refresh_interval_min: 30,
            }),
        };
        let weather_entries = build_widget_context_menu(&weather_widget);
        assert!(weather_entries.iter().any(|e| matches!(
            e,
            ContextMenuEntry::Item(item) if item.id == MENU_WIDGET_REFRESH_WEATHER
        )));
        assert!(weather_entries.iter().any(|e| matches!(
            e,
            ContextMenuEntry::Item(item) if item.id == MENU_WIDGET_SIZE_MEDIUM && item.checked
        )));
        assert_eq!(
            map_widget_context_menu_choice(&weather_widget, MENU_WIDGET_SIZE_LARGE),
            Some(ContextMenuAction::ResizeWidget {
                widget_id: weather_widget.widget_id,
                size_preset: WidgetSizePreset::Large4x4,
            })
        );
        assert_eq!(
            map_widget_context_menu_choice(&weather_widget, MENU_WIDGET_REFRESH_WEATHER),
            Some(ContextMenuAction::RefreshWeather(weather_widget.widget_id))
        );
        assert_eq!(
            map_widget_context_menu_choice(&weather_widget, MENU_WIDGET_REMOVE),
            Some(ContextMenuAction::Command(AppCommand::RemoveWidget {
                widget_id: weather_widget.widget_id,
            }))
        );

        let clock_widget = WidgetInstance {
            widget_type: WidgetType::Clock,
            size_preset: WidgetSizePreset::Small2x2,
            col_span: 2,
            row_span: 2,
            settings: WidgetSettings::Clock(ClockSettings {
                style: ClockStyle::Digital,
                use_24h: true,
                show_seconds: false,
                show_date: true,
                timezones: Vec::new(),
            }),
            ..weather_widget
        };
        let clock_entries = build_widget_context_menu(&clock_widget);
        assert!(!clock_entries.iter().any(|e| matches!(
            e,
            ContextMenuEntry::Item(item) if item.id == MENU_WIDGET_REFRESH_WEATHER
        )));
        assert_eq!(
            map_widget_context_menu_choice(&clock_widget, MENU_WIDGET_REFRESH_WEATHER),
            None
        );
    }

    #[test]
    fn tray_context_menu_builds_vietnamese_entries_and_maps_actions() {
        let entries = build_tray_context_menu(true, false, true, true);
        assert!(entries.iter().any(|e| matches!(
            e,
            ContextMenuEntry::Item(item)
                if item.id == MENU_TRAY_TOGGLE_OVERLAY && item.checked && item.label == "Hiện/Ẩn lớp kính"
        )));
        assert!(entries.iter().any(|e| matches!(
            e,
            ContextMenuEntry::Item(item)
                if item.id == MENU_TRAY_TOGGLE_HIDE_NATIVE_ICONS
                    && item.checked
                    && item.label == "Ẩn biểu tượng desktop gốc"
        )));
        assert_eq!(
            map_tray_menu_choice(MENU_TRAY_TOGGLE_HIDE_NATIVE_ICONS),
            Some(TrayMenuAction::ToggleHideNativeDesktopIcons)
        );
        assert!(entries.iter().any(|e| matches!(
            e,
            ContextMenuEntry::Item(item)
                if item.id == MENU_TRAY_TOGGLE_AUTOSTART && item.checked && item.label == "Khởi động cùng Windows"
        )));
        assert_eq!(
            map_tray_menu_choice(MENU_TRAY_TOGGLE_OVERLAY),
            Some(TrayMenuAction::ToggleOverlayVisibility)
        );
        assert_eq!(
            map_tray_menu_choice(MENU_TRAY_TOGGLE_DROP_EDIT),
            Some(TrayMenuAction::ToggleDropEditMode)
        );
        assert_eq!(
            map_tray_menu_choice(MENU_TRAY_TOGGLE_AUTOSTART),
            Some(TrayMenuAction::ToggleAutostart)
        );
        assert_eq!(
            map_tray_menu_choice(MENU_TRAY_REFRESH_WALLPAPER),
            Some(TrayMenuAction::RefreshWallpaperAndContrast)
        );
        assert_eq!(
            map_tray_menu_choice(MENU_TRAY_OPEN_SETTINGS),
            Some(TrayMenuAction::OpenSettings)
        );
        assert_eq!(
            map_tray_menu_choice(MENU_TRAY_QUIT),
            Some(TrayMenuAction::QuitApplication)
        );
        assert_eq!(map_tray_menu_choice(99999), None);
    }
}

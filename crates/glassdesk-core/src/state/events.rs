//! Strongly typed `AppCommand`, `AppEffect`, and supporting state-transition payloads.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::grid::{GridEntityId, GridPos, RectI32};
use crate::models::{
    AppTargetType, CalendarEvent, GlassThemeConfig, GroupDisplayStyle, ItemsPerPage, NoteEntry,
    WeatherCache, WidgetSettings, WidgetSizePreset, WidgetType,
};

/// Descriptor for an external shortcut, executable, folder, or URL dropped onto GlassDesk via OLE Drag-and-Drop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DroppedAppDescriptor {
    /// Display label for the dropped shortcut.
    pub label: String,
    /// Target launch classification.
    pub target_type: AppTargetType,
    /// Filesystem path, URL, or Store App AUMID.
    pub target_path_or_aumid: String,
    /// Optional command-line launch arguments.
    pub launch_arguments: Option<String>,
}

/// Resolved launch target payload emitted in [`AppEffect::ExecuteShellTarget`] and [`AppEffect::ExtractIconsAsync`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppTarget {
    /// Target launch classification.
    pub target_type: AppTargetType,
    /// Filesystem path, URL, or Store App AUMID.
    pub path_or_aumid: String,
    /// Optional command-line launch arguments.
    pub arguments: Option<String>,
}

/// Interactive modal mode displayed on the transient `FocusOverlay` surface (supports Vietnamese IME).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FocusMode {
    /// Expanded iOS-style application group modal with pagination and quick filter.
    ExpandedGroupModal {
        /// Identifier of the expanded [`crate::models::AppGroup`].
        group_id: Uuid,
    },
    /// Inline rename editor for an [`crate::models::AppGroup`].
    RenameGroup {
        /// Identifier of the group being renamed.
        group_id: Uuid,
    },
    /// Markdown note editor for a [`crate::models::NoteEntry`].
    NoteEditor {
        /// Identifier of the owning Notes widget.
        widget_id: Uuid,
        /// Identifier of the active note being edited.
        note_id: Uuid,
    },
    /// Quick-filter search input inside an expanded group modal.
    QuickFilter {
        /// Identifier of the filtered [`crate::models::AppGroup`].
        group_id: Uuid,
    },
}

/// Target scope for a Liquid Glass theme update command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeTarget {
    /// Updates the default theme of the specified [`crate::models::WorkspaceProfile`].
    ProfileDefault(Uuid),
    /// Applies a theme override to the specified [`crate::models::AppGroup`].
    AppGroupOverride(Uuid),
    /// Applies a theme override to the specified [`crate::models::WidgetInstance`].
    WidgetOverride(Uuid),
}

/// Independent system or user condition that suspends GlassDesk GPU rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SuspendReason {
    /// A fullscreen game or exclusive fullscreen application is active.
    FullscreenGame,
    /// Windows Battery Saver mode is active.
    BatterySaver,
    /// The Windows user session is locked.
    SessionLocked,
    /// The user manually paused rendering from the system tray.
    ManualPause,
}

/// Active expanded group modal view state tracked inside [`crate::state::WorkspaceStateStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupModalView {
    /// Currently expanded [`crate::models::AppGroup`] identifier.
    pub group_id: Uuid,
    /// Zero-based active page index.
    pub current_page: usize,
    /// Total number of pages for the current filter and `items_per_page` setting (`>= 1`).
    pub total_pages: usize,
    /// Current case-insensitive quick-filter query string.
    pub filter_query: String,
}

/// Computed preview layout for an `AppLibraryTile` group (top-3 quick launch + 2x2 overflow quadrant).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppLibraryTilePreview {
    /// Up to 3 top-priority item IDs shown as large quick-launch icons.
    pub quick_launch_items: Vec<Uuid>,
    /// Up to 4 overflow item IDs (indices `3..7`) rendered in the 2x2 miniature quadrant.
    pub overflow_preview_items: Vec<Uuid>,
    /// Total number of items contained in the group.
    pub total_count: usize,
}

/// Strongly typed input command processed purely by [`crate::state::WorkspaceStateStore::dispatch`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AppCommand {
    /// Drops one or more external shortcuts/files onto a monitor layout or directly into a group.
    DropExternalItems {
        /// Target [`crate::models::MonitorLayout`] identifier.
        layout_id: Uuid,
        /// Preferred grid cell when dropping onto the desktop grid.
        preferred_pos: GridPos,
        /// Optional target [`crate::models::AppGroup`] identifier if dropped onto a group tile.
        target_group_id: Option<Uuid>,
        /// External items to create.
        items: Vec<DroppedAppDescriptor>,
    },
    /// Merges two standalone items on the same monitor layout into a new 2x2 [`crate::models::AppGroup`].
    MergeItemsToGroup {
        /// Dragged standalone item identifier.
        source_item_id: Uuid,
        /// Stationary target standalone item identifier.
        target_item_id: Uuid,
        /// Default title assigned to the newly created group.
        default_title: String,
        /// Initial display style for the newly created group.
        display_style: GroupDisplayStyle,
    },
    /// Moves a standalone or grouped item into an existing [`crate::models::AppGroup`].
    AddItemToGroup {
        /// Item identifier to move.
        item_id: Uuid,
        /// Destination group identifier.
        group_id: Uuid,
    },
    /// Detaches an item from its group back onto the desktop grid near `preferred_pos`.
    DetachItemFromGroup {
        /// Grouped item identifier to detach.
        item_id: Uuid,
        /// Preferred desktop grid cell for the detached standalone item.
        preferred_pos: GridPos,
    },
    /// Reorders an item to `new_index` within its owning [`crate::models::AppGroup`].
    ReorderGroupItem {
        /// Owning group identifier.
        group_id: Uuid,
        /// Item identifier to reposition.
        item_id: Uuid,
        /// Target zero-based sort index.
        new_index: usize,
    },
    /// Updates configurable display/behavior options on an [`crate::models::AppGroup`].
    UpdateGroupOptions {
        /// Target group identifier.
        group_id: Uuid,
        /// Optional new display style.
        display_style: Option<GroupDisplayStyle>,
        /// Optional new expanded pagination density (`9` or `16`).
        items_per_page: Option<ItemsPerPage>,
        /// Optional new label visibility flag.
        show_label: Option<bool>,
        /// Optional new auto-collapse-on-launch flag.
        auto_collapse_on_launch: Option<bool>,
        /// Optional new auto-sort-by-usage flag.
        auto_sort_by_usage: Option<bool>,
    },
    /// Opens the expanded modal overlay for `group_id`.
    OpenGroupModal {
        /// Target group identifier.
        group_id: Uuid,
    },
    /// Switches the active expanded group modal to `page_index` (clamped to valid range).
    SetModalPage {
        /// Zero-based page index.
        page_index: usize,
    },
    /// Updates the quick-filter query on the active expanded group modal and resets page to 0.
    SetModalFilter {
        /// Filter substring.
        query: String,
    },
    /// Closes any currently active modal overlay.
    CloseActiveModal,
    /// Launches an application item, increments usage stats, and optionally auto-collapses the active modal.
    LaunchAppItem {
        /// Item identifier to launch.
        item_id: Uuid,
        /// Whether to request elevation (`runas`).
        run_as_admin: bool,
    },
    /// Renames an existing [`crate::models::AppGroup`].
    RenameGroup {
        /// Group identifier to rename.
        group_id: Uuid,
        /// New group title.
        new_title: String,
    },
    /// Deletes an [`crate::models::AppGroup`] and its grouped metadata rows.
    DeleteAppGroup {
        /// Group identifier to delete.
        group_id: Uuid,
    },
    /// Deletes an [`crate::models::AppItem`] metadata row (auto-dissolving its group if now empty).
    DeleteAppItem {
        /// Item identifier to delete.
        item_id: Uuid,
    },
    /// Places a new desktop widget near `preferred_pos` on `layout_id`.
    AddWidget {
        /// Owning monitor layout identifier.
        layout_id: Uuid,
        /// Widget type to instantiate.
        widget_type: WidgetType,
        /// Initial size preset.
        size_preset: WidgetSizePreset,
        /// Preferred top-left grid cell.
        preferred_pos: GridPos,
    },
    /// Removes a desktop widget and its owned child data (notes, events, weather cache).
    RemoveWidget {
        /// Widget identifier to remove.
        widget_id: Uuid,
    },
    /// Updates the strongly typed settings payload of an existing widget.
    UpdateWidgetSettings {
        /// Target widget identifier.
        widget_id: Uuid,
        /// New canonical widget settings matching the widget's type.
        settings: WidgetSettings,
    },
    /// Moves a standalone item, app group, or widget to `new_pos` (or nearest free slot if occupied).
    MoveGridEntity {
        /// Entity to move.
        entity: GridEntityId,
        /// Requested destination grid cell.
        new_pos: GridPos,
    },
    /// Inserts or updates a [`NoteEntry`] attached to a Notes widget.
    UpsertNote {
        /// Note payload to save.
        note: NoteEntry,
    },
    /// Updates the markdown body of an existing note.
    UpdateNoteBody {
        /// Target note identifier.
        note_id: Uuid,
        /// New markdown body text.
        markdown_body: String,
    },
    /// Toggles a Markdown checklist checkbox (`- [ ]` <-> `- [x]`) at `line_index`.
    ToggleChecklistLine {
        /// Target note identifier.
        note_id: Uuid,
        /// Zero-based line index inside `markdown_body`.
        line_index: usize,
    },
    /// Deletes a [`NoteEntry`].
    DeleteNote {
        /// Note identifier to delete.
        note_id: Uuid,
    },
    /// Inserts or updates a [`CalendarEvent`].
    UpsertCalendarEvent {
        /// Calendar event payload.
        event: CalendarEvent,
    },
    /// Deletes a [`CalendarEvent`].
    DeleteCalendarEvent {
        /// Calendar event identifier to delete.
        event_id: Uuid,
    },
    /// Updates the cached [`WeatherCache`] payload for a Weather widget.
    UpdateWeatherCache {
        /// New validated weather cache record.
        cache: WeatherCache,
    },
    /// Updates a Liquid Glass theme preset and assigns it to `target`.
    UpdateGlassTheme {
        /// Entity or profile receiving this theme.
        target: ThemeTarget,
        /// Validated Liquid Glass theme configuration.
        config: GlassThemeConfig,
    },
    /// Locks or unlocks layout drag/merge/widget placement mutations on the active profile.
    SetLayoutLocked {
        /// `true` to lock layout mutations, `false` to unlock.
        locked: bool,
    },
    /// Toggles visibility of native Windows desktop icons (`SysListView32`) for `layout_id`.
    ToggleNativeDesktopIcons {
        /// Target monitor layout identifier.
        layout_id: Uuid,
        /// `true` to hide native desktop icons, `false` to show them.
        hide: bool,
    },
    /// Signals a request to switch the active workspace profile.
    SwitchProfile {
        /// Target profile identifier.
        profile_id: Uuid,
    },
    /// Notifies the store that a monitor's `rcWork` or DPI changed, triggering grid reflow if needed.
    SystemWorkAreaChanged {
        /// Stable monitor device identifier.
        monitor_device_id: String,
        /// Updated work area rectangle excluding the Taskbar.
        rc_work: RectI32,
        /// Updated effective DPI (`>= 96`).
        dpi: u32,
    },
    /// Notifies the store that the desktop wallpaper image changed on a monitor.
    SystemWallpaperChanged {
        /// Stable monitor device identifier.
        monitor_device_id: String,
        /// Filesystem path to the new static wallpaper image.
        wallpaper_path: String,
    },
    /// Activates or clears a render suspension reason (fullscreen game, battery saver, lock, pause).
    SystemRenderSuspendChanged {
        /// Suspension reason to add or remove.
        reason: SuspendReason,
        /// `true` when the reason becomes active, `false` when cleared.
        active: bool,
    },
}

/// Side-effect instruction emitted by [`crate::state::WorkspaceStateStore::dispatch`]
/// for `glassdesk-app` to execute asynchronously against Win32, `wgpu`, SQLite, or HTTP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppEffect {
    /// Requests a GPU frame redraw (either one-shot or continuous during active animations).
    RequestRedraw {
        /// `true` to drive a 60–144 FPS animation loop until completion; `false` for a single frame.
        continuous_animation: bool,
    },
    /// Displays the transient `FocusOverlay` surface in the specified interactive mode.
    ShowFocusOverlay {
        /// Interactive modal mode to present.
        mode: FocusMode,
    },
    /// Dismisses the transient `FocusOverlay` surface.
    HideFocusOverlay,
    /// Launches an application shortcut via Win32 Shell (`ShellExecuteExW` / `IApplicationActivationManager`).
    ExecuteShellTarget {
        /// Launched item identifier.
        item_id: Uuid,
        /// Resolved target details.
        target: AppTarget,
        /// Whether to request elevated execution.
        run_as_admin: bool,
    },
    /// Requests asynchronous 256px icon extraction for newly added application items.
    ExtractIconsAsync {
        /// `(item_id, target)` pairs needing icon extraction.
        items: Vec<(Uuid, AppTarget)>,
    },
    /// Requests an asynchronous Open-Meteo weather refresh for a Weather widget.
    RefreshWeatherAsync {
        /// Target Weather widget identifier.
        widget_id: Uuid,
    },
    /// Requests reloading the static desktop wallpaper texture for `monitor_device_id`.
    ReloadWallpaperTexture {
        /// Monitor device identifier.
        monitor_device_id: String,
        /// Path to the updated wallpaper image.
        wallpaper_path: String,
    },
    /// Signals that in-memory state changed and should be persisted to SQLite WAL.
    PersistStateAsync,
    /// Instructs `glassdesk-win32` to hide or show native desktop icons for `layout_id`.
    ToggleNativeDesktopIcons {
        /// Monitor layout identifier.
        layout_id: Uuid,
        /// `true` to hide native desktop icons, `false` to show them.
        hide: bool,
    },
    /// Instructs the renderer to suspend or resume GPU frame presentation.
    SetRenderSuspended {
        /// `true` when rendering must pause, `false` when rendering may resume.
        suspended: bool,
    },
}

use iced::Widget as _;
use iced::{
    Border, Color, Element, Event, Length, Pixels, Point, Rectangle, Size, Vector,
    advanced::{
        Layout, Shell, Widget, layout, renderer,
        widget,
    },
    animation::{Animation, Easing},
    border::Radius,
    keyboard, mouse,
    time::{Duration, Instant},
    widget::text::Alignment,
    window,
};
use std::collections::{HashMap, HashSet};

use crate::lucide;

// Constants for layout
/// How thick the drop line is, and how big the dot that terminates it.
const DROP_LINE_THICKNESS: f32 = 2.0;
const DROP_LINE_DOT_RADIUS: f32 = 4.0;

/// The row height a tree uses until it is told otherwise.
const DEFAULT_LINE_HEIGHT: f32 = 32.0;
const ARROW_X_PAD: f32 = 4.0;
const ARROW_W: f32 = 16.0;
const HANDLE_HOVER_W: f32 = 24.0;
const CONTENT_GAP: f32 = 14.0;
const DRAG_THRESHOLD: f32 = 5.0; // Minimum distance to start drag
const NO_EXTERNAL_ID: usize = usize::MAX;
/// How long a row's hover fill takes to fade in or out.
const HOVER_FADE: Duration = Duration::from_millis(120);

/// Creates a new [`TreeHandle`] with the given root branches.
pub fn tree_handle<'a, Message, Theme, Renderer>(
    roots: impl IntoIterator<Item = Branch<'a, Message, Theme, Renderer>>,
) -> TreeHandle<'a, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::Renderer + iced::advanced::text::Renderer,
{
    TreeHandle::new(roots)
}

/// Creates a new [`Branch`] with the given content element.
pub fn branch<'a, Message, Theme, Renderer>(
    content: impl Widget<Message, Theme, Renderer> + 'a,
) -> Branch<'a, Message, Theme, Renderer> {
    Branch {
        content: content.boxed(),
        children: Vec::new(),
        external_id: NO_EXTERNAL_ID,
        align_x: iced::Alignment::Start,
        align_y: iced::Alignment::Center,
        accepts_drops: false,
        draggable: true,
    }
}

#[derive(Debug, Clone)]
pub struct DropInfo {
    pub dragged_ids: Vec<usize>,
    pub target_id: Option<usize>,
    pub position: DropPosition,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DropPosition {
    Before,
    After,
    Into,
}

#[allow(missing_debug_implementations)]
pub struct TreeHandle<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::text::Renderer,
{
    branches: Vec<Branch_>,
    branch_content: Vec<Element<'a, Message, Theme, Renderer>>,
    width: Length,
    height: Length,
    spacing: f32,
    indent: f32,
    /// The height every row gets, unless its content is taller.
    line_height: f32,
    /// Whether a drop target opens a gap in the list or is drawn as a line.
    reflow_on_drop: bool,
    padding_x: f32,
    padding_y: f32,
    on_drop: Option<Box<dyn Fn(DropInfo) -> Message + 'a>>,
    on_select: Option<Box<dyn Fn(HashSet<usize>) -> Message + 'a>>,
    on_can_drop: Option<Box<dyn Fn(&[usize], Option<usize>, &DropPosition) -> bool + 'a>>,
    force_reset_order: bool,
    ext_to_int: HashMap<usize, usize>,
    int_to_ext: Vec<usize>, // index is internal id; value is external id or 0
    expand_icon: Option<Element<'a, Message, Theme, Renderer>>,
    collapse_icon: Option<Element<'a, Message, Theme, Renderer>>,
    line_x_offset: f32,
    class: Theme::Class<'a>,
    easing: Easing,
    animation_duration: Option<Duration>,
    on_toggle: Option<Box<dyn Fn(usize, bool) -> Message + 'a>>,
    /// Reports the row the keyboard is on, by external id.
    on_focus: Option<Box<dyn Fn(Option<usize>) -> Message + 'a>>,
    initially_expanded_ext_ids: Option<HashSet<usize>>,
}

#[derive(Clone, Debug)]
struct Branch_ {
    id: usize,
    external_id: usize,
    parent_id: Option<usize>,
    depth: u16,
    has_children: bool,
    accepts_drops: bool,
    draggable: bool,
    align_x: iced::Alignment,
    align_y: iced::Alignment,
}

#[derive(Clone, Debug)]
struct BranchState {
    id: usize,
    parent_id: Option<usize>,
    depth: u16,
}

struct BranchAnimation {
    animation: Animation<bool>, // true = expanded
    progress: f32,              // 0.0 = collapsed, 1.0 = expanded
    was_animating: bool,
    subtree_full_height: f32, // computed during layout
}

// Combined state structure
#[derive(Default)]
struct TreeState {
    // Visual state
    expanded: HashSet<usize>,
    branch_heights: Vec<f32>,
    branch_widths: Vec<f32>,
    visible_branches: Vec<bool>,

    // Interaction state
    selected: HashSet<usize>,
    focused: Option<usize>,
    /// Where a shift-extended selection counts from.
    ///
    /// Set by every selection that replaces the set rather than extending it,
    /// so shift always reaches back to the last deliberate single pick — not to
    /// wherever the arrow keys happen to have wandered since.
    selection_anchor: Option<usize>,
    /// The focus the application has already been told about.
    ///
    /// Focus moves on arrows, clicks and drags; comparing against this reports
    /// each move once, from one place, rather than from each of them.
    reported_focus: Option<usize>,
    hovered: Option<usize>,
    hovered_handle: Option<usize>,
    /// Hover fills fading in or out, keyed by internal branch id.
    ///
    /// The row under the cursor fades towards `true`; the one it left fades
    /// back to `false` and is dropped once it gets there, so a quick sweep
    /// down the tree leaves a short trail rather than a hard flicker.
    hover_fades: HashMap<usize, Animation<bool>>,
    /// Whether focus last moved by keyboard.
    ///
    /// The focus ring is a keyboard affordance: drawn after a click it only
    /// doubles the selection, so pointer presses hide it and arrow keys bring
    /// it back.
    focus_visible: bool,

    // Drag state
    drag_pending: Option<DragPending>,
    drag_active: Option<DragActive>,

    // Selection rectangle state
    selection_rect: Option<SelectionRect>,

    // Tree structure state (for reordering)
    branch_order: Option<Vec<BranchState>>,

    // Track keyboard modifiers
    current_modifiers: keyboard::Modifiers,

    // Cached icon layout height for vertical centering during draw
    icon_layout_height: Option<f32>,

    // Authoritative expanded state using stable external IDs
    expanded_ext_ids: HashSet<usize>,
    // Maps child external_id -> parent external_id (for detecting new/moved children)
    child_parent_map: HashMap<usize, Option<usize>>,
    // Animations for branches keyed by external ID
    branch_animations: HashMap<usize, BranchAnimation>,
    // External IDs awaiting collapse after animation finishes
    pending_collapse: HashSet<usize>,
}

/// Combined state that includes both animation state and text state
struct CombinedState<P>
where
    P: iced::advanced::text::Paragraph,
{
    tree_state: TreeState,
    icon_text: iced::advanced::text::paragraph::Plain<P>,
}

#[derive(Debug, Clone)]
struct DragPending {
    start_position: Point,
    branch_ids: Vec<usize>,
    primary_branch_id: usize, // Actual dragged branch, for overlay rendering
    branch_bounds: Rectangle,
    click_offset: Vector,
}

#[derive(Debug, Clone)]
struct DragActive {
    dragged_nodes: Vec<usize>,
    primary_node: usize, // Actual dragged branch, for overlay rendering
    drag_start_bounds: Rectangle,
    click_offset: Vector,
    current_position: Point,
    drop_target: Option<usize>,
    drop_position: DropPosition,
}

#[derive(Debug, Clone)]
struct SelectionRect {
    start_position: Point,
    current_position: Point,
    initial_selection: HashSet<usize>, // Items selected before drag started
}

impl<'a, Message, Theme, Renderer> TreeHandle<'a, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::Renderer + iced::advanced::text::Renderer,
{
    /// Creates a new [`TreeHandle`] from root branches.
    pub fn new<'b>(roots: impl IntoIterator<Item = Branch<'a, Message, Theme, Renderer>>) -> Self {
        // So the default chevron renders even if the application never
        // registered `lucide::FONT_BYTES` itself.
        lucide::ensure_loaded();

        let roots = roots.into_iter();

        let mut width = Length::Shrink;
        let mut height = Length::Shrink;

        let mut branches = Vec::new();
        let mut branch_content = Vec::new();
        let mut next_id = 0usize;

        // Flatten the tree structure into arrays
        fn flatten_branch<'a, Message, Theme, Renderer>(
            branch: Branch<'a, Message, Theme, Renderer>,
            parent_id: Option<usize>,
            depth: u16,
            next_id: &mut usize,
            branches: &mut Vec<Branch_>,
            branch_content: &mut Vec<Element<'a, Message, Theme, Renderer>>,
            width: &mut Length,
            height: &mut Length,
        ) where
            Renderer: iced::advanced::Renderer + iced::advanced::text::Renderer,
        {
            let current_id = *next_id;
            *next_id += 1;

            let has_children = !branch.children.is_empty();

            branches.push(Branch_ {
                id: current_id,
                external_id: branch.external_id,
                parent_id,
                depth,
                has_children,
                accepts_drops: branch.accepts_drops,
                draggable: branch.draggable,
                align_x: branch.align_x,
                align_y: branch.align_y,
            });

            let size_hint = branch.content.size();
            *width = width.cross(size_hint.width);
            *height = height.stack(size_hint.height);
            branch_content.push(branch.content);

            for child in branch.children {
                flatten_branch(
                    child,
                    Some(current_id),
                    depth + 1,
                    next_id,
                    branches,
                    branch_content,
                    width,
                    height,
                );
            }
        }

        for root in roots {
            flatten_branch(
                root,
                None,
                0,
                &mut next_id,
                &mut branches,
                &mut branch_content,
                &mut width,
                &mut height,
            );
        }

        let mut ext_to_int = HashMap::new();
        let mut int_to_ext = vec![NO_EXTERNAL_ID; branches.len()];

        for b in &branches {
            if b.external_id != NO_EXTERNAL_ID {
                // Use debug_assert for development, or handle duplicates gracefully
                if ext_to_int.contains_key(&b.external_id) {
                    eprintln!("Warning: duplicate external_id {} found", b.external_id);
                }
                ext_to_int.insert(b.external_id, b.id);
                int_to_ext[b.id] = b.external_id;
            }
        }

        Self {
            branches,
            branch_content,
            width,
            height,
            spacing: 4.0,
            indent: 20.0,
            line_height: DEFAULT_LINE_HEIGHT,
            reflow_on_drop: false,
            padding_x: 10.0,
            padding_y: 5.0,
            on_drop: None,
            on_select: None,
            on_can_drop: None,
            force_reset_order: false,
            ext_to_int,
            int_to_ext,
            expand_icon: None,
            collapse_icon: None,
            line_x_offset: 0.0,
            class: Theme::default(),
            easing: Easing::EaseInOut,
            animation_duration: None,
            on_toggle: None,
            on_focus: None,
            initially_expanded_ext_ids: None,
        }
    }

    /// Sets the message to emit when a drop occurs
    pub fn on_drop<F>(mut self, f: F) -> Self
    where
        F: Fn(DropInfo) -> Message + 'a,
    {
        self.on_drop = Some(Box::new(f));
        self
    }

    /// Sets the message emit when a branch is selected
    pub fn on_select<F>(mut self, f: F) -> Self
    where
        F: Fn(HashSet<usize>) -> Message + 'a,
    {
        self.on_select = Some(Box::new(f));
        self
    }

    /// Sets a callback to validate whether a drop is allowed.
    /// Return `false` to suppress the drop indicator entirely.
    /// Receives the external dragged IDs, external target ID, and the drop position.
    pub fn on_can_drop<F>(mut self, f: F) -> Self
    where
        F: Fn(&[usize], Option<usize>, &DropPosition) -> bool + 'a,
    {
        self.on_can_drop = Some(Box::new(f));
        self
    }

    /// Sets the message to emit when the keyboard moves to a different row.
    ///
    /// The tree owns focus — it is the one that knows what order the rows are
    /// in and which of them are on screen — so an application that wants to act
    /// on "the current row" has to be told which one that is.
    pub fn on_focus<F>(mut self, f: F) -> Self
    where
        F: Fn(Option<usize>) -> Message + 'a,
    {
        self.on_focus = Some(Box::new(f));
        self
    }

    /// How much vertical space the drop indicator takes out of the list.
    ///
    /// Zero unless [`TreeHandle::reflow_on_drop`] asked for the ghost row, in
    /// which case it is a full line. Every place that opens a gap for the
    /// indicator — the layout pass, the drag simulation that keeps hit-testing
    /// in step with it, and the draw pass — goes through here, so the two
    /// behaviours cannot drift apart.
    fn drop_indicator_space(&self) -> f32 {
        if self.reflow_on_drop {
            self.line_height + self.spacing
        } else {
            0.0
        }
    }

    /// Draws the drop target as a full ghost row that the list opens up for,
    /// rather than as a line between two rows.
    ///
    /// Off by default. The ghost row means every row below the target steps
    /// down by a line the moment the target changes — so the list moves under
    /// the cursor while you are aiming at it, and aiming at the row you just
    /// pushed away is a chase.
    pub fn reflow_on_drop(mut self, reflow: bool) -> Self {
        self.reflow_on_drop = reflow;
        self
    }

    /// Sets the height every row gets.
    ///
    /// This is a floor, not a cap: a branch whose content measures taller keeps
    /// its own height. It used to be fixed at 32, which made a dense tree
    /// impossible and left the expand/collapse icon centred against a height
    /// the rows did not necessarily have.
    pub fn line_height(mut self, height: f32) -> Self {
        self.line_height = height.max(1.0);
        self
    }

    /// Adjusts the x position of the parent-child connecting lines relative to
    /// the center of the expand/collapse icon box. Useful when a custom icon's
    /// glyph doesn't visually center within the `ARROW_W` layout box.
    /// Positive values shift the line right; negative shift it left.
    pub fn line_x_offset(mut self, offset: f32) -> Self {
        self.line_x_offset = offset;
        self
    }

    /// Sets the collapse icon (shown when branch is expanded)
    pub fn collapse_icon(mut self, icon: impl Widget<Message, Theme, Renderer> + 'a) -> Self {
        self.collapse_icon = Some(icon.boxed());
        self
    }

    /// Sets the expand icon (shown when branch is collapsed)
    pub fn expand_icon(mut self, icon: impl Widget<Message, Theme, Renderer> + 'a) -> Self {
        self.expand_icon = Some(icon.boxed());
        self
    }

    /// Forces the tree to reset its internal ordering state.
    /// This is useful when the external structure has changed and
    /// the tree needs to reflect the new hierarchy based on external IDs.
    pub fn reset_order_state(mut self) -> Self {
        self.force_reset_order = true;
        self
    }

    /// Sets the width of the [`Tree`].
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// Sets the height of the [`Tree`].
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    /// Sets the indent of the [`Tree`].
    pub fn indent(mut self, px: f32) -> Self {
        self.indent = px;
        self
    }

    /// Sets the spacing of the [`Tree`].
    pub fn spacing(mut self, px: f32) -> Self {
        self.spacing = px;
        self
    }

    /// Sets the class of the [`Tree`].
    /// Sets the style of the [`TreeHandle`].
    pub fn style(mut self, style: impl Fn(&Theme) -> Style + 'a) -> Self
    where
        Theme::Class<'a>: From<StyleFn<'a, Theme>>,
    {
        self.class = (Box::new(style) as StyleFn<'a, Theme>).into();
        self
    }

    /// Sets the style class of the [`TreeHandle`].
    pub fn class(mut self, class: impl Into<Theme::Class<'a>>) -> Self {
        self.class = class.into();
        self
    }

    /// Sets the padding of the cells of the [`Tree`].
    pub fn padding(self, padding: impl Into<Pixels>) -> Self {
        let padding = padding.into();
        self.padding_x(padding).padding_y(padding)
    }

    /// Sets the horizontal padding of the cells of the [`Tree`].
    pub fn padding_x(mut self, padding: impl Into<Pixels>) -> Self {
        self.padding_x = padding.into().0;
        self
    }

    /// Sets the vertical padding of the cells of the [`Tree`].
    pub fn padding_y(mut self, padding: impl Into<Pixels>) -> Self {
        self.padding_y = padding.into().0;
        self
    }

    /// Sets the easing function for expand/collapse animation.
    pub fn easing(mut self, easing: Easing) -> Self {
        self.easing = easing;
        self
    }

    /// Sets the animation duration to 200ms (quick).
    pub fn quick(mut self) -> Self {
        self.animation_duration = Some(Duration::from_millis(200));
        self
    }

    /// Sets the animation duration to 400ms (slow).
    pub fn slow(mut self) -> Self {
        self.animation_duration = Some(Duration::from_millis(400));
        self
    }

    /// Sets a custom animation duration.
    pub fn duration(mut self, duration: Duration) -> Self {
        self.animation_duration = Some(duration);
        self
    }

    /// Sets a callback fired when a branch is expanded or collapsed.
    /// Receives `(external_id, is_now_expanded)`.
    pub fn on_toggle(mut self, f: impl Fn(usize, bool) -> Message + 'a) -> Self {
        self.on_toggle = Some(Box::new(f));
        self
    }

    /// Provides the set of external IDs that should start expanded.
    /// Branches whose external ID is not in this set start collapsed.
    /// If this method is never called all branches default to expanded
    /// (preserving backwards-compatible behaviour).
    pub fn initially_expanded(mut self, ids: HashSet<usize>) -> Self {
        self.initially_expanded_ext_ids = Some(ids);
        self
    }

    // Helper to get ordered indices from saved state
    fn get_ordered_indices(&self, state: &TreeState) -> Vec<usize> {
        if let Some(ref branch_order) = state.branch_order {
            let mut indices = Vec::new();

            for bs in branch_order {
                if let Some(idx) = self.branches.iter().position(|b| b.id == bs.id) {
                    indices.push(idx);
                }
            }

            // Add any new branches not in saved state
            for (i, branch) in self.branches.iter().enumerate() {
                if !branch_order.iter().any(|bs| bs.id == branch.id) {
                    indices.push(i);
                }
            }

            indices
        } else {
            (0..self.branches.len()).collect()
        }
    }

    // Helper to get effective branch info
    fn get_branch_info(&self, index: usize, state: &TreeState) -> (usize, Option<usize>, u16) {
        let branch = &self.branches[index];

        if let Some(ref branch_order) = state.branch_order
            && let Some(bs) = branch_order.iter().find(|bs| bs.id == branch.id)
        {
            return (branch.id, bs.parent_id, bs.depth);
        }

        (branch.id, branch.parent_id, branch.depth)
    }

    // Determines if a branch is visible
    fn is_branch_visible(&self, index: usize, state: &TreeState) -> bool {
        if index >= self.branches.len() {
            return false;
        }

        let (id, parent_id, _) = self.get_branch_info(index, state);

        // Check if being dragged
        if let Some(ref drag) = state.drag_active {
            if drag.dragged_nodes.contains(&id) {
                return false;
            }

            // Check if parent is being dragged
            if let Some(parent_id) = parent_id {
                if drag.dragged_nodes.contains(&parent_id) {
                    return false;
                }

                // Check ancestors
                let mut current_parent = parent_id;
                while let Some(parent_idx) =
                    self.branches.iter().position(|b| b.id == current_parent)
                {
                    if drag.dragged_nodes.contains(&current_parent) {
                        return false;
                    }
                    let (_, next_parent, _) = self.get_branch_info(parent_idx, state);
                    if let Some(np) = next_parent {
                        current_parent = np;
                    } else {
                        break;
                    }
                }
            }
        }

        // Root level items are always visible
        if parent_id.is_none() {
            return true;
        }

        // Check if parent is expanded
        if let Some(parent_id) = parent_id
            && let Some(parent_index) = self.branches.iter().position(|b| b.id == parent_id)
        {
            return self.is_branch_visible(parent_index, state)
                && state.expanded.contains(&parent_id);
        }

        false
    }

    /// Checks if the branch at `index` is a descendant of the branch with internal id `ancestor_id`.
    fn is_descendant_of_id(&self, index: usize, ancestor_id: usize, state: &TreeState) -> bool {
        let (_, parent_id, _) = self.get_branch_info(index, state);
        if let Some(pid) = parent_id {
            if pid == ancestor_id {
                return true;
            }
            // Walk up
            if let Some(parent_idx) = self.branches.iter().position(|b| b.id == pid) {
                return self.is_descendant_of_id(parent_idx, ancestor_id, state);
            }
        }
        false
    }

    /// Calculate drop position based on mouse position
    fn calculate_drop_position(
        &self,
        mouse_y: f32,
        branch_bounds: Rectangle,
        has_children: bool,
        expanded: bool,
        accepts_drops: bool, // Add this parameter
    ) -> DropPosition {
        let relative_y = mouse_y - branch_bounds.y;
        let third_height = branch_bounds.height / 3.0;

        let can_drop_into = (has_children && expanded) || accepts_drops;

        if relative_y < third_height {
            DropPosition::Before
        } else if relative_y > branch_bounds.height - third_height {
            DropPosition::After
        } else if can_drop_into {
            DropPosition::Into
        } else if relative_y < branch_bounds.height / 2.0 {
            DropPosition::Before
        } else {
            DropPosition::After
        }
    }

    fn update_has_children_flags(&mut self) {
        let parent_ids: HashSet<usize> = self.branches.iter().filter_map(|b| b.parent_id).collect();

        for branch in &mut self.branches {
            branch.has_children = parent_ids.contains(&branch.id);
        }
    }

    #[inline]
    fn preferred_id(&self, internal_id: usize) -> usize {
        // Always prefer the external ID if it exists
        match self.int_to_ext.get(internal_id).copied() {
            Some(ext_id) if ext_id != NO_EXTERNAL_ID => ext_id,
            _ => internal_id,
        }
    }

    /// Starts or reverses a branch animation for the given external ID.
    /// `expanding` = true means we're expanding, false means collapsing.
    fn start_branch_animation(
        state: &mut TreeState,
        ext_id: usize,
        expanding: bool,
        easing: Easing,
        duration: Duration,
    ) {
        if expanding {
            // Make children visible immediately
            state.expanded_ext_ids.insert(ext_id);
            state.pending_collapse.remove(&ext_id);
        } else {
            // Keep children visible during collapse animation; defer removal
            state.pending_collapse.insert(ext_id);
        }

        let now = Instant::now();
        if let Some(anim) = state.branch_animations.get_mut(&ext_id) {
            // Reverse or restart the existing animation
            anim.animation.go_mut(expanding, now);
            anim.progress = anim.animation.interpolate(0.0, 1.0, now);
        } else {
            // Create a new animation
            let initial = !expanding; // start from the opposite state
            let mut animation = Animation::new(initial).easing(easing).duration(duration);
            animation.go_mut(expanding, now);
            let progress = animation.interpolate(0.0, 1.0, now);
            state.branch_animations.insert(
                ext_id,
                BranchAnimation {
                    animation,
                    progress,
                    was_animating: true,
                    subtree_full_height: 0.0,
                },
            );
        }
    }

    /// returns the actual starting index of the branch layouts.
    fn get_child_content_index(&self) -> usize {
        match (&self.expand_icon, &self.collapse_icon) {
            (Some(_), Some(_)) => 2,
            (Some(_), None) | (None, Some(_)) => 1,
            (None, None) => 0,
        }
    }
}

impl<'a, Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for TreeHandle<'a, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::Renderer + iced::advanced::text::Renderer,
{
    fn size(&self) -> Size<Length> {
        Size {
            width: self.width,
            height: self.height,
        }
    }

    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<CombinedState<Renderer::Paragraph>>()
    }

    fn state(&self) -> widget::tree::State {
        let mut expanded = HashSet::new();
        let mut expanded_ext_ids = HashSet::new();
        let mut child_parent_map = HashMap::new();

        for branch in &self.branches {
            if branch.external_id != NO_EXTERNAL_ID {
                let parent_ext = branch
                    .parent_id
                    .and_then(|pid| self.branches.iter().find(|b| b.id == pid))
                    .map(|p| p.external_id)
                    .filter(|&eid| eid != NO_EXTERNAL_ID);
                child_parent_map.insert(branch.external_id, parent_ext);
            }
            let should_expand = match &self.initially_expanded_ext_ids {
                None => branch.has_children,
                Some(ids) => {
                    branch.has_children
                        && branch.external_id != NO_EXTERNAL_ID
                        && ids.contains(&branch.external_id)
                }
            };
            if should_expand {
                expanded.insert(branch.id);
                if branch.external_id != NO_EXTERNAL_ID {
                    expanded_ext_ids.insert(branch.external_id);
                }
            }
        }

        widget::tree::State::new(CombinedState {
            tree_state: TreeState {
                expanded,
                branch_heights: Vec::new(),
                branch_widths: Vec::new(),
                visible_branches: Vec::new(),
                selected: HashSet::new(),
                focused: None,
                selection_anchor: None,
                reported_focus: None,
                hovered: None,
                hovered_handle: None,
                hover_fades: HashMap::new(),
                focus_visible: false,
                drag_pending: None,
                drag_active: None,
                selection_rect: None,
                branch_order: None,
                current_modifiers: keyboard::Modifiers::empty(),
                icon_layout_height: None,
                expanded_ext_ids,
                child_parent_map,
                branch_animations: HashMap::new(),
                pending_collapse: HashSet::new(),
            },
            icon_text: iced::advanced::text::paragraph::Plain::<Renderer::Paragraph>::default(),
        })
    }

    fn diff(&mut self, state: &mut widget::Tree) {
        let mut children = vec![];

        if let Some(expand_icon) = self.expand_icon.as_mut() {
            children.push(expand_icon);
        }

        if let Some(collapse_icon) = self.collapse_icon.as_mut() {
            children.push(collapse_icon);
        }

        for child in &mut self.branch_content {
            children.push(child);
        }

        state.diff_children(&mut children);
    }

    fn layout(&mut self, tree: &mut widget::Tree, renderer: &Renderer, limits: &layout::Limits) {
        let combined_state = tree
            .state
            .downcast_mut::<CombinedState<Renderer::Paragraph>>();

        // Check if we need to force reset the order
        if self.force_reset_order {
            combined_state.tree_state.branch_order = None;
            self.force_reset_order = false;
        }

        // Initialize branch order if not present
        if combined_state.tree_state.branch_order.is_none() {
            combined_state.tree_state.branch_order = Some(
                self.branches
                    .iter()
                    .map(|b| BranchState {
                        id: b.id,
                        parent_id: b.parent_id,
                        depth: b.depth,
                    })
                    .collect(),
            );
        }

        // Update has_children flags
        self.update_has_children_flags();

        // Detect new or moved children and auto-expand their parents
        let mut new_child_parent_map = HashMap::new();
        for branch in &self.branches {
            if branch.external_id != NO_EXTERNAL_ID {
                let parent_ext = branch
                    .parent_id
                    .and_then(|pid| self.branches.iter().find(|b| b.id == pid))
                    .map(|p| p.external_id)
                    .filter(|&eid| eid != NO_EXTERNAL_ID);

                let prev_parent = combined_state
                    .tree_state
                    .child_parent_map
                    .get(&branch.external_id);
                if prev_parent != Some(&parent_ext) {
                    // New branch or parent changed - expand the new parent
                    if let Some(parent_ext_id) = parent_ext {
                        // Only animate if the parent was NOT already expanded
                        let already_expanded = combined_state
                            .tree_state
                            .expanded_ext_ids
                            .contains(&parent_ext_id);
                        if !already_expanded {
                            if let Some(duration) = self.animation_duration {
                                Self::start_branch_animation(
                                    &mut combined_state.tree_state,
                                    parent_ext_id,
                                    true,
                                    self.easing,
                                    duration,
                                );
                            } else {
                                combined_state
                                    .tree_state
                                    .expanded_ext_ids
                                    .insert(parent_ext_id);
                            }
                        }
                        // If already expanded, no animation needed - just keep it expanded
                    }
                }

                new_child_parent_map.insert(branch.external_id, parent_ext);
            }
        }
        combined_state.tree_state.child_parent_map = new_child_parent_map;

        // Rebuild expanded (internal IDs) from expanded_ext_ids (external IDs) each frame
        // This prevents stale internal IDs from causing incorrect collapse after structural changes
        combined_state.tree_state.expanded = combined_state
            .tree_state
            .expanded_ext_ids
            .iter()
            .filter_map(|ext_id| self.ext_to_int.get(ext_id))
            .copied()
            .collect();

        let ordered_indices = self.get_ordered_indices(&combined_state.tree_state);
        let branch_count = self.branches.len();

        let limits = limits.width(self.width).height(self.height);
        let available = limits.bounds();
        let tree_fluid = if self.width.is_fill() {
            Length::Fill
        } else {
            Length::Shrink
        };
        let content_offset = self.get_child_content_index();

        // Update visibility
        combined_state.tree_state.visible_branches = vec![false; branch_count];
        for i in 0..branch_count {
            combined_state.tree_state.visible_branches[i] =
                self.is_branch_visible(i, &combined_state.tree_state);
        }

        // Each branch's content, relative to the tree; written into the
        // branch trees once every pass has had its say.
        let mut cells = vec![Rectangle::default(); branch_count];

        combined_state.tree_state.branch_heights = vec![0.0; branch_count];
        combined_state.tree_state.branch_widths = vec![0.0; branch_count];

        // Layout passes
        let mut y = self.padding_y;

        let mut width_fill_factors = vec![0u16; branch_count];
        let mut row_fill_factors = vec![0u16; branch_count];

        let mut max_content_width = 0.0f32;
        let mut total_nonfluid_height = 0.0;

        // FIRST PASS — layout non-fluid branches, collect factors for fluid ones
        for index in 0..ordered_indices.len() {
            let i = ordered_indices[index];
            if i >= self.branches.len() {
                continue;
            }

            // For invisible branches, keep default height so rows still occupy space for hover math
            if !combined_state.tree_state.visible_branches[i] {
                cells[i] = Rectangle::default();
                combined_state.tree_state.branch_heights[i] = self.line_height;
                combined_state.tree_state.branch_widths[i] = 0.0;
            }

            let (_, _, effective_depth) = self.get_branch_info(i, &combined_state.tree_state);
            let child_state = &mut tree.children[i + content_offset];
            let content = &mut self.branch_content[i];

            let size_hint = content.size();
            let h_factor = size_hint.height.fill_factor();
            let w_factor = size_hint.width.fill_factor();

            let is_width_fluid = w_factor != 0 || size_hint.width.is_fill();
            let is_height_fluid = h_factor != 0;

            if is_width_fluid || is_height_fluid {
                row_fill_factors[i] = h_factor;
                width_fill_factors[i] = w_factor.max(if size_hint.width.is_fill() { 1 } else { 0 });
                continue; // defer layout to second pass
            }

            // Non-fluid: lay out immediately with the full remaining content width
            let indent_x = self.padding_x + (effective_depth as f32 * self.indent);
            let content_x = indent_x + ARROW_W + CONTENT_GAP;
            let avail_w = (available.width - content_x - self.padding_x).max(0.0);

            let content_limits = layout::Limits::new(
                Size::ZERO,
                Size::new(avail_w, (available.height - y).max(0.0)),
            );

            content.layout(child_state, renderer, &content_limits);
            let content_layout = Rectangle::with_size(child_state.size);
            let content_size =
                content_limits.resolve(Length::Shrink, Length::Shrink, content_layout.size());

            combined_state.tree_state.branch_heights[i] = content_size.height.max(self.line_height);
            combined_state.tree_state.branch_widths[i] = content_size.width;

            let total_w = content_x + content_size.width;
            max_content_width = max_content_width.max(total_w);

            cells[i] = content_layout;
        }

        // Sum up non-fluid heights
        for (i, &h) in combined_state.tree_state.branch_heights.iter().enumerate() {
            if combined_state.tree_state.visible_branches[i] && row_fill_factors[i] == 0 {
                if let Some(ref drag) = combined_state.tree_state.drag_active {
                    if !drag.dragged_nodes.contains(&self.branches[i].id) {
                        total_nonfluid_height += h;
                    }
                } else {
                    total_nonfluid_height += h;
                }
            }
        }

        // SECOND PASS — lay out fluid branches (width and/or height)
        let total_height_fill: u16 = row_fill_factors
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                combined_state
                    .tree_state
                    .visible_branches
                    .get(*i)
                    .copied()
                    .unwrap_or(false)
            })
            .map(|(_, &f)| f)
            .sum();

        let available_fluid_height = (available.height
            - total_nonfluid_height
            - self.padding_y * 2.0
            - self.spacing
                * combined_state
                    .tree_state
                    .visible_branches
                    .iter()
                    .filter(|&&v| v)
                    .count()
                    .saturating_sub(1) as f32)
            .max(0.0);

        let height_unit = if total_height_fill > 0 {
            available_fluid_height / total_height_fill as f32
        } else {
            0.0
        };

        for &i in &ordered_indices {
            // don't skip invisible branches, fix rendering fluid branches in overlay?
            if i >= self.branches.len() {
                continue;
            }

            // Skip non-fluid branches
            if row_fill_factors[i] == 0 && width_fill_factors[i] == 0 {
                continue;
            } // Continue to handle fluid branches

            let (_, _, effective_depth) = self.get_branch_info(i, &combined_state.tree_state);
            let child_state = &mut tree.children[i + content_offset];
            let content = &mut self.branch_content[i];
            let size_hint = content.size();

            let w_factor = size_hint.width.fill_factor();
            let is_width_fluid = w_factor != 0 || size_hint.width.is_fill();

            let indent_x = self.padding_x + (effective_depth as f32 * self.indent);
            let content_x = indent_x + ARROW_W + CONTENT_GAP;
            let avail_w = (available.width - content_x - self.padding_x).max(0.0);

            let max_h = if row_fill_factors[i] == 0 {
                if size_hint.height.is_fill() {
                    combined_state.tree_state.branch_heights[i]
                } else {
                    (available.height - y).max(0.0)
                }
            } else {
                height_unit * row_fill_factors[i] as f32
            };

            let content_limits = layout::Limits::new(Size::ZERO, Size::new(avail_w, max_h));

            content.layout(child_state, renderer, &content_limits);
            let content_layout = Rectangle::with_size(child_state.size);

            let content_size = content_limits.resolve(
                if is_width_fluid {
                    tree_fluid
                } else {
                    Length::Shrink
                },
                Length::Shrink,
                content_layout.size(),
            );

            combined_state.tree_state.branch_heights[i] =
                combined_state.tree_state.branch_heights[i].max(content_size.height);
            combined_state.tree_state.branch_widths[i] =
                combined_state.tree_state.branch_widths[i].max(content_size.width);
            cells[i] = content_layout;

            let total_w = content_x + content_size.width;
            max_content_width = max_content_width.max(total_w);
        }

        // Compute subtree heights for animating branches
        // We need to know the total height of each animating branch's children
        // to apply the animation reduction
        {
            // Build a map: parent_ext_id -> list of child indices (only for animating parents)
            let animating_ext_ids: HashSet<usize> = combined_state
                .tree_state
                .branch_animations
                .keys()
                .copied()
                .collect();

            for &parent_ext_id in &animating_ext_ids {
                // Find the parent's internal id
                if let Some(&parent_int_id) = self.ext_to_int.get(&parent_ext_id) {
                    // Sum heights of all visible descendants
                    let mut subtree_height = 0.0f32;
                    for &idx in &ordered_indices {
                        if idx >= self.branches.len()
                            || !combined_state.tree_state.visible_branches[idx]
                        {
                            continue;
                        }
                        // Check if this branch is a descendant of parent_int_id
                        if self.is_descendant_of_id(idx, parent_int_id, &combined_state.tree_state)
                        {
                            subtree_height +=
                                combined_state.tree_state.branch_heights[idx] + self.spacing;
                        }
                    }
                    if let Some(anim) = combined_state
                        .tree_state
                        .branch_animations
                        .get_mut(&parent_ext_id)
                    {
                        anim.subtree_full_height = subtree_height;
                    }
                }
            }
        }

        // THIRD PASS — position each visible branch
        y = self.padding_y;

        let drop_indicator_space = if combined_state.tree_state.drag_active.is_some() {
            self.drop_indicator_space()
        } else {
            0.0
        };

        // Pre-compute animation reductions: map parent_int_id -> reduction amount
        let animation_reductions: HashMap<usize, f32> = combined_state
            .tree_state
            .branch_animations
            .iter()
            .filter_map(|(&ext_id, anim)| {
                self.ext_to_int.get(&ext_id).map(|&int_id| {
                    let reduction = anim.subtree_full_height * (1.0 - anim.progress);
                    (int_id, reduction)
                })
            })
            .filter(|(_, reduction)| *reduction > 0.0)
            .collect();

        // Track active animation subtrees: parent_int_id -> reduction
        // When we encounter a branch that's NOT a descendant, we apply the deferred reduction.
        let mut active_anim_subtrees: HashMap<usize, f32> = HashMap::new();

        for &i in &ordered_indices {
            if i >= self.branches.len() || !combined_state.tree_state.visible_branches[i] {
                continue;
            }

            let branch = &self.branches[i];

            if let Some(ref drag) = combined_state.tree_state.drag_active {
                if drag.dragged_nodes.contains(&branch.id) {
                    continue;
                }
            }

            // Check if we've exited any active animation subtrees
            let exited: Vec<usize> = active_anim_subtrees
                .keys()
                .filter(|&&parent_id| {
                    !self.is_descendant_of_id(i, parent_id, &combined_state.tree_state)
                })
                .copied()
                .collect();
            for parent_id in exited {
                if let Some(reduction) = active_anim_subtrees.remove(&parent_id) {
                    y -= reduction;
                }
            }

            if let Some(ref drag) = combined_state.tree_state.drag_active {
                if drag.drop_target == Some(branch.id) && drag.drop_position == DropPosition::Before
                {
                    y += drop_indicator_space;
                }
            }

            let (_, _, effective_depth) = self.get_branch_info(i, &combined_state.tree_state);

            let indent_x = self.padding_x + (effective_depth as f32 * self.indent);
            let content_x = indent_x + ARROW_W + CONTENT_GAP;

            cells[i].x = content_x;
            cells[i].y = y;

            let Branch_ {
                align_x, align_y, ..
            } = branch;
            align(
                &mut cells[i],
                *align_x,
                *align_y,
                Size::new(
                    combined_state.tree_state.branch_widths[i],
                    combined_state.tree_state.branch_heights[i],
                ),
            );

            y += combined_state.tree_state.branch_heights[i] + self.spacing;

            if let Some(ref drag) = combined_state.tree_state.drag_active {
                if drag.drop_target == Some(branch.id)
                    && drag.drop_position == DropPosition::Into
                    && combined_state.tree_state.expanded.contains(&branch.id)
                {
                    y += drop_indicator_space;
                }

                if drag.drop_target == Some(branch.id) && drag.drop_position == DropPosition::After
                {
                    y += drop_indicator_space;
                }
            }

            // If this branch is an animating parent, register its subtree for deferred reduction.
            // Children will be positioned at full y positions; reduction applied when we exit subtree.
            if let Some(&reduction) = animation_reductions.get(&branch.id) {
                active_anim_subtrees.insert(branch.id, reduction);
            }
        }

        // Apply any remaining reductions (subtrees that extend to end of tree)
        for (_, reduction) in &active_anim_subtrees {
            y -= reduction;
        }

        let intrinsic = limits.resolve(
            self.width,
            self.height,
            Size::new(
                max_content_width + self.padding_x,
                (y - self.spacing + self.padding_y).max(0.0),
            ),
        );

        // Lay out icon elements so their internal state (e.g. text paragraphs) gets populated
        let icon_limits = layout::Limits::new(Size::ZERO, Size::new(ARROW_W, self.line_height));
        if let Some(ref mut expand_icon) = self.expand_icon {
            expand_icon.layout(&mut tree.children[0], renderer, &icon_limits);
            combined_state.tree_state.icon_layout_height = Some(tree.children[0].size.height);
        }
        if let Some(ref mut collapse_icon) = self.collapse_icon {
            let idx = if self.expand_icon.is_some() { 1 } else { 0 };
            collapse_icon.layout(&mut tree.children[idx], renderer, &icon_limits);
            let icon_height = tree.children[idx].size.height;
            // Use the larger of the two icon heights
            if let Some(existing) = combined_state.tree_state.icon_layout_height {
                combined_state.tree_state.icon_layout_height = Some(existing.max(icon_height));
            } else {
                combined_state.tree_state.icon_layout_height = Some(icon_height);
            }
        }

        for (cell, child) in cells.iter().zip(&mut tree.children[content_offset..]) {
            child.size = cell.size();
            child.translation = Vector::new(cell.x, cell.y);
        }

        tree.size = intrinsic;
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let combined_state = tree
            .state
            .downcast_mut::<CombinedState<Renderer::Paragraph>>();
        let ordered_indices = self.get_ordered_indices(&combined_state.tree_state);
        let child_layout_index = self.get_child_content_index();

        // Update all visible children
        for &i in &ordered_indices {
            if i >= self.branches.len()
                || i >= combined_state.tree_state.visible_branches.len()
                || !combined_state.tree_state.visible_branches[i]
            {
                continue;
            }

            if let Some(ref drag) = combined_state.tree_state.drag_active
                && drag.dragged_nodes.contains(&self.branches[i].id)
            {
                continue;
            }

            let child_layout = nth_layout(layout, &tree.children, i + child_layout_index);
            let branch = &mut self.branch_content[i];
            let child_state = &mut tree.children[i + child_layout_index];

            branch.update(
                child_state,
                event,
                child_layout,
                cursor,
                renderer,
                shell,
                viewport,
            );
        }

        // Handle tree-specific events
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                combined_state.tree_state.current_modifiers = *modifiers;
            }

            Event::Mouse(mouse::Event::CursorLeft) => {
                if combined_state.tree_state.hovered.is_some() {
                    set_hovered(&mut combined_state.tree_state, None);
                    combined_state.tree_state.hovered_handle = None;
                    shell.request_redraw();
                }
            }

            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(position) = cursor.position() {
                    let bounds = layout.bounds();

                    if cursor.is_over(bounds) {
                        combined_state.tree_state.focus_visible = false;
                    }

                    // Check if Ctrl is held for selection rectangle
                    if combined_state.tree_state.current_modifiers.control()
                        || combined_state.tree_state.current_modifiers.command()
                    {
                        combined_state.tree_state.selection_rect = Some(SelectionRect {
                            start_position: position,
                            current_position: position,
                            initial_selection: combined_state.tree_state.selected.clone(),
                        });
                        shell.request_redraw();
                    }

                    let mut y = bounds.y + self.padding_y;

                    for &i in &ordered_indices {
                        if i >= self.branches.len()
                            || i >= combined_state.tree_state.visible_branches.len()
                            || !combined_state.tree_state.visible_branches[i]
                        {
                            continue;
                        }

                        let branch = &self.branches[i];
                        let (_, _, effective_depth) =
                            self.get_branch_info(i, &combined_state.tree_state);

                        if let Some(ref drag) = combined_state.tree_state.drag_active
                            && drag.dragged_nodes.contains(&branch.id)
                        {
                            continue;
                        }

                        let indent_x =
                            bounds.x + self.padding_x + (effective_depth as f32 * self.indent);
                        let branch_height = combined_state.tree_state.branch_heights[i];
                        let branch_bounds = Rectangle {
                            x: bounds.x,
                            y,
                            width: bounds.width,
                            height: branch_height,
                        };

                        // Check if clicking on arrow
                        if branch.has_children {
                            let arrow_bounds = Rectangle {
                                x: indent_x,
                                y,
                                width: ARROW_W,
                                height: branch_height,
                            };

                            if arrow_bounds.contains(position) {
                                let ext_id = self
                                    .int_to_ext
                                    .get(branch.id)
                                    .copied()
                                    .unwrap_or(NO_EXTERNAL_ID);
                                let is_expanded =
                                    combined_state.tree_state.expanded.contains(&branch.id);

                                if let Some(duration) = self.animation_duration {
                                    if ext_id != NO_EXTERNAL_ID {
                                        Self::start_branch_animation(
                                            &mut combined_state.tree_state,
                                            ext_id,
                                            !is_expanded,
                                            self.easing,
                                            duration,
                                        );
                                    }
                                } else {
                                    if is_expanded {
                                        combined_state.tree_state.expanded.remove(&branch.id);
                                        if ext_id != NO_EXTERNAL_ID {
                                            combined_state
                                                .tree_state
                                                .expanded_ext_ids
                                                .remove(&ext_id);
                                        }
                                    } else {
                                        combined_state.tree_state.expanded.insert(branch.id);
                                        if ext_id != NO_EXTERNAL_ID {
                                            combined_state
                                                .tree_state
                                                .expanded_ext_ids
                                                .insert(ext_id);
                                        }
                                    }
                                }
                                if ext_id != NO_EXTERNAL_ID {
                                    if let Some(on_toggle) = &self.on_toggle {
                                        shell.publish(on_toggle(ext_id, !is_expanded));
                                    }
                                }
                                shell.invalidate_layout();
                                shell.request_redraw();
                                return;
                            }
                        }

                        if branch_bounds.contains(position) {
                            if !branch.draggable {
                                // Branch is not draggable - only allow selection
                                if combined_state.tree_state.current_modifiers.control()
                                    || combined_state.tree_state.current_modifiers.command()
                                {
                                    if combined_state.tree_state.selected.contains(&branch.id) {
                                        combined_state.tree_state.selected.remove(&branch.id);
                                    } else {
                                        combined_state.tree_state.selected.insert(branch.id);
                                    }
                                } else {
                                    combined_state.tree_state.selected.clear();
                                    combined_state.tree_state.selected.insert(branch.id);
                                }
                                combined_state.tree_state.focused = Some(branch.id);

                                if let Some(ref on_select) = self.on_select {
                                    let external_ids: HashSet<usize> = combined_state
                                        .tree_state
                                        .selected
                                        .iter()
                                        .map(|&internal| self.preferred_id(internal))
                                        .collect();
                                    shell.publish(on_select(external_ids));
                                }

                                shell.invalidate_widgets();
                                shell.request_redraw();
                                return;
                            }

                            // Set up pending drag
                            let mut filtered_ids: Vec<usize> =
                                if combined_state.tree_state.selected.contains(&branch.id) {
                                    combined_state.tree_state.selected.iter().copied().collect()
                                } else {
                                    vec![branch.id]
                                };
                            filtered_ids = filter_redundant_selections(
                                &filtered_ids,
                                &self.branches,
                                &combined_state.tree_state.branch_order,
                            );

                            let click_offset = Vector::new(
                                position.x - branch_bounds.x,
                                position.y - branch_bounds.y,
                            );

                            combined_state.tree_state.drag_pending = Some(DragPending {
                                start_position: position,
                                branch_ids: filtered_ids,
                                primary_branch_id: branch.id,
                                branch_bounds,
                                click_offset,
                            });

                            if combined_state.tree_state.current_modifiers.control()
                                || combined_state.tree_state.current_modifiers.command()
                            {
                                if combined_state.tree_state.selected.contains(&branch.id) {
                                    combined_state.tree_state.selected.remove(&branch.id);
                                } else {
                                    combined_state.tree_state.selected.insert(branch.id);
                                }
                            } else {
                                combined_state.tree_state.selected.clear();
                                combined_state.tree_state.selected.insert(branch.id);
                            }
                            combined_state.tree_state.focused = Some(branch.id);

                            if let Some(ref on_select) = self.on_select {
                                let external_ids: HashSet<usize> = combined_state
                                    .tree_state
                                    .selected
                                    .iter()
                                    .map(|&internal| self.preferred_id(internal))
                                    .collect();
                                shell.publish(on_select(external_ids));
                            }
                        }

                        y += branch_height + self.spacing;
                    }
                }
            }

            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                // End selection rectangle if active
                if combined_state.tree_state.selection_rect.is_some() {
                    combined_state.tree_state.selection_rect = None;

                    // Trigger selection callback if present
                    if let Some(ref on_select) = self.on_select {
                        let external_ids: HashSet<usize> = combined_state
                            .tree_state
                            .selected
                            .iter()
                            .map(|&internal| self.preferred_id(internal))
                            .collect();
                        shell.publish(on_select(external_ids));
                    }

                    shell.request_redraw();
                }

                combined_state.tree_state.drag_pending = None;
            }

            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(position) = cursor.position() {
                    // Handle selection rectangle
                    if let Some(ref mut selection_rect) = combined_state.tree_state.selection_rect {
                        selection_rect.current_position = position;

                        // Calculate which branches are within the selection rectangle
                        let bounds = layout.bounds();
                        let rect_bounds = Rectangle {
                            x: selection_rect
                                .start_position
                                .x
                                .min(selection_rect.current_position.x),
                            y: selection_rect
                                .start_position
                                .y
                                .min(selection_rect.current_position.y),
                            width: (selection_rect.current_position.x
                                - selection_rect.start_position.x)
                                .abs(),
                            height: (selection_rect.current_position.y
                                - selection_rect.start_position.y)
                                .abs(),
                        };

                        // Start with initial selection
                        combined_state.tree_state.selected =
                            selection_rect.initial_selection.clone();

                        // Add branches that intersect with selection rectangle
                        let mut y = bounds.y + self.padding_y;
                        for &i in &ordered_indices {
                            if i >= self.branches.len()
                                || i >= combined_state.tree_state.visible_branches.len()
                                || !combined_state.tree_state.visible_branches[i]
                            {
                                continue;
                            }

                            let branch = &self.branches[i];
                            let branch_height = combined_state.tree_state.branch_heights[i];
                            let branch_bounds = Rectangle {
                                x: bounds.x,
                                y,
                                width: bounds.width,
                                height: branch_height,
                            };

                            // Check if branch intersects with selection rectangle
                            if rectangles_intersect(&branch_bounds, &rect_bounds) {
                                if combined_state.tree_state.current_modifiers.shift() {
                                    // Shift+Ctrl removes from selection
                                    combined_state.tree_state.selected.remove(&branch.id);
                                } else {
                                    combined_state.tree_state.selected.insert(branch.id);
                                }
                            }

                            y += branch_height + self.spacing;
                        }

                        shell.request_redraw();
                        return;
                    }

                    // Check if we should start dragging
                    if let Some(ref pending) = combined_state.tree_state.drag_pending {
                        let distance = ((position.x - pending.start_position.x).powi(2)
                            + (position.y - pending.start_position.y).powi(2))
                        .sqrt();

                        if distance >= DRAG_THRESHOLD {
                            // Start actual drag
                            combined_state.tree_state.drag_active = Some(DragActive {
                                dragged_nodes: pending.branch_ids.clone(),
                                primary_node: pending.primary_branch_id,
                                drag_start_bounds: pending.branch_bounds,
                                click_offset: pending.click_offset,
                                current_position: position,
                                drop_target: None,
                                drop_position: DropPosition::Before,
                            });
                            combined_state.tree_state.drag_pending = None;
                            shell.invalidate_layout();
                            shell.request_redraw();
                        }
                    } else if combined_state.tree_state.drag_active.is_none() {
                        // Handle hover states
                        let bounds = layout.bounds();
                        let mut y = bounds.y + self.padding_y;
                        let mut new_hovered = None;
                        let mut new_hovered_handle = None;

                        for &i in &ordered_indices {
                            if i >= self.branches.len()
                                || i >= combined_state.tree_state.visible_branches.len()
                                || !combined_state.tree_state.visible_branches[i]
                            {
                                continue;
                            }

                            let branch = &self.branches[i];
                            let branch_height = combined_state.tree_state.branch_heights[i];
                            let branch_bounds = Rectangle {
                                x: bounds.x,
                                y,
                                width: bounds.width,
                                height: branch_height,
                            };

                            if branch_bounds.contains(position) {
                                new_hovered = Some(branch.id);

                                let (_, _, effective_depth) =
                                    self.get_branch_info(i, &combined_state.tree_state);
                                let indent_x = bounds.x
                                    + self.padding_x
                                    + (effective_depth as f32 * self.indent);
                                let handle_x = indent_x + ARROW_W;
                                let handle_bounds = Rectangle {
                                    x: handle_x,
                                    y: branch_bounds.y,
                                    width: HANDLE_HOVER_W,
                                    height: branch_bounds.height,
                                };

                                if handle_bounds.contains(position) {
                                    new_hovered_handle = Some(branch.id);
                                }
                                break;
                            }

                            y += branch_height + self.spacing;
                        }

                        if new_hovered != combined_state.tree_state.hovered
                            || new_hovered_handle != combined_state.tree_state.hovered_handle
                        {
                            set_hovered(&mut combined_state.tree_state, new_hovered);
                            combined_state.tree_state.hovered_handle = new_hovered_handle;
                            shell.request_redraw();
                        }
                    }
                }
            }

            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                if let Some(focused) = combined_state.tree_state.focused {
                    if matches!(
                        key,
                        keyboard::Key::Named(
                            keyboard::key::Named::ArrowUp
                                | keyboard::key::Named::ArrowDown
                                | keyboard::key::Named::ArrowLeft
                                | keyboard::key::Named::ArrowRight
                        )
                    ) && !combined_state.tree_state.focus_visible
                    {
                        combined_state.tree_state.focus_visible = true;
                        shell.request_redraw();
                    }
                    let visible_ordered: Vec<usize> = ordered_indices
                        .iter()
                        .filter(|&&i| {
                            i < combined_state.tree_state.visible_branches.len()
                                && combined_state.tree_state.visible_branches[i]
                        })
                        .map(|&i| self.branches[i].id)
                        .collect();

                    match key {
                        keyboard::Key::Named(keyboard::key::Named::ArrowUp) => {
                            if let Some(current_pos) =
                                visible_ordered.iter().position(|&id| id == focused)
                                && current_pos > 0
                            {
                                combined_state.tree_state.focused =
                                    Some(visible_ordered[current_pos - 1]);
                                shell.invalidate_widgets();
                                shell.request_redraw();
                            }
                        }
                        keyboard::Key::Named(keyboard::key::Named::ArrowDown) => {
                            if let Some(current_pos) =
                                visible_ordered.iter().position(|&id| id == focused)
                                && current_pos < visible_ordered.len() - 1
                            {
                                combined_state.tree_state.focused =
                                    Some(visible_ordered[current_pos + 1]);
                                shell.invalidate_widgets();
                                shell.request_redraw();
                            }
                        }
                        keyboard::Key::Named(keyboard::key::Named::ArrowLeft) => {
                            if let Some(branch) = self.branches.iter().find(|b| b.id == focused)
                                && branch.has_children
                                && combined_state.tree_state.expanded.contains(&focused)
                            {
                                let ext_id = self
                                    .int_to_ext
                                    .get(focused)
                                    .copied()
                                    .unwrap_or(NO_EXTERNAL_ID);
                                if let Some(duration) = self.animation_duration {
                                    if ext_id != NO_EXTERNAL_ID {
                                        Self::start_branch_animation(
                                            &mut combined_state.tree_state,
                                            ext_id,
                                            false,
                                            self.easing,
                                            duration,
                                        );
                                    }
                                } else {
                                    combined_state.tree_state.expanded.remove(&focused);
                                    if ext_id != NO_EXTERNAL_ID {
                                        combined_state.tree_state.expanded_ext_ids.remove(&ext_id);
                                    }
                                }
                                if ext_id != NO_EXTERNAL_ID {
                                    if let Some(on_toggle) = &self.on_toggle {
                                        shell.publish(on_toggle(ext_id, false));
                                    }
                                }
                                shell.invalidate_layout();
                                shell.request_redraw();
                            }
                        }
                        keyboard::Key::Named(keyboard::key::Named::ArrowRight) => {
                            if let Some(branch) = self.branches.iter().find(|b| b.id == focused)
                                && branch.has_children
                                && !combined_state.tree_state.expanded.contains(&focused)
                            {
                                let ext_id = self
                                    .int_to_ext
                                    .get(focused)
                                    .copied()
                                    .unwrap_or(NO_EXTERNAL_ID);
                                if let Some(duration) = self.animation_duration {
                                    if ext_id != NO_EXTERNAL_ID {
                                        Self::start_branch_animation(
                                            &mut combined_state.tree_state,
                                            ext_id,
                                            true,
                                            self.easing,
                                            duration,
                                        );
                                    }
                                } else {
                                    combined_state.tree_state.expanded.insert(focused);
                                    if ext_id != NO_EXTERNAL_ID {
                                        combined_state.tree_state.expanded_ext_ids.insert(ext_id);
                                    }
                                }
                                if ext_id != NO_EXTERNAL_ID {
                                    if let Some(on_toggle) = &self.on_toggle {
                                        shell.publish(on_toggle(ext_id, true));
                                    }
                                }
                                shell.invalidate_layout();
                                shell.request_redraw();
                            }
                        }
                        keyboard::Key::Named(
                            keyboard::key::Named::Space | keyboard::key::Named::Enter,
                        ) => {
                            if modifiers.shift() {
                                // Extend from the anchor to the focused row,
                                // over the rows actually on screen — a range
                                // that swept through a collapsed subtree would
                                // select widgets the user cannot see.
                                let anchor = combined_state
                                    .tree_state
                                    .selection_anchor
                                    .unwrap_or(focused);

                                let from = visible_ordered.iter().position(|&id| id == anchor);
                                let to = visible_ordered.iter().position(|&id| id == focused);

                                if let (Some(from), Some(to)) = (from, to) {
                                    let (lo, hi) = if from <= to { (from, to) } else { (to, from) };

                                    combined_state.tree_state.selected.clear();
                                    combined_state
                                        .tree_state
                                        .selected
                                        .extend(visible_ordered[lo..=hi].iter().copied());
                                }
                            } else if modifiers.control() || modifiers.command() {
                                if combined_state.tree_state.selected.contains(&focused) {
                                    combined_state.tree_state.selected.remove(&focused);
                                } else {
                                    combined_state.tree_state.selected.insert(focused);
                                }

                                // Toggling still moves the anchor: the row you
                                // just added is where a following shift-range
                                // should count from.
                                combined_state.tree_state.selection_anchor = Some(focused);
                            } else {
                                combined_state.tree_state.selected.clear();
                                combined_state.tree_state.selected.insert(focused);
                                combined_state.tree_state.selection_anchor = Some(focused);
                            }

                            if let Some(ref on_select) = self.on_select {
                                let external_ids: HashSet<usize> = combined_state
                                    .tree_state
                                    .selected
                                    .iter()
                                    .map(|&internal| self.preferred_id(internal))
                                    .collect();
                                shell.publish(on_select(external_ids));
                            }

                            shell.invalidate_widgets();
                            shell.request_redraw();
                        }
                        _ => {}
                    }
                }
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                let now = *now;
                let mut any_animating = false;
                let mut finished_collapse = Vec::new();
                let mut finished_expand = Vec::new();

                for (&ext_id, anim) in combined_state.tree_state.branch_animations.iter_mut() {
                    anim.progress = anim.animation.interpolate(0.0, 1.0, now);
                    if anim.animation.is_animating(now) {
                        anim.was_animating = true;
                        any_animating = true;
                    } else if anim.was_animating {
                        anim.was_animating = false;
                        // Animation just finished
                        if !anim.animation.value() {
                            // Collapse finished
                            finished_collapse.push(ext_id);
                        } else {
                            // Expand finished
                            finished_expand.push(ext_id);
                        }
                    }
                }

                // Process finished collapse animations: actually remove from expanded
                for ext_id in &finished_collapse {
                    combined_state.tree_state.expanded_ext_ids.remove(ext_id);
                    combined_state.tree_state.pending_collapse.remove(ext_id);
                    combined_state.tree_state.branch_animations.remove(ext_id);
                }

                // Cleanup completed expand animations
                for ext_id in &finished_expand {
                    combined_state.tree_state.branch_animations.remove(ext_id);
                }

                if any_animating || !finished_collapse.is_empty() || !finished_expand.is_empty() {
                    shell.invalidate_layout();
                    shell.request_redraw();
                }

                // Hover fades only repaint; they never move anything.
                let fades = &mut combined_state.tree_state.hover_fades;
                fades.retain(|_, fade| fade.is_animating(now) || fade.value());
                if fades.values().any(|fade| fade.is_animating(now)) {
                    shell.request_redraw();
                }
            }
            _ => {}
        }

        // Focus moves on arrows, on a click and at the end of a drag. Reporting
        // it here rather than at each of those keeps the three in step and
        // reports each move exactly once.
        if let Some(ref on_focus) = self.on_focus
            && combined_state.tree_state.focused != combined_state.tree_state.reported_focus
        {
            combined_state.tree_state.reported_focus = combined_state.tree_state.focused;

            shell.publish(on_focus(
                combined_state
                    .tree_state
                    .focused
                    .map(|internal| self.preferred_id(internal)),
            ));
        }
    }

    fn draw(
        &self,
        tree: &widget::Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let combined_state = tree
            .state
            .downcast_ref::<CombinedState<Renderer::Paragraph>>();

        let state = &combined_state.tree_state;
        let child_layout_index = self.get_child_content_index();
        let ordered_indices = self.get_ordered_indices(state);
        let tree_style = theme.style(&self.class);

        // Pre-compute animation info for draw: map parent_int_id -> (subtree_y_start, clip_height, subtree_full_height)
        // We'll populate subtree_y_start during the draw loop.
        let anim_parents: HashMap<usize, f32> = state
            .branch_animations
            .iter()
            .filter_map(|(&ext_id, anim)| {
                self.ext_to_int
                    .get(&ext_id)
                    .map(|&int_id| (int_id, anim.progress))
            })
            .collect();

        let anim_subtree_heights: HashMap<usize, f32> = state
            .branch_animations
            .iter()
            .filter_map(|(&ext_id, anim)| {
                self.ext_to_int
                    .get(&ext_id)
                    .map(|&int_id| (int_id, anim.subtree_full_height))
            })
            .collect();

        let now = Instant::now();

        // Rows are drawn as rounded surfaces inset from the tree's edges, the
        // way menu rows are, rather than as full-bleed stripes.
        let row = |y: f32, height: f32| Rectangle {
            x: bounds.x + tree_style.row_inset,
            y,
            width: (bounds.width - tree_style.row_inset * 2.0).max(0.0),
            height,
        };
        let row_radius = Radius::from(tree_style.row_radius);

        renderer.with_layer(*viewport, |renderer| {
            let mut y = bounds.y + self.padding_y;

            // Simulation pass: mirror the main draw loop's y-advancement exactly so that
            // connecting lines stay in sync with rows even while drop-preview ghost rows
            // are being inserted (Before / After / Into).
            {
                let mut sim_y = bounds.y + self.padding_y;
                let mut sim_pending_into = false;
                let mut sim_clip_subtrees: HashMap<usize, (f32, f32)> = HashMap::new();
                // Maps animating parent id -> the y at which its clip region ends
                let mut anim_clip_bottom: HashMap<usize, f32> = HashMap::new();
                // Maps any branch id that sits inside an active clip -> that clip's bottom y
                let mut branch_clip_bottom: HashMap<usize, f32> = HashMap::new();
                // (id, parent_id, y, height, depth)
                let mut branch_layout: Vec<(usize, Option<usize>, f32, f32, u16)> = Vec::new();

                for &i in &ordered_indices {
                    if i >= self.branches.len()
                        || i >= state.visible_branches.len()
                        || !state.visible_branches[i]
                        || i >= state.branch_heights.len()
                    {
                        continue;
                    }
                    let (id, parent_id, depth) = self.get_branch_info(i, state);
                    if let Some(ref drag) = state.drag_active {
                        if drag.dragged_nodes.contains(&id) {
                            continue;
                        }
                    }

                    // Mirror: exit animation subtrees
                    let exited: Vec<usize> = sim_clip_subtrees
                        .keys()
                        .filter(|&&pid| !self.is_descendant_of_id(i, pid, state))
                        .copied()
                        .collect();
                    for pid in exited {
                        if let Some((_, reduction)) = sim_clip_subtrees.remove(&pid) {
                            sim_y -= reduction;
                        }
                    }

                    // Mirror: Before ghost row
                    if let Some(ref drag) = state.drag_active {
                        if drag.drop_target == Some(id)
                            && drag.drop_position == DropPosition::Before
                        {
                            sim_y += self.drop_indicator_space();
                        }
                    }

                    // Mirror: pending Into (expanded) adjustment for first child
                    if sim_pending_into {
                        sim_y += self.drop_indicator_space();
                        sim_pending_into = false;
                    }

                    // If this branch is inside any active animation clip, record the tightest
                    // clip bottom so spine lines that use it as a parent can be capped too.
                    if !sim_clip_subtrees.is_empty() {
                        let min_clip = sim_clip_subtrees
                            .keys()
                            .filter_map(|pid| anim_clip_bottom.get(pid))
                            .cloned()
                            .fold(f32::INFINITY, f32::min);
                        if min_clip.is_finite() {
                            branch_clip_bottom.insert(id, min_clip);
                        }
                    }

                    let height = state.branch_heights[i];
                    branch_layout.push((id, parent_id, sim_y, height, depth));

                    // Mirror: set pending_into if this is an Into+expanded target
                    let drop_is_valid = if let Some(ref drag) = state.drag_active {
                        if drag.drop_target == Some(id) {
                            if let Some(ref can_drop_fn) = self.on_can_drop {
                                let dragged_ext: Vec<usize> = drag
                                    .dragged_nodes
                                    .iter()
                                    .map(|&iid| self.preferred_id(iid))
                                    .collect();
                                let target_ext = drag.drop_target.map(|iid| self.preferred_id(iid));
                                can_drop_fn(&dragged_ext, target_ext, &drag.drop_position)
                            } else {
                                true
                            }
                        } else {
                            true
                        }
                    } else {
                        true
                    };
                    if let Some(ref drag) = state.drag_active {
                        if drag.drop_target == Some(id)
                            && drag.drop_position == DropPosition::Into
                            && state.expanded.contains(&id)
                            && drop_is_valid
                        {
                            sim_pending_into = true;
                        }
                    }

                    sim_y += height + self.spacing;

                    // Mirror: After ghost row
                    if let Some(ref drag) = state.drag_active {
                        if drag.drop_target == Some(id) && drag.drop_position == DropPosition::After
                        {
                            sim_y += self.drop_indicator_space();
                        }
                    }

                    // Mirror: register animation subtree clip
                    if anim_parents.contains_key(&id) {
                        let full_h = anim_subtree_heights.get(&id).copied().unwrap_or(0.0);
                        let progress = anim_parents.get(&id).copied().unwrap_or(1.0);
                        let reduction = full_h * (1.0 - progress);
                        sim_clip_subtrees.insert(id, (sim_y, reduction));
                        // The visible clip region ends here; spine must not extend past it
                        anim_clip_bottom.insert(id, sim_y + full_h * progress);
                    }
                }

                // Build lookup: id -> (y, height, depth)
                let id_to_pos: HashMap<usize, (f32, f32, u16)> = branch_layout
                    .iter()
                    .map(|&(id, _, y, h, d)| (id, (y, h, d)))
                    .collect();

                // Build parent -> ordered children list
                let mut children_map: HashMap<usize, Vec<usize>> = HashMap::new();
                for &(id, parent_id, _, _, _) in &branch_layout {
                    if let Some(pid) = parent_id {
                        children_map.entry(pid).or_default().push(id);
                    }
                }

                // Draw a vertical spine from each parent's bottom to its last visible child's near-bottom
                for (parent_id, child_ids) in &children_map {
                    let Some(last_child_id) = child_ids.last() else {
                        continue;
                    };
                    let Some(&(parent_y, parent_h, parent_depth)) = id_to_pos.get(parent_id) else {
                        continue;
                    };
                    let Some(&(last_child_y, last_child_h, _)) = id_to_pos.get(last_child_id)
                    else {
                        continue;
                    };

                    let line_x = bounds.x
                        + self.padding_x
                        + (parent_depth as f32 * self.indent)
                        + ARROW_W * 0.5
                        + self.line_x_offset;
                    let line_y_start = parent_y + parent_h;
                    // Cap line to animation clip boundary. Check branch_clip_bottom first
                    // (covers nested parents inside a collapsing subtree), then fall back to
                    // anim_clip_bottom (covers the direct animating parent itself).
                    let effective_clip = branch_clip_bottom
                        .get(parent_id)
                        .or_else(|| anim_clip_bottom.get(parent_id))
                        .copied();
                    let line_y_end = {
                        let raw = last_child_y + last_child_h - 4.0;
                        effective_clip.map_or(raw, |clip| raw.min(clip))
                    };
                    // Skip the line entirely if it starts at or past the clip boundary
                    if effective_clip.is_some_and(|clip| line_y_start >= clip) {
                        continue;
                    }

                    if line_y_end > line_y_start {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: Rectangle {
                                    x: line_x - 0.5,
                                    y: line_y_start,
                                    width: 1.0,
                                    height: line_y_end - line_y_start,
                                },
                                border: Border::default(),
                                ..Default::default()
                            },
                            tree_style.line_color,
                        );
                    }
                }
            }

            // Helper to draw drop preview.
            //
            // Two shapes, chosen by `reflow_on_drop`. The ghost row is the
            // original: a full-height outline in the gap the layout opened for
            // it. The line is the default: two pixels drawn *between* two rows,
            // in space the layout never opened, so nothing below the cursor
            // moves while the target changes.
            //
            // The line's terminal dot sits at the indent the item would land
            // at, which is what lets one flat line say "sibling of this" rather
            // than "child of this" without a second kind of indicator.
            let draw_drop_preview =
                |renderer: &mut Renderer, y: f32, depth: u16, width: f32, deny: bool| {
                    let preview_indent = bounds.x + self.padding_x + (depth as f32 * self.indent);
                    let indicator_color = if deny {
                        tree_style.deny_drop_indicator_color
                    } else {
                        tree_style.accept_drop_indicator_color
                    };

                    if self.reflow_on_drop {
                        let preview_height = self.line_height;

                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: Rectangle {
                                    x: preview_indent,
                                    y,
                                    width: width - preview_indent + bounds.x,
                                    height: preview_height,
                                },
                                border: Border {
                                    color: indicator_color,
                                    width: 2.0,
                                    radius: Radius::from(4.0),
                                },
                                ..Default::default()
                            },
                            indicator_color.scale_alpha(0.1),
                        );

                        // Vertical marker aligned with the parent's connecting line.
                        // The parent line runs at (depth-1)*indent + ARROW_W*0.5; for depth 0
                        // (root-level previews) there is no parent line so fall back to ARROW_W*0.5.
                        let marker_x = if depth > 0 {
                            preview_indent - self.indent + ARROW_W * 0.5 + self.line_x_offset
                        } else {
                            bounds.x + self.padding_x + ARROW_W * 0.5 + self.line_x_offset
                        };
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: Rectangle {
                                    x: marker_x - 0.5,
                                    y: y + 2.0,
                                    width: 2.0,
                                    height: preview_height - 4.0,
                                },
                                border: Border::default(),
                                ..Default::default()
                            },
                            indicator_color.scale_alpha(0.3),
                        );

                        return;
                    }

                    // The line is centred on the gap between the two rows, so
                    // it reads as belonging to neither.
                    let line_y = (y - self.spacing * 0.5 - DROP_LINE_THICKNESS * 0.5).max(bounds.y);
                    let dot_x = preview_indent + ARROW_W * 0.5 + self.line_x_offset;
                    let line_start = dot_x + DROP_LINE_DOT_RADIUS;

                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: Rectangle {
                                x: line_start,
                                y: line_y,
                                width: (width + bounds.x - line_start - self.padding_x).max(0.0),
                                height: DROP_LINE_THICKNESS,
                            },
                            border: Border::default(),
                            ..Default::default()
                        },
                        indicator_color,
                    );

                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: Rectangle {
                                x: dot_x - DROP_LINE_DOT_RADIUS,
                                y: line_y + DROP_LINE_THICKNESS * 0.5 - DROP_LINE_DOT_RADIUS,
                                width: DROP_LINE_DOT_RADIUS * 2.0,
                                height: DROP_LINE_DOT_RADIUS * 2.0,
                            },
                            border: Border {
                                color: indicator_color,
                                width: DROP_LINE_THICKNESS,
                                radius: Radius::from(DROP_LINE_DOT_RADIUS),
                            },
                            ..Default::default()
                        },
                        iced::Color::TRANSPARENT,
                    );
                };

            let mut pending_into_adjustment = false;

            // Track active animation clip regions: parent_int_id -> (subtree_y_start, reduction)
            let mut active_clip_subtrees: HashMap<usize, (f32, f32)> = HashMap::new();

            for &i in &ordered_indices {
                if i >= self.branches.len()
                    || i >= state.visible_branches.len()
                    || !state.visible_branches[i]
                    || i >= state.branch_heights.len()
                {
                    continue;
                }

                let branch = &self.branches[i];
                let (id, parent_id, effective_depth) = self.get_branch_info(i, state);

                if let Some(ref drag) = state.drag_active {
                    if drag.dragged_nodes.contains(&id) {
                        continue;
                    }
                }

                // Check if we've exited any animation subtrees
                let exited: Vec<usize> = active_clip_subtrees
                    .keys()
                    .filter(|&&parent_id| !self.is_descendant_of_id(i, parent_id, state))
                    .copied()
                    .collect();
                for parent_id in exited {
                    if let Some((_, reduction)) = active_clip_subtrees.remove(&parent_id) {
                        y -= reduction;
                    }
                }

                // Compute whether the drop at this branch is allowed via on_can_drop callback.
                let drop_is_valid = if let Some(ref drag) = state.drag_active {
                    if drag.drop_target == Some(id) {
                        if let Some(ref can_drop_fn) = self.on_can_drop {
                            let dragged_ext: Vec<usize> = drag
                                .dragged_nodes
                                .iter()
                                .map(|&iid| self.preferred_id(iid))
                                .collect();
                            let target_ext = drag.drop_target.map(|iid| self.preferred_id(iid));
                            can_drop_fn(&dragged_ext, target_ext, &drag.drop_position)
                        } else {
                            true
                        }
                    } else {
                        true
                    }
                } else {
                    true
                };

                if let Some(ref drag) = state.drag_active {
                    if drag.drop_target == Some(id) && drag.drop_position == DropPosition::Before {
                        let preview_depth = effective_depth;
                        draw_drop_preview(renderer, y, preview_depth, bounds.width, !drop_is_valid);
                        y += self.drop_indicator_space();
                    }
                }

                if pending_into_adjustment {
                    y += self.drop_indicator_space();
                    pending_into_adjustment = false;
                }

                let indent_x = bounds.x + self.padding_x + (effective_depth as f32 * self.indent);
                let branch_height = state.branch_heights[i];
                let branch_y = y;

                // Check if this branch is inside an animating subtree and should be clipped
                let clip_parent: Option<usize> = active_clip_subtrees
                    .keys()
                    .copied()
                    .find(|&parent_id| self.is_descendant_of_id(i, parent_id, state));

                // A closure-like approach: draw branch content into either a clip layer or directly
                let draw_branch = |renderer: &mut Renderer| {
                    if let Some(ref drag) = state.drag_active
                        && drag.drop_target == Some(id)
                        && drag.drop_position == DropPosition::Into
                    {
                        let indicator_color = if drop_is_valid {
                            tree_style.accept_drop_indicator_color
                        } else {
                            tree_style.deny_drop_indicator_color
                        };
                        if state.expanded.contains(&id) && drop_is_valid {
                            // pending_into_adjustment handled below
                        } else if !state.expanded.contains(&id) {
                            let indicator_width = 30.0;
                            let indicator_x = bounds.x + bounds.width - indicator_width - 10.0;

                            renderer.fill_quad(
                                renderer::Quad {
                                    bounds: Rectangle {
                                        x: indicator_x,
                                        y: branch_y + branch_height / 2.0 - 1.5,
                                        width: indicator_width,
                                        height: 3.0,
                                    },
                                    border: Border::default(),
                                    ..Default::default()
                                },
                                indicator_color,
                            );

                            renderer.fill_text(
                                iced::advanced::Text {
                                    content: "→".into(),
                                    bounds: Size::new(20.0, branch_height),
                                    size: Pixels(16.0),
                                    font: iced::Font::default(),
                                    align_x: Alignment::Center,
                                    align_y: iced::alignment::Vertical::Center,
                                    line_height: iced::advanced::text::LineHeight::default(),
                                    shaping: iced::advanced::text::Shaping::Advanced,
                                    wrapping: iced::advanced::text::Wrapping::default(),
                                    ellipsis: iced::advanced::text::Ellipsis::None,
                                    hint_factor: None,
                                },
                                Point::new(indicator_x - 20.0, branch_y + (branch_height / 2.0)),
                                indicator_color,
                                *viewport,
                            );
                        }
                    }

                    // Draw selection background
                    if state.selected.contains(&id) {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: row(branch_y, branch_height),
                                border: Border {
                                    radius: row_radius,
                                    ..Border::default()
                                },
                                ..Default::default()
                            },
                            tree_style.selection_background,
                        );
                    }

                    // Draw the hover state layer, on top of any selection so a
                    // selected row still answers the pointer.
                    let hover = state
                        .hover_fades
                        .get(&id)
                        .map_or(0.0, |fade| fade.interpolate(0.0, 1.0, now));
                    if hover > 0.0 && state.drag_active.is_none() {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: row(branch_y, branch_height),
                                border: Border {
                                    radius: row_radius,
                                    ..Border::default()
                                },
                                ..Default::default()
                            },
                            tree_style
                                .hover_background
                                .scale_alpha(hover.clamp(0.0, 1.0)),
                        );
                    }

                    // Draw drop-into indicator border
                    if let Some(ref drag) = state.drag_active
                        && drag.drop_target == Some(id)
                        && drag.drop_position == DropPosition::Into
                    {
                        let indicator_color = if drop_is_valid {
                            tree_style.accept_drop_indicator_color
                        } else {
                            tree_style.deny_drop_indicator_color
                        };
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: row(branch_y, branch_height),
                                border: Border {
                                    color: indicator_color,
                                    width: 2.0,
                                    radius: row_radius,
                                },
                                ..Default::default()
                            },
                            indicator_color.scale_alpha(0.1),
                        );
                    }

                    // Draw the keyboard focus ring. Hover has its own fill, and
                    // after a click the selection already marks the row.
                    if state.focus_visible && state.focused == Some(id) {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: row(branch_y, branch_height),
                                border: Border {
                                    color: tree_style.focus_border,
                                    width: 2.0,
                                    radius: row_radius,
                                },
                                ..Default::default()
                            },
                            iced::Background::Color(Color::TRANSPARENT),
                        );
                    }

                    // Draw expand/collapse arrow
                    if branch.has_children {
                        if self.expand_icon.is_none() && self.collapse_icon.is_none() {
                            // The same Lucide chevrons `crate::menu` and
                            // `crate::collapsible` draw. Requires the
                            // application to register `lucide::FONT_BYTES`.
                            //
                            // iced cannot rotate a glyph, so the chevron turns
                            // by crossfading right into down, in step with the
                            // animation that opens or closes the branch.
                            let open = anim_parents.get(&id).copied().unwrap_or(
                                if state.expanded.contains(&id) { 1.0 } else { 0.0 },
                            );

                            for (arrow, alpha) in [
                                (lucide::Icon::ChevronRight, 1.0 - open),
                                (lucide::Icon::ChevronDown, open),
                            ] {
                                if alpha <= 0.0 {
                                    continue;
                                }

                                renderer.fill_text(
                                    iced::advanced::Text {
                                        content: arrow.character().to_string(),
                                        bounds: Size::new(ARROW_W, branch_height),
                                        size: Pixels(ARROW_W),
                                        font: lucide::FONT,
                                        align_x: Alignment::Center,
                                        align_y: iced::alignment::Vertical::Center,
                                        line_height: iced::advanced::text::LineHeight::default(),
                                        shaping: iced::advanced::text::Shaping::Basic,
                                        wrapping: iced::advanced::text::Wrapping::default(),
                                        ellipsis: iced::advanced::text::Ellipsis::None,
                                        hint_factor: None,
                                    },
                                    Point::new(
                                        indent_x + ARROW_X_PAD,
                                        branch_y + (branch_height / 2.0),
                                    ),
                                    tree_style.arrow_color.scale_alpha(alpha.clamp(0.0, 1.0)),
                                    *viewport,
                                );
                            }
                        } else {
                            let (icon_element, icon_tree_index) = if state.expanded.contains(&id) {
                                let idx = if self.expand_icon.is_some() { 1 } else { 0 };
                                (self.collapse_icon.as_ref().unwrap(), idx)
                            } else {
                                (self.expand_icon.as_ref().unwrap(), 0)
                            };

                            let icon_h = state.icon_layout_height.unwrap_or(16.0);
                            let mut icon_bounds =
                                Rectangle::with_size(Size::new(ARROW_W, icon_h));
                            align(
                                &mut icon_bounds,
                                iced::Alignment::Center,
                                iced::Alignment::Center,
                                Size::new(ARROW_W, branch_height),
                            );

                            // `align` has already placed the icon centred
                            // within the branch, so the icon has to be *moved
                            // by* the branch's origin rather than *moved to*
                            // it: `move_to` would throw that offset away. It
                            // used to, and stood in a quarter of the icon's own
                            // height instead — which only looked centred at the
                            // one row height the widget used to assume.
                            let icon_layout = Layout::new(icon_bounds.size()).move_to(
                                icon_bounds.position() + Vector::new(indent_x, branch_y),
                            );

                            icon_element.draw(
                                &tree.children[icon_tree_index],
                                renderer,
                                theme,
                                style,
                                icon_layout,
                                cursor,
                                viewport,
                            );
                        }
                    }

                    // Draw the branch content
                    if let Some(ref drag) = state.drag_active {
                        if !drag.dragged_nodes.contains(&id) {
                            let child_state = &tree.children[i + child_layout_index];
                            let child_layout =
                                nth_layout(layout, &tree.children, i + child_layout_index);
                            self.branch_content[i].draw(
                                child_state,
                                renderer,
                                theme,
                                style,
                                child_layout,
                                cursor,
                                viewport,
                            );
                        }
                    } else {
                        let child_state = &tree.children[i + child_layout_index];
                        let child_layout =
                            nth_layout(layout, &tree.children, i + child_layout_index);
                        self.branch_content[i].draw(
                            child_state,
                            renderer,
                            theme,
                            style,
                            child_layout,
                            cursor,
                            viewport,
                        );
                    }
                };

                // If inside an animating subtree, draw within a clip layer
                if let Some(clip_parent_id) = clip_parent {
                    if let Some(&(subtree_y_start, _)) = active_clip_subtrees.get(&clip_parent_id) {
                        let full_h = anim_subtree_heights
                            .get(&clip_parent_id)
                            .copied()
                            .unwrap_or(0.0);
                        let progress = anim_parents.get(&clip_parent_id).copied().unwrap_or(1.0);
                        let clip_bounds = Rectangle {
                            x: bounds.x,
                            y: subtree_y_start,
                            width: bounds.width,
                            height: full_h * progress,
                        };
                        renderer.with_layer(clip_bounds, |renderer| {
                            draw_branch(renderer);
                        });
                    } else {
                        draw_branch(renderer);
                    }
                } else {
                    draw_branch(renderer);
                }

                // Handle pending_into_adjustment after draw
                if let Some(ref drag) = state.drag_active
                    && drag.drop_target == Some(id)
                    && drag.drop_position == DropPosition::Into
                    && state.expanded.contains(&id)
                    && drop_is_valid
                {
                    pending_into_adjustment = true;
                }

                y += branch_height + self.spacing;

                if let Some(ref drag) = state.drag_active
                    && drag.drop_target == Some(id)
                    && drag.drop_position == DropPosition::Into
                    && state.expanded.contains(&id)
                    && drop_is_valid
                {
                    let child_preview_y = branch_y + branch_height + self.spacing;
                    let child_depth = effective_depth + 1;
                    draw_drop_preview(renderer, child_preview_y, child_depth, bounds.width, false);
                }

                if let Some(ref drag) = state.drag_active
                    && drag.drop_target == Some(id)
                    && drag.drop_position == DropPosition::After
                {
                    let is_last_visible_item = !ordered_indices
                        .iter()
                        .skip_while(|&&j| j != i)
                        .skip(1)
                        .any(|&j| j < self.branches.len() && state.visible_branches[j]);

                    let preview_depth = if parent_id.is_some() && is_last_visible_item {
                        0
                    } else {
                        effective_depth
                    };

                    draw_drop_preview(renderer, y, preview_depth, bounds.width, !drop_is_valid);
                    y += self.drop_indicator_space();
                }

                // If this branch is an animating parent, register subtree clip start
                if anim_parents.contains_key(&id) {
                    let full_h = anim_subtree_heights.get(&id).copied().unwrap_or(0.0);
                    let progress = anim_parents.get(&id).copied().unwrap_or(1.0);
                    let reduction = full_h * (1.0 - progress);
                    active_clip_subtrees.insert(id, (y, reduction));
                }
            }

            // Apply remaining reductions
            for (_, (_, reduction)) in &active_clip_subtrees {
                y -= reduction;
            }

            // Draw selection rectangle if active
            if let Some(ref selection_rect) = state.selection_rect {
                let rect_bounds = Rectangle {
                    x: selection_rect
                        .start_position
                        .x
                        .min(selection_rect.current_position.x),
                    y: selection_rect
                        .start_position
                        .y
                        .min(selection_rect.current_position.y),
                    width: (selection_rect.current_position.x - selection_rect.start_position.x)
                        .abs(),
                    height: (selection_rect.current_position.y - selection_rect.start_position.y)
                        .abs(),
                };

                let tree_style = theme.style(&self.class);

                renderer.fill_quad(
                    renderer::Quad {
                        bounds: rect_bounds,
                        border: Border {
                            color: tree_style.selection_border,
                            width: 1.0,
                            radius: Radius::from(2.0),
                        },
                        ..Default::default()
                    },
                    tree_style.selection_border.scale_alpha(0.1),
                );
            }
        });
    }

    fn mouse_interaction(
        &self,
        tree: &widget::Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let combined_state = tree
            .state
            .downcast_ref::<CombinedState<Renderer::Paragraph>>();
        let state = &combined_state.tree_state;

        let child_layout_index = self.get_child_content_index();
        let child_interaction = self
            .branch_content
            .iter()
            .zip(layout.iter(&tree.children[child_layout_index..]))
            .enumerate()
            .filter(|(i, _)| state.visible_branches.get(*i).copied().unwrap_or(false))
            .map(|(_, (branch, (child_layout, child_state)))| {
                branch.mouse_interaction(child_state, child_layout, cursor, viewport, renderer)
            })
            .find(|&interaction| interaction != mouse::Interaction::None);

        // If a child has a specific interaction, use it
        if let Some(interaction) = child_interaction {
            return interaction;
        }

        // Only show grabbing cursor if actively dragging
        if state.drag_active.is_some() {
            return mouse::Interaction::Grabbing;
        }

        // Default to child interactions or None
        mouse::Interaction::None
    }

    fn operate(
        &mut self,
        tree: &mut widget::Tree,
        layout: Layout,
        viewport: &Rectangle,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        let child_layout_index = self.get_child_content_index();

        for (branch, (child_layout, child_tree)) in self
            .branch_content
            .iter_mut()
            .zip(layout.iter_mut(&mut tree.children[child_layout_index..]))
        {
            branch.operate(child_tree, child_layout, viewport, renderer, operation);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut widget::Tree,
        layout: Layout,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
        window: Size,
    ) -> Vec<iced::advanced::overlay::Element<'b, Message, Theme, Renderer>> {
        let drag_active_clone = {
            let combined_state = tree
                .state
                .downcast_mut::<CombinedState<Renderer::Paragraph>>();
            combined_state.tree_state.drag_active.clone()
        };

        if let Some(ref drag_active) = drag_active_clone {
            let dragged_indices: Vec<usize> = self
                .branches
                .iter()
                .enumerate()
                .filter(|(_, b)| drag_active.dragged_nodes.contains(&b.id))
                .map(|(i, _)| i)
                .collect();

            let child_layout_index = self.get_child_content_index();

            if let Some(i) = (0..self.branch_content.len()).find(|i| dragged_indices.contains(i)) {
                let child_layout = nth_layout(layout, &tree.children, i + child_layout_index);

                let mut overlay = DragOverlay {
                    tree_handle: self,
                    state: tree,
                    bounds: Layout::new(Size::ZERO),
                    layout: child_layout,
                    tree_layout: layout,
                    viewport: *viewport,
                    dragged_indices,
                    translation,
                };

                overlay.bounds = overlay.place();

                return vec![iced::advanced::overlay::Element::new(Box::new(overlay))];
            }
        } else {
            let child_layout_index = self.get_child_content_index();

            return self
                .branch_content
                .iter_mut()
                .zip(layout.iter_mut(&mut tree.children[child_layout_index..]))
                .flat_map(|(branch, (child_layout, child_tree))| {
                    branch.overlay(
                        child_tree,
                        child_layout,
                        renderer,
                        viewport,
                        translation,
                        window,
                    )
                })
                .collect();
        }

        Vec::new()
    }
}

/// Returns the [`Layout`] of the tree child at `index`.
/// Moves the hover to `new`, fading the old row out and the new one in.
fn set_hovered(state: &mut TreeState, new: Option<usize>) {
    if state.hovered == new {
        return;
    }

    let now = Instant::now();

    if let Some(old) = state.hovered
        && let Some(fade) = state.hover_fades.get_mut(&old)
    {
        fade.go_mut(false, now);
    }

    if let Some(new) = new {
        state
            .hover_fades
            .entry(new)
            .or_insert_with(|| {
                Animation::new(false)
                    .duration(HOVER_FADE)
                    .easing(Easing::EaseOut)
            })
            .go_mut(true, now);
    }

    state.hovered = new;
}

fn nth_layout(layout: Layout, children: &[widget::Tree], index: usize) -> Layout {
    layout
        .iter(children)
        .nth(index)
        .expect("child layout")
        .0
}

/// Aligns `bounds` within the `space` that starts at its current position.
fn align(bounds: &mut Rectangle, align_x: iced::Alignment, align_y: iced::Alignment, space: Size) {
    match align_x {
        iced::Alignment::Start => {}
        iced::Alignment::Center => bounds.x += (space.width - bounds.width) / 2.0,
        iced::Alignment::End => bounds.x += space.width - bounds.width,
    }

    match align_y {
        iced::Alignment::Start => {}
        iced::Alignment::Center => bounds.y += (space.height - bounds.height) / 2.0,
        iced::Alignment::End => bounds.y += space.height - bounds.height,
    }
}

// Custom overlay for rendering dragged items
struct DragOverlay<'a, 'b, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::text::Renderer,
{
    tree_handle: &'a mut TreeHandle<'b, Message, Theme, Renderer>,
    state: &'a mut widget::Tree,
    /// Where the dragged rows float, set by [`DragOverlay::place`].
    bounds: Layout,
    /// The layout of the first dragged branch, where it sits in the tree.
    layout: Layout,
    tree_layout: Layout,
    viewport: Rectangle,
    dragged_indices: Vec<usize>,
    translation: Vector,
}

impl<Message, Theme, Renderer> DragOverlay<'_, '_, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::Renderer + iced::advanced::text::Renderer,
{
    /// Returns where the dragged rows float: under the cursor, sized to fit.
    fn place(&mut self) -> Layout {
        let combined_state = self
            .state
            .state
            .downcast_mut::<CombinedState<Renderer::Paragraph>>();

        let position = if let Some(ref drag) = combined_state.tree_state.drag_active {
            Point::new(
                drag.current_position.x - drag.click_offset.x + self.translation.x,
                drag.current_position.y - drag.click_offset.y + self.translation.y,
            )
        } else {
            Point::ORIGIN
        };

        let (width, height) = if let Some(ref _drag) = combined_state.tree_state.drag_active {
            let mut max_width = 0.0f32;
            let mut total_height = 0.0f32;

            for &i in &self.dragged_indices {
                if i < combined_state.tree_state.branch_widths.len() {
                    let effective_depth =
                        if let Some(ref branch_order) = combined_state.tree_state.branch_order {
                            branch_order
                                .iter()
                                .find(|bs| {
                                    self.tree_handle
                                        .branches
                                        .get(i)
                                        .map(|b| b.id == bs.id)
                                        .unwrap_or(false)
                                })
                                .map(|bs| bs.depth)
                                .unwrap_or(self.tree_handle.branches[i].depth)
                        } else {
                            self.tree_handle.branches[i].depth
                        };

                    let indent_x = effective_depth as f32 * self.tree_handle.indent;
                    let content_width = indent_x
                        + ARROW_W
                        + CONTENT_GAP
                        + combined_state.tree_state.branch_widths[i]
                        + self.tree_handle.padding_x;
                    max_width = max_width.max(content_width);

                    total_height += combined_state.tree_state.branch_heights[i].max(self.tree_handle.line_height);
                    if i < self.dragged_indices.len() - 1 {
                        total_height += self.tree_handle.spacing;
                    }
                }
            }

            (max_width.max(200.0), total_height.max(self.tree_handle.line_height))
        } else {
            (310.0, self.tree_handle.line_height)
        };

        Layout::new(Size::new(width, height)).move_to(position)
    }
}

impl<'a, Message, Theme, Renderer> iced::advanced::overlay::Overlay<Message, Theme, Renderer>
    for DragOverlay<'_, '_, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::Renderer + iced::advanced::text::Renderer,
{
    fn update(
        &mut self,
        event: &Event,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
    ) {
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(position) = cursor.position() {
                    let combined_state = self
                        .state
                        .state
                        .downcast_mut::<CombinedState<Renderer::Paragraph>>();
                    let ordered_indices = self
                        .tree_handle
                        .get_ordered_indices(&combined_state.tree_state);

                    let position = Point::new(
                        position.x - self.translation.x,
                        position.y - self.translation.y,
                    );

                    let branch_infos: Vec<_> = ordered_indices
                        .iter()
                        .filter_map(|&i| {
                            if i >= self.tree_handle.branches.len()
                                || i >= combined_state.tree_state.visible_branches.len()
                                || !combined_state.tree_state.visible_branches[i]
                            {
                                return None;
                            }

                            let branch = &self.tree_handle.branches[i];
                            let (id, parent_id, depth) = self
                                .tree_handle
                                .get_branch_info(i, &combined_state.tree_state);

                            let branch_height =
                                if i < combined_state.tree_state.branch_heights.len() {
                                    combined_state.tree_state.branch_heights[i]
                                } else {
                                    self.tree_handle.line_height
                                };

                            Some((
                                id,
                                parent_id,
                                depth,
                                branch_height,
                                branch.has_children,
                                combined_state.tree_state.expanded.contains(&id),
                                branch.accepts_drops,
                            ))
                        })
                        .collect();

                    if let Some(ref mut drag) = combined_state.tree_state.drag_active {
                        drag.current_position = position;

                        let tree_bounds = self.tree_layout.bounds();
                        let mut new_drop_target = drag.drop_target;
                        let mut new_drop_position = drag.drop_position.clone();

                        let mut branch_positions = Vec::new();
                        let mut y = tree_bounds.y + self.tree_handle.padding_y;

                        for (
                            id,
                            parent_id,
                            depth,
                            branch_height,
                            has_children,
                            is_expanded,
                            accepts_drops,
                        ) in &branch_infos
                        {
                            if drag.dragged_nodes.contains(id) {
                                continue;
                            }

                            branch_positions.push((
                                *id,
                                *parent_id,
                                *depth,
                                y,
                                *branch_height,
                                *has_children,
                                *is_expanded,
                                *accepts_drops,
                            ));

                            y += branch_height + self.tree_handle.spacing;
                        }

                        let mut found_target = false;
                        for (
                            id,
                            _parent_id,
                            _depth,
                            branch_y,
                            height,
                            has_children,
                            is_expanded,
                            accepts_drops,
                        ) in &branch_positions
                        {
                            let row_bounds = Rectangle {
                                x: tree_bounds.x,
                                y: *branch_y,
                                width: tree_bounds.width,
                                height: *height,
                            };

                            let expanded_bounds = Rectangle {
                                x: row_bounds.x,
                                y: row_bounds.y - 2.0,
                                width: row_bounds.width,
                                height: row_bounds.height + 4.0,
                            };

                            if expanded_bounds.contains(position) {
                                found_target = true;
                                new_drop_target = Some(*id);

                                new_drop_position = self.tree_handle.calculate_drop_position(
                                    position.y,
                                    row_bounds,
                                    *has_children,
                                    *is_expanded,
                                    *accepts_drops, // Pass accepts_drops
                                );
                                break;
                            }
                        }

                        if !found_target
                            && position.y > tree_bounds.y
                            && !branch_positions.is_empty()
                        {
                            let (last_id, _, _, last_y, last_height, _, _, _) =
                                branch_positions.last().unwrap();

                            if position.y > last_y + last_height {
                                new_drop_target = Some(*last_id);
                                new_drop_position = DropPosition::After;
                            }
                        }

                        let changed = new_drop_target != drag.drop_target
                            || new_drop_position != drag.drop_position;

                        if changed {
                            drag.drop_target = new_drop_target;
                            drag.drop_position = new_drop_position;
                            shell.invalidate_layout();
                        }

                        shell.request_redraw();
                    }
                }
            }

            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let (drop_target, drop_position, dragged_nodes, dragged_external, target_external) = {
                    let combined_state = self
                        .state
                        .state
                        .downcast_mut::<CombinedState<Renderer::Paragraph>>();

                    if let Some(ref drag) = combined_state.tree_state.drag_active {
                        // Convert internal IDs to external IDs while we have access to everything
                        let dragged_ext: Vec<usize> = drag
                            .dragged_nodes
                            .iter()
                            .map(|&internal| self.tree_handle.preferred_id(internal))
                            .collect();

                        let target_ext = drag
                            .drop_target
                            .map(|internal| self.tree_handle.preferred_id(internal));

                        (
                            drag.drop_target,
                            drag.drop_position.clone(),
                            drag.dragged_nodes.clone(),
                            dragged_ext,
                            target_ext,
                        )
                    } else {
                        (None, DropPosition::Before, vec![], vec![], None)
                    }
                };

                if let Some(target_id) = drop_target {
                    // Check whether the drop is permitted
                    let drop_allowed = if let Some(ref can_drop_fn) = self.tree_handle.on_can_drop {
                        can_drop_fn(&dragged_external, target_external, &drop_position)
                    } else {
                        true
                    };

                    if drop_allowed {
                        // Use internal IDs for reordering
                        self.reorder_branches(&dragged_nodes, target_id, &drop_position);

                        // Use external IDs for the callback
                        if let Some(ref on_drop) = self.tree_handle.on_drop
                            && let Some(target_ext) = target_external
                        {
                            let drop_info = DropInfo {
                                dragged_ids: dragged_external,
                                target_id: Some(target_ext),
                                position: drop_position,
                            };
                            shell.publish(on_drop(drop_info));
                        }
                    }
                }

                let combined_state = self
                    .state
                    .state
                    .downcast_mut::<CombinedState<Renderer::Paragraph>>();
                combined_state.tree_state.drag_active = None;
                shell.invalidate_layout();
                shell.request_redraw();
            }

            Event::Mouse(mouse::Event::CursorLeft) => {
                let combined_state = self
                    .state
                    .state
                    .downcast_mut::<CombinedState<Renderer::Paragraph>>();
                combined_state.tree_state.drag_active = None;
                shell.invalidate_layout();
                shell.request_redraw();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        cursor: mouse::Cursor,
    ) {
        // Overlays are drawn into the base layer, and a layer renders its text
        // after its quads: without a layer of its own, this surface would sit
        // beneath every piece of text in the window.
        renderer.with_layer(iced::Rectangle::INFINITE, |renderer| {
            let layout = self.bounds;
            let combined_state = self
                .state
                .state
                .downcast_ref::<CombinedState<Renderer::Paragraph>>();
            let child_layout_index = self.tree_handle.get_child_content_index();
            let drag_bounds = layout.bounds();
            let tree_style = theme.style(&self.tree_handle.class);

            renderer.with_layer(self.viewport, |renderer| {
                let primary_index = self
                    .tree_handle
                    .branches
                    .iter()
                    .position(|b| {
                        if let Some(ref drag) = combined_state.tree_state.drag_active {
                            b.id == drag.primary_node
                        } else {
                            false
                        }
                    })
                    .unwrap_or_else(|| self.dragged_indices.first().copied().unwrap_or(0));

                if primary_index >= self.tree_handle.branch_content.len() {
                    return;
                }

                let branch_height =
                    if primary_index < combined_state.tree_state.branch_heights.len() {
                        combined_state.tree_state.branch_heights[primary_index]
                            .max(self.tree_handle.line_height)
                    } else {
                        self.tree_handle.line_height
                    };

                let effective_depth =
                    if let Some(ref branch_order) = combined_state.tree_state.branch_order {
                        branch_order
                            .iter()
                            .find(|bs| {
                                self.tree_handle
                                    .branches
                                    .get(primary_index)
                                    .map(|b| b.id == bs.id)
                                    .unwrap_or(false)
                            })
                            .map(|bs| bs.depth)
                            .unwrap_or_else(|| {
                                self.tree_handle
                                    .branches
                                    .get(primary_index)
                                    .map(|b| b.depth)
                                    .unwrap_or(0)
                            })
                    } else {
                        self.tree_handle
                            .branches
                            .get(primary_index)
                            .map(|b| b.depth)
                            .unwrap_or(0)
                    };

                let branch_bounds = Rectangle {
                    x: drag_bounds.x,
                    y: drag_bounds.y,
                    width: combined_state
                        .tree_state
                        .drag_active
                        .as_ref()
                        .unwrap()
                        .drag_start_bounds
                        .width,
                    height: branch_height,
                };

                // Draw the branch background with decorations
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: branch_bounds,
                        border: Border {
                            color: tree_style.selection_border.scale_alpha(0.9),
                            width: 2.0,
                            radius: Radius::from(2.0),
                        },
                        ..Default::default()
                    },
                    tree_style.selection_background.scale_alpha(0.9),
                );

                // Draw the content
                let indent_x =
                    self.tree_handle.padding_x + (effective_depth as f32 * self.tree_handle.indent);
                let content_x = indent_x + ARROW_W + CONTENT_GAP;
                let translation = Vector::new(
                    (drag_bounds.x + content_x) - self.layout.bounds().x,
                    drag_bounds.y - self.layout.bounds().y,
                );

                let transparent_style = renderer::Style {
                    text_color: style.text_color.scale_alpha(0.9),
                };

                renderer.with_translation(translation, |renderer| {
                    if let Some(branch_content) = self.tree_handle.branch_content.get(primary_index)
                    {
                        let content_tree_index = primary_index + child_layout_index;
                        let branch_tree = &self.state.children[content_tree_index];

                        if let Some((child_layout, _)) = self
                            .tree_layout
                            .iter(&self.state.children)
                            .nth(content_tree_index)
                        {
                            branch_content.draw(
                                branch_tree,
                                renderer,
                                theme,
                                &transparent_style,
                                child_layout,
                                cursor,
                                &self.tree_layout.bounds(),
                            );
                        }
                    }
                });
            });
        });
    }

    fn mouse_interaction(&self, _cursor: mouse::Cursor, _renderer: &Renderer) -> mouse::Interaction {

        mouse::Interaction::Grabbing
    }

    fn index(&self) -> f32 {
        f32::MAX
    }
}

impl<'a, 'b, Message, Theme, Renderer> DragOverlay<'a, 'b, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::text::Renderer,
{
    fn reorder_branches(
        &mut self,
        dragged_ids: &[usize],
        target_id: usize,
        drop_position: &DropPosition,
    ) {
        // Get the current order before we borrow state mutably
        let (current_order, branches_copy) = {
            let combined_state = self
                .state
                .state
                .downcast_mut::<CombinedState<Renderer::Paragraph>>();
            let order = if let Some(ref branch_order) = combined_state.tree_state.branch_order {
                branch_order.clone()
            } else {
                self.tree_handle
                    .branches
                    .iter()
                    .map(|b| BranchState {
                        id: b.id,
                        parent_id: b.parent_id,
                        depth: b.depth,
                    })
                    .collect()
            };
            (order, self.tree_handle.branches.clone())
        };

        let state_map: HashMap<usize, BranchState> =
            current_order.iter().map(|bs| (bs.id, bs.clone())).collect();

        // Use standalone function to avoid borrow issues
        let mut items_to_move = HashSet::new();
        for &id in dragged_ids {
            collect_branch_and_descendants(id, &mut items_to_move, &current_order);
        }

        let target_state = state_map.get(&target_id).cloned().unwrap_or(BranchState {
            id: target_id,
            parent_id: None,
            depth: 0,
        });

        let mut new_order: Vec<BranchState> = Vec::new();
        let mut removed_items: Vec<BranchState> = Vec::new();

        for bs in current_order {
            if items_to_move.contains(&bs.id) {
                removed_items.push(bs);
            } else {
                new_order.push(bs);
            }
        }

        let (new_parent_id, new_base_depth) = match drop_position {
            DropPosition::Before => (target_state.parent_id, target_state.depth),
            DropPosition::After => {
                let is_last_item = new_order
                    .iter()
                    .rposition(|bs| bs.id == target_id)
                    .map(|idx| {
                        idx == new_order.len() - 1
                            || !new_order[idx + 1..]
                                .iter()
                                .any(|bs| bs.parent_id == target_state.parent_id)
                    })
                    .unwrap_or(false);

                if is_last_item && target_state.parent_id.is_some() {
                    let has_root_siblings_after = new_order
                        .iter()
                        .skip_while(|bs| bs.id != target_id)
                        .skip(1)
                        .any(|bs| bs.parent_id.is_none());

                    if !has_root_siblings_after {
                        (None, 0)
                    } else {
                        (target_state.parent_id, target_state.depth)
                    }
                } else {
                    (target_state.parent_id, target_state.depth)
                }
            }
            DropPosition::Into => (Some(target_id), target_state.depth + 1),
        };

        let insertion_index = match drop_position {
            DropPosition::Before => new_order
                .iter()
                .position(|bs| bs.id == target_id)
                .unwrap_or(new_order.len()),
            DropPosition::Into => {
                let parent_pos = new_order
                    .iter()
                    .position(|bs| bs.id == target_id)
                    .unwrap_or(new_order.len());
                parent_pos + 1
            }
            DropPosition::After => {
                let mut idx = new_order
                    .iter()
                    .position(|bs| bs.id == target_id)
                    .map(|i| i + 1)
                    .unwrap_or(new_order.len());

                while idx < new_order.len() {
                    let current = &new_order[idx];
                    if is_descendant_of(current.id, target_id, &new_order) {
                        idx += 1;
                    } else {
                        break;
                    }
                }
                idx
            }
        };

        let old_depth = removed_items
            .iter()
            .find(|bs| dragged_ids.contains(&bs.id))
            .map(|bs| bs.depth)
            .unwrap_or(0);
        let depth_change = new_base_depth as i32 - old_depth as i32;

        let mut insert_offset = 0;
        for mut bs in removed_items {
            if dragged_ids.contains(&bs.id) {
                bs.parent_id = new_parent_id;
                bs.depth = new_base_depth;
            } else {
                bs.depth = (bs.depth as i32 + depth_change).max(0) as u16;
            }
            new_order.insert(insertion_index + insert_offset, bs);
            insert_offset += 1;
        }

        // Now update the state
        let combined_state = self
            .state
            .state
            .downcast_mut::<CombinedState<Renderer::Paragraph>>();
        combined_state.tree_state.branch_order = Some(new_order);

        self.tree_handle.update_has_children_flags();
    }
}

// Standalone helper functions to avoid borrow issues
fn is_descendant_of(
    potential_child: usize,
    potential_ancestor: usize,
    states: &[BranchState],
) -> bool {
    let mut current_id = Some(potential_child);

    while let Some(id) = current_id {
        if let Some(bs) = states.iter().find(|s| s.id == id) {
            if bs.parent_id == Some(potential_ancestor) {
                return true;
            }
            current_id = bs.parent_id;
        } else {
            break;
        }
    }
    false
}

fn collect_branch_and_descendants(
    branch_id: usize,
    result: &mut HashSet<usize>,
    current_order: &[BranchState],
) {
    result.insert(branch_id);

    let children: Vec<usize> = current_order
        .iter()
        .filter(|bs| bs.parent_id == Some(branch_id))
        .map(|bs| bs.id)
        .collect();

    for child_id in children {
        collect_branch_and_descendants(child_id, result, current_order);
    }
}

fn filter_redundant_selections(
    selected_ids: &[usize],
    branches: &[Branch_],
    branch_order: &Option<Vec<BranchState>>,
) -> Vec<usize> {
    let mut filtered = Vec::new();

    for &id in selected_ids {
        let mut should_include = true;

        // Check if any ancestor is also selected
        let mut current_id = id;
        while let Some(branch) = branches.iter().find(|b| b.id == current_id) {
            let parent_id = if let Some(order) = branch_order {
                order
                    .iter()
                    .find(|bs| bs.id == current_id)
                    .and_then(|bs| bs.parent_id)
            } else {
                branch.parent_id
            };

            if let Some(parent) = parent_id {
                if selected_ids.contains(&parent) {
                    should_include = false;
                    break;
                }
                current_id = parent;
            } else {
                break;
            }
        }

        if should_include {
            filtered.push(id);
        }
    }

    filtered
}

// helper function for rectangle intersection ( ctrl + click selection )
fn rectangles_intersect(a: &Rectangle, b: &Rectangle) -> bool {
    !(a.x + a.width < b.x || b.x + b.width < a.x || a.y + a.height < b.y || b.y + b.height < a.y)
}

impl<'a, Message, Theme, Renderer> iced::advanced::widget::Meta
    for TreeHandle<'a, Message, Theme, Renderer>
where
    Message: Clone,
    Theme: Catalog,
    Renderer: iced::advanced::text::Renderer,
{
}

/// A branch in a tree that contains content and can have children.
#[allow(missing_debug_implementations)]
pub struct Branch<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    pub content: Element<'a, Message, Theme, Renderer>,
    pub children: Vec<Branch<'a, Message, Theme, Renderer>>,
    pub external_id: usize,
    pub align_x: iced::Alignment,
    pub align_y: iced::Alignment,
    pub accepts_drops: bool,
    pub draggable: bool,
}

impl<'a, Message, Theme, Renderer> Branch<'a, Message, Theme, Renderer> {
    /// Adds children to this branch
    pub fn with_children(mut self, children: Vec<Self>) -> Self {
        self.children = children;
        self
    }

    pub fn accepts_drops(mut self) -> Self {
        self.accepts_drops = true;
        self
    }

    pub fn align_x(mut self, alignment: impl Into<iced::Alignment>) -> Self {
        self.align_x = alignment.into();
        self
    }

    pub fn align_y(mut self, alignment: impl Into<iced::Alignment>) -> Self {
        self.align_y = alignment.into();
        self
    }

    pub fn block_dragging(mut self) -> Self {
        self.draggable = false;
        self
    }

    pub fn with_id(mut self, id: usize) -> Self {
        self.external_id = id;
        self
    }
}

/// The theme catalog for the tree widget
pub trait Catalog {
    /// The style class
    type Class<'a>;

    /// Default style
    fn default<'a>() -> Self::Class<'a>;

    /// Get the style for a class
    fn style(&self, class: &Self::Class<'_>) -> Style;
}

/// Style for the tree widget
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// Text color
    pub text: Color,
    /// Selection background color
    pub selection_background: Color,
    /// The state layer drawn over a row under the cursor.
    ///
    /// Drawn over the selection too, so it should be translucent.
    pub hover_background: Color,
    /// Corner radius of the selection, hover and focus shapes.
    pub row_radius: f32,
    /// How far those shapes stay in from the tree's left and right edges.
    pub row_inset: f32,
    /// Selection text color
    pub selection_text: Color,
    /// Selection border color
    pub selection_border: Color,
    /// Focus border color
    pub focus_border: Color,
    /// Arrow color
    pub arrow_color: Color,
    /// Line color for connecting lines
    pub line_color: Color,
    /// Drop indicator color - Accept
    pub accept_drop_indicator_color: Color,
    /// Drop indicator color - Deny
    pub deny_drop_indicator_color: Color,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            text: Color::BLACK,
            selection_background: Color::from_rgba(0.0, 0.0, 0.0, 0.08),
            hover_background: Color::from_rgba(0.0, 0.0, 0.0, 0.05),
            row_radius: 6.0,
            row_inset: 4.0,
            selection_text: Color::BLACK,
            selection_border: Color::from_rgb(0.0, 0.5, 1.0),
            focus_border: Color::from_rgba(0.0, 0.5, 1.0, 0.5),
            arrow_color: Color::from_rgb(0.3, 0.3, 0.3),
            line_color: Color::from_rgba(0.0, 0.0, 0.0, 0.12),
            accept_drop_indicator_color: Color::from_rgb(0.0, 0.8, 0.0),
            deny_drop_indicator_color: Color::from_rgb(1.0, 0.0, 0.0),
        }
    }
}

/// Styling function
pub type StyleFn<'a, Theme> = Box<dyn Fn(&Theme) -> Style + 'a>;

impl Catalog for iced::Theme {
    type Class<'a> = StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|theme| {
            let palette = theme.palette();

            Style {
                text: palette.background.base.text,
                // Mixed from the theme's own background ramp, so selection
                // reads on light and dark themes alike; a fixed translucent
                // black vanished on dark ones.
                selection_background: palette.background.strong.color,
                hover_background: palette.background.base.text.scale_alpha(0.06),
                row_radius: 6.0,
                row_inset: 4.0,
                selection_text: palette.background.base.text,
                selection_border: palette.primary.base.color,
                focus_border: palette.primary.base.color,
                arrow_color: palette.background.base.text.scale_alpha(0.7),
                line_color: palette.background.strong.color,
                accept_drop_indicator_color: palette.primary.strong.color,
                deny_drop_indicator_color: palette.danger.strong.color,
            }
        })
    }

    fn style(&self, class: &Self::Class<'_>) -> Style {
        class(self)
    }
}

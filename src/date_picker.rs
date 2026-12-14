//! A date picker dialog: a calendar, an optional time picker and a pair of
//! shortcuts, in a window that floats over the page.
//!
//! A [`DatePicker`] is a composition of this crate's own widgets rather than a
//! drawing of its own: [`calendar`] for the days, [`time_picker`] for the
//! time, and a [`layer`] for the window. It positions, animates, drags and
//! dismisses exactly the way those do. For a picker docked under a field
//! instead, put a [`calendar`] in a [`popover`](crate::popover) directly.
//!
//! The application decides when it is open, and owns the selection: pass the
//! current one in, and store what [`DatePicker::on_change`] reports. One thing
//! the picker keeps to itself is a half-picked range: the first click of a
//! range is shown but not reported, and the second click reports the whole
//! range — so an application that only ever stores complete ranges works.
//!
//! The window has a title bar to drag it by and a close button. Pressing
//! outside it or hitting Escape closes it too; all three report through
//! [`DatePicker::on_close`].
//!
//! # Example
//! ```no_run
//! use iced::Widget as _;
//! use widgets::date_picker::{date_picker, DateSelection};
//!
//! #[derive(Clone)]
//! enum Message {
//!     DateChanged(DateSelection),
//!     ClosePicker,
//! }
//!
//! let picker_open = true;
//! let selection = DateSelection::single();
//!
//! let _picker: iced::Element<'_, Message> = date_picker(picker_open, selection)
//!     .on_change(Message::DateChanged)
//!     .on_close(|| Message::ClosePicker)
//!     .show_time()
//!     .boxed();
//! ```
//!
//! [`calendar`]: crate::calendar
//! [`time_picker`]: crate::time_picker
//! [`layer`]: crate::layer

use std::rc::Rc;

use chrono::{Local, NaiveDate, Timelike};
use iced::advanced::shell::{self, Shell};
use iced::advanced::widget::{self, Operation, tree::Tree};
use iced::advanced::{Layout, Widget, layout, overlay, renderer};
use iced::widget::{button, column, container, row, space, text};
use iced::Widget as _;
use iced::{Element, Event, Length, Point, Rectangle, Size, Theme, Vector, event, mouse};

use crate::calendar::{self, DateRange};
use crate::layer::{self, Anchor};
use crate::time_picker;

// ── Re-exports ────────────────────────────────────────────────────────────────
pub use chrono::NaiveDate as Date;
pub use chrono::NaiveDateTime as DateTime;
pub use chrono::NaiveTime as Time;

type Renderer = iced::Renderer;

// ── Public types ──────────────────────────────────────────────────────────────

/// The user's date selection — either a single date or a date range.
#[derive(Debug, Clone, PartialEq)]
pub enum DateSelection {
    Single(Option<NaiveDate>),
    Range {
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    },
}

impl DateSelection {
    /// Creates an empty single-date selection.
    pub fn single() -> Self {
        Self::Single(None)
    }

    /// Creates a single-date selection with the given date.
    pub fn with_date(date: NaiveDate) -> Self {
        Self::Single(Some(date))
    }

    /// Creates an empty range selection.
    pub fn range() -> Self {
        Self::Range {
            start: None,
            end: None,
        }
    }

    /// Creates a range selection with start and end dates (auto-sorted).
    pub fn with_range(a: NaiveDate, b: NaiveDate) -> Self {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };

        Self::Range {
            start: Some(start),
            end: Some(end),
        }
    }

    /// Returns the selected date (or range start) if any.
    pub fn date(&self) -> Option<NaiveDate> {
        match self {
            Self::Single(d) => *d,
            Self::Range { start, .. } => *start,
        }
    }

    /// Returns `true` when this is a range selection.
    pub fn is_range(&self) -> bool {
        matches!(self, Self::Range { .. })
    }

    /// Returns `true` when nothing is selected.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Single(d) => d.is_none(),
            Self::Range { start, end } => start.is_none() && end.is_none(),
        }
    }

    /// An empty selection of the same kind.
    fn cleared(&self) -> Self {
        match self {
            Self::Single(_) => Self::single(),
            Self::Range { .. } => Self::range(),
        }
    }
}

/// Time selection stored as 24 h values.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TimeSelection {
    /// Hour in the range 0..=23.
    pub hour: u32,
    /// Minute in the range 0..=59.
    pub minute: u32,
}

impl TimeSelection {
    pub fn new(hour: u32, minute: u32) -> Self {
        Self {
            hour: hour.min(23),
            minute: minute.min(59),
        }
    }

    fn to_time(self) -> Time {
        Time::from_hms_opt(self.hour, self.minute, 0).unwrap_or_default()
    }

    fn from_time(time: Time) -> Self {
        Self::new(time.hour(), time.minute())
    }
}

/// The appearance of a [`DatePicker`]: one style for each widget it is made of.
#[derive(Debug, Clone, Copy)]
pub struct Style {
    /// The window.
    pub surface: layer::Style,
    /// The calendar inside it.
    pub calendar: calendar::Style,
    /// The time picker, when [`DatePicker::show_time`] is on.
    pub time_picker: time_picker::Style,
}

/// A styling function for a [`DatePicker`].
pub type StyleFn<'a, Theme> = Box<dyn Fn(&Theme) -> Style + 'a>;

/// The default style: each part's own default.
pub fn default(theme: &Theme) -> Style {
    Style {
        surface: layer::default(theme),
        calendar: calendar::default(theme),
        time_picker: time_picker::default(theme),
    }
}

// ── Constructor ───────────────────────────────────────────────────────────────

/// Creates a [`DatePicker`].
///
/// - `is_open`: the caller decides when the window is visible.
/// - `selection`: the current date or range.
pub fn date_picker<'a, Message>(is_open: bool, selection: DateSelection) -> DatePicker<'a, Message>
where
    Message: Clone + 'a,
{
    DatePicker::new(is_open, selection)
}

// ── Widget ────────────────────────────────────────────────────────────────────

/// What the inner widgets report. Translated into the application's messages
/// by [`Callbacks::translate`].
#[derive(Debug, Clone)]
enum Internal {
    Day(NaiveDate),
    Range(DateRange),
    Time(Time),
    Today,
    Clear,
    Close,
}

/// The application's side of the picker: what it passed in and what it wants
/// to hear.
struct Callbacks<'a, Message> {
    selection: DateSelection,
    time: TimeSelection,
    on_change: Option<Box<dyn Fn(DateSelection) -> Message + 'a>>,
    on_change_with_time: Option<Box<dyn Fn(DateSelection, TimeSelection) -> Message + 'a>>,
    on_close: Option<Box<dyn Fn() -> Message + 'a>>,
    on_today: Option<Box<dyn Fn(NaiveDate) -> Message + 'a>>,
}

/// What the picker remembers between frames.
#[derive(Debug, Default)]
struct State {
    /// The first day of a range whose second has not been picked yet.
    anchor: Option<NaiveDate>,
    /// A time the wheels moved to, for an application that does not store it.
    time: Option<TimeSelection>,
    /// The time the application last passed in; a new one replaces `time`.
    app_time: TimeSelection,
}

/// A date picker window. See the [module docs](self).
pub struct DatePicker<'a, Message> {
    is_open: bool,
    show_time: bool,
    position: Option<Point>,
    title: Option<String>,
    style: Rc<dyn Fn(&Theme) -> Style + 'a>,
    callbacks: Callbacks<'a, Message>,
    content: Element<'a, Internal, Theme, Renderer>,
}

impl<'a, Message> DatePicker<'a, Message>
where
    Message: Clone + 'a,
{
    pub fn new(is_open: bool, selection: DateSelection) -> Self {
        let mut picker = Self {
            is_open,
            show_time: false,
            position: None,
            title: None,
            style: Rc::new(default),
            callbacks: Callbacks {
                selection,
                time: TimeSelection::default(),
                on_change: None,
                on_change_with_time: None,
                on_close: None,
                on_today: None,
            },
            content: space::horizontal().width(0).boxed(),
        };

        picker.rebuild(&State::default());
        picker
    }

    /// Sets the time shown when [`show_time`](Self::show_time) is on.
    pub fn initial_time(mut self, time: TimeSelection) -> Self {
        self.callbacks.time = time;
        self.rebuild(&State::default());
        self
    }

    /// Reports a picked date, or a completed range.
    pub fn on_change(mut self, f: impl Fn(DateSelection) -> Message + 'a) -> Self {
        self.callbacks.on_change = Some(Box::new(f));
        self
    }

    /// Like [`on_change`](Self::on_change), with the time; also reports when
    /// only the time changes. Takes precedence over `on_change`.
    pub fn on_change_with_time(
        mut self,
        f: impl Fn(DateSelection, TimeSelection) -> Message + 'a,
    ) -> Self {
        self.callbacks.on_change_with_time = Some(Box::new(f));
        self
    }

    /// Reports that the user closed the window: its close button, a press
    /// outside it, or Escape.
    pub fn on_close(mut self, f: impl Fn() -> Message + 'a) -> Self {
        self.callbacks.on_close = Some(Box::new(f));
        self
    }

    /// Reports that the user pressed **Today**, after the change it made.
    pub fn on_today(mut self, f: impl Fn(NaiveDate) -> Message + 'a) -> Self {
        self.callbacks.on_today = Some(Box::new(f));
        self
    }

    /// Adds a time picker under the calendar.
    pub fn show_time(mut self) -> Self {
        self.show_time = true;
        self.rebuild(&State::default());
        self
    }

    /// Opens the window with its top-left corner here, rather than centred.
    pub fn position(mut self, position: Point) -> Self {
        self.position = Some(position);
        self.rebuild(&State::default());
        self
    }

    /// Sets the window title. Defaults to "Select a date", or "Select a date
    /// and time" with [`show_time`](Self::show_time).
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self.rebuild(&State::default());
        self
    }

    /// Sets the style.
    pub fn style(mut self, style: impl Fn(&Theme) -> Style + 'a) -> Self {
        self.style = Rc::new(style);
        self.rebuild(&State::default());
        self
    }

    /// Builds the window from the current settings and `state`.
    fn rebuild(&mut self, state: &State) {
        let style = &self.style;
        let today = Local::now().date_naive();

        let days: Element<'a, Internal, Theme, Renderer> = match &self.callbacks.selection {
            DateSelection::Single(date) => calendar::calendar(*date, Internal::Day)
                .today(today)
                .style({
                    let style = style.clone();
                    move |theme| style(theme).calendar
                })
                .boxed(),
            DateSelection::Range { start, end } => {
                let value = match (state.anchor, start) {
                    (Some(anchor), _) => Some(DateRange::starting(anchor)),
                    (None, Some(start)) => Some(DateRange {
                        start: *start,
                        end: *end,
                    }),
                    (None, None) => None,
                };

                calendar::range(value, Internal::Range)
                    .today(today)
                    .style({
                        let style = style.clone();
                        move |theme| style(theme).calendar
                    })
                    .boxed()
            }
        };

        let mut body = column![days].spacing(12);

        if self.show_time {
            let time = state.time.unwrap_or(self.callbacks.time);

            body = body.push(
                container(
                    time_picker::time_picker(Some(time.to_time()), Internal::Time).style({
                        let style = style.clone();
                        move |theme| style(theme).time_picker
                    }),
                )
                .center_x(Length::Fill)
                .boxed(),
            );
        }

        let shortcut = |label: &'static str, message: Internal| {
            button(text(label).size(13))
                .padding([4, 10])
                .style(button::text)
                .on_press(message)
        };

        body = body.push(
            row![
                space::horizontal().boxed(),
                shortcut("Clear", Internal::Clear).boxed(),
                shortcut("Today", Internal::Today).boxed(),
            ]
            .boxed(),
        );

        let title = self.title.clone().unwrap_or_else(|| {
            if self.show_time {
                "Select a date and time".to_owned()
            } else {
                "Select a date".to_owned()
            }
        });

        let mut window = layer::layer(body)
            .open(self.is_open)
            .anchor(Anchor::Center)
            .title(title)
            .draggable(true)
            .padding(12.0)
            .dismiss_on_escape(true)
            .dismiss_on_outside_press(true)
            .on_dismiss(Internal::Close)
            .style({
                let style = style.clone();
                move |theme| style(theme).surface
            });

        if let Some(position) = self.position {
            window = window.at(position);
        }

        self.content = window.boxed();
    }
}

impl<Message> Callbacks<'_, Message> {
    /// The time the picker shows: the one the user moved to, if any.
    fn current_time(&self, state: &State) -> TimeSelection {
        state.time.unwrap_or(self.time)
    }

    /// Reports a new selection through whichever callback is set.
    fn change(&self, selection: DateSelection, state: &State) -> Option<Message> {
        if let Some(on_change) = &self.on_change_with_time {
            Some(on_change(selection, self.current_time(state)))
        } else {
            self.on_change.as_ref().map(|on_change| on_change(selection))
        }
    }

    /// Turns what an inner widget reported into the application's messages,
    /// updating `state` on the way.
    ///
    /// Returns whether `state` changed, which needs the window rebuilt.
    fn translate(&self, message: Internal, state: &mut State, out: &mut Vec<Message>) -> bool {
        match message {
            Internal::Day(date) => {
                out.extend(self.change(DateSelection::with_date(date), state));
                false
            }
            Internal::Range(range) => match range.end {
                Some(end) => {
                    state.anchor = None;
                    out.extend(self.change(DateSelection::with_range(range.start, end), state));
                    true
                }
                // The first click of a range is the picker's own business
                // until the second one completes it.
                None => {
                    state.anchor = Some(range.start);
                    true
                }
            },
            Internal::Time(time) => {
                let time = TimeSelection::from_time(time);
                state.time = Some(time);

                if let Some(on_change) = &self.on_change_with_time {
                    out.push(on_change(self.selection.clone(), time));
                }

                true
            }
            Internal::Today => {
                let today = Local::now().date_naive();
                let selection = if self.selection.is_range() {
                    DateSelection::with_range(today, today)
                } else {
                    DateSelection::with_date(today)
                };

                state.anchor = None;
                out.extend(self.change(selection, state));
                out.extend(self.on_today.as_ref().map(|on_today| on_today(today)));
                true
            }
            Internal::Clear => {
                state.anchor = None;
                out.extend(self.change(self.selection.cleared(), state));
                true
            }
            Internal::Close => {
                state.anchor = None;
                out.extend(self.on_close.as_ref().map(|on_close| on_close()));
                true
            }
        }
    }
}

/// Runs `f` against a private bus for the inner widgets, then hands their
/// effects to `shell` and their messages to `callbacks`.
///
/// `Shell::merge` would do the first half, but it maps every message, and
/// some of the inner ones — the first click of a range, a time with no
/// `on_change_with_time` — have no message to become.
fn forward<Message>(
    shell: &mut Shell<'_, Message>,
    callbacks: &Callbacks<'_, Message>,
    state: &mut State,
    f: impl FnOnce(&mut Shell<'_, Internal>),
) {
    let mut bus = shell::Bus::new();
    let mut local = shell.local(&mut bus);

    f(&mut local);

    shell.invalidate(local.invalidation());
    shell.request_redraw_at(local.redraw_request());
    shell.input_method_mut().merge(local.input_method());

    if local.event_status() == event::Status::Captured {
        shell.capture_event();
    }

    drop(local);

    let mut messages = Vec::new();
    let mut changed = false;

    for (message, _receipt) in bus.drain() {
        changed |= callbacks.translate(message, state, &mut messages);
    }

    for message in messages {
        shell.publish(message);
    }

    if changed {
        // The window shows `state`; have the application's view run again so
        // `diff` rebuilds it.
        shell.invalidate_widgets();
        shell.request_redraw();
    }
}

impl<'a, Message> Widget<Message, Theme, Renderer> for DatePicker<'a, Message>
where
    Message: Clone + 'a,
{
    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<State>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(State {
            app_time: self.callbacks.time,
            ..State::default()
        })
    }

    fn diff(&mut self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();

        // A time the application passes in wins over one the wheels moved to.
        if state.app_time != self.callbacks.time {
            state.app_time = self.callbacks.time;
            state.time = None;
        }

        // A closed picker forgets a half-picked range.
        if !self.is_open {
            state.anchor = None;
        }

        self.rebuild(state);

        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) {
        self.content
            .layout(&mut tree.children[0], renderer, limits);

        tree.size = tree.children[0].size;
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let (layout, tree) = layout.iter(&tree.children).next().unwrap();

        self.content
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout,
        viewport: &Rectangle,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();

        self.content
            .operate(tree, layout, viewport, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let Tree {
            state, children, ..
        } = tree;
        let state = state.downcast_mut::<State>();
        let (layout, child) = layout.iter_mut(children).next().unwrap();
        let content = &mut self.content;

        forward(shell, &self.callbacks, state, |local| {
            content
                .update(child, event, layout, cursor, renderer, local, viewport);
        });
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let (layout, tree) = layout.iter(&tree.children).next().unwrap();

        self.content
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
        window: Size,
    ) -> Vec<overlay::Element<'b, Message, Theme, Renderer>> {
        let Tree {
            state, children, ..
        } = tree;
        let state = state.downcast_mut::<State>();
        let (layout, child) = layout.iter_mut(children).next().unwrap();

        let overlays = self
            .content
            .overlay(child, layout, renderer, viewport, translation, window);

        wrap(overlays, &self.callbacks, state)
    }
}

impl<Message> widget::Meta for DatePicker<'_, Message> {}

/// Wraps the inner overlays so what they report is translated too.
///
/// The window — and so the calendar, the time picker and the shortcuts — is
/// drawn in the layer's overlay, so this is where nearly every message comes
/// from. All the overlays share the one `state`, which is why it is shared
/// through a `RefCell` rather than handed out by `&mut`.
fn wrap<'b, Message>(
    overlays: Vec<overlay::Element<'b, Internal, Theme, Renderer>>,
    callbacks: &'b Callbacks<'_, Message>,
    state: &'b mut State,
) -> Vec<overlay::Element<'b, Message, Theme, Renderer>>
where
    Message: 'b,
{
    let state = Rc::new(std::cell::RefCell::new(state));

    overlays
        .into_iter()
        .map(|inner| {
            overlay::Element::new(Box::new(Translated {
                inner,
                callbacks,
                state: state.clone(),
            }))
        })
        .collect()
}

/// An inner overlay whose messages are translated.
///
/// `'o` is the overlay's own borrow and `'s` the state's: a nested overlay
/// borrows for less time than its parent, but `RefCell` will not let the
/// state's lifetime shrink with it, so the two are kept apart.
struct Translated<'o, 's, 'a, Message> {
    inner: overlay::Element<'o, Internal, Theme, Renderer>,
    callbacks: &'o Callbacks<'a, Message>,
    state: Rc<std::cell::RefCell<&'s mut State>>,
}

impl<Message> overlay::Overlay<Message, Theme, Renderer> for Translated<'_, '_, '_, Message> {
    fn draw(&self, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, cursor: mouse::Cursor) {
        self.inner.as_overlay().draw(renderer, theme, style, cursor);
    }

    fn operate(&mut self, renderer: &Renderer, operation: &mut dyn Operation) {
        self.inner.as_overlay_mut().operate(renderer, operation);
    }

    fn update(
        &mut self,
        event: &Event,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
    ) {
        let inner = &mut self.inner;
        let mut state = self.state.borrow_mut();

        forward(shell, self.callbacks, &mut **state, |local| {
            inner.as_overlay_mut().update(event, cursor, renderer, local);
        });
    }

    fn mouse_interaction(&self, cursor: mouse::Cursor, renderer: &Renderer) -> mouse::Interaction {
        self.inner.as_overlay().mouse_interaction(cursor, renderer)
    }

    fn overlay<'c>(&'c mut self, renderer: &Renderer) -> Vec<overlay::Element<'c, Message, Theme, Renderer>> {
        let overlays = self.inner.as_overlay_mut().overlay(renderer);

        // A nested overlay shares this one's state; it never outlives it.
        let state = self.state.clone();

        overlays
            .into_iter()
            .map(|inner| {
                overlay::Element::new(Box::new(Translated {
                    inner,
                    callbacks: self.callbacks,
                    state: state.clone(),
                }) as Box<dyn overlay::Overlay<Message, Theme, Renderer> + 'c>)
            })
            .collect()
    }

    fn index(&self) -> f32 {
        self.inner.as_overlay().index()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    enum Msg {
        Changed(DateSelection),
        ChangedWithTime(DateSelection, TimeSelection),
        Closed,
        Today(NaiveDate),
    }

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn callbacks(selection: DateSelection) -> Callbacks<'static, Msg> {
        Callbacks {
            selection,
            time: TimeSelection::new(9, 30),
            on_change: Some(Box::new(Msg::Changed)),
            on_change_with_time: None,
            on_close: Some(Box::new(|| Msg::Closed)),
            on_today: Some(Box::new(Msg::Today)),
        }
    }

    fn run(callbacks: &Callbacks<'_, Msg>, state: &mut State, message: Internal) -> Vec<Msg> {
        let mut out = Vec::new();
        callbacks.translate(message, state, &mut out);
        out
    }

    #[test]
    fn a_picked_day_is_reported() {
        let cb = callbacks(DateSelection::single());
        let mut state = State::default();

        assert_eq!(
            run(&cb, &mut state, Internal::Day(date(2026, 12, 14))),
            [Msg::Changed(DateSelection::with_date(date(2026, 12, 14)))]
        );
    }

    #[test]
    fn a_range_is_reported_only_once_complete() {
        let cb = callbacks(DateSelection::range());
        let mut state = State::default();

        let first = run(&cb, &mut state, Internal::Range(DateRange::starting(date(2026, 12, 20))));
        assert!(first.is_empty());
        assert_eq!(state.anchor, Some(date(2026, 12, 20)));

        let second = run(
            &cb,
            &mut state,
            Internal::Range(DateRange::new(date(2026, 12, 20), date(2026, 12, 14))),
        );
        assert_eq!(
            second,
            [Msg::Changed(DateSelection::with_range(date(2026, 12, 14), date(2026, 12, 20)))]
        );
        assert_eq!(state.anchor, None);
    }

    #[test]
    fn the_time_is_reported_with_the_selection() {
        let mut cb = callbacks(DateSelection::with_date(date(2026, 12, 14)));
        cb.on_change_with_time = Some(Box::new(Msg::ChangedWithTime));
        let mut state = State::default();

        assert_eq!(
            run(&cb, &mut state, Internal::Time(Time::from_hms_opt(14, 5, 0).unwrap())),
            [Msg::ChangedWithTime(
                DateSelection::with_date(date(2026, 12, 14)),
                TimeSelection::new(14, 5)
            )]
        );

        // A later day carries the time the wheels moved to.
        assert_eq!(
            run(&cb, &mut state, Internal::Day(date(2026, 12, 15))),
            [Msg::ChangedWithTime(
                DateSelection::with_date(date(2026, 12, 15)),
                TimeSelection::new(14, 5)
            )]
        );
    }

    #[test]
    fn today_selects_today_then_reports_it() {
        let today = Local::now().date_naive();

        let cb = callbacks(DateSelection::single());
        assert_eq!(
            run(&cb, &mut State::default(), Internal::Today),
            [Msg::Changed(DateSelection::with_date(today)), Msg::Today(today)]
        );

        let cb = callbacks(DateSelection::range());
        assert_eq!(
            run(&cb, &mut State::default(), Internal::Today),
            [Msg::Changed(DateSelection::with_range(today, today)), Msg::Today(today)]
        );
    }

    #[test]
    fn clear_keeps_the_kind_of_selection() {
        let cb = callbacks(DateSelection::with_range(date(2026, 1, 1), date(2026, 1, 9)));
        let mut state = State {
            anchor: Some(date(2026, 1, 3)),
            ..State::default()
        };

        assert_eq!(
            run(&cb, &mut state, Internal::Clear),
            [Msg::Changed(DateSelection::range())]
        );
        assert_eq!(state.anchor, None);
    }

    #[test]
    fn closing_reports_and_forgets_a_half_picked_range() {
        let cb = callbacks(DateSelection::range());
        let mut state = State {
            anchor: Some(date(2026, 1, 3)),
            ..State::default()
        };

        assert_eq!(run(&cb, &mut state, Internal::Close), [Msg::Closed]);
        assert_eq!(state.anchor, None);
    }

    #[test]
    fn nothing_is_reported_without_callbacks() {
        let cb: Callbacks<'static, Msg> = Callbacks {
            selection: DateSelection::single(),
            time: TimeSelection::default(),
            on_change: None,
            on_change_with_time: None,
            on_close: None,
            on_today: None,
        };

        for message in [
            Internal::Day(date(2026, 1, 1)),
            Internal::Today,
            Internal::Clear,
            Internal::Close,
        ] {
            assert!(run(&cb, &mut State::default(), message).is_empty());
        }
    }

    #[test]
    fn times_round_trip_and_clamp() {
        let time = TimeSelection::new(23, 59);
        assert_eq!(TimeSelection::from_time(time.to_time()), time);
        assert_eq!(TimeSelection::new(40, 90), TimeSelection::new(23, 59));
    }
}

//! The card that asks Claude's questions one at a time, in the message box's place: the options, a
//! field for the user's own answer and the way between questions.

use claude_chat::presentation;
use claude_chat::timeline::{PendingRequestKind, Question, QuestionOption};
use warp_core::ui::Icon as WarpIcon;
use warpui::elements::{
    Border, ChildView, Clipped, ClippedScrollable, ConstrainedBox, Container, CrossAxisAlignment,
    DEFAULT_UI_LINE_HEIGHT_RATIO, DispatchEventResult, DropShadow, Element, Empty, EventHandler,
    Expanded, Fill as ElementFill, Flex, Hoverable, MainAxisSize, MouseStateHandle, ParentElement,
    ScrollbarWidth, Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::geometry::vector::vec2f;
use warpui::platform::Cursor;
use warpui::units::Pixels;
use warpui::{AppContext, ViewContext};

use super::widgets::{self, ButtonKind, Look, icon, with_alpha};
use super::{ComposerAction, ComposerView, EditorEvent, MAX_OPTIONS, cards};

const CARD_PADDING: f32 = 8.;
const ROW_PADDING_X: f32 = 8.;
const ROW_PADDING_Y: f32 = 6.;
const ROW_GAP: f32 = 10.;
const HEADER_BUTTON_SIZE: f32 = 24.;
/// The most of the window's height the question and its options take before they scroll.
const MAX_WINDOW_SHARE: f32 = 0.4;
const MIN_LIST_HEIGHT: f32 = 110.;
/// The most lines of text the question and its options take before they scroll.
const MAX_LIST_LINES: f32 = 24.;
const OWN_ANSWER_MAX_LINES: f32 = 5.;
pub(super) const OWN_ANSWER_PLACEHOLDER: &str = "Escrever outra resposta…";

/// The answers given so far to the questions Claude is waiting on.
#[derive(Debug, Default)]
pub(super) struct QuestionState {
    request_id: String,
    /// The options picked in each question.
    selected: Vec<Vec<usize>>,
    /// The user's own answer to each question.
    typed: Vec<String>,
    /// The question on screen.
    active: usize,
    /// Whether the user went into the answer field, where digits are then text.
    is_writing: bool,
}

impl QuestionState {
    pub fn new(request_id: String, count: usize) -> Self {
        Self {
            request_id,
            selected: vec![Vec::new(); count],
            typed: vec![String::new(); count],
            active: 0,
            is_writing: false,
        }
    }

    pub fn is_answered(&self, question: usize) -> bool {
        self.selected
            .get(question)
            .is_some_and(|picked| !picked.is_empty())
            || self
                .typed
                .get(question)
                .is_some_and(|typed| !typed.trim().is_empty())
    }

    /// The unanswered question to go to from the one on screen: the next one, else the first.
    pub fn next_unanswered(&self) -> Option<usize> {
        let count = self.selected.len();
        (self.active + 1..count)
            .chain(0..self.active.min(count))
            .find(|&question| !self.is_answered(question))
    }

    /// Picks an option of the question on screen, or drops it when it was picked. Returns whether
    /// that settles the question, which takes a pick where only one is allowed.
    pub fn toggle(&mut self, option: usize, is_multi: bool) -> bool {
        let Some(picked) = self.selected.get_mut(self.active) else {
            return false;
        };
        if let Some(position) = picked.iter().position(|&index| index == option) {
            picked.remove(position);
            return false;
        }
        if !is_multi {
            picked.clear();
        }
        picked.push(option);
        picked.sort_unstable();
        !is_multi
    }
}

impl ComposerView {
    /// The questions Claude waits on, with their request's id.
    fn pending_questions(&self, app: &AppContext) -> Option<(String, Vec<Question>)> {
        let request = self.first_pending(app).or_else(cards::dev_request)?;
        match request.kind {
            PendingRequestKind::Question { questions, .. } if !questions.is_empty() => {
                Some((request.request_id, questions))
            }
            PendingRequestKind::Question { .. }
            | PendingRequestKind::Permission { .. }
            | PendingRequestKind::PlanApproval { .. } => None,
        }
    }

    /// Whether the question card takes the message box's place. Dictation keeps the box, which has
    /// the controls to end it.
    pub(super) fn is_asking(&self, app: &AppContext) -> bool {
        !self.voice.is_listening
            && !self.voice.is_transcribing
            && self.pending_questions(app).is_some()
    }

    pub(super) fn wants_digits(&self, app: &AppContext) -> bool {
        let is_empty = self
            .question
            .typed
            .get(self.question.active)
            .is_some_and(String::is_empty);
        is_empty && !self.question.is_writing && self.is_asking(app)
    }

    /// Starts over when other questions come up, and moves the focus between the message box and
    /// the card along with them.
    pub(super) fn sync_question(&mut self, ctx: &mut ViewContext<Self>) {
        let pending = self.pending_questions(ctx);
        let was_asking = !self.question.selected.is_empty();
        match pending {
            Some((request_id, questions)) => {
                if was_asking && self.question.request_id == request_id {
                    return;
                }
                self.question = QuestionState::new(request_id, questions.len());
                self.menu = None;
                self.set_menu_navigation(ctx);
                self.picker = None;
                self.is_mode_menu_open = false;
                self.is_artifact_kind_menu_open = false;
                self.is_git_menu_open = false;
            }
            None => {
                if !was_asking {
                    return;
                }
                self.question = QuestionState::default();
            }
        }
        self.load_own_answer(ctx);
        self.refocus(ctx);
        ctx.notify();
    }

    /// Focuses whichever of the message box and the answer field shows, if either had the focus.
    pub(super) fn refocus(&mut self, ctx: &mut ViewContext<Self>) {
        if self.editor.is_focused(ctx) || self.answer_editor.is_focused(ctx) {
            self.focus(ctx);
        }
    }

    pub(super) fn on_answer_editor_event(
        &mut self,
        event: &EditorEvent,
        ctx: &mut ViewContext<Self>,
    ) {
        match event {
            EditorEvent::Enter => self.advance_question(ctx),
            EditorEvent::Escape => self.on_escape(ctx),
            EditorEvent::Edited(_) | EditorEvent::BufferReplaced => {
                let text = self.answer_editor.as_ref(ctx).buffer_text(ctx);
                if let Some(typed) = self.question.typed.get_mut(self.question.active) {
                    *typed = text;
                    ctx.notify();
                }
            }
            _ => {}
        }
    }

    fn load_own_answer(&mut self, ctx: &mut ViewContext<Self>) {
        let text = self
            .question
            .typed
            .get(self.question.active)
            .cloned()
            .unwrap_or_default();
        self.answer_editor.update(ctx, |editor, ctx| {
            editor.system_reset_buffer_text(&text, ctx)
        });
        self.question.is_writing = !text.is_empty();
        self.question_scroll.scroll_to(Pixels::zero());
    }

    pub(super) fn show_question(&mut self, question: usize, ctx: &mut ViewContext<Self>) {
        if question >= self.question.selected.len() {
            return;
        }
        self.question.active = question;
        self.load_own_answer(ctx);
        self.focus(ctx);
        ctx.notify();
    }

    pub(super) fn show_previous_question(&mut self, ctx: &mut ViewContext<Self>) {
        if let Some(previous) = self.question.active.checked_sub(1) {
            self.show_question(previous, ctx);
        }
    }

    pub(super) fn show_next_question(&mut self, ctx: &mut ViewContext<Self>) {
        self.show_question(self.question.active + 1, ctx);
    }

    pub(super) fn write_own_answer(&mut self, ctx: &mut ViewContext<Self>) {
        self.question.is_writing = true;
        self.focus(ctx);
        ctx.notify();
    }

    pub(super) fn toggle_option(&mut self, option: usize, ctx: &mut ViewContext<Self>) {
        let Some((_, questions)) = self.pending_questions(ctx) else {
            return;
        };
        let Some(question) = questions
            .get(self.question.active)
            .filter(|question| option < question.options.len())
        else {
            return;
        };
        if self.question.toggle(option, question.multi_select)
            && let Some(next) = self.question.next_unanswered()
        {
            self.show_question(next, ctx);
            return;
        }
        self.question.is_writing = self
            .question
            .typed
            .get(self.question.active)
            .is_some_and(|typed| !typed.is_empty());
        self.focus(ctx);
        ctx.notify();
    }

    /// Goes to the next question without an answer, leaving the one on screen for later when it has
    /// none either, or sends the answers when all have one.
    pub(super) fn advance_question(&mut self, ctx: &mut ViewContext<Self>) {
        let Some((request_id, questions)) = self.pending_questions(ctx) else {
            return;
        };
        if let Some(next) = self.question.next_unanswered() {
            self.show_question(next, ctx);
            return;
        }
        if !self.question.is_answered(self.question.active) {
            self.focus(ctx);
            return;
        }
        let Ok(answers) = presentation::form_question_answers(
            &questions,
            &self.question.selected,
            &self.question.typed,
        ) else {
            return;
        };
        self.session.update(ctx, |session, ctx| {
            session.answer_question(&request_id, answers, ctx)
        });
    }

    pub(super) fn dismiss_question(&mut self, ctx: &mut ViewContext<Self>) {
        let Some((request_id, _)) = self.pending_questions(ctx) else {
            return;
        };
        self.session.update(ctx, |session, ctx| {
            session.answer_question(&request_id, Vec::new(), ctx)
        });
    }

    /// The question on screen, when Claude waits on some; `waiting` more requests come after them.
    pub(super) fn render_question_card(
        &self,
        look: &Look,
        waiting: usize,
        app: &AppContext,
    ) -> Option<Box<dyn Element>> {
        let (_, questions) = self.pending_questions(app)?;
        let active = self.question.active.min(questions.len() - 1);
        let question = &questions[active];
        let picked = self
            .question
            .selected
            .get(active)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let palette = &look.palette;
        let sizes = &look.sizes;

        let title = Text::new(question.question.clone(), look.ui_font, sizes.font_size)
            .soft_wrap(true)
            .with_style(Properties::default().weight(Weight::Medium))
            .with_color(palette.text.0)
            .with_line_height_ratio(1.4)
            .finish();
        let mut list = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(2.)
            .with_child(
                Container::new(title)
                    .with_horizontal_padding(ROW_PADDING_X)
                    .with_padding_bottom(6.)
                    .finish(),
            );
        for ((index, option), mouse) in question
            .options
            .iter()
            .enumerate()
            .take(MAX_OPTIONS)
            .zip(&self.mouse.options)
        {
            list.add_child(option_row(
                look,
                mouse.clone(),
                option,
                index,
                question.multi_select,
                picked.contains(&index),
            ));
        }
        let window_height = app
            .window_bounds(&self.window_id)
            .map_or(f32::INFINITY, |bounds| bounds.height());
        let max_height = (window_height * MAX_WINDOW_SHARE)
            .min(sizes.font_size * MAX_LIST_LINES)
            .max(MIN_LIST_HEIGHT);
        let list = ConstrainedBox::new(
            ClippedScrollable::vertical(
                self.question_scroll.clone(),
                list.finish(),
                ScrollbarWidth::Custom(4.),
                palette.border_strong.0.into(),
                palette.text_faint.0.into(),
                ElementFill::None,
            )
            .with_overlayed_scrollbar()
            .finish(),
        )
        .with_max_height(max_height)
        .finish();

        let column = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(self.render_question_header(look, question, active, questions.len()))
            .with_child(list)
            .with_child(
                Container::new(self.render_own_answer(look))
                    .with_padding_top(2.)
                    .finish(),
            )
            .with_child(
                Container::new(self.render_question_footer(look, question, waiting))
                    .with_padding_top(8.)
                    .finish(),
            );
        Some(
            Container::new(column.finish())
                .with_uniform_padding(CARD_PADDING)
                .with_background_color(palette.surface.0)
                .with_border(Border::all(1.).with_border_color(palette.border.0))
                .with_corner_radius(look.radius(sizes.composer_radius))
                .with_drop_shadow(DropShadow {
                    color: palette.shadow.0,
                    offset: vec2f(0., 4.),
                    blur_radius: sizes.shadow_blur,
                    spread_radius: 0.,
                })
                .finish(),
        )
    }

    fn render_question_header(
        &self,
        look: &Look,
        question: &Question,
        active: usize,
        count: usize,
    ) -> Box<dyn Element> {
        let palette = &look.palette;
        let size = look.sizes.tiny_font_size;
        let label = question.header.clone().unwrap_or_default();
        let mut row = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(2.)
            .with_child(Expanded::new(1., look.text(label, size, palette.text_muted.0)).finish());
        if count > 1 {
            row.add_child(widgets::icon_button(
                look,
                self.mouse.previous_question.clone(),
                WarpIcon::ChevronLeft,
                HEADER_BUTTON_SIZE,
                ComposerAction::PreviousQuestion,
            ));
            row.add_child(look.text(
                format!("{} de {count}", active + 1),
                size,
                palette.text_muted.0,
            ));
            row.add_child(widgets::icon_button(
                look,
                self.mouse.next_question.clone(),
                WarpIcon::ChevronRight,
                HEADER_BUTTON_SIZE,
                ComposerAction::NextQuestion,
            ));
        }
        row.add_child(widgets::icon_button(
            look,
            self.mouse.dismiss_question.clone(),
            WarpIcon::X,
            HEADER_BUTTON_SIZE,
            ComposerAction::DismissQuestion,
        ));
        Container::new(row.finish())
            .with_padding_left(ROW_PADDING_X)
            .with_padding_bottom(4.)
            .finish()
    }

    fn render_own_answer(&self, look: &Look) -> Box<dyn Element> {
        let palette = &look.palette;
        let sizes = &look.sizes;
        let is_used = self
            .question
            .typed
            .get(self.question.active)
            .is_some_and(|typed| !typed.trim().is_empty());
        let line_height = sizes.font_size * sizes.line_height_ratio;
        let marker_color = if is_used {
            palette.accent.0
        } else {
            palette.text_faint.0
        };
        let marker = Container::new(icon(WarpIcon::Pencil, marker_color, 12.))
            .with_horizontal_padding((widgets::KEY_CAP_SIZE - 12.) / 2.)
            .with_padding_top(((line_height - 12.) / 2.).max(0.))
            .finish();
        let field = ConstrainedBox::new(
            Clipped::new(ChildView::new(&self.answer_editor).finish()).finish(),
        )
        .with_min_height(line_height)
        .with_max_height(line_height * OWN_ANSWER_MAX_LINES)
        .finish();
        let row = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_spacing(ROW_GAP)
            .with_child(marker)
            .with_child(Expanded::new(1., field).finish());
        let border_color = if is_used || self.question.is_writing {
            with_alpha(palette.accent.0, 0x80)
        } else {
            palette.border.0
        };
        let row = Container::new(row.finish())
            .with_horizontal_padding(ROW_PADDING_X - 1.)
            .with_vertical_padding(ROW_PADDING_Y - 1.)
            .with_border(Border::all(1.).with_border_color(border_color))
            .with_corner_radius(look.radius(sizes.composer_radius - CARD_PADDING))
            .finish();
        EventHandler::new(row)
            .with_always_handle()
            .on_left_mouse_down(|ctx, _, _| {
                ctx.dispatch_typed_action(ComposerAction::WriteOwnAnswer);
                DispatchEventResult::PropagateToParent
            })
            .finish()
    }

    fn render_question_footer(
        &self,
        look: &Look,
        question: &Question,
        waiting: usize,
    ) -> Box<dyn Element> {
        let palette = &look.palette;
        let size = look.sizes.tiny_font_size;
        let mut notes = Vec::new();
        if question.multi_select {
            notes.push("Escolha uma ou mais".to_owned());
        }
        if waiting > 0 {
            notes.push(format!("+{waiting} aguardando"));
        }
        let note = if notes.is_empty() {
            Empty::new().finish()
        } else {
            look.text(notes.join(" · "), size, palette.text_faint.0)
        };
        let label = if self.question.next_unanswered().is_some() {
            "Próxima"
        } else {
            "Enviar"
        };
        let kind = if self.question.is_answered(self.question.active) {
            ButtonKind::Primary
        } else {
            ButtonKind::Secondary
        };
        let row = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(Expanded::new(1., note).finish())
            .with_child(widgets::button(
                look,
                self.mouse.submit_answers.clone(),
                label,
                Some("↵"),
                kind,
                ComposerAction::AdvanceQuestion,
            ));
        Container::new(row.finish())
            .with_padding_left(ROW_PADDING_X)
            .finish()
    }
}

/// An option: the key that picks it, its label and description, and whether it's picked.
fn option_row(
    look: &Look,
    mouse_state: MouseStateHandle,
    option: &QuestionOption,
    index: usize,
    is_multi: bool,
    is_picked: bool,
) -> Box<dyn Element> {
    let look = look.clone();
    let label = option.label.clone();
    let description = option
        .description
        .clone()
        .filter(|description| !description.trim().is_empty());
    Hoverable::new(mouse_state, move |mouse| {
        let palette = &look.palette;
        let sizes = &look.sizes;
        let label_size = sizes.small_font_size + 0.5;
        let line_height = label_size * DEFAULT_UI_LINE_HEIGHT_RATIO;
        let centered = |element: Box<dyn Element>, height: f32| {
            Container::new(element)
                .with_padding_top(((line_height - height) / 2.).max(0.))
                .finish()
        };
        let mut text = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_spacing(1.)
            .with_child(
                Text::new(label.clone(), look.ui_font, label_size)
                    .soft_wrap(true)
                    .with_color(palette.text.0)
                    .finish(),
            );
        if let Some(description) = &description {
            text.add_child(look.paragraph(
                description.clone(),
                sizes.tiny_font_size + 0.5,
                palette.text_muted.0,
            ));
        }
        let key = if index < 9 {
            widgets::key_cap(&look, (index + 1).to_string(), is_picked)
        } else {
            widgets::spacer(widgets::KEY_CAP_SIZE, widgets::KEY_CAP_SIZE)
        };
        let mut row = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_spacing(ROW_GAP)
            .with_child(centered(key, widgets::KEY_CAP_SIZE))
            .with_child(Expanded::new(1., text.finish()).finish());
        if is_multi {
            row.add_child(centered(checkbox(&look, is_picked), CHECKBOX_SIZE));
        } else if is_picked {
            row.add_child(centered(
                icon(WarpIcon::Check, palette.accent.0, CHECKBOX_SIZE),
                CHECKBOX_SIZE,
            ));
        }
        let mut container = Container::new(row.finish())
            .with_horizontal_padding(ROW_PADDING_X)
            .with_vertical_padding(ROW_PADDING_Y)
            .with_corner_radius(look.radius(sizes.composer_radius - CARD_PADDING));
        if is_picked {
            container = container.with_background_color(with_alpha(palette.accent.0, 0x1f));
        } else if mouse.is_hovered() {
            container = container.with_background_color(palette.surface_hover.0);
        }
        container.finish()
    })
    .with_cursor(Cursor::PointingHand)
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(ComposerAction::ToggleOption(index)))
    .finish()
}

const CHECKBOX_SIZE: f32 = 14.;

fn checkbox(look: &Look, is_picked: bool) -> Box<dyn Element> {
    let palette = &look.palette;
    if is_picked {
        Container::new(icon(
            WarpIcon::Check,
            palette.on_accent.0,
            CHECKBOX_SIZE - 4.,
        ))
        .with_uniform_padding(2.)
        .with_background_color(palette.accent.0)
        .with_corner_radius(look.radius(4.))
        .finish()
    } else {
        Container::new(widgets::spacer(CHECKBOX_SIZE - 2., CHECKBOX_SIZE - 2.))
            .with_border(Border::all(1.).with_border_color(palette.border_strong.0))
            .with_corner_radius(look.radius(4.))
            .finish()
    }
}

#[cfg(test)]
#[path = "question_card_tests.rs"]
mod tests;

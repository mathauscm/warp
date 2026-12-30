//! What the composer's bottom bar turns into while a message is dictated: discard, how long it
//! has been recording, the sound the microphone is picking up, and finish.

use std::time::Duration;

use pathfinder_color::ColorU;
use warp_core::ui::Icon as WarpIcon;
use warpui::elements::{
    ConstrainedBox, Container, CornerRadius, CrossAxisAlignment, Element, Empty, Expanded, Flex,
    Hoverable, MainAxisSize, MouseStateHandle, ParentElement, Point, Radius,
};
use warpui::event::DispatchedEvent;
use warpui::geometry::rect::RectF;
use warpui::geometry::vector::{Vector2F, vec2f};
use warpui::platform::Cursor;
use warpui::{
    AfterLayoutContext, AppContext, EventContext, LayoutContext, PaintContext, SizeConstraint,
};

use super::ComposerAction;
use super::widgets::{Look, icon, with_alpha};

const BAR_WIDTH: f32 = 3.;
const BAR_GAP: f32 = 2.;
/// The height of silence, which draws as a row of dots.
const MIN_BAR_HEIGHT: f32 = 3.;
const DOT_SIZE: f32 = 8.;
/// Keeps the waveform still as the digits change.
const TIME_WIDTH: f32 = 40.;
const PULSE_SECONDS: f32 = 1.4;

/// The sound of a recording so far.
pub struct VoiceSound {
    pub elapsed: Duration,
    /// Loudness from 0 to 1 at regular moments, the latest last.
    pub levels: Vec<f32>,
}

pub struct VoiceBarMouse {
    pub discard: MouseStateHandle,
    pub finish: MouseStateHandle,
}

/// The bar while recording, or while the audio is transcribed when `sound` is `None`.
pub fn render_voice_bar(
    look: &Look,
    mouse: VoiceBarMouse,
    sound: Option<VoiceSound>,
) -> Box<dyn Element> {
    let palette = &look.palette;
    let mut row = Flex::row()
        .with_main_axis_size(MainAxisSize::Max)
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_spacing(10.)
        .with_child(round_button(
            look,
            mouse.discard,
            WarpIcon::Trash,
            palette.text_muted.0,
            None,
            ComposerAction::DiscardVoice,
        ));
    let Some(VoiceSound { elapsed, levels }) = sound else {
        row.add_child(look.text(
            "Transcrevendo…",
            look.sizes.small_font_size,
            palette.text_muted.0,
        ));
        return row.finish();
    };
    row.add_child(recording_dot(palette.error.0, elapsed));
    row.add_child(
        ConstrainedBox::new(look.text(
            format_elapsed(elapsed),
            look.sizes.small_font_size,
            palette.text.0,
        ))
        .with_width(TIME_WIDTH)
        .finish(),
    );
    row.add_child(
        Expanded::new(
            1.,
            Waveform {
                levels,
                height: look.sizes.button_size,
                color: palette.text.0,
                silence_color: palette.text_faint.0,
                size: None,
                origin: None,
            }
            .finish(),
        )
        .finish(),
    );
    row.add_child(round_button(
        look,
        mouse.finish,
        WarpIcon::Check,
        palette.on_accent.0,
        Some(palette.accent.0),
        ComposerAction::ToggleVoice,
    ));
    row.finish()
}

fn round_button(
    look: &Look,
    mouse: MouseStateHandle,
    warp_icon: WarpIcon,
    color: ColorU,
    background: Option<ColorU>,
    action: ComposerAction,
) -> Box<dyn Element> {
    let look = look.clone();
    let size = look.sizes.button_size;
    Hoverable::new(mouse, move |state| {
        let icon_size = look.sizes.icon_size;
        let background = match background {
            Some(background) if state.is_hovered() => Some(with_alpha(background, 0xe6)),
            None if state.is_hovered() => Some(look.palette.surface_hover.0),
            background => background,
        };
        let mut button = Container::new(icon(warp_icon, color, icon_size))
            .with_uniform_padding((size - icon_size) / 2.)
            .with_corner_radius(look.radius(size / 2.));
        if let Some(background) = background {
            button = button.with_background_color(background);
        }
        button.finish()
    })
    .with_cursor(Cursor::PointingHand)
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
    .finish()
}

fn recording_dot(color: ColorU, elapsed: Duration) -> Box<dyn Element> {
    let phase = elapsed.as_secs_f32() / PULSE_SECONDS * std::f32::consts::TAU;
    let alpha = 0.7 + 0.3 * phase.cos();
    ConstrainedBox::new(
        Container::new(Empty::new().finish())
            .with_background_color(with_alpha(color, (alpha * 255.) as u8))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(DOT_SIZE / 2.)))
            .finish(),
    )
    .with_width(DOT_SIZE)
    .with_height(DOT_SIZE)
    .finish()
}

pub(super) fn format_elapsed(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The levels of `count` bars, the latest last, silent where there was no sound yet.
pub(super) fn visible_levels(levels: &[f32], count: usize) -> Vec<f32> {
    let shown = &levels[levels.len().saturating_sub(count)..];
    let mut bars = vec![0.; count - shown.len()];
    bars.extend_from_slice(shown);
    bars
}

/// Loudness as vertical bars that move left as new sound comes in at the right.
struct Waveform {
    levels: Vec<f32>,
    height: f32,
    color: ColorU,
    silence_color: ColorU,
    size: Option<Vector2F>,
    origin: Option<Point>,
}

impl Element for Waveform {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        _: &mut LayoutContext,
        _: &AppContext,
    ) -> Vector2F {
        let max_width = constraint.max.x();
        let width = if max_width.is_finite() { max_width } else { 0. };
        let size = vec2f(width, self.height);
        self.size = Some(size);
        size
    }

    fn after_layout(&mut self, _: &mut AfterLayoutContext, _: &AppContext) {}

    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, _: &AppContext) {
        self.origin = Some(Point::from_vec2f(origin, ctx.scene.z_index()));
        let Some(size) = self.size else {
            return;
        };
        let step = BAR_WIDTH + BAR_GAP;
        let count = ((size.x() + BAR_GAP) / step).floor().max(0.) as usize;
        let start_x = origin.x() + size.x() + BAR_GAP - count as f32 * step;
        for (index, level) in visible_levels(&self.levels, count).into_iter().enumerate() {
            let height = (level * size.y()).clamp(MIN_BAR_HEIGHT, size.y());
            let color = if height > MIN_BAR_HEIGHT {
                self.color
            } else {
                self.silence_color
            };
            let bar = RectF::new(
                vec2f(
                    start_x + index as f32 * step,
                    origin.y() + (size.y() - height) / 2.,
                ),
                vec2f(BAR_WIDTH, height),
            );
            ctx.scene
                .draw_rect_with_hit_recording(bar)
                .with_background(color)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(BAR_WIDTH / 2.)));
        }
    }

    fn size(&self) -> Option<Vector2F> {
        self.size
    }

    fn origin(&self) -> Option<Point> {
        self.origin
    }

    fn dispatch_event(
        &mut self,
        _: &DispatchedEvent,
        _: &mut EventContext,
        _: &AppContext,
    ) -> bool {
        false
    }
}

/// `PICOLAS_FAKE_VOICE=1` shows the bar as if someone were speaking, without recording anything.
/// Debug builds only.
pub fn dev_sound() -> Option<VoiceSound> {
    if !cfg!(debug_assertions) || std::env::var_os("PICOLAS_FAKE_VOICE").is_none() {
        return None;
    }
    let levels = (0..60)
        .map(|index| {
            let position = index as f32;
            ((position * 0.21).sin() * (position * 0.9).cos()).abs()
        })
        .collect();
    Some(VoiceSound {
        elapsed: Duration::from_secs(3),
        levels,
    })
}

#[cfg(test)]
#[path = "voice_bar_tests.rs"]
mod tests;

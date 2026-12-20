//! The scroll bar of a panel that scrolls. It only shows where the view is: it takes no click.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Scrollbar, ScrollbarOrientation, ScrollbarState, StatefulWidget};

use super::theme::{BAR_THUMB, BAR_TRACK, BAR_TRACK_STYLE};

/// The state of the bar for `rows` rows of content, `view` rows on the screen, and `top` as the first
/// row on the screen. `None` when all rows fit in the view: such a panel has no bar.
///
/// The widget puts the thumb at the end of the track only when the content length is the number of
/// scroll positions, `rows - view + 1`, and the position is the first row on the screen.
pub(super) fn bar_state(rows: usize, view: usize, top: usize) -> Option<ScrollbarState> {
    if view == 0 || rows <= view {
        return None;
    }
    let last_top = rows - view;
    Some(ScrollbarState::new(last_top + 1).position(top.min(last_top)).viewport_content_length(view))
}

/// Draw the bar in the column `track`. The thumb has the style `thumb`, mostly the style of the border.
pub(super) fn draw_bar(
    buffer: &mut Buffer,
    track: Rect,
    (rows, view, top): (usize, usize, usize),
    thumb: Style,
) {
    let Some(mut state) = bar_state(rows, view, top) else { return };
    Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some(BAR_TRACK))
        .track_style(BAR_TRACK_STYLE)
        .thumb_symbol(BAR_THUMB)
        .thumb_style(thumb)
        .render(track, buffer, &mut state);
}

/// The column of the bar on the right border of a block: the rows between the corners.
pub(super) fn right_border(area: Rect, inner: Rect) -> Rect {
    Rect::new(area.right().saturating_sub(1), inner.y, 1.min(area.width), inner.height)
}

/// The part of `track` beside the `rows` item rows that start at the screen row `y`, so the bar does not
/// run beside a header, a legend, or other text that does not scroll.
pub(super) fn beside(track: Rect, y: u16, rows: usize) -> Rect {
    let y = y.clamp(track.y, track.bottom());
    let height = u16::try_from(rows).unwrap_or(u16::MAX).min(track.bottom() - y);
    Rect { y, height, ..track }
}

#[cfg(test)]
mod tests {
    use super::{bar_state, beside, draw_bar};
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    /// The symbols of the bar from the top down, drawn in a column of `height` rows.
    fn column(height: u16, rows: usize, top: usize) -> String {
        let area = Rect::new(0, 0, 1, height);
        let mut buffer = Buffer::empty(area);
        draw_bar(&mut buffer, area, (rows, usize::from(height), top), Style::new());
        (0..height).map(|y| buffer.cell((0, y)).map_or(" ", |cell| cell.symbol()).to_owned()).collect()
    }

    #[test]
    fn rows_that_fit_give_no_bar() {
        assert!(bar_state(10, 10, 0).is_none());
        assert!(bar_state(3, 10, 0).is_none());
        assert!(bar_state(0, 0, 0).is_none());
        assert_eq!(column(10, 10, 0), " ".repeat(10));
    }

    #[test]
    fn more_rows_than_the_view_give_a_bar() {
        assert!(bar_state(11, 10, 0).is_some());
    }

    #[test]
    fn the_thumb_is_at_the_top_for_the_first_row() {
        // 40 rows in a view of 10: the thumb has a quarter of the track.
        assert_eq!(column(10, 40, 0), "┃┃┃│││││││");
    }

    #[test]
    fn the_thumb_is_at_the_bottom_for_the_last_page() {
        assert_eq!(column(10, 40, 30), "│││││││┃┃┃");
        // A top past the last page shows the last page.
        assert_eq!(column(10, 40, 35), "│││││││┃┃┃");
    }

    #[test]
    fn the_thumb_moves_down_with_the_view() {
        assert_eq!(column(10, 40, 15), "││││┃┃┃│││");
    }

    #[test]
    fn the_track_beside_the_rows_skips_the_other_text() {
        let track = Rect::new(9, 2, 1, 10);
        assert_eq!(beside(track, 4, 6), Rect::new(9, 4, 1, 6));
        // Rows past the end of the track are cut.
        assert_eq!(beside(track, 8, 20), Rect::new(9, 8, 1, 4));
    }
}

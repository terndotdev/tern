//! How many columns and rows fit the space the terminal is drawn in.

use tern_protocol::terminal::{MAX_COLS, MAX_ROWS};

/// A terminal's size in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
}

/// The fewest columns a terminal is drawn with. A wide character, such as
/// Hangul or an emoji, has no place in one column: the emulator would wrap it
/// to the next line without end, until the app runs out of memory.
pub const MIN_COLS: u16 = 2;

impl GridSize {
    /// This size, made as large as the emulator needs.
    pub fn drawable(self) -> Self {
        Self {
            cols: self.cols.max(MIN_COLS),
            rows: self.rows.max(1),
        }
    }
}

/// The grid that fits `width` by `height` pixels of cells `cell_width` by
/// `cell_height`, within the sizes the server takes. `None` until the space
/// and the font are known, so nothing is sent for a view not laid out yet.
pub fn fit(width: f32, height: f32, cell_width: f32, cell_height: f32) -> Option<GridSize> {
    let valid = |value: f32| value.is_finite() && value > 0.0;
    if !(valid(width) && valid(height) && valid(cell_width) && valid(cell_height)) {
        return None;
    }
    let count = |space: f32, cell: f32, min: u16, max: u16| {
        // A cell that fits to within a rounding error still fits.
        let cells = ((space + 0.01) / cell).floor();
        (cells as u16).clamp(min, max)
    };
    Some(GridSize {
        cols: count(width, cell_width, MIN_COLS, MAX_COLS),
        rows: count(height, cell_height, 1, MAX_ROWS),
    })
}

/// The 0-based cell under a point `x`, `y` pixels from the grid's top left
/// corner, kept inside `size`.
pub fn cell_at(
    x: f32,
    y: f32,
    cell_width: f32,
    cell_height: f32,
    size: GridSize,
) -> (usize, usize) {
    let index = |offset: f32, cell: f32, count: u16| {
        if !(offset.is_finite() && cell > 0.0) {
            return 0;
        }
        ((offset / cell).floor().max(0.0) as usize).min(usize::from(count).saturating_sub(1))
    };
    (
        index(x, cell_width, size.cols),
        index(y, cell_height, size.rows),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_cells_fit() {
        assert_eq!(
            fit(800.0, 300.0, 8.0, 15.0),
            Some(GridSize {
                cols: 100,
                rows: 20
            })
        );
        assert_eq!(
            fit(805.0, 314.0, 8.0, 15.0),
            Some(GridSize {
                cols: 100,
                rows: 20
            })
        );
        // Fractional cells as text measures them.
        assert_eq!(
            fit(721.995, 300.0, 7.22, 16.0),
            Some(GridSize {
                cols: 100,
                rows: 18
            })
        );
    }

    #[test]
    fn a_tiny_or_huge_view_stays_within_what_the_server_takes() {
        assert_eq!(
            fit(3.0, 3.0, 8.0, 15.0),
            Some(GridSize {
                cols: MIN_COLS,
                rows: 1
            })
        );
        assert_eq!(
            fit(100_000.0, 100_000.0, 8.0, 15.0),
            Some(GridSize {
                cols: MAX_COLS,
                rows: MAX_ROWS
            })
        );
    }

    #[test]
    fn nothing_fits_before_layout() {
        assert_eq!(fit(0.0, 300.0, 8.0, 15.0), None);
        assert_eq!(fit(800.0, 300.0, 0.0, 15.0), None);
        assert_eq!(fit(f32::NAN, 300.0, 8.0, 15.0), None);
    }

    #[test]
    fn points_map_to_cells_inside_the_grid() {
        let size = GridSize { cols: 80, rows: 24 };
        assert_eq!(cell_at(0.0, 0.0, 8.0, 15.0, size), (0, 0));
        assert_eq!(cell_at(15.9, 29.9, 8.0, 15.0, size), (1, 1));
        assert_eq!(cell_at(-5.0, -5.0, 8.0, 15.0, size), (0, 0));
        assert_eq!(cell_at(10_000.0, 10_000.0, 8.0, 15.0, size), (79, 23));
    }
}

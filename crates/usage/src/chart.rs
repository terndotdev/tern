//! The daily (or hourly) chart's scale and curves, as upstream's
//! `UsageProviderChart`: one series per provider, each from zero (not
//! stacked), on a scale of round ticks, drawn as monotone curves so a line
//! never overshoots a day's value.

use crate::metric::Figure;
use crate::summary::Overview;

/// The gridlines the scale aims for over its peak.
const TICKS: u32 = 4;

/// The chart's vertical scale: its top and the values of its gridlines,
/// from zero up.
#[derive(Debug, Clone, PartialEq)]
pub struct Scale {
    pub max: f64,
    pub ticks: Vec<f64>,
}

/// Round ticks over `peak`, as upstream's `niceScale`: steps of 1, 2, 5 or
/// 10 times a power of ten, the top the first step at or over the peak.
pub fn scale(peak: f64) -> Scale {
    if peak <= 0.0 || !peak.is_finite() {
        return Scale {
            max: 0.0,
            ticks: vec![0.0],
        };
    }
    let raw = peak / f64::from(TICKS);
    let magnitude = 10f64.powf(raw.log10().floor());
    let normalized = raw / magnitude;
    let step = magnitude
        * if normalized > 5.0 {
            10.0
        } else if normalized > 2.0 {
            5.0
        } else if normalized > 1.0 {
            2.0
        } else {
            1.0
        };
    let max = (peak / step).ceil() * step;
    let mut ticks = Vec::new();
    let mut value = 0.0;
    while value <= max + step * 1e-6 {
        ticks.push(value);
        value += step;
    }
    Scale { max, ticks }
}

/// The scale of `overview`'s chart in `figure`: the largest single
/// provider's day, since the series are not stacked.
pub fn overview_scale(overview: &Overview, figure: Figure) -> Scale {
    let peak = overview
        .periods
        .iter()
        .flat_map(|row| row.values(figure))
        .fold(0.0, f64::max);
    scale(peak)
}

/// A cubic Bézier piece of a curve, in the chart's own units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub from: (f32, f32),
    pub control1: (f32, f32),
    pub control2: (f32, f32),
    pub to: (f32, f32),
}

/// A smooth curve through `points`, as upstream's `smoothCurve`: monotone
/// cubic Hermite tangents (Fritsch and Carlson), so the curve stays flat
/// where the values do and never swings past them.
pub fn curve(points: &[(f32, f32)]) -> Vec<Segment> {
    let count = points.len();
    if count < 2 {
        return Vec::new();
    }
    let slopes: Vec<f32> = points
        .windows(2)
        .map(|pair| {
            let dx = pair[1].0 - pair[0].0;
            if dx == 0.0 {
                0.0
            } else {
                (pair[1].1 - pair[0].1) / dx
            }
        })
        .collect();
    let mut tangents = vec![0.0f32; count];
    tangents[0] = slopes[0];
    tangents[count - 1] = slopes[count - 2];
    for index in 1..count - 1 {
        let (before, after) = (slopes[index - 1], slopes[index]);
        tangents[index] = if before * after <= 0.0 {
            0.0
        } else {
            (before + after) / 2.0
        };
    }
    for (index, &slope) in slopes.iter().enumerate() {
        if slope == 0.0 {
            tangents[index] = 0.0;
            tangents[index + 1] = 0.0;
            continue;
        }
        let a = tangents[index] / slope;
        let b = tangents[index + 1] / slope;
        let magnitude = a * a + b * b;
        if magnitude > 9.0 {
            let shrink = 3.0 / magnitude.sqrt();
            tangents[index] = shrink * a * slope;
            tangents[index + 1] = shrink * b * slope;
        }
    }
    points
        .windows(2)
        .enumerate()
        .map(|(index, pair)| {
            let (from, to) = (pair[0], pair[1]);
            let third = (to.0 - from.0) / 3.0;
            Segment {
                from,
                control1: (from.0 + third, from.1 + tangents[index] * third),
                control2: (to.0 - third, to.1 - tangents[index + 1] * third),
                to,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_rounds_up_to_steps_of_one_two_or_five() {
        assert_eq!(scale(0.0).ticks, [0.0]);
        let tokens = scale(3_400_000.0);
        assert_eq!(tokens.max, 4_000_000.0);
        assert_eq!(
            tokens.ticks,
            [0.0, 1_000_000.0, 2_000_000.0, 3_000_000.0, 4_000_000.0]
        );
        let small = scale(7.0);
        assert_eq!(small.max, 8.0);
        assert_eq!(small.ticks, [0.0, 2.0, 4.0, 6.0, 8.0]);
        assert_eq!(scale(1250.0).max, 1500.0);
        // Dollars under one step by cents.
        let cents = scale(0.37);
        assert!((cents.max - 0.4).abs() < 1e-9);
        assert_eq!(cents.ticks.len(), 5);
    }

    #[test]
    fn a_curve_is_flat_at_a_peak_and_keeps_its_ends() {
        let points = [(0.0, 10.0), (1.0, 0.0), (2.0, 10.0), (3.0, 10.0)];
        let segments = curve(&points);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].from, (0.0, 10.0));
        assert_eq!(segments[2].to, (3.0, 10.0));
        // The valley at x = 1 has a flat tangent, so neither side dips under it.
        assert_eq!(segments[0].control2.1, 0.0);
        assert_eq!(segments[1].control1.1, 0.0);
        // A flat stretch stays flat.
        assert_eq!(segments[2].control1.1, 10.0);
        assert_eq!(segments[2].control2.1, 10.0);
        assert!(curve(&[(0.0, 1.0)]).is_empty());
    }
}

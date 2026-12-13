//! XY circles and helices. I/J are relative to the start. A negative R
//! specifies the long arc. Invalid arcs must not turn into solid chords.
use super::{Position, Result, Trace, Words};
use std::f64::consts::{PI, TAU};

pub(super) fn append(
    trace: &mut Trace,
    from: Position,
    to: Position,
    args: &Words,
    cw: bool,
) -> Result<()> {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let (i, j) = if let Some(r) = args.r {
        let chord = dx.hypot(dy);
        if chord < 1e-8 || r.abs() + 1e-5 < chord / 2. {
            return Ok(());
        }
        let offset = (r * r - chord * chord / 4.).max(0.).sqrt() / chord;
        let side = if cw ^ r.is_sign_negative() {
            -offset
        } else {
            offset
        };
        (dx / 2. - dy * side, dy / 2. + dx * side)
    } else {
        (args.i.unwrap_or_default(), args.j.unwrap_or_default())
    };
    let radius = i.hypot(j);
    if !(1e-7..=1_000_000.).contains(&radius)
        || ((dx - i).hypot(dy - j) - radius).abs() > 0.02_f64.max(radius * 0.002)
    {
        return Ok(());
    }
    let start = (-j).atan2(-i);
    let end = (dy - j).atan2(dx - i);
    let direction = if cw { -1. } else { 1. };
    let angle = if dx == 0. && dy == 0. {
        TAU
    } else {
        ((end - start) * direction).rem_euclid(TAU)
    };
    // Bound the sagitta to about 0.01 mm for ordinary parts. Even a tiny
    // full circle gets at least 48 sides. Bound pathological expansion too.
    let step = (8. * 0.01 / radius).sqrt().min(PI / 24.);
    let n = (angle / step).ceil().clamp(1., 1024.) as usize;
    let mut previous = from;
    for segment in 1..n {
        let t = segment as f64 / n as f64;
        let (sin, cos) = (start + direction * angle * t).sin_cos();
        let point = [
            from[0] + i + radius * cos,
            from[1] + j + radius * sin,
            from[2] + (to[2] - from[2]) * t,
        ];
        trace.push(previous, point)?;
        previous = point;
    }
    trace.push(previous, to)
}

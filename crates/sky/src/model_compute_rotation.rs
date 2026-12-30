// Sky by NEXCORE · Created by Teo
// SPDX-License-Identifier: MPL-2.0

//! Bounded right-handed rotation primitives for scene transforms, with no file access.
use super::{J, R, json};

pub(super) const FORM: &str = "Use orient3([forward xyz],[up xyz]) or rotate3([quaternion xyzw],[vector xyz]) with finite numbers and no path. Supply a nonzero rotation or two nonparallel directions.";

pub(super) fn requested(expr: &str) -> bool {
    let expr = expr.trim_start();
    expr.starts_with("orient3(") || expr.starts_with("rotate3(")
}

fn vector<const N: usize>(value: &J) -> R<[f64; N]> {
    let cells = value.as_array().filter(|v| v.len() == N).ok_or(FORM)?;
    let mut result = [0.0; N];
    for (dst, item) in result.iter_mut().zip(cells) {
        let J::Number(s) = item else { return Err(FORM) };
        *dst = s
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .ok_or(FORM)?;
    }
    Ok(result)
}

fn unit<const N: usize>(v: [f64; N]) -> R<[f64; N]> {
    let peak = v.iter().fold(0.0_f64, |m, x| m.max(x.abs()));
    if peak == 0.0 {
        return Err(FORM);
    }
    let scaled = v.map(|x| x / peak);
    let len = scaled.iter().map(|x| x * x).sum::<f64>().sqrt();
    Ok(scaled.map(|x| x / len))
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn orientation(fwd: [f64; 3], up: [f64; 3]) -> R<[f64; 4]> {
    let f = unit(fwd)?;
    let z = f.map(|n| -n);
    let right = cross(f, unit(up)?);
    if right.iter().map(|n| n * n).sum::<f64>() < 1e-24 {
        return Err(FORM);
    }
    let x = unit(right)?;
    let y = cross(z, x);
    // Each matrix column is a local basis vector expressed in the destination frame.
    // Choose the largest quaternion component to stay well-conditioned at half turns.
    let diag = [
        x[0] - y[1] - z[2],
        y[1] - x[0] - z[2],
        z[2] - x[0] - y[1],
        x[0] + y[1] + z[2],
    ];
    let i = (0..4)
        .max_by(|a, b| diag[*a].total_cmp(&diag[*b]))
        .ok_or(FORM)?;
    let v = 0.5 * (1.0 + diag[i]).sqrt();
    let s = 0.25 / v;
    let q = match i {
        0 => [v, (x[1] + y[0]) * s, (x[2] + z[0]) * s, (y[2] - z[1]) * s],
        1 => [(x[1] + y[0]) * s, v, (y[2] + z[1]) * s, (z[0] - x[2]) * s],
        2 => [(x[2] + z[0]) * s, (y[2] + z[1]) * s, v, (x[1] - y[0]) * s],
        _ => [(y[2] - z[1]) * s, (z[0] - x[2]) * s, (x[1] - y[0]) * s, v],
    };
    let q = unit(q)?;
    Ok(if q[3] < 0.0 { q.map(|n| -n) } else { q })
}

fn rotate_components(axis: [f64; 3], w: f64, v: [f64; 3]) -> [f64; 3] {
    let uv = cross(axis, v);
    let uuv = cross(axis, uv);
    std::array::from_fn(|i| v[i] + 2.0 * (w * uv[i] + uuv[i]))
}

fn rotate(q: [f64; 4], v: [f64; 3]) -> R<[f64; 3]> {
    let [x, y, z, w] = unit(q)?;
    let axis = [x, y, z];
    let mut result = rotate_components(axis, w, v);
    // A cross product or doubling can overflow before the final cancellation.
    // Two crosses grow the largest component by at most 4x. Leave headroom
    // for the final sum and keep unaffected (possibly subnormal) coordinates.
    if result.iter().any(|n| !n.is_finite()) {
        let small = rotate_components(axis, w, v.map(|n| n / 16.0));
        for (out, scaled) in result.iter_mut().zip(small) {
            if !out.is_finite() {
                *out = scaled * 16.0;
            }
        }
    }
    Ok(result)
}

fn numbers<const N: usize>(v: [f64; N]) -> R<J> {
    if !v.iter().all(|n| n.is_finite()) {
        return Err(FORM);
    }
    Ok(J::Array(v.map(|n| J::Number(n.to_string())).into()))
}

pub(super) fn evaluate(expr: &str) -> R<J> {
    let (name, args) = expr.trim().split_once('(').ok_or(FORM)?;
    let args = args.strip_suffix(')').ok_or(FORM)?;
    let parsed = json::parse(&format!("[{args}]")).map_err(|_| FORM)?;
    let [a, b] = parsed.as_array().ok_or(FORM)?.as_slice() else {
        return Err(FORM);
    };
    match name {
        "orient3" => numbers(orientation(vector(a)?, vector(b)?)?),
        "rotate3" => numbers(rotate(vector(a)?, vector(b)?)?),
        _ => Err(FORM),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn near(a: [f64; 3], b: [f64; 3]) {
        assert!(
            a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-10),
            "{a:?} {b:?}"
        );
    }
    #[test]
    fn quaternion_maps_both_basis_vectors_and_preserves_handedness() {
        for fwd in [
            [2., -3., 4.],
            [-5., -1., -2.],
            [0., 0., 1.],
            [0., 0., -1.],
            [1e-300, 3e-300, 2e-300],
        ] {
            let f = unit(fwd).unwrap();
            for up in [[0., 1., 0.], [0., -1., 0.], [2., -4., 1.]] {
                let q = orientation(fwd, up).unwrap();
                near(rotate(q, [0., 0., -1.]).unwrap(), f);
                let right = unit(cross(f, unit(up).unwrap())).unwrap();
                near(rotate(q, [1., 0., 0.]).unwrap(), right);
                near(rotate(q, [0., 1., 0.]).unwrap(), cross(right, f));
            }
        }
        let q = orientation([0., 0., -1.], [0., 1., 0.]).unwrap();
        assert_eq!(q, [0., 0., 0., 1.]);
        near(
            rotate([0., 0., 2., 2.], [1., 0., 0.]).unwrap(),
            [0., 1., 0.],
        );
    }

    #[test]
    fn parser_rejects_bad_shapes_and_degenerate_frames() {
        assert!(evaluate("orient3([0,2,1],[1,0,0])").is_ok());
        for expr in [
            "rotate3([0,0,0,0],[1,2,3])",
            "orient3([1,0,0],[2,0,0])",
            "orient3([0,0,0],[1,2,3])",
            "rotate3([0,1e999,0,1],[0,0,1])",
            "orient3([1,2],[0,1,0])",
            "rotate3([],[],[])",
        ] {
            assert_eq!(evaluate(expr), Err(FORM));
        }
    }
    #[test]
    fn large_finite_vectors_avoid_intermediate_overflow() {
        assert_eq!(
            rotate([0., 0., 1., 0.], [1e308, 0., 0.]).unwrap(),
            [-1e308, 0., 0.]
        );
        assert_eq!(
            rotate([1., 0., 0., 0.], [1e308, 1e308, 1e308]).unwrap(),
            [1e308, -1e308, -1e308]
        );
        assert_eq!(
            rotate([0., 0., 1., 0.], [1e308, 1e-250, 0.]).unwrap(),
            [-1e308, -1e-250, 0.]
        );
        assert!(evaluate("rotate3([0,0,1,0],[1e308,0,0])").is_ok());
        assert_eq!(
            rotate([0., 0., 1., 0.], [1e305, -2e305, 3e305]).unwrap(),
            [-1e305, 2e305, 3e305]
        );
    }

    #[test]
    fn non_finite_rotation_results_are_rejected() {
        assert_eq!(
            evaluate("rotate3([0,0,0.3826834323650898,0.9238795325112867],[1.5e308,1.5e308,0])"),
            Err(FORM)
        );
    }
}

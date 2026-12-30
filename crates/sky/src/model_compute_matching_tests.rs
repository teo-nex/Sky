// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
use std::collections::BTreeMap;

fn expression(matrix: &[Vec<i64>]) -> String {
    format!("assignment_cost({matrix:?})")
}

fn accepted(expr: &str) -> String {
    let value = match calculate(expr, BTreeMap::new(), &mut Budget::new()) {
        Ok(value) => value,
        Err(_) => panic!("expected assignment_cost to accept {expr}"),
    };
    json::stringify(&value)
}

fn rejected(expr: &str) {
    assert!(
        calculate(expr, BTreeMap::new(), &mut Budget::new()).is_err(),
        "expected assignment_cost to reject {expr}"
    );
}

fn varied_matrix(n: usize, seed: i64) -> Vec<Vec<i64>> {
    (0..n)
        .map(|row| {
            let row = row as i64;
            (0..n)
                .map(|column| {
                    let column = column as i64;
                    let mixed = row * 37 + column * 29 + (row + 1) * (column + 1) * 11 + seed * 17;
                    (mixed % 43) - 21
                })
                .collect()
        })
        .collect()
}

fn enumerate_permutations(
    matrix: &[Vec<i64>],
    row: usize,
    used: &mut [bool],
    current: i64,
    best: &mut i64,
) {
    if row == matrix.len() {
        if current < *best {
            *best = current;
        }
        return;
    }
    for column in 0..matrix.len() {
        if !used[column] {
            used[column] = true;
            enumerate_permutations(matrix, row + 1, used, current + matrix[row][column], best);
            used[column] = false;
        }
    }
}

fn permutation_reference(matrix: &[Vec<i64>]) -> i64 {
    let mut used = vec![false; matrix.len()];
    let mut best = i64::MAX;
    enumerate_permutations(matrix, 0, &mut used, 0, &mut best);
    best
}

#[test]
fn solves_every_supported_square_size_through_eleven() {
    for n in 1..=11usize {
        // A cyclic shift is the sole assignment taking every row minimum.
        let mut matrix = vec![vec![100; n]; n];
        for (row, entries) in matrix.iter_mut().enumerate() {
            entries[(row + 1) % n] = -3;
        }
        assert_eq!(accepted(&expression(&matrix)), (-3 * n as i64).to_string());
    }
}

#[test]
fn agrees_with_permutation_enumeration_on_small_varied_matrices() {
    for n in 1..=6usize {
        for seed in 0..=4i64 {
            let matrix = varied_matrix(n, seed);
            let by_permutations = permutation_reference(&matrix);
            let rendered = accepted(&expression(&matrix));
            assert_eq!(
                rendered,
                by_permutations.to_string(),
                "size {n}, seed {seed}"
            );
        }
    }
}

#[test]
fn covers_negative_costs_ties_and_a_greedy_trap() {
    let cases: Vec<(Vec<Vec<i64>>, i64)> = vec![
        (vec![vec![-7]], -7),
        (vec![vec![1, 2], vec![2, 1]], 2),
        (vec![vec![3, 3, 3], vec![3, 3, 3], vec![3, 3, 3]], 9),
        (vec![vec![-5, 0], vec![0, -5]], -10),
        (vec![vec![-10, -20], vec![-30, -40]], -50),
        (vec![vec![1, 100], vec![2, 1000]], 102),
        (vec![vec![-1, 100], vec![2, -1]], -2),
    ];
    for (matrix, expected) in cases {
        assert_eq!(
            permutation_reference(&matrix),
            expected,
            "permutation reference disagrees on {matrix:?}"
        );
        assert_eq!(
            accepted(&expression(&matrix)),
            expected.to_string(),
            "matrix {matrix:?}"
        );
    }
}

#[test]
fn rejects_empty_ragged_non_numeric_and_oversized_matrices() {
    for expr in [
        "assignment_cost([])",
        "assignment_cost([[]])",
        "assignment_cost([[1,2],[3]])",
        "assignment_cost([[1],[2,3]])",
        "assignment_cost([[1],[]])",
        r#"assignment_cost([["1"]])"#,
        "assignment_cost([[1,null],[2,3]])",
        "assignment_cost([[true,2],[3,4]])",
        "assignment_cost([[1,[]],[2,3]])",
    ] {
        rejected(expr);
    }
    let oversized = vec![vec![0i64; 12]; 12];
    rejected(&expression(&oversized));
}

#[test]
fn matching_accounts_for_work_and_supports_granted_data() {
    let source = b"Choose distinct columns.\nCosts: [[-1,4],[5,7]]\n";
    let mut budget = Budget::new();
    let data = input::load("costs.md", source, &mut budget).unwrap();
    let value = calculate(
        "assignment_cost(data)+2",
        BTreeMap::from([("data".into(), data)]),
        &mut budget,
    )
    .unwrap();
    assert_eq!(json::stringify(&value), "8");
    let expr = expression(&vec![vec![0; 11]; 11]);
    for mut bounded in [
        Budget {
            ops: 1500,
            cells: 65536,
        },
        Budget {
            ops: 100000,
            cells: 500,
        },
    ] {
        assert!(calculate(&expr, BTreeMap::new(), &mut bounded).is_err());
    }
    rejected("assignment_cost([[9223372036854775808]])");
}

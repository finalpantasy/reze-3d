//! Repeating a shape along a banked route should agree with placing each copy by hand.
use reze_script::compile;
use serde_json::Value;

const LOOP: &str = "route(for i in 0..25: [2m + 10m*sin(15deg*i), 1m, 10m*cos(15deg*i), 30deg])";
const OPEN: &str = "route([0m,1m,0m], [0m,1m,10m], [0m,1m,20m])";

fn build(path: &str, expr: &str) -> Result<Vec<Value>, String> {
    compile(
        &format!("let line = {path}\nlet tie = box(1m,8cm,18cm)\nshow {expr}"),
        &[],
    )
}

fn copies(path: &str, args: &str, n: usize, distance: &str) {
    let out = build(path, &format!("tie |> along({args})")).unwrap();
    let want = build(
        path,
        &format!("(for i in 0..{n}: tie |> ride(line, {distance}))"),
    )
    .unwrap();
    assert_eq!(out, want, "along({args})");
}

#[test]
fn a_whole_lap_counts_the_seam_once() {
    for n in [1, 2, 8] {
        for span in [
            "",
            ", 0m",
            ", 0m, length(line)",
            ", -0.0005mm, length(line) + 0.0005mm",
        ] {
            copies(
                LOOP,
                &format!("{n}, line{span}"),
                n,
                &format!("length(line)/{n}*i"),
            );
        }
    }
}

#[test]
fn a_whole_lap_leaves_at_least_half_a_step_before_the_seam() {
    for (steps, count) in [("8", 8), ("8.25", 8), ("8.75", 9)] {
        for span in ["", ", 0m", ", 0m, length(line)"] {
            copies(
                LOOP,
                &format!("length(line)/{steps}, line{span}"),
                count,
                &format!("length(line)/{steps}*i"),
            );
        }
    }
}

#[test]
fn spacing_wider_than_the_loop_keeps_the_first_copy() {
    for span in ["", ", 0m, length(line)"] {
        copies(LOOP, &format!("length(line)*3, line{span}"), 1, "0m");
    }
}

#[test]
fn trimmed_laps_keep_both_ends() {
    copies(
        LOOP,
        "2, line, 0m, length(line) - 1mm",
        2,
        "(length(line) - 1mm)*i",
    );
    copies(LOOP, "2, line, 1mm", 2, "1mm + (length(line) - 1mm)*i");
    copies(LOOP, "4, line, 3m, 9m", 4, "3m + 2m*i");
    copies(LOOP, "2m, line, 3m, 9m", 4, "3m + 2m*i");
}

#[test]
fn open_lines_keep_both_ends() {
    for span in ["", ", 0m, length(line)"] {
        copies(OPEN, &format!("5, line{span}"), 5, "5m*i");
        copies(OPEN, &format!("5m, line{span}"), 5, "5m*i");
    }
}

#[test]
fn invalid_ranges_counts_and_excessive_copies_still_fail() {
    for (args, reason) in [
        ("2, line, -1mm", "off the line"),
        ("2, line, 0m, length(line) + 1mm", "off the line"),
        ("2, line, 5m, 5m", "past 'from'"),
        ("2.5, line", "whole number"),
        ("0m, line", "count or a spacing"),
        ("0.01mm, line, 0m, length(line)", "solids"),
        ("200001, line", "solids"),
    ] {
        let err = build(LOOP, &format!("tie |> along({args})")).unwrap_err();
        assert!(err.contains(reason), "{args}: {err}");
    }
}

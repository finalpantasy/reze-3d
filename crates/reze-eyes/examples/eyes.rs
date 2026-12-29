//! The three commands without the rest of the program, for quick builds.
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let rest = a.get(1..).unwrap_or(&[]);
    std::process::exit(match a.first().map(String::as_str) {
        Some("compare") => reze_eyes::cli::compare_cmd(rest),
        Some("measure-ref") => reze_eyes::cli::measure_cmd(rest),
        Some("look-check") => reze_eyes::look::run(rest),
        _ => {
            eprintln!("compare, measure-ref or look-check");
            2
        }
    })
}

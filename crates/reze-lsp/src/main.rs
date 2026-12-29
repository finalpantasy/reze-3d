//! `reze-lsp`, the same as `reze lsp`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(reze_lsp::cli::run(&args));
}

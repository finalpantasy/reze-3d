//! `reze film` alone, for .glb files: builds in a fraction of the time of the whole program.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(reze_film::cmd_film(&args, |_| Err("this small program only reads .glb files".into())));
}

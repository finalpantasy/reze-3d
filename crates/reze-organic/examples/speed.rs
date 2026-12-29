//! Times recipes: `speed FILE.jsonl` with one organic recipe per line, best of 5.
fn main() {
    let file = std::env::args().nth(1).expect("speed FILE.jsonl");
    for line in std::fs::read_to_string(file).unwrap().lines().filter(|l| !l.is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let mut best = f64::MAX;
        let mut n = 0;
        for _ in 0..25 {
            let t = std::time::Instant::now();
            n = reze_organic::build(&v).unwrap().indices.len();
            best = best.min(t.elapsed().as_secs_f64() * 1e3);
        }
        println!("{} {}: {n} triangles, {best:.1} ms", v["kind"], v["tree"]);
    }
}

fn main() {
    let text = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let (mut n, mut bad) = (0, 0);
    for line in text.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() != 3 {
            continue;
        }
        n += 1;
        let got = jobpilot::services::web::urljoin(p[0], p[1]);
        if got != p[2] {
            bad += 1;
            if bad <= 8 {
                println!("{} + {} -> py {} rs {}", p[0], p[1], p[2], got);
            }
        }
    }
    println!("{n} joins, {bad} differ");
}

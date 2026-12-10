fn main() {
    let raw = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    print!("{}", jobpilot::services::mail::plain(&raw));
}

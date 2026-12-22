//! Pairs like a phone does, to time it: join WORD WORD WORD WORD
#[tokio::main]
async fn main() {
    let words = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let t = std::time::Instant::now();
    let r = glide_link::pair::join(&glide_link::Net::Internet, &glide_link::Code::parse(&words).unwrap(), glide_link::new_key(), "Test phone").await;
    println!("{:.1}s {:?}", t.elapsed().as_secs_f32(), r.map(|p| p.name));
}

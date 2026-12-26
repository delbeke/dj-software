//! `cargo run -p dj-pioneer --example dump -- D:/` prints what a stick holds.

fn main() {
    let root = std::env::args().nth(1).expect("the folder of a stick");
    let stick = match dj_pioneer::Stick::open(std::path::Path::new(&root)) {
        Ok(stick) => stick,
        Err(err) => return eprintln!("{err}"),
    };
    for node in &stick.nodes {
        println!("{} ({} tracks)", node.name, node.tracks.len());
        for track in node.tracks.iter().filter_map(|id| stick.track(*id)) {
            println!("  {} - {}  {:?}", track.artist, track.title, track.key);
            println!("    {:?}", stick.analysis(track));
        }
    }
}

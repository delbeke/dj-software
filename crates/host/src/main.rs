//! The host process. Today it only reports that the engine is linked. It will
//! grow into the thing that reads the config and starts each block.

fn main() {
    println!(
        "dj-host {} — engine {} — protocol {}",
        env!("CARGO_PKG_VERSION"),
        dj_engine::VERSION,
        dj_protocol::PROTOCOL_VERSION
    );
}

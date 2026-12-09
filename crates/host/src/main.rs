fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match dj_host::parse(&args) {
        Ok(command) => command,
        Err(err) => {
            eprintln!("{err}");
            if matches!(err, dj_host::HostError::Usage(_)) {
                eprintln!();
                eprintln!("{}", dj_host::USAGE);
                std::process::exit(2);
            }
            std::process::exit(1);
        }
    };

    let result = match command {
        dj_host::CommandLine::Version => {
            println!("{}", dj_host::version_line());
            Ok(())
        }
        dj_host::CommandLine::Devices => dj_host::print_devices(),
        dj_host::CommandLine::Midi => dj_host::print_midi_inputs(),
        dj_host::CommandLine::Listen(options) => dj_host::listen(&options),
        dj_host::CommandLine::Play(options) => dj_host::play(&options),
        dj_host::CommandLine::Mix(options) => dj_host::mix(&options),
        dj_host::CommandLine::Library(dj_host::LibraryCommand::Scan { folder, db }) => {
            dj_host::library_scan(&db, &folder).map(|_| ())
        }
        dj_host::CommandLine::Library(dj_host::LibraryCommand::Analyse { db }) => {
            dj_host::library_analyse(&db).map(|_| ())
        }
        dj_host::CommandLine::Library(dj_host::LibraryCommand::List { db }) => {
            dj_host::library_list(&db)
        }
        dj_host::CommandLine::Screen(options) => dj_host::serve_screen(&options),
    };
    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

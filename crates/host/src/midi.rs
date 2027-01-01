//! MIDI ports. Listing and listening never touch the engine. The mapping is
//! applied later, on the mix command, and only as engine commands.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use dj_controllers::{parse_midi, MidiMessage};
use midir::{
    Ignore, MidiInput, MidiInputConnection, MidiInputPort, MidiOutput, MidiOutputConnection,
};

use crate::HostError;

pub fn print_midi_inputs() -> Result<(), HostError> {
    let midi = MidiInput::new("dj-host").map_err(|err| HostError::Midi(err.to_string()))?;
    let names = input_names(&midi)?;
    if names.is_empty() {
        println!("no MIDI inputs");
        return Ok(());
    }
    for name in names {
        println!("{name}");
    }
    Ok(())
}

pub fn listen(options: &crate::ListenOptions) -> Result<(), HostError> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let _ = ctrlc::set_handler(move || flag.store(true, Ordering::Release));

    let midi = MidiInput::new("dj-host").map_err(|err| HostError::Midi(err.to_string()))?;
    let names = input_names(&midi)?;
    let mut connections = Vec::new();
    let mut skipped = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let wanted = options
            .port
            .as_deref()
            .is_none_or(|query| contains_ignore_case(name, query));
        if !wanted {
            skipped.push(name.clone());
            continue;
        }
        let (_name, connection) = connect_at(index, listen_message)?;
        println!("{name}");
        connections.push(connection);
    }
    if connections.is_empty() {
        return match options.port.as_deref() {
            Some(query) => Err(HostError::UnknownMidi {
                query: query.to_string(),
                names: skipped,
            }),
            None => Err(HostError::Midi("no MIDI inputs".into())),
        };
    }
    println!("listening. Ctrl+C stops.");
    while !stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(50));
    }
    drop(connections);
    Ok(())
}

/// The names of the inputs that are plugged in now.
pub(crate) fn inputs() -> Vec<String> {
    MidiInput::new("dj-host")
        .ok()
        .and_then(|midi| input_names(&midi).ok())
        .unwrap_or_default()
}

/// Whether an input whose name contains `query` is plugged in now.
pub(crate) fn input_present(query: &str) -> bool {
    inputs().iter().any(|name| contains_ignore_case(name, query))
}

/// Open the first output whose name contains `query`.
pub(crate) fn connect_output_first(
    query: &str,
) -> Result<(String, MidiOutputConnection), HostError> {
    let midi = MidiOutput::new("dj-host").map_err(|err| HostError::Midi(err.to_string()))?;
    let ports = midi.ports();
    let names: Vec<String> = ports
        .iter()
        .map(|port| midi.port_name(port).unwrap_or_else(|_| "(unnamed)".into()))
        .collect();
    let Some(index) = names
        .iter()
        .position(|name| contains_ignore_case(name, query))
    else {
        return Err(HostError::UnknownMidi {
            query: query.to_string(),
            names,
        });
    };
    let name = names[index].clone();
    let connection = midi
        .connect(&ports[index], &name)
        .map_err(|err| HostError::Midi(err.to_string()))?;
    Ok((name, connection))
}

/// Open the first input whose name contains `query`, and say which it was.
pub(crate) fn connect_first<F>(
    query: &str,
    callback: F,
) -> Result<(String, MidiInputConnection<()>), HostError>
where
    F: FnMut(u64, &[u8], &mut ()) + Send + 'static,
{
    let midi = MidiInput::new("dj-host").map_err(|err| HostError::Midi(err.to_string()))?;
    let names = input_names(&midi)?;
    let Some(index) = names
        .iter()
        .position(|name| contains_ignore_case(name, query))
    else {
        return Err(HostError::UnknownMidi {
            query: query.to_string(),
            names,
        });
    };
    let (name, connection) = connect_at(index, callback)?;
    println!("{name}");
    Ok((name, connection))
}

fn connect_at<F>(index: usize, callback: F) -> Result<(String, MidiInputConnection<()>), HostError>
where
    F: FnMut(u64, &[u8], &mut ()) + Send + 'static,
{
    let mut midi = MidiInput::new("dj-host").map_err(|err| HostError::Midi(err.to_string()))?;
    midi.ignore(Ignore::None);
    let ports = midi.ports();
    let Some(port) = ports.get(index).cloned() else {
        return Err(HostError::Midi("MIDI port disappeared".into()));
    };
    let name = port_name(&midi, &port);
    let connection = midi
        .connect(&port, &name, callback, ())
        .map_err(|err| HostError::Midi(err.to_string()))?;
    Ok((name, connection))
}

fn input_names(midi: &MidiInput) -> Result<Vec<String>, HostError> {
    Ok(midi
        .ports()
        .iter()
        .map(|port| port_name(midi, port))
        .collect())
}

fn port_name(midi: &MidiInput, port: &MidiInputPort) -> String {
    midi.port_name(port).unwrap_or_else(|_| "(unnamed)".into())
}

fn contains_ignore_case(name: &str, query: &str) -> bool {
    name.to_lowercase().contains(&query.to_lowercase())
}

fn listen_message(_stamp: u64, bytes: &[u8], _: &mut ()) {
    println!("{}", describe(bytes));
}

fn describe(bytes: &[u8]) -> String {
    match parse_midi(bytes) {
        Some(MidiMessage::Note {
            channel,
            note,
            velocity,
        }) => format!("ch{} note {note} {velocity}", channel + 1),
        Some(MidiMessage::Control {
            channel,
            number,
            value,
        }) => format!("ch{} cc {number} {value}", channel + 1),
        Some(MidiMessage::Bend { channel, value }) => format!("ch{} bend {value}", channel + 1),
        None => bytes
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

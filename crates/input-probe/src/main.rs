//! Prints what Assetto Corsa would read from the wheels, pedals and gamepads
//! plugged in, until its standard input closes.

#[cfg(windows)]
fn main() {
    use std::{
        io::{Read as _, Write as _},
        process::exit,
        sync::atomic::AtomicBool,
    };

    // Muretto holds the other end. However it goes away, this goes too.
    std::thread::spawn(|| {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        exit(0);
    });
    let result = muretto_input_probe::directinput::watch(&AtomicBool::new(false), &mut |event| {
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{event}").and_then(|()| out.flush()).is_err() {
            exit(0);
        }
    });
    if let Err(error) = result {
        eprintln!("{error}");
        exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This program reads DirectInput and only runs on Windows or in Wine.");
    std::process::exit(1);
}

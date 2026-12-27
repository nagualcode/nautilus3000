# raw-window-metal, with a class name of its own

This is [raw-window-metal](https://github.com/rust-windowing/raw-window-metal) 1.1.0 (MIT or
Apache-2.0), with one change in `src/observer.rs`.

The original registers an Objective-C class called `RawWindowMetalLayer`. Objective-C knows the
classes of a process by name alone, and a host loads many plug-ins into one process: the first
plug-in to open its window takes the name, and the window of every other plug-in that carries the
same crate stays blank. Here the class is made at run time, under a name that holds the address of
a static of the binary it lives in.

The authors know the problem as
[issue 29](https://github.com/rust-windowing/raw-window-metal/issues/29). Once a release holds
their fix, this folder and the `[patch.crates-io]` entry in `Cargo.toml` can go.

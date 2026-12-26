//! Not a parser. The nightly job fuzzes this first and stops unless the fuzzer
//! finds the panic: a fuzzer that cannot find a crash that is there says
//! nothing about the targets where it finds none.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    assert!(!data.starts_with(b"maidan"), "planted fault");
});

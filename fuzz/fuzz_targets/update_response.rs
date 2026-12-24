//! The update check's answer (a GitHub "latest release" JSON body) and version strings, as raw bytes.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(init: fm_fuzz::init!(), |data: &[u8]| fm_core::fuzz::update_response(data));
